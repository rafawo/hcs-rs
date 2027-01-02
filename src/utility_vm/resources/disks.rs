// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Disks on a VM's SCSI controllers, layers in its virtual persistent memory,
//! and the file systems of containers, which are made of them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use winerror_rs::{Error, Result, codes};

use super::{Key, Resources, Undo, image_share, in_guest, on_host};
use crate::error::{invalid, io_error};
use crate::json::{host_path, to_value};
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::layer_management::LayerData;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::virtual_machines::resources::storage::{
    Attachment, AttachmentType, Scsi, VirtualPMemController, VirtualPMemDevice,
    VirtualPMemImageFormat,
};
use crate::storage::Sandbox;
use crate::utility_vm::{Guest, SCSI_CONTROLLERS};

/// How many disks a SCSI controller takes.
const DISKS_PER_CONTROLLER: u32 = 64;

/// Where a Linux guest mounts persistent memory. The device follows.
const LINUX_PMEM: &str = "/run/hcs-rs/pmem";

/// Where a disk is attached to a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiskSlot {
    /// Which of the VM's SCSI controllers, from 0.
    pub controller: u8,
    /// The disk's number on it (LUN), from 0 to 63.
    pub lun: u32,
}

impl DiskSlot {
    fn resource_path(self) -> String {
        let controller = SCSI_CONTROLLERS[usize::from(self.controller)];
        let lun = self.lun;
        format!("VirtualMachine/Devices/Scsi/{controller}/Attachments/{lun}")
    }

    /// A folder in the guest that no other disk gets. The agent of a
    /// confidential Linux VM allows no others: a disk that it can write to has
    /// to be where a container with an ID of 64 digits has its own.
    fn folder(self, guest: Guest, read_only: bool) -> String {
        let number = u32::from(self.controller) * DISKS_PER_CONTROLLER + self.lun;
        match (guest, read_only) {
            (Guest::Windows, _) => format!(r"C:\mounts\scsi\m{number}"),
            (Guest::Linux, true) => format!("/run/mounts/scsi/m{number}"),
            (Guest::Linux, false) => format!("/run/gcs/c/{number:064x}"),
        }
    }
}

/// The places on a VM's SCSI controllers.
#[derive(Debug)]
pub(super) struct Disks {
    controllers: Vec<u8>,
    used: BTreeSet<DiskSlot>,
    /// The ones that had a disk before.
    used_before: BTreeSet<DiskSlot>,
}

impl Disks {
    pub(super) fn new(scsi: &BTreeMap<String, Scsi>) -> Self {
        let mut disks = Self {
            controllers: Vec::new(),
            used: BTreeSet::new(),
            used_before: BTreeSet::new(),
        };
        for (controller, id) in (0..).zip(SCSI_CONTROLLERS) {
            if let Some(scsi) = scsi.get(id) {
                disks.controllers.push(controller);
                let luns = scsi.attachments.keys();
                disks
                    .used
                    .extend(luns.map(|&lun| DiskSlot { controller, lun }));
            }
        }
        disks
    }

    /// Reserves the first free place of those that were asked for, one that
    /// never had a disk if possible.
    fn take(&mut self, controller: Option<u8>, lun: Option<u32>) -> Result<DiskSlot> {
        let slots = self.controllers.iter().flat_map(|&controller| {
            (0..DISKS_PER_CONTROLLER).map(move |lun| DiskSlot { controller, lun })
        });
        let free = slots
            .filter(|slot| controller.is_none_or(|controller| controller == slot.controller))
            .filter(|slot| lun.is_none_or(|lun| lun == slot.lun))
            .filter(|slot| !self.used.contains(slot))
            .min_by_key(|slot| self.used_before.contains(slot));
        let slot = free.ok_or_else(|| {
            let what = match (controller, lun) {
                (None, None) => "the utility VM has no room for another disk".to_owned(),
                _ => {
                    let any = |number: Option<String>| number.unwrap_or_else(|| "any".to_owned());
                    let controller = any(controller.map(|controller| controller.to_string()));
                    let lun = any(lun.map(|lun| lun.to_string()));
                    format!("the utility VM has no free disk at controller {controller}, LUN {lun}")
                }
            };
            Error::with_detail(codes::ERROR_NO_MORE_ITEMS, what)
        })?;
        self.used.insert(slot);
        Ok(slot)
    }

