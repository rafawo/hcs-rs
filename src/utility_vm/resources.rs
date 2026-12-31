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

use super::{Machine, SCSI_CONTROLLER};
use crate::computecore::{block_on, grant_vm_access, revoke_vm_access};
use crate::computenetwork;
use crate::schema;
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::containers::resources::{MappedDirectory, MappedPipe, Storage};
use crate::schema::layer_management::LayerData;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::requests::system::ModifySettingRequest;
use crate::schema::utils::Guid;
use crate::schema::virtual_machines::resources::storage::{
    Attachment, VirtualSmbShare, VirtualSmbShareOptions,
};
use crate::storage::Sandbox;

/// Where the guest sees the host's shares.
const SHARES: &str = r"\\?\VMSMB\VSMB-{dcc079ae-60ba-4d07-847c-3493609c0870}\";
const SHARES_PATH: &str = "VirtualMachine/Devices/VirtualSmb/Shares";
const PIPE_PREFIX: &str = r"\\.\pipe\";
/// How many disks a SCSI controller takes.
const DISKS: u32 = 64;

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
    /// Leaves a network namespace, which the last container removes.
    Namespace(Guid),
    /// Frees the number on the SCSI controller.
    Disk(u32),
    Access(PathBuf),
}

/// A network namespace that was added to a VM.
#[derive(Debug, Default)]
pub(super) struct Namespace {
    /// How many containers use it.
    users: u32,
    /// Removes it and its network adapters, last first.
    removals: Vec<ModifySettingRequest>,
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
    async fn attach_disk(&mut self, path: &Path) -> Result<u32> {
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
            ..Attachment::default()
        };
        self.add(disk_path(disk), value(&attachment), Value::Null)
            .await?;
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
        let disk = self.attach_disk(sandbox.vhd()).await?;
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

    /// Adds an HCN namespace and an adapter for each endpoint in it, unless
    /// another container already did.
    pub(crate) async fn network(&mut self, namespace: &str) -> Result<()> {
        let id: Guid = namespace.parse().map_err(|_| {
            Error::with_detail(
                codes::E_INVALIDARG,
                format!("{namespace:?} is not a namespace ID"),
            )
        })?;
        let first = {
            let mut namespaces = self.machine.namespaces();
            let namespace = namespaces.entry(id).or_default();
            namespace.users += 1;
            namespace.users == 1
        };
        self.undo.push(Undo::Namespace(id));
        if !first {
            return Ok(());
        }
        let removable = |request| {
            if let Some(namespace) = self.machine.namespaces().get_mut(&id) {
                namespace.removals.push(request);
            }
        };

        let namespace = computenetwork::Namespace::open(&id)?.document()?;
        let resource = ModifyResourceType::NetworkNamespace;
        let settings = value(&namespace);
        self.modify(&in_guest(
            ModifyRequestType::Add,
            resource.clone(),
            settings.clone(),
        ))
        .await?;
        removable(in_guest(ModifyRequestType::Remove, resource, settings));

        for endpoint in namespace.endpoint_ids() {
            let endpoint = computenetwork::Endpoint::open(&endpoint)?.document()?;
            let adapter = Guid::new()?;
            let in_guest_too = |request_type, change: &str, settings| {
                let settings = json!({
                    "AdapterId": adapter,
                    "RequestType": change,
                    "Settings": settings,
                });
                guest_request(request_type, ModifyResourceType::Network, settings)
            };
            // The guest learns the addresses before the adapter shows up.
            self.modify(&ModifySettingRequest {
                guest_request: in_guest_too(ModifyRequestType::Add, "PreAdd", value(&endpoint)),
                ..ModifySettingRequest::default()
            })
            .await?;
            let mut request = ModifySettingRequest {
                resource_path: format!("VirtualMachine/Devices/NetworkAdapters/{adapter}"),
                settings: json!({
                    "EndpointId": endpoint.id,
                    "MacAddress": endpoint.mac_address,
                }),
                guest_request: in_guest_too(ModifyRequestType::Add, "Add", Value::Null),
                ..ModifySettingRequest::default()
            };
            self.modify(&request).await?;
            request.request_type = ModifyRequestType::Remove;
            request.guest_request = in_guest_too(ModifyRequestType::Remove, "Remove", Value::Null);
            removable(request);
        }
        Ok(())
    }

    /// Leaves a namespace, and removes it if no other container uses it.
    async fn leave_network(&self, id: Guid) -> Result<()> {
        let unused = {
            let mut namespaces = self.machine.namespaces();
            let Some(namespace) = namespaces.get_mut(&id) else {
                return Ok(());
            };
            namespace.users -= 1;
            if namespace.users > 0 {
                return Ok(());
            }
            namespaces.remove(&id)
        };
        let mut result = Ok(());
        for request in unused
            .iter()
            .flat_map(|unused| unused.removals.iter().rev())
        {
            result = result.and(self.modify(request).await);
        }
        result
    }

    /// Removes everything, last first, even if something fails. Returns the
    /// first error. Nothing has to be removed from a VM that stopped.
    pub(crate) async fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        while let Some(undo) = self.undo.pop() {
            let undone = match undo {
                Undo::Request(request) => self.modify(&request).await,
                Undo::Namespace(id) => self.leave_network(id).await,
                Undo::Disk(disk) => {
                    self.machine.disks().remove(&disk);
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

    fn namespaces(&self) -> MutexGuard<'_, HashMap<Guid, Namespace>> {
        self.namespaces
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
