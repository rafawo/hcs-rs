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
//!   containers or Hyper-V isolated ones can use it.
//! - [`Sandbox`] creates a container's writable layer, and
//!   [`Sandbox::mount`] attaches it with its parent layers merged in, until
//!   the returned [`MountedSandbox`] is dropped.
//! - [`remove_image`] deletes a layer, and [`grant_vm_group_access`] lets
//!   every VM open a file or folder.
//!
//! These calls need administrator rights and the Containers feature. They
//! follow the order of steps hcsshim uses, and Microsoft's
//! [computestorage reference](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview#layer-storage-apis).
//!
//! ```no_run
//! # fn main() -> winerror_rs::Result<()> {
//! use std::path::Path;
//!
//! use hcs_rs::schema::common::resources::{Layer, PathType};
//! use hcs_rs::schema::layer_management::LayerData;
//! use hcs_rs::storage::{self, Sandbox};
//! use winutils_rs::guid::Guid;
//!
//! // Once, after importing a base layer.
//! let base = Path::new(r"C:\layers\nanoserver");
//! storage::prepare_container_base_image(base, storage::CONTAINER_BASE_VHD_SIZE)?;
//!
//! // For each container.
//! let sandbox = Sandbox::create(Path::new(r"C:\containers\web\sandbox.vhdx"), base)?;
//! let layers = LayerData {
//!     layers: vec![Layer {
//!         id: Guid::new()?,
//!         path: base.display().to_string(),
//!         path_type: PathType::AbsolutePath,
//!         cache: None,
//!     }],
//!     ..LayerData::default()
//! };
//! let mounted = sandbox.mount(&layers)?;
//! println!("container root: {}", mounted.path().display());
//! mounted.unmount()?;
//! # Ok(())
//! # }
//! ```

mod acl;

use std::fs;
use std::io;
use std::os::windows::io::AsHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use virtdisk_rs::{AttachFlags, OpenFlags, VirtualDisk};
use windows_sys::Win32::Foundation::ERROR_INVALID_FUNCTION;
use winerror_rs::{Error, HResult, Result};

use crate::computestorage;
use crate::schema::layer_management::{FileSystemFilterType, LayerData};
use crate::schema::options::{OsLayerOptions, OsLayerType};

pub use acl::{VmAccess, grant_vm_group_access, revoke_vm_group_access};

/// The size [`prepare_container_base_image`] is usually given: 20 GiB, the
/// most a container's sandbox can grow to.
pub const CONTAINER_BASE_VHD_SIZE: u64 = 20 << 30;

/// The size [`prepare_utility_vm_image`] is usually given: 10 GiB.
pub const UTILITY_VM_BASE_VHD_SIZE: u64 = 10 << 30;

/// The base VHD of a container base image, in the layer folder.
pub const CONTAINER_BASE_VHD: &str = "blank-base.vhdx";
/// The empty differencing VHD on top of [`CONTAINER_BASE_VHD`].
pub const CONTAINER_SCRATCH_VHD: &str = "blank.vhdx";
/// The folder of a base layer that holds the utility VM image.
pub const UTILITY_VM_FOLDER: &str = "UtilityVM";
/// The base VHD of a utility VM image, in [`UTILITY_VM_FOLDER`].
pub const UTILITY_VM_BASE_VHD: &str = "SystemTemplateBase.vhdx";
/// The empty differencing VHD on top of [`UTILITY_VM_BASE_VHD`].
pub const UTILITY_VM_SCRATCH_VHD: &str = "SystemTemplate.vhdx";

/// Block size of every VHD made here: 1 MiB, as HCS's own tools use.
const BLOCK_SIZE: u32 = 1 << 20;

fn io_error(error: io::Error, what: &str, path: &Path) -> Error {
    let code = error
        .raw_os_error()
        .map_or(winerror_rs::codes::E_FAIL, |code| {
            HResult::from_win32(code as u32)
        });
    Error::with_detail(code, format!("{what} {}: {error}", path.display()))
}

/// Adds what failed to an error that has no detail.
fn during<T>(what: &str, result: Result<T>) -> Result<T> {
    result.map_err(|error| match error.detail() {
        None => error.set_detail(format!("could not {what}")),
        Some(_) => error,
    })
}

