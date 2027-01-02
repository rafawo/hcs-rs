// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Attaching disks, layers, folders and networks to a VM where the caller
//! wants them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use winerror_rs::Result;

use super::resources::{Addition, DiskOptions, DiskSlot, PmemOptions, ShareOptions, image_share};
use super::{Resources, UtilityVm};
use crate::Guid;
use crate::computecore::{Held, block_on};
use crate::schema::virtual_machines::resources::storage::{Attachment, VirtualSmbShareOptions};

/// Creating a container in a VM attaches what it needs, and picks where.
/// These choose that instead: attach the container's disks, layers, folders
/// or network first, and it uses them where they are.
impl UtilityVm {
    /// Attaches the VHD or VHDX at `path` to the running VM: a container's
    /// disk, a Linux layer, or any other. Containers can share a layer, but
    /// each needs a disk of its own for its changes.
    ///
    /// ```no_run
    /// # fn main() -> hcs_rs::Result<()> {
    /// # fn vm() -> hcs_rs::utility_vm::UtilityVm { todo!() }
    /// use std::path::Path;
    ///
    /// use hcs_rs::container::LinuxContainer;
    ///
    /// let vm = vm();
    /// let (scratch, layer) = (Path::new(r"C:\one.vhdx"), Path::new(r"C:\alpine.vhd"));
    /// let _layer = vm.disk(layer).read_only().lun(7).guest_path("/layers/alpine").attach()?;
    /// let _scratch = vm.disk(scratch).format().lun(8).attach()?;
    /// // Uses the two disks where they are.
    /// let container = LinuxContainer::builder("one").create_in(&vm, scratch, &[layer])?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn disk(&self, path: &Path) -> DiskBuilder<'_> {
        DiskBuilder {
            vm: self,
            options: DiskOptions::new(path),
        }
    }

    /// Attaches the Linux layer at `path` as virtual persistent memory. The
    /// VM needs [`virtual_pmem`](super::UtilityVmBuilder::virtual_pmem).
    pub fn pmem(&self, path: &Path) -> PmemBuilder<'_> {
        PmemBuilder {
            vm: self,
            path: path.to_owned(),
            options: PmemOptions::default(),
        }
    }

    /// Shares a folder or a file of the host with the VM: one that a
    /// container maps, a Windows layer, or any other.
    pub fn share(&self, path: &Path) -> ShareBuilder<'_> {
        ShareBuilder {
            vm: self,
            path: path.to_owned(),
            options: ShareOptions::default(),
        }
    }

    /// Connects the VM to the endpoints in an HCN
    /// [`Namespace`](crate::computenetwork::Namespace), for the containers
    /// that name it. In a Linux VM, the first container gets them for good.
    /// For another one, detach them and attach them again.
    pub fn network(&self, namespace: Guid) -> NetworkBuilder<'_> {
        NetworkBuilder {
            vm: self,
            namespace,
            guest_namespace: None,
            adapters: Vec::new(),
        }
    }

    fn resources(&self) -> Held<Resources> {
        Held::new(Resources::new(Arc::clone(&self.machine)))
    }
}

/// Something attached to a VM. Dropping it detaches it, ignoring errors, or
/// call [`detach`](Self::detach) to see them. The thread waits for that, so async
/// code should call [`detach_async`](Self::detach_async) before. If containers use
/// it, it stays until the last of them is closed.
///
/// Until it is detached, it keeps the VM running, as a container in it does.
#[derive(Debug)]
#[must_use = "dropping it detaches it from the VM"]
pub struct AttachedDevice {
    resources: Addition,
    slot: Option<DiskSlot>,
    pmem_device: Option<u8>,
    guest_path: Option<String>,
}

impl AttachedDevice {
    fn new(resources: Resources) -> Self {
        Self {
            resources: resources.into(),
            slot: None,
            pmem_device: None,
            guest_path: None,
        }
    }

    /// Its path in the guest. A disk that isn't mounted and a network have
    /// none.
    pub fn guest_path(&self) -> Option<&str> {
        self.guest_path.as_deref()
    }

    /// Where a disk is attached.
    pub fn disk_slot(&self) -> Option<DiskSlot> {
        self.slot
    }

    /// The number of a device of persistent memory.
    pub fn pmem_device(&self) -> Option<u8> {
        self.pmem_device
    }

    /// Detaches it, or leaves that to the containers that use it.
    ///
    /// This fails while a program in the VM has a file of it open. It stays
    /// attached then, and can be detached once the program has ended. Only the
    /// disks of a Windows VM go even so, and the program can't use its file any
    /// more.
    pub fn detach(&mut self) -> Result<()> {
        block_on(self.detach_async())
    }

    /// Detaches it as [`detach`](Self::detach) does. If the future is dropped,
    /// call it again.
    pub async fn detach_async(&mut self) -> Result<()> {
        self.resources.remove().await
    }
}

/// How to attach a disk, from [`UtilityVm::disk`]. What isn't set is picked.
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `attach` is called"]
pub struct DiskBuilder<'a> {
    vm: &'a UtilityVm,
    options: DiskOptions,
}

