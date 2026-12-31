// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What a container in a utility VM uses of the host: shared folders, pipes
//! and its disk.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;
use winerror_rs::{Error, Result, codes};

use super::{Guest, Machine, SCSI_CONTROLLER};
use crate::computecore::{block_on, grant_vm_access, revoke_vm_access};
use crate::computenetwork;
use crate::netschema::HostComputeEndpoint;
use crate::schema;
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::containers::resources::{MappedDirectory, MappedPipe, Storage};
use crate::schema::layer_management::LayerData;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::utils::Guid;
use crate::schema::virtual_machines::resources::storage::{
    Attachment, Plan9Share, VirtualPMemController, VirtualPMemDevice, VirtualPMemImageFormat,
    VirtualSmbShare, VirtualSmbShareOptions,
};
use crate::schema::virtual_machines::resources::vpci::VirtualPciDevice;
use crate::storage::Sandbox;

/// Where the guest sees the host's shares.
const SHARES: &str = r"\\?\VMSMB\VSMB-{dcc079ae-60ba-4d07-847c-3493609c0870}\";
const SHARES_PATH: &str = "VirtualMachine/Devices/VirtualSmb/Shares";
const PIPE_PREFIX: &str = r"\\.\pipe\";
const PLAN9_SHARES_PATH: &str = "VirtualMachine/Devices/Plan9/Shares";
/// Where hcsshim's agent expects the host's shares.
const PLAN9_PORT: u32 = 564;
/// Where a Linux guest mounts layers, containers' disks and shares. A number
/// follows.
const LINUX_LAYERS: &str = "/run/hcs-rs/layer";
const LINUX_PMEM_LAYERS: &str = "/run/hcs-rs/pmem";
const LINUX_SCRATCH: &str = "/run/hcs-rs/scratch";
const LINUX_DRIVERS: &str = "/run/hcs-rs/drivers";
const LINUX_SHARES: &str = "/run/hcs-rs/share";
/// How many disks a SCSI controller takes.
const DISKS: u32 = 64;

/// The VM's devices of virtual persistent memory.
#[derive(Debug, Default)]
pub(super) struct Pmem {
    free: BTreeSet<u8>,
    max_bytes: u64,
}

impl Pmem {
    pub(super) fn new(controller: &VirtualPMemController) -> Self {
        let all = 0..controller.maximum_count;
        Self {
            free: all
                .filter(|device| !controller.devices.contains_key(device))
                .collect(),
            max_bytes: controller.maximum_size_bytes,
        }
    }
}

/// Read-only access to an image's files, whatever their own access lists
/// say.
pub(super) fn image_share() -> VirtualSmbShareOptions {
    VirtualSmbShareOptions {
        take_backup_privilege: true,
        ..read_only_share()
    }
}

fn read_only_share() -> VirtualSmbShareOptions {
    VirtualSmbShareOptions {
        read_only: true,
        share_read: true,
        cache_io: true,
        pseudo_oplocks: true,
        ..VirtualSmbShareOptions::default()
    }
}

fn value(document: &impl Serialize) -> Value {
    serde_json::to_value(document).expect("schema documents serialize")
}

fn guest_request(
    request_type: ModifyRequestType,
    resource_type: ModifyResourceType,
    settings: Value,
) -> Value {
    value(&GuestModifySettingRequest {
        resource_type,
        request_type,
        settings,
    })
}

/// A request that only the guest handles.
fn in_guest(
    request_type: ModifyRequestType,
    resource_type: ModifyResourceType,
    settings: Value,
) -> ModifySettingRequest {
    ModifySettingRequest {
        guest_request: guest_request(request_type, resource_type, settings),
        ..ModifySettingRequest::default()
    }
}

fn disk_path(disk: u32) -> String {
    format!("VirtualMachine/Devices/Scsi/{SCSI_CONTROLLER}/Attachments/{disk}")
}

/// One thing that was added to the VM, and how to take it back.
#[derive(Debug)]
enum Undo {
    Request(ModifySettingRequest),
    /// Stops using what containers share, which the last one removes.
    Shared(Key),
    /// Frees the number on the SCSI controller.
    Disk(u32),
    /// Frees the device of persistent memory.
    Pmem(u8),
    Access(PathBuf),
}

