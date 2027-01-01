// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Container layers: the
//! [computestorage API](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview#layer-storage-apis).
//!
//! A container's file system is a stack of layers: read-only image layers,
//! and one writable layer on top. These functions import and export layers,
//! set up base OS layers, and attach a layer's storage filter so its files
//! can be read. The `layer_data` documents are `LayerData` from the HCS
//! schema: with the `schema` feature, build them with
//! [`crate::schema::layer_management::LayerData`] and `serde_json`.
//!
//! Most of these calls need administrator rights. computestorage.dll is
//! loaded on first use, as computecore.dll is.

use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::core::{HRESULT, PCWSTR, PWSTR};
use winerror_rs::Result;

use crate::dll::{Dll, dll_functions};
use crate::ffi::{LocalString, WideArg, check};

static COMPUTESTORAGE: Dll = Dll::new(
    "computestorage.dll",
    "the Windows Containers or Hyper-V feature (Windows 10 1809 / Server 2019 or later)",
);

dll_functions! {
    COMPUTESTORAGE from windows_sys::Win32::System::HostComputeSystem;

    fn HcsAttachLayerStorageFilter(layerpath: PCWSTR, layerdata: PCWSTR) -> HRESULT;
    fn HcsDestroyLayer(layerpath: PCWSTR) -> HRESULT;
    fn HcsDetachLayerStorageFilter(layerpath: PCWSTR) -> HRESULT;
    fn HcsExportLayer(layerpath: PCWSTR, exportfolderpath: PCWSTR, layerdata: PCWSTR, options: PCWSTR) -> HRESULT;
    fn HcsExportLegacyWritableLayer(writablelayermountpath: PCWSTR, writablelayerfolderpath: PCWSTR, exportfolderpath: PCWSTR, layerdata: PCWSTR) -> HRESULT;
    fn HcsFormatWritableLayerVhd(vhdhandle: HANDLE) -> HRESULT;
    fn HcsGetLayerVhdMountPath(vhdhandle: HANDLE, mountpath: *mut PWSTR) -> HRESULT;
    fn HcsImportLayer(layerpath: PCWSTR, sourcefolderpath: PCWSTR, layerdata: PCWSTR) -> HRESULT;
    fn HcsInitializeLegacyWritableLayer(writablelayermountpath: PCWSTR, writablelayerfolderpath: PCWSTR, layerdata: PCWSTR, options: PCWSTR) -> HRESULT;
    fn HcsInitializeWritableLayer(writablelayerpath: PCWSTR, layerdata: PCWSTR, options: PCWSTR) -> HRESULT;
    fn HcsSetupBaseOSLayer(layerpath: PCWSTR, vhdhandle: HANDLE, options: PCWSTR) -> HRESULT;
    fn HcsSetupBaseOSVolume(layerpath: PCWSTR, volumepath: PCWSTR, options: PCWSTR) -> HRESULT;
}

// Their types are those in hcsshim, which Microsoft maintains too.
dll_functions! {
    undeclared from COMPUTESTORAGE;

    fn HcsAttachOverlayFilter(volumepath: PCWSTR, layerdata: PCWSTR) -> HRESULT;
    fn HcsDetachOverlayFilter(volumepath: PCWSTR, layerdata: PCWSTR) -> HRESULT;
}

/// Imports the layer in `source_folder`, as written by [`export_layer`], into
/// `layer_path`. `layer_data` describes its parent layers.
pub fn import_layer(layer_path: &Path, source_folder: &Path, layer_data: &str) -> Result<()> {
    let (layer_path, source_folder, layer_data) = (
        WideArg::path(layer_path)?,
        WideArg::path(source_folder)?,
        WideArg::new(layer_data)?,
    );
    // SAFETY: the strings are NUL-terminated and live across the call.
    check(unsafe {
        HcsImportLayer(
            layer_path.as_ptr(),
            source_folder.as_ptr(),
            layer_data.as_ptr(),
        )
    }?)
}

