// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Container storage workflows built on [`computestorage`]
//! and [virtdisk-rs](https://docs.rs/virtdisk-rs): the steps a container
//! runtime takes to turn an imported base layer into a usable image, and to
//! give each container its own writable sandbox.
//!
//! - [`prepare_container_base_image`] and [`prepare_utility_vm_image`] set
//!   up the VHDs a freshly imported base layer needs before process-isolated
//!   containers or Hyper-V isolated ones can use it. **What this crate imports is
//!   set up already**, and containers lose their files if it is done again.
//! - [`Sandbox`] creates a container's writable layer, and
//!   [`Sandbox::mount`] attaches it with its parent layers merged in, until
//!   the returned [`MountedSandbox`] is dropped. [`layer_data`] describes the
//!   layers.
//! - [`remove_image`] deletes a layer, and [`grant_vm_group_access`] lets
//!   every VM open a file or folder.
//!
//! These calls need administrator rights and the Containers feature. They
//! follow the order of steps hcsshim uses, and Microsoft's
//! [computestorage reference](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview#layer-storage-apis).
//! **Not tested** on Windows Server 2019, where some steps differ.
//!
//! They block, and preparing an image can take minutes. In an async program,
//! call them on a thread that may block, such as with tokio's `spawn_blocking`.
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//!
//! use hcs_rs::storage::{self, Sandbox};
//!
//! // A base layer that `layers::import_base_layer` imported. One that another
//! // tool imported may need `prepare_container_base_image`, once.
//! let base = Path::new(r"C:\layers\nanoserver");
//!
//! // For each container.
//! let sandbox = Sandbox::create(Path::new(r"C:\containers\web.vhdx"), base)?;
//! let mounted = sandbox.mount(&storage::layer_data(&[base])?)?;
//! println!("container root: {}", mounted.path().display());
//! mounted.unmount()?;
//! # Ok(())
//! # }
//! ```
//!
//! # Who has access
//!
//! Who can write to an image's layers decides what containers and VMs run, and
//! who can read a container's disk, or the memory of a saved VM, finds what is
//! secret in there. So if a function of this crate has to create a folder for
//! them, only the system, administrators and the folder's owner have access to it.
//! Containers and VMs need no more.
//!
//! A folder that exists keeps its access list. Make sure that it lets nobody else
//! in: by default, all users can read and change what is in a folder that was made
//! in `C:\`.
//!
//! The files of a layer keep the access lists that they have in the image, and to
//! open a file, Windows doesn't look at those of the folders above it. In
//! Microsoft's images, all users can add files to some folders, such as
//! `ProgramData`. So whoever can run programs on this computer can add files there
//! to what containers and VMs run.

pub(crate) mod acl;
mod id;

use std::fmt::Display;
use std::fs;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use virtdisk_rs::{
    AttachFlags, CreateOptions, Disk, DiskFormat, OpenFlags, ResizeFlags, VirtualDisk,
};
use windows_sys::Win32::Foundation::ERROR_DEVICE_NOT_CONNECTED;
use windows_sys::Win32::Storage::FileSystem::DELETE;
use winerror_rs::{HResult, Result, codes};

use crate::computestorage;
use crate::dll::windows_build;
use crate::error::{invalid, io_error};
use crate::json::{host_path, to_json};
use crate::schema::layer_management::{FileSystemFilterType, LayerData};
use crate::schema::options::{OsLayerOptions, OsLayerType};

pub(crate) use acl::create_folder_of;
#[cfg(feature = "layers")]
pub(crate) use acl::create_private_folder;
#[cfg(any(feature = "layers", feature = "images"))]
pub(crate) use acl::create_private_folders;
pub use acl::{VmAccess, grant_vm_group_access, revoke_vm_group_access};
pub use id::{layer_data, layer_id};

/// The size [`prepare_container_base_image`] is usually given: 20 GiB, the
/// most a container's sandbox can grow to unless it is
/// [expanded](Sandbox::expand).
pub const CONTAINER_BASE_VHD_SIZE: u64 = 20 << 30;

/// The size [`prepare_utility_vm_image`] is usually given: 10 GiB.
pub const UTILITY_VM_BASE_VHD_SIZE: u64 = 10 << 30;

