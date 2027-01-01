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

use super::{Key, Resources, Undo, guest_request, image_share, in_guest, on_host};
use crate::error::{invalid, io_error};
use crate::json::{host_path, to_value};
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::layer_management::LayerData;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::virtual_machines::resources::storage::{
    Attachment, Scsi, VirtualPMemController, VirtualPMemDevice, VirtualPMemImageFormat,
};
use crate::storage::Sandbox;
use crate::utility_vm::{Guest, SCSI_CONTROLLERS};

/// How many disks a SCSI controller takes.
const DISKS_PER_CONTROLLER: u32 = 64;

/// Where guests mount disks. The disk's place follows.
const WINDOWS_DISKS: &str = r"C:\mounts\scsi\m";
const LINUX_LAYERS: &str = "/run/hcs-rs/layer";
const LINUX_SCRATCH: &str = "/run/hcs-rs/scratch";
const LINUX_DRIVERS: &str = "/run/hcs-rs/drivers";
const LINUX_DISKS: &str = "/run/hcs-rs/disk";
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

    /// A path in the guest that no other disk gets.
    fn folder(self, prefix: &str) -> String {
        match self.controller {
            0 => format!("{prefix}{}", self.lun),
            controller => format!("{prefix}{controller}-{}", self.lun),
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
    pub(in crate::utility_vm) controller: Option<u8>,
    pub(in crate::utility_vm) lun: Option<u32>,
    pub(in crate::utility_vm) read_only: bool,
    pub(in crate::utility_vm) guest_path: Option<String>,
    /// Leaves the disk for programs in the guest to mount.
    pub(in crate::utility_vm) unmounted: bool,
    /// Has a Linux guest make an ext4 file system on a disk without one.
    pub(in crate::utility_vm) format: bool,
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
        path: &Path,
        options: &DiskOptions,
    ) -> Result<(DiskSlot, Option<String>)> {
        let key = Key::host(path);
        self.start_attaching(&key).await?;
        let first = self.undo.len();
        let attached = if options.unmounted {
            (self.add_disk(path, options).await?, None)
        } else {
            let prefix = match self.machine.guest {
                Guest::Windows => WINDOWS_DISKS,
                Guest::Linux => LINUX_DISKS,
            };
            let (slot, mount) = self.mount_disk(path, options, prefix).await?;
            (slot, Some(mount))
        };
        self.finish_sharing(&key, first, attached.1.clone());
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
        let first = self.undo.len();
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
        self.finish_sharing(&key, first, Some(attached.1.clone()));
        Ok(attached)
    }

    async fn add_disk(&mut self, path: &Path, options: &DiskOptions) -> Result<DiskSlot> {
        let (slot, used_before) = {
            let disks = &mut self.machine.devices().disks;
            let slot = disks.take(options.controller, options.lun)?;
            (slot, disks.used_before.contains(&slot))
        };
        self.undo.push(Undo::Disk(slot));
        self.grant_access(path)?;
        let attachment = Attachment {
            path: host_path(path),
            read_only: options.read_only,
            ..Attachment::default()
        };
        let resource = slot.resource_path();
        let add = on_host(ModifyRequestType::Add, &resource, to_value(&attachment));
        let remove = on_host(ModifyRequestType::Remove, &resource, Value::Null);
        if self.machine.guest == Guest::Windows {
            self.change(&add, [remove]).await?;
            return Ok(slot);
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
        if used_before {
            // It can have found the last one again, between that and its removal.
            // If this fails, what needs the guest next says why.
            let _ = self.modify(&unplug).await;
        }
        self.change(&add, [remove, unplug, find]).await?;
        Ok(slot)
    }

    /// Attaches a disk and has the guest mount it, in a folder that starts
    /// with `prefix` unless the options have one.
    async fn mount_disk(
        &mut self,
        path: &Path,
        options: &DiskOptions,
        prefix: &str,
    ) -> Result<(DiskSlot, String)> {
        let mut options = options.clone();
        if self.machine.guest == Guest::Windows {
            // Its agent finds disks by LUN only.
            if options.controller.is_some_and(|controller| controller != 0) {
                return Err(invalid("a Windows guest mounts disks of controller 0 only"));
            }
            options.controller = Some(0);
        }
        let slot = self.add_disk(path, &options).await?;
        let mount = options.guest_path.unwrap_or_else(|| slot.folder(prefix));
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
                    "ReadOnly": options.read_only,
                });
                let mut settings = removal.clone();
                if options.format {
                    settings["EnsureFilesystem"] = true.into();
                    settings["Filesystem"] = "ext4".into();
                }
                (settings, removal)
            }
        };
        self.add_in_guest(ModifyResourceType::MappedVirtualDisk, settings, removal)
            .await?;
        Ok((slot, mount))
    }

    /// Mounts a layer in a Linux guest from persistent memory. Returns `None`
    /// if there is no room.
    async fn mount_pmem(
        &mut self,
        path: &Path,
        options: &PmemOptions,
    ) -> Result<Option<(u8, String)>> {
        let size = std::fs::metadata(path)
            .map_err(|error| io_error(error, format!("could not open {}", path.display())))?
            .len();
        let device = self.machine.devices().pmem.take(options.device, size);
        let Some(device) = device else {
            return Ok(None);
        };
        self.undo.push(Undo::Pmem(device));
        self.grant_access(path)?;
        let vhdx = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("vhdx"));
        let mount = match &options.guest_path {
            Some(path) => path.clone(),
            None => format!("{LINUX_PMEM}{device}"),
        };
        let in_guest = |request_type| {
            let settings = json!({ "DeviceNumber": device, "MountPath": mount });
            guest_request(request_type, ModifyResourceType::VPMemDevice, settings)
        };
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
        let mut add = on_host(ModifyRequestType::Add, &resource, to_value(&settings));
        add.guest_request = in_guest(ModifyRequestType::Add);
        let mut remove = on_host(ModifyRequestType::Remove, &resource, Value::Null);
        remove.guest_request = in_guest(ModifyRequestType::Remove);
        self.change(&add, [remove]).await?;
        Ok(Some((device, mount)))
    }

    /// Mounts a read-only disk with drivers in a Linux guest, unless the
    /// caller did. Returns its path there.
    pub(in crate::utility_vm) async fn linux_drivers(&mut self, disk: &Path) -> Result<String> {
        if let Some(path) = self.use_attached(disk).await? {
            return Ok(path);
        }
        let options = DiskOptions {
            read_only: true,
            ..DiskOptions::default()
        };
        let (_, path) = self.mount_disk(disk, &options, LINUX_DRIVERS).await?;
        Ok(path)
    }

    /// Makes `layers` and `sandbox` the file system of a container in a
    /// Windows guest. Returns the layers and the container's folder there.
    pub(crate) async fn windows_storage(
        &mut self,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<(Vec<Layer>, String)> {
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
            None => {
                let options = DiskOptions::default();
                self.mount_disk(sandbox.vhd(), &options, WINDOWS_DISKS)
                    .await?
                    .1
            }
        };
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
        if self.start_sharing(&key).await {
            let first = self.undo.len();
            let path = match self.mount_pmem(layer, &PmemOptions::default()).await? {
                Some((_, path)) => path,
                None => {
                    let options = DiskOptions {
                        read_only: true,
                        ..DiskOptions::default()
                    };
                    self.mount_disk(layer, &options, LINUX_LAYERS).await?.1
                }
            };
            self.finish_sharing(&key, first, Some(path));
        }
        self.shared_path(&key)
    }

    /// Makes `layers`, base first, and the disk `scratch` the file system of
    /// the container `id` in a Linux guest, at `root` or on the scratch disk.
    /// Returns its path there.
    pub(crate) async fn linux_storage(
        &mut self,
        id: &str,
        scratch: &Path,
        layers: &[PathBuf],
        root: Option<String>,
    ) -> Result<String> {
        let mut mounted = Vec::new();
        // The guest wants the top layer first.
        for layer in layers.iter().rev() {
            let layer = json!({ "Path": self.linux_layer(layer).await? });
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
                    ..DiskOptions::default()
                };
                self.mount_disk(scratch, &options, LINUX_SCRATCH).await?.1
            }
        };
        // The agent deletes a container's bundle, with what is in it, so the
        // root and the disk with the changes are not there.
        let root = root.unwrap_or_else(|| format!("{scratch}/rootfs"));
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