impl DiskBuilder<'_> {
    /// The SCSI controller, from 0. A VM has one, unless its builder had
    /// [`scsi_controllers`](super::UtilityVmBuilder::scsi_controllers).
    /// Windows guests mount disks of controller 0 only.
    pub fn controller(mut self, controller: u8) -> Self {
        self.options.controller = Some(controller);
        self
    }

    /// The disk's number on the controller, from 0 to 63.
    pub fn lun(mut self, lun: u32) -> Self {
        self.options.lun = Some(lun);
        self
    }

    /// The folder where the guest mounts the disk. What is picked otherwise
    /// is in `C:\mounts\scsi`, in `/run/mounts/scsi`, or in `/run/gcs/c` for a
    /// disk that a Linux guest can write to.
    ///
    /// Choose one that doesn't exist. A Linux guest makes it, and deletes it
    /// with everything in it when the disk is detached.
    pub fn guest_path(mut self, path: &str) -> Self {
        self.options.guest_path = Some(path.to_owned());
        self
    }

    /// Doesn't have the guest mount the disk, so it has no path there and
    /// can't be [formatted](Self::format). A container can't use it then.
    ///
    /// A Linux guest may find the disk only a moment later. On the first
    /// controller with LUN 11, for example, its device is then in
    /// `/sys/bus/vmbus/devices/df6d0690-79e5-55b6-a5ec-c1e2f77f580a/host*/target*/*:11/block`.
    /// [`scsi_controllers`] has the names of the others.
    ///
    /// [`scsi_controllers`]: super::UtilityVmBuilder::scsi_controllers
    pub fn unmounted(mut self) -> Self {
        self.options.unmounted = true;
        self
    }

    /// Lets the VM read the disk only, as for a layer that other VMs or
    /// containers use.
    pub fn read_only(mut self) -> Self {
        self.options.attachment.read_only = true;
        self
    }

    /// Has a Linux guest make an ext4 file system on the disk if it doesn't
    /// have one, as a new scratch disk needs. This **erases** a disk with
    /// another file system.
    pub fn format(mut self) -> Self {
        self.options.format = true;
        self
    }

    /// Has a Linux guest encrypt the disk with a new key each time, and make an
    /// XFS file system on it. This **erases** the disk, and nobody can read it
    /// any more once it is detached.
    ///
    /// It is for what a container in a [confidential] VM writes, which the host
    /// must not see. The guest needs `cryptsetup` and `mkfs.xfs`. **Not
    /// tested.**
    ///
    /// [confidential]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/utility_vm/confidential/index.html
    pub fn encrypted(mut self) -> Self {
        self.options.encrypted = true;
        self.format()
    }

    /// Changes what HCS gets for the disk, for what the other methods don't
    /// cover, such as how the host caches it.
    ///
    /// A physical disk of the host has the type [`PassThru`] and a path such as
    /// `\\.\PHYSICALDRIVE2`. A disk that a driver on the host makes has the type
    /// [`ExtensibleVirtualDisk`], and the path and the kind that the driver goes
    /// by. Both are **not tested.**
    ///
    /// [`PassThru`]: crate::schema::virtual_machines::resources::storage::AttachmentType::PassThru
    /// [`ExtensibleVirtualDisk`]: crate::schema::virtual_machines::resources::storage::AttachmentType::ExtensibleVirtualDisk
    pub fn configure(mut self, change: impl FnOnce(&mut Attachment)) -> Self {
        change(&mut self.options.attachment);
        self
    }

    /// Attaches the disk.
    pub fn attach(self) -> Result<AttachedDevice> {
        block_on(self.attach_async())
    }

    /// Attaches the disk as [`attach`](Self::attach) does.
    /// If the future is dropped, another thread detaches it again.
    pub async fn attach_async(self) -> Result<AttachedDevice> {
        let mut resources = self.vm.resources();
        let attached = resources.attach_disk(&self.options).await;
        let (resources, (slot, guest_path)) = resources.unless_failed(attached).await?;
        Ok(AttachedDevice {
            slot: Some(slot),
            guest_path,
            ..AttachedDevice::new(resources)
        })
    }
}

/// How to attach a layer as persistent memory, from [`UtilityVm::pmem`]. What
/// isn't set is picked.
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `attach` is called"]
pub struct PmemBuilder<'a> {
    vm: &'a UtilityVm,
    path: PathBuf,
    options: PmemOptions,
}