/// What several containers in a VM can use at once.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    /// A network namespace and its adapters.
    Namespace(Guid),
    /// A Linux layer's disk.
    Layer(PathBuf),
}

#[derive(Debug, Default)]
pub(super) struct Shared {
    /// How many containers use it.
    users: u32,
    /// Removes it, last first.
    undo: Vec<Undo>,
    /// Where a layer is in the guest.
    path: String,
}

/// Everything a container added to its VM. Dropping it removes it all,
/// ignoring errors.
#[derive(Debug)]
pub(crate) struct Resources {
    machine: Arc<Machine>,
    undo: Vec<Undo>,
}

impl Resources {
    pub(crate) fn new(machine: Arc<Machine>) -> Self {
        Self {
            machine,
            undo: Vec::new(),
        }
    }

    pub(crate) fn machine(&self) -> &Machine {
        &self.machine
    }

    async fn modify(&self, request: &ModifySettingRequest) -> Result<()> {
        let request = serde_json::to_string(request).expect("requests serialize");
        self.machine.system.modify_async(&request).await
    }

    /// Adds `settings` to the VM. `removal` is what identifies them later.
    async fn add(&mut self, path: String, settings: Value, removal: Value) -> Result<()> {
        let mut request = ModifySettingRequest {
            resource_path: path,
            settings,
            ..ModifySettingRequest::default()
        };
        self.modify(&request).await?;
        request.request_type = ModifyRequestType::Remove;
        request.settings = removal;
        self.undo.push(Undo::Request(request));
        Ok(())
    }

    /// Has the guest add `settings`. `removal` is what identifies them
    /// later.
    async fn add_in_guest(
        &mut self,
        resource: ModifyResourceType,
        settings: Value,
        removal: Value,
    ) -> Result<()> {
        self.modify(&in_guest(
            ModifyRequestType::Add,
            resource.clone(),
            settings,
        ))
        .await?;
        let removal = in_guest(ModifyRequestType::Remove, resource, removal);
        self.undo.push(Undo::Request(removal));
        Ok(())
    }

    /// Shares a folder or a file of the host. Returns its path in the guest.
    async fn share(&mut self, host: &Path, options: VirtualSmbShareOptions) -> Result<String> {
        let number = self.machine.shares.fetch_add(1, Ordering::Relaxed);
        let name = format!("s{number:x}");
        let mut share = VirtualSmbShare {
            path: host.display().to_string(),
            name,
            options,
            ..VirtualSmbShare::default()
        };
        let mut guest = format!("{SHARES}{}", share.name);
        // Only folders can be shared, so a file is the only one to see in
        // its folder.
        if let (true, Some(folder), Some(file)) = (host.is_file(), host.parent(), host.file_name())
        {
            guest = format!(r"{guest}\{}", file.to_string_lossy());
            share.allowed_files = vec![share.path];
            share.path = folder.display().to_string();
            share.options.restrict_file_access = true;
            share.options.single_file_mapping = true;
        }
        let removal = json!({ "Name": share.name });
        self.add(SHARES_PATH.to_owned(), value(&share), removal)
            .await?;
        Ok(guest)
    }

    /// Attaches the VHD at `path`. Returns its number on the controller.
    async fn attach_disk(&mut self, path: &Path, read_only: bool) -> Result<u32> {
        let disk = {
            let mut disks = self.machine.disks();
            let free = (0..DISKS).find(|disk| !disks.contains(disk));
            let disk = free.ok_or_else(|| {
                Error::from_win32(ERROR_NO_MORE_ITEMS)
                    .set_detail("the utility VM has no room for another disk")
            })?;
            disks.insert(disk);
            disk
        };
        self.undo.push(Undo::Disk(disk));
        grant_vm_access(&self.machine.id, path)?;
        self.undo.push(Undo::Access(path.to_owned()));
        let attachment = Attachment {
            path: path.display().to_string(),
            read_only,
            ..Attachment::default()
        };
        self.add(disk_path(disk), value(&attachment), Value::Null)
            .await?;
        if self.machine.guest == Guest::Linux {
            // Linux doesn't always notice that a disk is gone, and would use
            // the old one when another disk gets its number.
            self.undo.push(Undo::Request(in_guest(
                ModifyRequestType::Remove,
                ModifyResourceType::SCSIDevice,
                json!({ "Lun": disk }),
            )));
        }
        Ok(disk)
    }