    pub(super) fn free(&mut self, slot: DiskSlot) {
        self.used.remove(&slot);
        self.used_before.insert(slot);
    }
}

/// A VM's devices of virtual persistent memory.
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

    /// Reserves `chosen`, or the first free device, if `size` bytes fit.
    fn take(&mut self, chosen: Option<u8>, size: u64) -> Option<u8> {
        if size > self.max_bytes {
            return None;
        }
        match chosen {
            Some(device) => self.free.take(&device),
            None => self.free.pop_first(),
        }
    }

    pub(super) fn free(&mut self, device: u8) {
        self.free.insert(device);
    }
}

/// How to attach a disk. What is `None` is picked.
#[derive(Debug, Clone, Default)]
pub(in crate::utility_vm) struct DiskOptions {
    /// The disk, for HCS.
    pub(in crate::utility_vm) attachment: Attachment,
    pub(in crate::utility_vm) controller: Option<u8>,
    pub(in crate::utility_vm) lun: Option<u32>,
    pub(in crate::utility_vm) guest_path: Option<String>,
    /// Leaves the disk for programs in the guest to mount.
    pub(in crate::utility_vm) unmounted: bool,
    /// Has a Linux guest make an ext4 file system on a disk without one.
    pub(in crate::utility_vm) format: bool,
    /// Has a Linux guest encrypt the disk, and format it in any case.
    pub(in crate::utility_vm) encrypted: bool,
}

impl DiskOptions {
    pub(in crate::utility_vm) fn new(disk: &Path) -> Self {
        Self {
            attachment: Attachment {
                path: host_path(disk),
                ..Attachment::default()
            },
            ..Self::default()
        }
    }

    fn read_only(disk: &Path) -> Self {
        let mut options = Self::new(disk);
        options.attachment.read_only = true;
        options
    }

    fn path(&self) -> &Path {
        Path::new(&self.attachment.path)
    }
}

/// How to attach a layer as persistent memory. What is `None` is picked.
#[derive(Debug, Clone, Default)]
pub(in crate::utility_vm) struct PmemOptions {
    pub(in crate::utility_vm) device: Option<u8>,
    pub(in crate::utility_vm) guest_path: Option<String>,
}

impl Resources {
    /// Attaches a disk for the caller. Returns where, and its path in the
    /// guest if it is mounted.
    pub(in crate::utility_vm) async fn attach_disk(
        &mut self,
        options: &DiskOptions,
    ) -> Result<(DiskSlot, Option<String>)> {
        if options.unmounted && (options.guest_path.is_some() || options.format) {
            return Err(invalid(
                "a disk that the guest doesn't mount has no path there, and isn't formatted",
            ));
        }
        if options.format && self.machine.guest == Guest::Windows {
            return Err(invalid("only a Linux guest makes a file system on a disk"));
        }
        let key = Key::host(options.path());
        self.start_attaching(&key).await?;
        let attached = if options.unmounted {
            let slot = self.take_slot(options)?;
            self.add_disk(slot, options).await?;
            (slot, None)
        } else {
            let (slot, mount) = self.mount_disk(options).await?;
            (slot, Some(mount))
        };
        self.finish_sharing(&key, attached.1.clone());
        Ok(attached)
    }

    /// Attaches a layer as persistent memory for the caller. Returns the
    /// device and its path in the guest.
    pub(in crate::utility_vm) async fn attach_pmem(
        &mut self,
        path: &Path,
        options: &PmemOptions,
    ) -> Result<(u8, String)> {
        let key = Key::host(path);
        self.start_attaching(&key).await?;
        let attached = self.mount_pmem(path, options).await?.ok_or_else(|| {
            let what = match options.device {
                Some(device) => format!("the device {device}"),
                None => "a device".to_owned(),
            };
            let detail = format!(
                "the utility VM doesn't have {what} of persistent memory that is free and \
                 large enough"
            );
            Error::with_detail(codes::ERROR_NO_MORE_ITEMS, detail)
        })?;
        self.finish_sharing(&key, Some(attached.1.clone()));
        Ok(attached)
    }