/// Exports the layer at `layer_path` into `export_folder`. `layer_data`
/// describes its parent layers, and `options` is an `ExportLayerOptions`
/// document, if any.
pub fn export_layer(
    layer_path: &Path,
    export_folder: &Path,
    layer_data: &str,
    options: Option<&str>,
) -> Result<()> {
    let (layer_path, export_folder) = (WideArg::path(layer_path)?, WideArg::path(export_folder)?);
    let (layer_data, options) = (WideArg::new(layer_data)?, WideArg::optional(options)?);
    // SAFETY: the strings are NUL-terminated (or null for no options) and
    // live across the call.
    check(unsafe {
        HcsExportLayer(
            layer_path.as_ptr(),
            export_folder.as_ptr(),
            layer_data.as_ptr(),
            options.as_ptr(),
        )
    }?)
}

/// Exports a writable layer in the legacy format, with its registry hives
/// in `folder`, from the volume mounted at `mount_path`, into
/// `export_folder`.
pub fn export_legacy_writable_layer(
    mount_path: &Path,
    folder: &Path,
    export_folder: &Path,
    layer_data: &str,
) -> Result<()> {
    let (mount_path, folder) = (WideArg::path(mount_path)?, WideArg::path(folder)?);
    let (export_folder, layer_data) = (WideArg::path(export_folder)?, WideArg::new(layer_data)?);
    // SAFETY: the strings are NUL-terminated and live across the call.
    check(unsafe {
        HcsExportLegacyWritableLayer(
            mount_path.as_ptr(),
            folder.as_ptr(),
            export_folder.as_ptr(),
            layer_data.as_ptr(),
        )
    }?)
}

/// Deletes the layer at `layer_path` and everything in it, taking the
/// privileges needed to remove files that are normally protected. Check the
/// path: what it deletes can't be recovered.
pub fn destroy_layer(layer_path: &Path) -> Result<()> {
    let layer_path = WideArg::path(layer_path)?;
    // SAFETY: the string is NUL-terminated and lives across the call.
    check(unsafe { HcsDestroyLayer(layer_path.as_ptr()) }?)
}

/// Sets up the base OS layer at `layer_path`. For a container layer, `vhd`
/// is `None`; for a utility VM layer, it is the attached VHD the utility
/// VM's system volume is written to. `options` is an `OsLayerOptions`
/// document, if any; its `Type` says which kind of layer this is.
pub fn setup_base_os_layer(
    layer_path: &Path,
    vhd: Option<BorrowedHandle<'_>>,
    options: Option<&str>,
) -> Result<()> {
    let (layer_path, options) = (WideArg::path(layer_path)?, WideArg::optional(options)?);
    let vhd = vhd.map_or(core::ptr::null_mut(), |vhd| vhd.as_raw_handle());
    // SAFETY: the strings are NUL-terminated (or null) and the handle is
    // null or open for the call.
    check(unsafe { HcsSetupBaseOSLayer(layer_path.as_ptr(), vhd, options.as_ptr()) }?)
}

/// Sets up the base OS layer at `layer_path` on the mounted volume
/// `volume_path`, as [`setup_base_os_layer`] does for a VHD. Added in
/// Windows Server 2022.
pub fn setup_base_os_volume(
    layer_path: &Path,
    volume_path: &Path,
    options: Option<&str>,
) -> Result<()> {
    let (layer_path, volume_path) = (WideArg::path(layer_path)?, WideArg::path(volume_path)?);
    let options = WideArg::optional(options)?;
    // SAFETY: the strings are NUL-terminated (or null) and live across the
    // call.
    check(unsafe {
        HcsSetupBaseOSVolume(layer_path.as_ptr(), volume_path.as_ptr(), options.as_ptr())
    }?)
}

/// Initializes the writable layer at `writable_layer_path` on top of the
/// layers in `layer_data`. `options` is an `OsLayerOptions` document, if
/// any.
pub fn initialize_writable_layer(
    writable_layer_path: &Path,
    layer_data: &str,
    options: Option<&str>,
) -> Result<()> {
    let writable_layer_path = WideArg::path(writable_layer_path)?;
    let (layer_data, options) = (WideArg::new(layer_data)?, WideArg::optional(options)?);
    // SAFETY: the strings are NUL-terminated (or null) and live across the
    // call.
    check(unsafe {
        HcsInitializeWritableLayer(
            writable_layer_path.as_ptr(),
            layer_data.as_ptr(),
            options.as_ptr(),
        )
    }?)
}