/// Removes `path`, a file or a folder, if it exists.
fn remove_if_present(path: &Path) -> Result<()> {
    let result = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    };
    result.map_err(|error| io_error(error, "could not remove", path))
}

fn os_layer_options(layer_type: OsLayerType) -> String {
    let options = OsLayerOptions {
        oslayer_type: layer_type,
        ..OsLayerOptions::default()
    };
    serde_json::to_string(&options).expect("OsLayerOptions serializes")
}

/// Creates an empty differencing VHD at `path` on top of `parent`, and lets
/// VMs read both.
fn create_scratch(path: &Path, parent: &Path) -> Result<()> {
    VirtualDisk::create(path)
        .parent(parent)
        .block_size(BLOCK_SIZE)
        .open_flags(OpenFlags::CACHED_IO)
        .create()?;
    grant_vm_group_access(parent, VmAccess::Read)?;
    grant_vm_group_access(path, VmAccess::Read)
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

/// Sets up an imported base layer for process-isolated containers.
///
/// Creates the layer's base VHD ([`CONTAINER_BASE_VHD`], up to `size`
/// bytes, formatted as a writable layer), runs `HcsSetupBaseOSLayer` on the
/// layer, and creates the empty differencing VHD ([`CONTAINER_SCRATCH_VHD`])
/// that container sandboxes start from. Any VHDs, `Hives` folder or
/// `Layout` file left by an earlier setup are removed first, since setup
/// fails if they exist. On failure the new VHDs are removed again.
pub fn prepare_container_base_image(layer: &Path, size: u64) -> Result<()> {
    let base = layer.join(CONTAINER_BASE_VHD);
    let scratch = layer.join(CONTAINER_SCRATCH_VHD);
    for stale in [
        layer.join("Hives"),
        layer.join("Layout"),
        base.clone(),
        scratch.clone(),
    ] {
        remove_if_present(&stale)?;
    }
    let result = (|| {
        {
            let disk = VirtualDisk::create(&base)
                .size(size)
                .block_size(BLOCK_SIZE)
                .create();
            let disk = during("create the container image's VHD", disk)?;
            // The VHD is formatted while it isn't attached.
            let formatted = computestorage::format_writable_layer_vhd(disk.as_handle());
            during("format the container image's VHD", formatted)?;
        }
        // A container layer is set up without a VHD handle.
        let options = os_layer_options(OsLayerType::Container);
        let setup = computestorage::setup_base_os_layer(layer, None, Some(&options));
        during("set up the container image", setup)?;
        let scratch = create_scratch(&scratch, &base);
        during("create the container image's empty VHD", scratch)
    })();
    clean_up_on_error(result, &[&scratch, &base])
}

/// Sets up the utility VM image of an imported base layer, for Hyper-V
/// isolated containers. `utility_vm` is the layer's [`UTILITY_VM_FOLDER`].
///
/// Creates the image's base VHD ([`UTILITY_VM_BASE_VHD`], up to `size`
/// bytes), attaches it while `HcsSetupBaseOSLayer` writes the utility VM's
/// system volume to it, and creates the empty differencing VHD
/// ([`UTILITY_VM_SCRATCH_VHD`]) each utility VM boots from. Leftovers of an
/// earlier setup are removed first, and the new VHDs again on failure.
///
/// Windows can fail with `ERROR_INVALID_FUNCTION` while another image is set
/// up, also by another program. This then tries again, for a few seconds.
pub fn prepare_utility_vm_image(utility_vm: &Path, size: u64) -> Result<()> {
    let busy = HResult::from_win32(ERROR_INVALID_FUNCTION);
    let mut delay = Duration::from_millis(500);
    loop {
        match set_up_utility_vm_image(utility_vm, size) {
            Err(error) if error.code() == busy && delay < Duration::from_secs(10) => {
                std::thread::sleep(delay);
                delay *= 2;
            }
            result => return result,
        }
    }
}

fn set_up_utility_vm_image(utility_vm: &Path, size: u64) -> Result<()> {
    let base = utility_vm.join(UTILITY_VM_BASE_VHD);
    let scratch = utility_vm.join(UTILITY_VM_SCRATCH_VHD);
    for stale in [
        utility_vm.join("Hives"),
        utility_vm.join("Layout"),
        base.clone(),
        scratch.clone(),
    ] {
        remove_if_present(&stale)?;
    }
    let result = (|| {
        {
            let disk = VirtualDisk::create(&base)
                .size(size)
                .block_size(BLOCK_SIZE)
                .create();
            let disk = during("create the utility VM's VHD", disk)?;
            let attached = disk
                .attach()
                .flags(AttachFlags::NO_DRIVE_LETTER | AttachFlags::BYPASS_DEFAULT_ENCRYPTION_POLICY)
                .attach();
            during("attach the utility VM's VHD", attached)?;
            let online = disk.disk().and_then(|device| device.set_online());
            let online = during("bring the utility VM's disk online", online);
            let setup = online.and_then(|()| {
                let setup = computestorage::setup_base_os_layer(
                    utility_vm,
                    Some(disk.as_handle()),
                    Some(&os_layer_options(OsLayerType::Vm)),
                );
                during("set up the utility VM's image", setup)
            });
            let detached = disk.detach();
            setup?;
            during("detach the utility VM's VHD", detached)?;
        }
        let scratch = create_scratch(&scratch, &base);
        during("create the utility VM's empty VHD", scratch)
    })();
    clean_up_on_error(result, &[&scratch, &base])
}

/// Creates the disk a utility VM boots with, at `vhd`: an empty
/// differencing VHD on top of the image in `utility_vm`, which
/// [`prepare_utility_vm_image`] set up. Each VM needs its own.
pub fn create_utility_vm_scratch(vhd: &Path, utility_vm: &Path) -> Result<()> {
    VirtualDisk::create(vhd)
        .parent(utility_vm.join(UTILITY_VM_BASE_VHD))
        .block_size(BLOCK_SIZE)
        .open_flags(OpenFlags::CACHED_IO)
        .create()
        .map(drop)
}

/// Creates the disk that a Linux container writes to, at `vhd`: an empty VHD
/// of up to `size` bytes, which the VM formats. Each container needs its own.
pub fn create_linux_scratch(vhd: &Path, size: u64) -> Result<()> {
    VirtualDisk::create(vhd)
        .size(size)
        .block_size(BLOCK_SIZE)
        .create()
        .map(drop)
}

/// Deletes the layer or image at `path` and everything in it
/// (`HcsDestroyLayer`), including files that only the backup and restore
/// privileges can remove.
pub fn remove_image(path: &Path) -> Result<()> {
    computestorage::destroy_layer(path)
}

/// Whether `layer` looks like a base layer: it has a `Files` folder, or a
/// [`UTILITY_VM_FOLDER`] with a Windows folder in its files. This checks the
/// layout only, not that the layer is complete.
pub fn is_base_layer(layer: &Path) -> bool {
    layer.join("Files").is_dir() || layer.join(r"UtilityVM\Files\Windows").is_dir()
}

/// A container's writable layer: a VHD on top of a base image. Create one
/// with [`Sandbox::create`] and mount it with [`Sandbox::mount`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sandbox {
    vhd: PathBuf,
}