    fn take_slot(&mut self, options: &DiskOptions) -> Result<DiskSlot> {
        let slot = self
            .machine
            .devices()
            .disks
            .take(options.controller, options.lun)?;
        self.current().undo.push(Undo::Disk(slot));
        Ok(slot)
    }

    async fn add_disk(&mut self, slot: DiskSlot, options: &DiskOptions) -> Result<()> {
        let agent = match self.machine.require_agent() {
            // Without one, the caller looks after the guest.
            Err(_) if options.unmounted => false,
            result => result.map(|()| true)?,
        };
        // The path of a driver's disk isn't one of a file.
        if options.attachment.attachment_type != AttachmentType::ExtensibleVirtualDisk {
            self.grant_access(options.path()).await?;
        }
        let resource = slot.resource_path();
        let attachment = to_value(&options.attachment);
        let add = on_host(ModifyRequestType::Add, &resource, attachment);
        let remove = on_host(ModifyRequestType::Remove, &resource, Value::Null);
        if self.machine.guest == Guest::Windows || !agent {
            return self.change(&add, [remove]).await;
        }

        // Linux looks for disks in its own time, and doesn't always notice that
        // one is gone. It would use the old one when another gets its place. So
        // it has to find a disk first, which its agent waits for when it gets
        // one without a folder to mount it in, and then to let go of it.
        let place = json!({ "Controller": slot.controller, "Lun": slot.lun });
        let find = in_guest(
            ModifyRequestType::Add,
            ModifyResourceType::MappedVirtualDisk,
            place.clone(),
        );
        let unplug = in_guest(
            ModifyRequestType::Remove,
            ModifyResourceType::SCSIDevice,
            place,
        );
        if self.machine.devices().disks.used_before.contains(&slot) {
            // It can have found the last one again, between that and its removal.
            // If this fails, what needs the guest next says why.
            let _ = self.change(&unplug, []).await;
        }
        self.change(&add, [remove, unplug, find]).await
    }

    /// Attaches a disk and has the guest mount it. Returns where, and its
    /// path in the guest.
    async fn mount_disk(&mut self, options: &DiskOptions) -> Result<(DiskSlot, String)> {
        let mut options = options.clone();
        if self.machine.guest == Guest::Windows {
            // Its agent finds disks by LUN only.
            if options.controller.is_some_and(|controller| controller != 0) {
                return Err(invalid("a Windows guest mounts disks of controller 0 only"));
            }
            options.controller = Some(0);
            if self.machine.confidential && options.attachment.read_only {
                return Err(invalid(
                    "a confidential Windows VM can't mount a disk that it only reads: attach it \
                     with `unmounted`",
                ));
            }
        }
        let slot = self.take_slot(&options)?;
        let read_only = options.attachment.read_only;
        let mount = options.guest_path.clone();
        let mount = mount.unwrap_or_else(|| slot.folder(self.machine.guest, read_only));
        self.take_folder(&mount)?;
        self.add_disk(slot, &options).await?;
        let (settings, removal) = match self.machine.guest {
            Guest::Windows => {
                let settings = json!({ "ContainerPath": mount, "Lun": slot.lun });
                (settings.clone(), settings)
            }
            Guest::Linux => {
                let removal = json!({
                    "MountPath": mount,
                    "Controller": slot.controller,
                    "Lun": slot.lun,
                    "ReadOnly": read_only,
                    "Encrypted": options.encrypted,
                });
                let mut settings = removal.clone();
                if read_only {
                    // The agent of a confidential VM refuses the disk without.
                    settings["Options"] = json!(["ro"]);
                }
                if options.format {
                    settings["EnsureFilesystem"] = true.into();
                    // hcsshim never puts ext4 on an encrypted disk.
                    let filesystem = if options.encrypted { "xfs" } else { "ext4" };
                    settings["Filesystem"] = filesystem.into();
                }
                (settings, removal)
            }
        };
        let removed = ModifyResourceType::MappedVirtualDisk;
        let added = match self.machine.guest {
            // It lets go of the disk as of any other, but takes no other one.
            Guest::Windows if self.machine.confidential => {
                ModifyResourceType::MappedVirtualDiskForContainerScratch
            }
            _ => removed.clone(),
        };
        let add = in_guest(ModifyRequestType::Add, added, settings);
        let remove = in_guest(ModifyRequestType::Remove, removed, removal);
        self.change(&add, [remove]).await?;
        Ok((slot, mount))
    }