impl PmemBuilder<'_> {
    /// The device's number, from 0. The guest calls it `/dev/pmem<number>`.
    pub fn device(mut self, device: u8) -> Self {
        self.options.device = Some(device);
        self
    }

    /// The folder where the guest mounts the layer. Choose one that doesn't
    /// exist, as for [a disk](DiskBuilder::guest_path).
    pub fn guest_path(mut self, path: &str) -> Self {
        self.options.guest_path = Some(path.to_owned());
        self
    }

    /// Attaches the layer.
    pub fn attach(self) -> Result<AttachedDevice> {
        block_on(self.attach_async())
    }

    /// Attaches the layer as [`attach`](Self::attach) does.
    /// If the future is dropped, another thread detaches it again.
    pub async fn attach_async(self) -> Result<AttachedDevice> {
        let mut resources = self.vm.resources();
        let attached = resources.attach_pmem(&self.path, &self.options).await;
        let (resources, (device, path)) = resources.unless_failed(attached).await?;
        Ok(AttachedDevice {
            pmem_device: Some(device),
            guest_path: Some(path),
            ..AttachedDevice::new(resources)
        })
    }
}

/// How to share a folder or a file, from [`UtilityVm::share`]. What isn't set
/// is picked.
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `attach` is called"]
pub struct ShareBuilder<'a> {
    vm: &'a UtilityVm,
    path: PathBuf,
    options: ShareOptions,
}

impl ShareBuilder<'_> {
    /// The share's name. A Windows guest sees it as
    /// `\\?\VMSMB\VSMB-{dcc079ae-60ba-4d07-847c-3493609c0870}\<name>`.
    pub fn name(mut self, name: &str) -> Self {
        self.options.name = Some(name.to_owned());
        self
    }

    /// The folder where the guest has the share. If a file is shared, it is in
    /// there.
    ///
    /// Choose one that doesn't exist, as for [a disk](DiskBuilder::guest_path).
    /// A Windows guest leaves it behind, empty.
    pub fn guest_path(mut self, path: &str) -> Self {
        self.options.guest_path = Some(path.to_owned());
        self
    }

    /// Lets the VM read the share only.
    pub fn read_only(mut self) -> Self {
        self.options.read_only = true;
        self
    }

    /// Shares a Windows image's layer with a Windows guest: read-only, and
    /// whatever the access lists of its files say.
    pub fn image_layer(self) -> Self {
        let options = self.vm.machine.devices().share_options(image_share());
        self.smb_options(options)
    }

    /// Every option of a share for a Windows guest, instead of those that
    /// [`read_only`](Self::read_only) or the VM's builder chose.
    ///
    /// Windows builds 18362 to 19042 need `no_directmap` for folders on file
    /// systems without file IDs, such as Azure Files.
    pub fn smb_options(mut self, options: VirtualSmbShareOptions) -> Self {
        self.options.smb = Some(options);
        self
    }

    /// Shares the folder or file.
    pub fn attach(self) -> Result<AttachedDevice> {
        block_on(self.attach_async())
    }

    /// Shares the folder or file as [`attach`](Self::attach) does.
    /// If the future is dropped, another thread detaches it again.
    pub async fn attach_async(self) -> Result<AttachedDevice> {
        let mut resources = self.vm.resources();
        let attached = resources.attach_share(&self.path, self.options).await;
        let (resources, path) = resources.unless_failed(attached).await?;
        Ok(AttachedDevice {
            guest_path: Some(path),
            ..AttachedDevice::new(resources)
        })
    }
}

/// How to connect a VM to a namespace's endpoints, from
/// [`UtilityVm::network`]. What isn't set is picked.
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `attach` is called"]
pub struct NetworkBuilder<'a> {
    vm: &'a UtilityVm,
    namespace: Guid,
    guest_namespace: Option<Guid>,
    /// Endpoints, and the adapters that were chosen for them.
    adapters: Vec<(Guid, Guid)>,
}

impl NetworkBuilder<'_> {
    /// The ID of the VM's network adapter for `endpoint`, one of those in the
    /// namespace.
    ///
    /// These endpoints get their adapters first, in the order of the calls.
    /// Then come those whose names end in `eth0`, and then the others. A Linux
    /// guest numbers the adapters in that order, so the first one is `eth0`.
    /// Where the routes of several go to the same addresses, as with two default
    /// gateways, it prefers the first one.
    pub fn adapter(mut self, endpoint: Guid, id: Guid) -> Self {
        self.adapters.retain(|(known, _)| *known != endpoint);
        self.adapters.push((endpoint, id));
        self
    }

    /// The ID that the namespace has in a Linux VM, where each ID works for one
    /// container only. A program that has the VM's agent create a container
    /// needs it for `windows.network.networkNamespace` in its document.
    pub fn guest_namespace(mut self, id: Guid) -> Self {
        self.guest_namespace = Some(id);
        self
    }

    /// Adds an adapter for each endpoint.
    pub fn attach(self) -> Result<AttachedDevice> {
        block_on(self.attach_async())
    }

    /// Adds the adapters as [`attach`](Self::attach) does.
    /// If the future is dropped, another thread detaches them again.
    pub async fn attach_async(self) -> Result<AttachedDevice> {
        let mut resources = self.vm.resources();
        let attached = resources
            .attach_network(&self.namespace, self.guest_namespace, &self.adapters)
            .await;
        let (resources, _) = resources.unless_failed(attached).await?;
        Ok(AttachedDevice::new(resources))
    }
}