/// Initializes a writable layer in the legacy format: the volume mounted at
/// `mount_path`, with its registry hives in `folder`.
pub fn initialize_legacy_writable_layer(
    mount_path: &Path,
    folder: &Path,
    layer_data: &str,
    options: Option<&str>,
) -> Result<()> {
    let (mount_path, folder) = (WideArg::path(mount_path)?, WideArg::path(folder)?);
    let (layer_data, options) = (WideArg::new(layer_data)?, WideArg::optional(options)?);
    // SAFETY: the strings are NUL-terminated (or null) and live across the
    // call.
    check(unsafe {
        HcsInitializeLegacyWritableLayer(
            mount_path.as_ptr(),
            folder.as_ptr(),
            layer_data.as_ptr(),
            options.as_ptr(),
        )
    }?)
}

/// Attaches the storage filter to the layer at `layer_path`, so its files,
/// merged with the parent layers in `layer_data`, can be read.
pub fn attach_layer_storage_filter(layer_path: &Path, layer_data: &str) -> Result<()> {
    let (layer_path, layer_data) = (WideArg::path(layer_path)?, WideArg::new(layer_data)?);
    // SAFETY: the strings are NUL-terminated and live across the call.
    check(unsafe { HcsAttachLayerStorageFilter(layer_path.as_ptr(), layer_data.as_ptr()) }?)
}

/// Undoes [`attach_layer_storage_filter`].
pub fn detach_layer_storage_filter(layer_path: &Path) -> Result<()> {
    let layer_path = WideArg::path(layer_path)?;
    // SAFETY: the string is NUL-terminated and lives across the call.
    check(unsafe { HcsDetachLayerStorageFilter(layer_path.as_ptr()) }?)
}

/// Attaches a file system filter to the writable layer on the volume at
/// `volume_path`, so that it shows the files of the parent layers in
/// `layer_data` too. The document's `FilterType` says which filter: `UnionFS`
/// or `WCIFS`. Older versions of Windows don't have this function.
pub fn attach_overlay_filter(volume_path: &Path, layer_data: &str) -> Result<()> {
    let (volume_path, layer_data) = (WideArg::path(volume_path)?, WideArg::new(layer_data)?);
    // SAFETY: the strings are NUL-terminated and live across the call.
    check(unsafe { HcsAttachOverlayFilter(volume_path.as_ptr(), layer_data.as_ptr()) }?)
}

/// Undoes [`attach_overlay_filter`]. `layer_data` only needs the same
/// `FilterType`.
pub fn detach_overlay_filter(volume_path: &Path, layer_data: &str) -> Result<()> {
    let (volume_path, layer_data) = (WideArg::path(volume_path)?, WideArg::new(layer_data)?);
    // SAFETY: the strings are NUL-terminated and live across the call.
    check(unsafe { HcsDetachOverlayFilter(volume_path.as_ptr(), layer_data.as_ptr()) }?)
}

/// Formats the VHD `vhd`, which must not be attached, as a writable layer:
/// one NTFS volume, set up the way containers expect.
pub fn format_writable_layer_vhd(vhd: BorrowedHandle<'_>) -> Result<()> {
    // SAFETY: the handle is open for the call.
    check(unsafe { HcsFormatWritableLayerVhd(vhd.as_raw_handle()) }?)
}

/// The volume path, such as `\\?\Volume{...}\`, of the layer on the
/// attached VHD `vhd`.
pub fn layer_vhd_mount_path(vhd: BorrowedHandle<'_>) -> Result<PathBuf> {
    let mut path = LocalString::new();
    // SAFETY: the handle is open and `path` receives a string HCS allocates,
    // which the caller frees with LocalFree, as the reference says.
    check(unsafe { HcsGetLayerVhdMountPath(vhd.as_raw_handle(), &mut path.0) }?)?;
    Ok(PathBuf::from(path.take_os()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        COMPUTESTORAGE.check_versions(&[DECLARED, UNDECLARED], &[]);
    }
}