    /// Makes `layers` and `sandbox` the container's file system in the
    /// guest.
    pub(crate) async fn storage(
        &mut self,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<Storage> {
        let mut guest_layers = Vec::new();
        for layer in &layers.layers {
            guest_layers.push(Layer {
                id: layer.id,
                path: self.share(Path::new(&layer.path), image_share()).await?,
                path_type: PathType::AbsolutePath,
                cache: None,
            });
        }
        let disk = self.attach_disk(sandbox.vhd(), false).await?;
        let root = format!(r"C:\mounts\scsi\m{disk}");
        let mount = json!({ "ContainerPath": root, "Lun": disk });
        self.add_in_guest(ModifyResourceType::MappedVirtualDisk, mount.clone(), mount)
            .await?;
        self.add_in_guest(
            ModifyResourceType::CombinedLayers,
            json!({ "ContainerRootPath": root, "Layers": value(&guest_layers) }),
            json!({ "ContainerRootPath": root }),
        )
        .await?;
        Ok(Storage {
            layers: guest_layers,
            path: root,
            ..Storage::default()
        })
    }

    /// Shares what `container` maps from the host, and changes the paths to
    /// the guest's.
    pub(crate) async fn mappings(&mut self, container: &mut schema::Container) -> Result<()> {
        for MappedDirectory {
            host_path,
            read_only,
            ..
        } in &mut container.mapped_directories
        {
            let options = if *read_only {
                read_only_share()
            } else {
                VirtualSmbShareOptions::default()
            };
            *host_path = self.share(Path::new(host_path), options).await?;
        }
        for MappedPipe { host_path, .. } in &mut container.mapped_pipes {
            let Some(name) = host_path.strip_prefix(PIPE_PREFIX).map(str::to_owned) else {
                return Err(Error::with_detail(
                    codes::E_INVALIDARG,
                    format!(r"{host_path} doesn't start with {PIPE_PREFIX}"),
                ));
            };
            let path = format!("VirtualMachine/Devices/MappedPipes/{host_path}");
            self.add(path, Value::Null, Value::Null).await?;
            *host_path = format!(r"{SHARES}IPC$\{name}");
        }
        Ok(())
    }

    /// Starts using something shared. The first user, who gets `true`, has to
    /// add it and pass what removes it to [`finish_sharing`](Self::finish_sharing).
    fn start_sharing(&mut self, key: &Key) -> bool {
        let mut shared = self.machine.shared();
        let users = &mut shared.entry(key.clone()).or_default().users;
        *users += 1;
        let first = *users == 1;
        drop(shared);
        self.undo.push(Undo::Shared(key.clone()));
        first
    }

    /// Everything since `first` in what this container has to undo belongs to
    /// `key` from now on.
    fn finish_sharing(&mut self, key: &Key, first: usize, path: String) {
        if let Some(shared) = self.machine.shared().get_mut(key) {
            shared.undo = self.undo.split_off(first);
            shared.path = path;
        }
    }

    /// Adds an HCN namespace and an adapter for each endpoint in it, unless
    /// another container already did.
    pub(crate) async fn network(&mut self, namespace: &str) -> Result<()> {
        let id: Guid = namespace.parse().map_err(|_| {
            Error::with_detail(
                codes::E_INVALIDARG,
                format!("{namespace:?} is not a namespace ID"),
            )
        })?;
        let key = Key::Namespace(id);
        if !self.start_sharing(&key) {
            return Ok(());
        }
        let first = self.undo.len();
        let namespace = computenetwork::Namespace::open(&id)?.document()?;
        if self.machine.guest == Guest::Windows {
            let settings = value(&namespace);
            let resource = ModifyResourceType::NetworkNamespace;
            self.add_in_guest(resource, settings.clone(), settings)
                .await?;
        }
        for endpoint in namespace.endpoint_ids() {
            let endpoint = computenetwork::Endpoint::open(&endpoint)?.document()?;
            let adapter = Guid::new()?;
            match self.machine.guest {
                Guest::Windows => self.windows_adapter(&adapter, &endpoint).await?,
                Guest::Linux => {
                    let settings = linux_adapter(&id, &adapter, &endpoint);
                    let network = ModifyResourceType::Network;
                    self.adapter(
                        &adapter,
                        &endpoint,
                        guest_request(ModifyRequestType::Add, network.clone(), settings.clone()),
                        guest_request(ModifyRequestType::Remove, network, settings),
                    )
                    .await?;
                }
            }
        }
        self.finish_sharing(&key, first, String::new());
        Ok(())
    }

    async fn windows_adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
    ) -> Result<()> {
        let in_guest = |request_type, change: &str, settings| {
            let settings = json!({
                "AdapterId": adapter,
                "RequestType": change,
                "Settings": settings,
            });
            guest_request(request_type, ModifyResourceType::Network, settings)
        };
        // The guest learns the addresses before the adapter shows up.
        self.modify(&ModifySettingRequest {
            guest_request: in_guest(ModifyRequestType::Add, "PreAdd", value(endpoint)),
            ..ModifySettingRequest::default()
        })
        .await?;
        self.adapter(
            adapter,
            endpoint,
            in_guest(ModifyRequestType::Add, "Add", Value::Null),
            in_guest(ModifyRequestType::Remove, "Remove", Value::Null),
        )
        .await
    }