/// The base VHD of a container base image, in the layer folder.
pub const CONTAINER_BASE_VHD: &str = "blank-base.vhdx";
/// An empty differencing VHD on top of [`CONTAINER_BASE_VHD`]. Other tools copy
/// it to make a sandbox, so don't attach it.
pub const CONTAINER_SCRATCH_VHD: &str = "blank.vhdx";
/// The folder of a base layer that holds the utility VM image.
pub const UTILITY_VM_FOLDER: &str = "UtilityVM";
/// The base VHD of a utility VM image, in [`UTILITY_VM_FOLDER`].
pub const UTILITY_VM_BASE_VHD: &str = "SystemTemplateBase.vhdx";
/// An empty differencing VHD on top of [`UTILITY_VM_BASE_VHD`]. Other tools copy
/// it to make a VM's disk, so don't attach it.
pub const UTILITY_VM_SCRATCH_VHD: &str = "SystemTemplate.vhdx";

/// Block size of every VHD made here: 1 MiB, as HCS's own tools use.
const BLOCK_SIZE: u32 = 1 << 20;

/// The first build after Windows Server 2019.
const WINDOWS_10_1903: u32 = 18362;

/// How long to wait for the volume of a disk, which is as long as HCS does.
const VOLUME_TIMEOUT: Duration = Duration::from_secs(60);

/// Says what failed.
fn during<T>(what: impl Display, result: Result<T>) -> Result<T> {
    result.map_err(|error| error.context(format_args!("could not {what}")))
}

/// Calls `work`, and again after each of `pauses` while it fails with one of
/// `codes`.
fn retry<T>(
    codes: &[HResult],
    pauses: impl IntoIterator<Item = Duration>,
    mut work: impl FnMut() -> Result<T>,
) -> Result<T> {
    for pause in pauses {
        match work() {
            Err(error) if codes.contains(&error.code()) => std::thread::sleep(pause),
            result => return result,
        }
    }
    work()
}

/// Fails if something uses the file `path`, or a file in the folder `path`, so
/// that it can't be removed.
fn check_unused(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return fs::read_dir(path)?.try_for_each(|entry| check_unused(&entry?.path()));
    }
    match fs::OpenOptions::new().access_mode(DELETE).open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        opened => opened.map(drop),
    }
}

/// Removes `path`, a file or a folder, if it exists.
fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// Refuses `path` if it is a link. Nothing has to be there.
pub(crate) fn refuse_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            let path = path.display();
            Err(invalid(format!("{path} is a link, which HCS could follow")))
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io_error(error, path.display()))
        }
        _ => Ok(()),
    }
}

/// Refuses links where HCS opens files by their paths when it sets up the image in
/// `folder`: the registry's hives, and the boot configuration, which it changes.
/// They could lead it out of the image.
pub(crate) fn refuse_links(folder: &Path) -> Result<()> {
    for opened in [
        r"Files\Windows\System32\config",
        r"Files\EFI\Microsoft\Boot",
    ] {
        let mut path = folder.to_owned();
        for component in Path::new(opened) {
            path.push(component);
            refuse_link(&path)?;
        }
        let entries = match fs::read_dir(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries.map_err(|error| io_error(error, path.display()))?,
        };
        for entry in entries {
            let entry = entry.map_err(|error| io_error(error, path.display()))?;
            refuse_link(&entry.path())?;
        }
    }
    Ok(())
}

fn os_layer_options(layer_type: OsLayerType) -> String {
    let options = OsLayerOptions {
        os_layer_type: layer_type,
        ..OsLayerOptions::default()
    };
    to_json(&options)
}

/// Starts to create a VHD at `path`.
fn new_vhd(path: &Path) -> Result<CreateOptions> {
    // The name decides about the format, and others can't have such blocks.
    if DiskFormat::from_extension(path) != DiskFormat::Vhdx {
        return Err(invalid(format!("{} must end in .vhdx", path.display())));
    }
    Ok(VirtualDisk::create(path).block_size(BLOCK_SIZE))
}

/// Creates an empty VHD at `path` of up to `size` bytes.
fn create_vhd(path: &Path, size: u64) -> Result<VirtualDisk> {
    let created = new_vhd(path)?.size(size).create();
    during(format_args!("create {}", path.display()), created)
}