    /// Mounts a layer in a Linux guest from persistent memory. Returns `None`
    /// if there is no room.
    async fn mount_pmem(
        &mut self,
        path: &Path,
        options: &PmemOptions,
    ) -> Result<Option<(u8, String)>> {
        self.machine.require_agent()?;
        let size = std::fs::metadata(path)
            .map_err(|error| io_error(error, format!("could not open {}", path.display())))?
            .len();
        let device = self.machine.devices().pmem.take(options.device, size);
        let Some(device) = device else {
            return Ok(None);
        };
        self.current().undo.push(Undo::Pmem(device));
        let mount = match &options.guest_path {
            Some(path) => path.clone(),
            None => format!("{LINUX_PMEM}{device}"),
        };
        self.take_folder(&mount)?;
        self.grant_access(path).await?;
        let vhdx = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("vhdx"));
        let resource = format!("VirtualMachine/Devices/VirtualPMem/Devices/{device}");
        let settings = VirtualPMemDevice {
            host_path: host_path(path),
            read_only: true,
            image_format: match vhdx {
                true => VirtualPMemImageFormat::Vhdx,
                false => VirtualPMemImageFormat::Vhd1,
            },
            ..VirtualPMemDevice::default()
        };
        self.add(&resource, to_value(&settings), Value::Null)
            .await?;
        let settings = json!({ "DeviceNumber": device, "MountPath": mount });
        self.add_in_guest(ModifyResourceType::VPMemDevice, settings.clone(), settings)
            .await?;
        Ok(Some((device, mount)))
    }

    /// Mounts a read-only disk with drivers in a Linux guest, unless the
    /// caller did. Returns its path there.
    pub(in crate::utility_vm) async fn linux_drivers(&mut self, disk: &Path) -> Result<String> {
        if let Some(path) = self.use_attached(disk).await? {
            return Ok(path);
        }
        let (_, path) = self.mount_disk(&DiskOptions::read_only(disk)).await?;
        Ok(path)
    }

    /// Makes `layers` and `sandbox` the file system of a container in a
    /// Windows guest. Returns the layers and the container's folder there.
    pub(crate) async fn windows_storage(
        &mut self,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<(Vec<Layer>, String)> {
        self.machine.require_hcs()?;
        let first = self.added.len();
        self.claim_scratch(sandbox.vhd()).await?;
        let mut guest_layers = Vec::new();
        for layer in &layers.layers {
            let path = self
                .windows_folder(Path::new(&layer.path), image_share())
                .await?;
            guest_layers.push(Layer {
                id: layer.id,
                path,
                path_type: PathType::AbsolutePath,
                cache: None,
            });
        }
        let root = match self.use_attached(sandbox.vhd()).await? {
            Some(path) => path,
            None => self.mount_disk(&DiskOptions::new(sandbox.vhd())).await?.1,
        };
        self.begin_root(first, &root);
        self.add_in_guest(
            ModifyResourceType::CombinedLayers,
            json!({ "ContainerRootPath": root, "Layers": to_value(&guest_layers) }),
            json!({ "ContainerRootPath": root }),
        )
        .await?;
        Ok((guest_layers, root))
    }

    /// Mounts a layer in a Linux guest, unless a container or the caller did.
    /// Returns its path there.
    async fn linux_layer(&mut self, layer: &Path) -> Result<String> {
        let key = Key::host(layer);
        if self.start_sharing(&key).await? {
            let path = match self.mount_pmem(layer, &PmemOptions::default()).await? {
                Some((_, path)) => path,
                None => self.mount_disk(&DiskOptions::read_only(layer)).await?.1,
            };
            self.finish_sharing(&key, Some(path));
        }
        self.shared_path(&key)
    }

    /// Makes `layers`, the topmost first, and the disk `scratch` the file system
    /// of the container `id` in a Linux guest, at `root` or on the scratch disk.
    /// Returns its path there.
    pub(crate) async fn linux_storage(
        &mut self,
        id: &str,
        scratch: &Path,
        layers: &[PathBuf],
        root: Option<String>,
    ) -> Result<String> {
        self.machine.require_hcs()?;
        if layers.is_empty() {
            return Err(invalid("a container needs at least one layer"));
        }
        let first = self.added.len();
        self.claim_scratch(scratch).await?;
        let mut mounted = Vec::new();
        for layer in layers {
            let layer = self.linux_layer(layer).await?;
            // An image can have a layer twice, such as an empty one, which
            // overlayfs refuses. The upper one has all that the lower one has.
            if !mounted.contains(&layer) {
                mounted.push(layer);
            }
        }
        let scratch = match self.use_attached(scratch).await? {
            Some(path) => path,
            None => {
                let options = DiskOptions {
                    format: true,
                    ..DiskOptions::new(scratch)
                };
                self.mount_disk(&options).await?.1
            }
        };
        check_overlay(&mounted, &scratch)?;
        // The agent deletes a container's bundle, with what is in it, so the
        // root and the disk with the changes are not there.
        let root = match &root {
            Some(root) => root.trim_end_matches('/').to_owned(),
            None => format!("{scratch}/rootfs"),
        };
        // The agent also mounts a folder of the disk over the one that the root
        // is in, unless the disk is in there, and never unmounts that.
        let folder = root.rsplit_once('/').map_or("", |(folder, _)| folder);
        let folder = (!Path::new(&scratch).starts_with(folder)).then_some(folder);
        let mounts: Vec<_> = folder.into_iter().chain([root.as_str()]).collect();
        self.begin_root(first, &root);
        for mount in &mounts {
            self.take_folder(mount)?;
        }
        let add = in_guest(
            ModifyRequestType::Add,
            ModifyResourceType::CombinedLayers,
            json!({
                "ContainerID": id,
                "ContainerRootPath": root,
                "Layers": mounted.iter().map(|path| json!({ "Path": path })).collect::<Vec<_>>(),
                "ScratchPath": scratch,
            }),
        );
        let remove = mounts.iter().map(|mount| {
            in_guest(
                ModifyRequestType::Remove,
                ModifyResourceType::CombinedLayers,
                json!({ "ContainerRootPath": mount }),
            )
        });
        self.change(&add, remove).await?;
        Ok(root)
    }

    /// Makes sure that no other container has its changes on `disk`.
    async fn claim_scratch(&mut self, disk: &Path) -> Result<()> {
        let key = Key::scratch(disk);
        self.start_attaching(&key).await?;
        self.finish_sharing(&key, None);
        Ok(())
    }

    /// Starts to make the file system of a container at `root`. It needs
    /// everything that was added since `first`: its layers and its disk.
    fn begin_root(&mut self, first: usize, root: &str) {
        let needs = self.added.len() - first;
        self.begin(format!(
            "the container's file system {root}, with its layers and disk,"
        ));
        self.current().needs = needs;
    }
}