    /// Adds a network adapter to the VM, and has the guest use it.
    async fn adapter(
        &mut self,
        adapter: &Guid,
        endpoint: &HostComputeEndpoint,
        add_in_guest: Value,
        remove_in_guest: Value,
    ) -> Result<()> {
        let mut request = ModifySettingRequest {
            resource_path: format!("VirtualMachine/Devices/NetworkAdapters/{adapter}"),
            settings: json!({
                "EndpointId": endpoint.id,
                "MacAddress": endpoint.mac_address,
            }),
            guest_request: add_in_guest,
            ..ModifySettingRequest::default()
        };
        self.modify(&request).await?;
        request.request_type = ModifyRequestType::Remove;
        request.guest_request = remove_in_guest;
        self.undo.push(Undo::Request(request));
        Ok(())
    }

    /// Mounts a disk in a Linux guest.
    async fn mount_disk(&mut self, path: &Path, read_only: bool, folder: &str) -> Result<String> {
        let disk = self.attach_disk(path, read_only).await?;
        let mount = format!("{folder}{disk}");
        let mut settings = json!({ "MountPath": mount, "Lun": disk, "ReadOnly": read_only });
        let removal = settings.clone();
        if !read_only {
            // Formats a new disk.
            settings["EnsureFilesystem"] = true.into();
            settings["Filesystem"] = "ext4".into();
        }
        self.add_in_guest(ModifyResourceType::MappedVirtualDisk, settings, removal)
            .await?;
        Ok(mount)
    }