/// Creates an empty differencing VHD at `path` on top of `parent`.
fn create_child_vhd(path: &Path, parent: &Path) -> Result<()> {
    let options = new_vhd(path)?.parent(parent);
    let created = options.open_flags(OpenFlags::CACHED_IO).create();
    let (path, parent) = (path.display(), parent.display());
    during(
        format_args!("create {path} on top of {parent}"),
        created.map(drop),
    )
}

/// Attaches `vhd` without a drive letter and brings its disk online.
fn attach(vhd: &VirtualDisk) -> Result<Disk> {
    let flags = AttachFlags::NO_DRIVE_LETTER
        | AttachFlags::NO_SECURITY_DESCRIPTOR
        | AttachFlags::BYPASS_DEFAULT_ENCRYPTION_POLICY;
    during("attach the VHD", vhd.attach().flags(flags).attach())?;
    let disk = vhd.disk().and_then(|disk| disk.set_online().map(|()| disk));
    if disk.is_err() {
        let _ = vhd.detach();
    }
    during("bring the VHD's disk online", disk)
}

/// Runs `work` while `vhd` is attached.
fn while_attached<T>(vhd: &VirtualDisk, work: impl FnOnce(&Disk) -> Result<T>) -> Result<T> {
    let result = work(&attach(vhd)?);
    let detached = during("detach the VHD", vhd.detach());
    result.and_then(|value| detached.map(|()| value))
}

/// The volume of the layer on `vhd`, which is attached as `disk`.
fn volume_path(vhd: &VirtualDisk, disk: &Disk) -> Result<PathBuf> {
    // HCS only waits for a volume. This also brings back one that Windows Server
    // 2022 lost because other sandboxes were attached or detached meanwhile.
    let found = disk
        .bring_volume_online(VOLUME_TIMEOUT)
        .and_then(|_| computestorage::layer_vhd_mount_path(vhd.as_handle()));
    during("find the volume of the VHD", found)
}

/// Formats `vhd`, which isn't attached, as a writable layer.
fn format_layer(vhd: &VirtualDisk) -> Result<()> {
    if windows_build()? >= WINDOWS_10_1903 {
        return computestorage::format_writable_layer_vhd(vhd.as_handle());
    }
    while_attached(vhd, |disk| {
        computestorage::format_writable_layer_vhd(disk.as_handle())
    })
}

/// Deletes `paths` if `result` is an error. Keeps `result`.
fn clean_up_on_error<T>(result: Result<T>, paths: &[&Path]) -> Result<T> {
    if result.is_err() {
        for path in paths {
            let _ = fs::remove_file(path);
        }
    }
    result
}

/// Creates the two VHDs of the image in `folder`: `base`, of up to `size`
/// bytes, which `set_up` fills, and the empty `scratch` on top of it. VMs may
/// read both. What an earlier setup left is removed first, since setup fails
/// if it exists, but nothing of it if something uses the image. The new VHDs
/// are removed again on failure.
fn set_up_image(
    folder: &Path,
    base: &str,
    scratch: &str,
    size: u64,
    set_up: impl FnOnce(VirtualDisk) -> Result<()>,
) -> Result<()> {
    let (base, scratch) = (folder.join(base), folder.join(scratch));
    let stale = [
        &base,
        &scratch,
        &folder.join("Hives"),
        &folder.join("Layout"),
    ];
    for work in [check_unused, remove_if_present] {
        for path in stale {
            work(path).map_err(|error| {
                io_error(error, format!("could not replace {}", path.display()))
            })?;
        }
    }
    let result = (|| {
        set_up(create_vhd(&base, size)?)?;
        create_child_vhd(&scratch, &base)?;
        grant_vm_group_access(&base, VmAccess::Read)?;
        grant_vm_group_access(&scratch, VmAccess::Read)
    })();
    clean_up_on_error(result, &[&scratch, &base])
}