/// Makes sure that overlayfs can put `layers` and the disk at `scratch` together.
/// If it fails to, the agent deletes what earlier containers left on the disk.
fn check_overlay(layers: &[String], scratch: &str) -> Result<()> {
    let mut paths = layers.iter().map(String::as_str).chain([scratch]);
    // These have a meaning in the options of the mount.
    if let Some(path) = paths.find(|path| path.contains([':', ',', '\\'])) {
        return Err(invalid(format!(
            "a container's layers and disk can't be at a path with ':', ',' or '\\' in the VM: \
             {path}"
        )));
    }
    let options = format!(
        "lowerdir={},upperdir={scratch}/upper,workdir={scratch}/work",
        layers.join(":")
    );
    // They have to fit in a page.
    if options.len() >= 4096 {
        return Err(invalid(format!(
            "the paths of the container's {} layers in the VM are too long for overlayfs, \
             which takes less than 4 KiB for all of them",
            layers.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(controller: u8, lun: u32) -> DiskSlot {
        DiskSlot { controller, lun }
    }

    #[test]
    fn disks_go_where_they_are_asked_to() {
        let own_disk = Scsi {
            attachments: BTreeMap::from([(0, Attachment::default())]),
            ..Scsi::default()
        };
        let mut disks = Disks::new(&BTreeMap::from([
            (SCSI_CONTROLLERS[0].to_owned(), own_disk),
            (SCSI_CONTROLLERS[1].to_owned(), Scsi::default()),
        ]));
        assert_eq!(disks.take(None, None).unwrap(), slot(0, 1));
        assert_eq!(disks.take(None, Some(2)).unwrap(), slot(0, 2));
        assert_eq!(disks.take(None, Some(0)).unwrap(), slot(1, 0));
        assert_eq!(disks.take(Some(1), None).unwrap(), slot(1, 1));
        assert_eq!(disks.take(None, None).unwrap(), slot(0, 3));
        assert!(disks.take(Some(0), Some(0)).is_err());
        assert!(disks.take(Some(2), None).is_err());
        assert!(disks.take(None, Some(DISKS_PER_CONTROLLER)).is_err());
        disks.free(slot(0, 2));
        assert_eq!(disks.take(Some(0), Some(2)).unwrap(), slot(0, 2));
    }

    #[test]
    fn folders_are_those_that_policies_allow() {
        let last = slot(3, 63);
        assert_eq!(last.folder(Guest::Windows, true), r"C:\mounts\scsi\m255");
        assert_eq!(last.folder(Guest::Linux, true), "/run/mounts/scsi/m255");
        let writable = last.folder(Guest::Linux, false);
        let id = writable.strip_prefix("/run/gcs/c/").unwrap();
        assert_eq!(id.len(), 64);
        assert_eq!(id.trim_start_matches('0'), "ff");
    }

    #[test]
    fn places_are_used_again_last() {
        let scsi = BTreeMap::from([(SCSI_CONTROLLERS[0].to_owned(), Scsi::default())]);
        let mut disks = Disks::new(&scsi);
        assert_eq!(disks.take(None, None).unwrap(), slot(0, 0));
        disks.free(slot(0, 0));
        for lun in 1..DISKS_PER_CONTROLLER {
            assert_eq!(disks.take(None, None).unwrap(), slot(0, lun));
        }
        assert_eq!(disks.take(None, None).unwrap(), slot(0, 0));
        assert!(disks.take(None, None).is_err());
    }

    #[test]
    fn full_controllers_are_left_for_the_next() {
        let scsi = SCSI_CONTROLLERS[..2].iter();
        let scsi = scsi.map(|id| ((*id).to_owned(), Scsi::default()));
        let mut disks = Disks::new(&scsi.collect());
        for _ in 0..DISKS_PER_CONTROLLER {
            assert_eq!(disks.take(None, None).unwrap().controller, 0);
        }
        assert_eq!(disks.take(None, None).unwrap(), slot(1, 0));
    }

    #[test]
    fn overlayfs_gets_only_what_it_can_take() {
        let check = |layer: &str, scratch| check_overlay(&[layer.to_owned()], scratch);
        check("/layers/alpine-3.20", "/scratch").unwrap();
        for path in ["/layers/alpine:3.20", "/a,b", r"/a\b"] {
            check(path, "/scratch").unwrap_err();
            check("/layer", path).unwrap_err();
        }
        let others = "lowerdir=,upperdir=/scratch/upper,workdir=/scratch/work".len();
        let longest = "/".repeat(4095 - others);
        check(&longest, "/scratch").unwrap();
        check(&(longest + "/"), "/scratch").unwrap_err();
    }

    #[test]
    fn persistent_memory_goes_where_it_is_asked_to() {
        let mut pmem = Pmem::new(&VirtualPMemController {
            maximum_count: 3,
            maximum_size_bytes: 100,
            ..VirtualPMemController::default()
        });
        assert_eq!(pmem.take(Some(1), 100), Some(1));
        assert_eq!(pmem.take(Some(1), 100), None);
        assert_eq!(pmem.take(None, 101), None);
        assert_eq!(pmem.take(None, 1), Some(0));
        assert_eq!(pmem.take(None, 1), Some(2));
        assert_eq!(pmem.take(None, 1), None);
        pmem.free(1);
        assert_eq!(pmem.take(None, 1), Some(1));
    }
}