    /// Mounts a layer in a Linux guest, from persistent memory if there is
    /// room.
    async fn mount_layer(&mut self, path: &Path) -> Result<String> {
        let size = std::fs::metadata(path)
            .map_err(|error| {
                Error::from(error).set_detail(format!("could not open {}", path.display()))
            })?
            .len();
        let device = {
            let mut pmem = self.machine.pmem();
            if size > pmem.max_bytes {
                None
            } else {
                pmem.free.pop_first()
            }
        };
        let Some(device) = device else {
            return self.mount_disk(path, true, LINUX_LAYERS).await;
        };
        self.undo.push(Undo::Pmem(device));
        grant_vm_access(&self.machine.id, path)?;
        self.undo.push(Undo::Access(path.to_owned()));
        let vhdx = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("vhdx"));
        let mount = format!("{LINUX_PMEM_LAYERS}{device}");
        let in_guest = |request_type| {
            let settings = json!({ "DeviceNumber": device, "MountPath": mount });
            guest_request(request_type, ModifyResourceType::VPMemDevice, settings)
        };
        let mut request = ModifySettingRequest {
            resource_path: format!("VirtualMachine/Devices/VirtualPMem/Devices/{device}"),
            settings: value(&VirtualPMemDevice {
                host_path: path.display().to_string(),
                read_only: true,
                image_format: if vhdx {
                    VirtualPMemImageFormat::Vhdx
                } else {
                    VirtualPMemImageFormat::Vhd1
                },
                ..VirtualPMemDevice::default()
            }),
            guest_request: in_guest(ModifyRequestType::Add),
            ..ModifySettingRequest::default()
        };
        self.modify(&request).await?;
        request.request_type = ModifyRequestType::Remove;
        request.settings = Value::Null;
        request.guest_request = in_guest(ModifyRequestType::Remove);
        self.undo.push(Undo::Request(request));
        Ok(mount)
    }

    /// Makes `layers`, base first, and the disk `scratch` the file system of
    /// a container in a Linux guest. Returns its path there.
    pub(crate) async fn linux_storage(
        &mut self,
        id: &str,
        scratch: &Path,
        layers: &[PathBuf],
    ) -> Result<String> {
        let mut mounted = Vec::new();
        // The guest wants the top layer first.
        for layer in layers.iter().rev() {
            let key = Key::Layer(layer.clone());
            if self.start_sharing(&key) {
                let first = self.undo.len();
                let path = self.mount_layer(layer).await?;
                self.finish_sharing(&key, first, path);
            }
            let shared = self.machine.shared();
            let path = shared.get(&key).map(|shared| shared.path.clone());
            mounted.push(json!({ "Path": path.unwrap_or_default() }));
        }
        let scratch = self.mount_disk(scratch, false, LINUX_SCRATCH).await?;
        // The agent deletes a container's bundle, with what is in it, so the
        // root and the disk with the changes are not there.
        let root = format!("{scratch}/rootfs");
        self.add_in_guest(
            ModifyResourceType::CombinedLayers,
            json!({
                "ContainerID": id,
                "ContainerRootPath": root,
                "Layers": mounted,
                "ScratchPath": scratch,
            }),
            json!({ "ContainerRootPath": root }),
        )
        .await?;
        Ok(root)
    }

    /// Shares a folder or a file of the host with a Linux guest. Returns its
    /// path there.
    pub(crate) async fn linux_share(&mut self, host: &Path, read_only: bool) -> Result<String> {
        let number = self.machine.shares.fetch_add(1, Ordering::Relaxed);
        let name = format!("s{number:x}");
        let mount = format!("{LINUX_SHARES}{number:x}");
        let mut guest = mount.clone();
        let mut flags = Plan9Share::LINUX_METADATA;
        if read_only {
            flags |= Plan9Share::READ_ONLY;
        }
        let mut share = Plan9Share {
            name: name.clone(),
            access_name: name.clone(),
            path: host.display().to_string(),
            port: PLAN9_PORT,
            ..Plan9Share::default()
        };
        // As for Windows guests, a file is the only one in its folder.
        if let (true, Some(folder), Some(file)) = (host.is_file(), host.parent(), host.file_name())
        {
            let file = file.to_string_lossy();
            guest = format!("{guest}/{file}");
            share.path = folder.display().to_string();
            share.allowed_files = vec![file.into_owned()];
            flags |= Plan9Share::RESTRICT_FILE_ACCESS;
        }
        share.flags = Some(flags);
        let removal = json!({ "Name": name, "AccessName": name, "Port": PLAN9_PORT });
        self.add(PLAN9_SHARES_PATH.to_owned(), value(&share), removal)
            .await?;
        let mount = json!({
            "MountPath": mount,
            "ShareName": name,
            "Port": PLAN9_PORT,
            "ReadOnly": read_only,
        });
        self.add_in_guest(ModifyResourceType::MappedDirectory, mount.clone(), mount)
            .await?;
        Ok(guest)
    }

    /// Assigns a PCI device of the host.
    pub(crate) async fn pci_device(&mut self, id: &Guid, device: &VirtualPciDevice) -> Result<()> {
        let mut request = ModifySettingRequest {
            resource_path: format!("VirtualMachine/Devices/VirtualPci/{id}"),
            settings: value(device),
            ..ModifySettingRequest::default()
        };
        // A Linux guest answers when the device showed up. A Windows guest
        // needs no request.
        if self.machine.guest == Guest::Linux {
            request.guest_request = guest_request(
                ModifyRequestType::Add,
                ModifyResourceType::VPCIDevice,
                json!({ "VMBusGUID": id }),
            );
        }
        self.modify(&request).await?;
        self.undo.push(Undo::Request(ModifySettingRequest {
            resource_path: request.resource_path,
            request_type: ModifyRequestType::Remove,
            ..ModifySettingRequest::default()
        }));
        Ok(())
    }

    /// Shares a folder with a Windows guest. Returns its path there.
    pub(crate) async fn read_only_folder(&mut self, folder: &Path) -> Result<String> {
        self.share(folder, read_only_share()).await
    }

    /// Mounts a disk with drivers in a Linux guest. Returns its path there.
    pub(crate) async fn linux_drivers(&mut self, disk: &Path) -> Result<String> {
        self.mount_disk(disk, true, LINUX_DRIVERS).await
    }

    /// Removes everything, last first, even if something fails. Returns the
    /// first error. Nothing has to be removed from a VM that stopped.
    pub(crate) async fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        while let Some(undo) = self.undo.pop() {
            let undone = match undo {
                Undo::Shared(key) => {
                    let unused = self.machine.stop_using(&key);
                    self.undo.extend(unused);
                    Ok(())
                }
                Undo::Request(request) => self.modify(&request).await,
                Undo::Disk(disk) => {
                    self.machine.disks().remove(&disk);
                    Ok(())
                }
                Undo::Pmem(device) => {
                    self.machine.pmem().free.insert(device);
                    Ok(())
                }
                Undo::Access(path) => revoke_vm_access(&self.machine.id, &path),
            };
            match undone {
                Err(error) if error.code() == codes::HCS_E_SYSTEM_ALREADY_STOPPED => {}
                undone => result = result.and(undone),
            }
        }
        result
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        let _ = block_on(self.release());
    }
}