/// Sets up an imported base layer for process-isolated containers, unless the
/// import [has done it](crate::layers::LayerImport::prepare_images).
///
/// Creates the base VHD of all sandboxes ([`CONTAINER_BASE_VHD`], up to `size`
/// bytes, formatted as a writable layer), runs `HcsSetupBaseOSLayer` on the
/// layer, and creates the [`CONTAINER_SCRATCH_VHD`] for other tools. The new
/// VHDs are removed again on failure.
///
/// An image that was set up before gets new VHDs. If something uses it, such as
/// a mounted sandbox, this fails and changes nothing. **Sandboxes that were made
/// from the image before can't be mounted any more.**
///
/// The folder with the registry, `Files\Windows\System32\config`, can't have links
/// or be behind one, since HCS could follow them out of the image.
pub fn prepare_container_base_image(layer: &Path, size: u64) -> Result<()> {
    refuse_links(layer)?;
    let set_up = |disk: VirtualDisk| {
        during("format the container image's VHD", format_layer(&disk))?;
        drop(disk);
        // A container layer is set up without a VHD handle.
        let options = os_layer_options(OsLayerType::Container);
        let done = computestorage::setup_base_os_layer(layer, None, Some(&options));
        during("set up the container image", done)
    };
    set_up_image(
        layer,
        CONTAINER_BASE_VHD,
        CONTAINER_SCRATCH_VHD,
        size,
        set_up,
    )
}

/// Sets up the utility VM image of an imported base layer, for Hyper-V
/// isolated containers, unless the import
/// [has done it](crate::layers::LayerImport::prepare_images). `utility_vm` is the
/// layer's [`UTILITY_VM_FOLDER`].
///
/// Creates the base VHD of all VMs' disks ([`UTILITY_VM_BASE_VHD`], up to `size`
/// bytes), attaches it while `HcsSetupBaseOSLayer` writes the utility VM's
/// system volume to it, and creates the [`UTILITY_VM_SCRATCH_VHD`] for other
/// tools. The new VHDs are removed again on failure.
///
/// An image that was set up before gets new VHDs. If a VM uses it, this fails
/// and changes nothing. **The disks that VMs got from the image before don't
/// work any more.**
///
/// Windows can fail with `ERROR_INVALID_FUNCTION` while another image is set
/// up, also by another program. This then tries again, up to five times.
///
/// A VM boots with the files `BCD` and `bootmgfw.efi` in
/// `Files\EFI\Microsoft\Boot`. If one isn't there, this fails and changes
/// nothing. Nor can this folder or the one with the registry,
/// `Files\Windows\System32\config`, have links or be behind one, since HCS could
/// follow them out of the image.
pub fn prepare_utility_vm_image(utility_vm: &Path, size: u64) -> Result<()> {
    refuse_links(utility_vm)?;
    for name in ["BCD", "bootmgfw.efi"] {
        let path = utility_vm.join(r"Files\EFI\Microsoft\Boot").join(name);
        path.metadata()
            .map_err(|error| io_error(error, format!("a VM needs {} to boot", path.display())))?;
    }
    let set_up = |vhd: VirtualDisk| {
        let options = os_layer_options(OsLayerType::Vm);
        let done = while_attached(&vhd, |_| {
            computestorage::setup_base_os_layer(utility_vm, Some(vhd.as_handle()), Some(&options))
        });
        during("set up the utility VM's image", done)
    };
    let pauses = (0..5).map(|n| Duration::from_millis(500 << n));
    retry(&[codes::ERROR_INVALID_FUNCTION], pauses, || {
        set_up_image(
            utility_vm,
            UTILITY_VM_BASE_VHD,
            UTILITY_VM_SCRATCH_VHD,
            size,
            set_up,
        )
    })
}

/// Creates the disk a utility VM boots with, at `vhd`: an empty
/// differencing VHD on top of the image in `utility_vm`, which is set up. Each VM
/// needs its own. It works for as long as the image isn't
/// [set up again](prepare_utility_vm_image).
///
/// The name of the file must end in `.vhdx`. It must not exist, and stays until
/// you delete it. If its folder isn't there, it is created, for
/// [administrators only](self#who-has-access).
pub fn create_utility_vm_scratch(vhd: &Path, utility_vm: &Path) -> Result<()> {
    create_folder_of(vhd)?;
    create_child_vhd(vhd, &utility_vm.join(UTILITY_VM_BASE_VHD))
}

/// Creates the disk that a Linux container writes to, at `vhd`: an empty VHD
/// of up to `size` bytes, which the VM formats. Each container needs its own.
///
/// The name of the file must end in `.vhdx`. It must not exist, and stays until
/// you delete it. If its folder isn't there, it is created, for
/// [administrators only](self#who-has-access).
pub fn create_linux_scratch(vhd: &Path, size: u64) -> Result<()> {
    create_folder_of(vhd)?;
    create_vhd(vhd, size).map(drop)
}