impl Sandbox {
    /// Creates a sandbox VHD at `vhd`: an empty differencing disk on top of
    /// the [`CONTAINER_BASE_VHD`] of `base_image`, which
    /// [`prepare_container_base_image`] set up. The sandbox can grow to that
    /// VHD's size.
    pub fn create(vhd: &Path, base_image: &Path) -> Result<Self> {
        VirtualDisk::create(vhd)
            .parent(base_image.join(CONTAINER_BASE_VHD))
            .block_size(BLOCK_SIZE)
            .open_flags(OpenFlags::CACHED_IO)
            .create()?;
        Ok(Self::open(vhd))
    }

    /// Creates a sandbox VHD at `vhd` with no base image: a new VHD of up to
    /// `size` bytes, formatted as a writable layer.
    pub fn create_blank(vhd: &Path, size: u64) -> Result<Self> {
        let disk = VirtualDisk::create(vhd)
            .size(size)
            .block_size(BLOCK_SIZE)
            .create()?;
        let formatted = computestorage::format_writable_layer_vhd(disk.as_handle());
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

    /// Attaches the sandbox and merges the read-only `layers` under it.
    ///
    /// The VHD is attached without a drive letter and brought online. Then
    /// its volume is initialized as the writable layer on top of `layers`
    /// (`HcsInitializeWritableLayer`), and the storage filter is attached
    /// (`HcsAttachLayerStorageFilter`). The container's file system is then
    /// at [`MountedSandbox::path`]. List `layers` from the topmost parent
    /// down to the base layer.
    ///
    /// With the `UnionFS` filter type, `layers` is one mounted CimFS image,
    /// and `HcsAttachOverlayFilter` joins it instead.
    pub fn mount(&self, layers: &LayerData) -> Result<MountedSandbox> {
        let layer_data = serde_json::to_string(layers).expect("LayerData serializes");
        let disk = self.attach()?;
        let mounted = (|| {
            let path = computestorage::layer_vhd_mount_path(disk.as_handle())?;
            if layers.filter_type == Some(FileSystemFilterType::UnionFS) {
                computestorage::attach_overlay_filter(&path, &union_layer_data(layers))?;
            } else {
                computestorage::initialize_writable_layer(&path, &layer_data, None)?;
                computestorage::attach_layer_storage_filter(&path, &layer_data)?;
            }
            Ok(path)
        })();
        match mounted {
            Ok(path) => Ok(MountedSandbox {
                disk: Some(disk),
                path,
                layers: layers.clone(),
            }),
            Err(error) => {
                let _ = disk.detach();
                Err(error)
            }
        }
    }

    /// Runs `work` on the sandbox's volume with the VHD attached, but not
    /// the storage filter: the volume then has only what is in the sandbox
    /// itself.
    #[cfg(feature = "layers")]
    pub(crate) fn with_volume<T>(&self, work: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        let disk = self.attach()?;
        let result =
            computestorage::layer_vhd_mount_path(disk.as_handle()).and_then(|volume| work(&volume));
        let detached = disk.detach();
        let result = result?;
        detached?;
        Ok(result)
    }

    /// Attaches the VHD without a drive letter and brings it online.
    fn attach(&self) -> Result<VirtualDisk> {
        let disk = VirtualDisk::open(&self.vhd)
            .flags(OpenFlags::PARENT_CACHED_IO | OpenFlags::IGNORE_RELATIVE_PARENT_LOCATOR)
            .open()?;
        disk.attach()
            .flags(
                AttachFlags::NO_DRIVE_LETTER
                    | AttachFlags::NO_SECURITY_DESCRIPTOR
                    | AttachFlags::BYPASS_DEFAULT_ENCRYPTION_POLICY,
            )
            .attach()?;
        if let Err(error) = disk.disk().and_then(|disk| disk.set_online()) {
            let _ = disk.detach();
            return Err(error);
        }
        Ok(disk)
    }
}

/// `layers` for the union file system, which joins only their `Files`.
fn union_layer_data(layers: &LayerData) -> String {
    let mut layers = layers.clone();
    for layer in &mut layers.layers {
        layer.path = Path::new(&layer.path).join("Files").display().to_string();
    }
    serde_json::to_string(&layers).expect("LayerData serializes")
}

/// A mounted [`Sandbox`]. Dropping it unmounts the sandbox, ignoring
/// errors; call [`unmount`](Self::unmount) to see them.
#[derive(Debug)]
pub struct MountedSandbox {
    disk: Option<VirtualDisk>,
    path: PathBuf,
    layers: LayerData,
}

impl MountedSandbox {
    /// The sandbox's volume, such as `\\?\Volume{...}`, which has the
    /// container's merged file system. To list its root, end the path with a
    /// backslash.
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
        let Some(disk) = self.disk.take() else {
            return Ok(());
        };
        let filter = if self.layers.filter_type == Some(FileSystemFilterType::UnionFS) {
            computestorage::detach_overlay_filter(&self.path, r#"{"FilterType":"UnionFS"}"#)
        } else {
            computestorage::detach_layer_storage_filter(&self.path)
        };
        let detached = disk.detach();
        filter.and(detached)
    }
}

impl Drop for MountedSandbox {
    fn drop(&mut self) {
        let _ = self.unmount_inner();
    }
}