impl Machine {
    fn disks(&self) -> MutexGuard<'_, BTreeSet<u32>> {
        self.disks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pmem(&self) -> MutexGuard<'_, Pmem> {
        self.pmem.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shared(&self) -> MutexGuard<'_, HashMap<Key, Shared>> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns what removes `key`, if this was its last user.
    fn stop_using(&self, key: &Key) -> Vec<Undo> {
        let mut all = self.shared();
        let Some(shared) = all.get_mut(key) else {
            return Vec::new();
        };
        shared.users -= 1;
        if shared.users > 0 {
            return Vec::new();
        }
        all.remove(key)
            .map(|shared| shared.undo)
            .unwrap_or_default()
    }
}

/// How the Linux agent wants to hear about an endpoint.
fn linux_adapter(namespace: &Guid, adapter: &Guid, endpoint: &HostComputeEndpoint) -> Value {
    let addresses = endpoint.ip_configurations.iter().map(
        |address| json!({ "IPAddress": address.ip_address, "PrefixLength": address.prefix_length }),
    );
    let routes = endpoint.routes.iter().map(|route| {
        json!({
            "NextHop": route.next_hop,
            "DestinationPrefix": route.destination_prefix,
            "Metric": route.metric,
        })
    });
    let dns = &endpoint.dns;
    let mut searches: Vec<&str> = dns.search.iter().map(String::as_str).collect();
    if !dns.domain.is_empty() {
        searches.insert(0, &dns.domain);
    }
    json!({
        "NamespaceID": namespace,
        "ID": adapter,
        "MacAddress": endpoint.mac_address,
        "DNSSuffix": searches.join(","),
        "DNSServerList": dns.server_list.join(","),
        "IPConfigs": addresses.collect::<Vec<_>>(),
        "Routes": routes.collect::<Vec<_>>(),
    })
}