/// Deletes the layer or image at `path` and everything in it
/// (`HcsDestroyLayer`), including files that only the backup and restore
/// privileges can remove. If something uses it, this fails, and some of its
/// files may be gone.
pub fn remove_image(path: &Path) -> Result<()> {
    computestorage::destroy_layer(path)
}

/// A container's writable layer: a VHD on top of a base image, in a file whose
/// name ends in `.vhdx`. Create one with [`Sandbox::create`] and mount it with
/// [`Sandbox::mount`].
///
/// The file stays until you delete it. To run a container with what an earlier one
/// wrote, [open](Self::open) it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sandbox {
    vhd: PathBuf,
}

impl Sandbox {
    /// Creates a sandbox VHD at `vhd`: an empty differencing disk on top of
    /// the [`CONTAINER_BASE_VHD`] of `base_image`, the folder of a base layer that
    /// is set up. The sandbox can grow to that VHD's size, and further once it is
    /// [expanded](Self::expand). It works for as long as the image isn't
    /// [set up again](prepare_container_base_image).
    ///
    /// The file must not exist. If its folder isn't there, it is created, for
    /// [administrators only](self#who-has-access).
    pub fn create(vhd: &Path, base_image: &Path) -> Result<Self> {
        create_folder_of(vhd)?;
        create_child_vhd(vhd, &base_image.join(CONTAINER_BASE_VHD))?;
        Ok(Self::open(vhd))
    }

    /// Creates a sandbox VHD at `vhd` with no base image: a new VHD of up to
    /// `size` bytes, formatted as a writable layer.
    ///
    /// The file must not exist. If its folder isn't there, it is created, for
    /// [administrators only](self#who-has-access).
    pub fn create_blank(vhd: &Path, size: u64) -> Result<Self> {
        create_folder_of(vhd)?;
        let disk = create_vhd(vhd, size)?;
        let formatted = during(
            format_args!("format {}", vhd.display()),
            format_layer(&disk),
        );
        drop(disk);
        clean_up_on_error(formatted, &[vhd])?;
        Ok(Self::open(vhd))
    }

    /// A sandbox VHD that already exists at `vhd`.
    pub fn open(vhd: &Path) -> Self {
        Self {
            vhd: vhd.to_path_buf(),
        }
    }

    /// The sandbox's VHD.
    pub fn vhd(&self) -> &Path {
        &self.vhd
    }

    /// Lets the sandbox grow to at least `size` bytes. It must not be mounted.
    pub fn expand(&self, size: u64) -> Result<()> {
        let expanded = (|| {
            let vhd = self.open_vhd()?;
            if vhd.size()?.virtual_size < size {
                vhd.resize(size, ResizeFlags::empty())?;
            }
            while_attached(&vhd, |disk| {
                disk.bring_volume_online(VOLUME_TIMEOUT)?;
                disk.expand_volume().map(drop)
            })
        })();
        during(format_args!("expand {}", self.vhd.display()), expanded)
    }

    /// Attaches the sandbox and merges the read-only `layers` under it, from
    /// the topmost parent down to the base layer. [`layer_data`] makes them
    /// from the layers' folders.
    ///
    /// Use the same layers with the same IDs whenever the sandbox is mounted:
    /// it refers to its layers by their IDs.
    ///
    /// The VHD is attached without a drive letter and brought online. Then
    /// its volume is initialized as the writable layer on top of `layers`
    /// (`HcsInitializeWritableLayer`), and the storage filter is attached
    /// (`HcsAttachLayerStorageFilter`). The container's file system is then
    /// at [`MountedSandbox::path`].
    ///
    /// With the `UnionFS` filter type, `layers` is one mounted CimFS image,
    /// and `HcsAttachOverlayFilter` joins it instead.
    pub fn mount(&self, layers: &LayerData) -> Result<MountedSandbox> {
        // On Windows Server 2019, a disk that was just attached can be missing
        // for a moment when many are attached at once.
        let missing = [
            codes::ERROR_NOT_READY,
            HResult::from_win32(ERROR_DEVICE_NOT_CONNECTED),
        ];
        let pauses = [Duration::from_millis(100); 5];
        let mounted = retry(&missing, pauses, || self.mount_once(layers));
        during(format_args!("mount {}", self.vhd.display()), mounted)
    }

    fn mount_once(&self, layers: &LayerData) -> Result<MountedSandbox> {
        let vhd = self.open_vhd()?;
        let disk = attach(&vhd)?;
        let path =
            volume_path(&vhd, &disk).and_then(|path| attach_filter(&path, layers).map(|()| path));
        drop(disk);
        if path.is_err() {
            let _ = vhd.detach();
        }
        Ok(MountedSandbox {
            vhd: Some(vhd),
            path: path?,
            layers: layers.clone(),
        })
    }

    /// Runs `work` on the sandbox's volume with the VHD attached, but not
    /// the storage filter: the volume then has only what is in the sandbox
    /// itself.
    #[cfg(feature = "layers")]
    pub(crate) fn with_volume<T>(&self, work: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        let vhd = during(format_args!("open {}", self.vhd.display()), self.open_vhd())?;
        while_attached(&vhd, |disk| work(&volume_path(&vhd, disk)?))
    }

    fn open_vhd(&self) -> Result<VirtualDisk> {
        VirtualDisk::open(&self.vhd)
            .flags(OpenFlags::PARENT_CACHED_IO | OpenFlags::IGNORE_RELATIVE_PARENT_LOCATOR)
            .open()
    }
}

fn is_union(layers: &LayerData) -> bool {
    layers.filter_type == Some(FileSystemFilterType::UnionFS)
}

/// Merges `layers` into the sandbox at `volume`.
fn attach_filter(volume: &Path, layers: &LayerData) -> Result<()> {
    if is_union(layers) {
        // The union file system joins only the layers' files.
        let mut layers = layers.clone();
        for layer in &mut layers.layers {
            layer.path = host_path(&Path::new(&layer.path).join("Files"));
        }
        let attached = computestorage::attach_overlay_filter(volume, &to_json(&layers));
        return during("attach the overlay filter", attached);
    }
    let layers = to_json(layers);
    let initialized = computestorage::initialize_writable_layer(volume, &layers, None);
    during("initialize the writable layer", initialized)?;
    let attached = computestorage::attach_layer_storage_filter(volume, &layers);
    during("attach the storage filter", attached)
}

/// Undoes [`attach_filter`].
fn detach_filter(volume: &Path, layers: &LayerData) -> Result<()> {
    let detached = if is_union(layers) {
        computestorage::detach_overlay_filter(volume, r#"{"FilterType":"UnionFS"}"#)
    } else {
        computestorage::detach_layer_storage_filter(volume)
    };
    during("detach the storage filter", detached)
}

/// A mounted [`Sandbox`]. Dropping it unmounts the sandbox, ignoring
/// errors; call [`unmount`](Self::unmount) to see them.
///
/// It ends with the program: Windows then detaches the VHD, also from a
/// container that still runs. For a container that should go on, attach the VHD
/// with virtdisk-rs and `AttachFlags::PERMANENT_LIFETIME`, and use the functions
/// of [`computestorage`] on it.
#[derive(Debug)]
#[must_use = "dropping it unmounts the sandbox"]
pub struct MountedSandbox {
    vhd: Option<VirtualDisk>,
    path: PathBuf,
    layers: LayerData,
}

impl MountedSandbox {
    /// The sandbox's volume, `\\?\Volume{...}\`, which has the container's
    /// merged file system.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The layers under the sandbox, as given to [`Sandbox::mount`].
    pub fn layers(&self) -> &LayerData {
        &self.layers
    }

    /// Detaches the storage filter and the VHD.
    pub fn unmount(mut self) -> Result<()> {
        self.unmount_inner()
    }

    fn unmount_inner(&mut self) -> Result<()> {
        let Some(vhd) = self.vhd.take() else {
            return Ok(());
        };
        let filter = detach_filter(&self.path, &self.layers);
        let detached = during("detach the VHD", vhd.detach());
        during(
            format_args!("unmount {}", self.path.display()),
            filter.and(detached),
        )
    }
}

impl Drop for MountedSandbox {
    fn drop(&mut self) {
        let _ = self.unmount_inner();
    }
}
