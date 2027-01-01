// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The functions of cimfs.dll, which windows-sys doesn't declare.

use core::ffi::c_void;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::core::{GUID, HRESULT, PCWSTR};

use crate::dll::{Dll, dll_functions};

static CIMFS: Dll = Dll::new("cimfs.dll", "newer versions of Windows");

/// `CIMFS_FILE_METADATA`.
#[repr(C)]
pub(super) struct CimfsFileMetadata {
    pub(super) attributes: u32,
    pub(super) file_size: i64,
    pub(super) creation_time: FILETIME,
    pub(super) last_write_time: FILETIME,
    pub(super) change_time: FILETIME,
    pub(super) last_access_time: FILETIME,
    pub(super) security_descriptor: *const c_void,
    pub(super) security_descriptor_size: u32,
    pub(super) reparse_data: *const c_void,
    pub(super) reparse_data_size: u32,
    pub(super) extended_attributes: *const c_void,
    pub(super) extended_attributes_size: u32,
}

/// `CIMFS_IMAGE_PATH`.
#[repr(C)]
pub(super) struct CimfsImagePath {
    pub(super) folder: PCWSTR,
    pub(super) name: PCWSTR,
}

pub(super) type ImageHandle = *mut c_void;
pub(super) type StreamHandle = *mut c_void;

dll_functions! {
    undeclared from CIMFS;

    fn CimMountImage(folder: PCWSTR, name: PCWSTR, flags: u32, volume: *const GUID) -> HRESULT;
    fn CimDismountImage(volume: *const GUID) -> HRESULT;
    fn CimCreateImage(folder: PCWSTR, existing: PCWSTR, new: PCWSTR, image: *mut ImageHandle) -> HRESULT;
    fn CimCloseImage(image: ImageHandle);
    fn CimCommitImage(image: ImageHandle) -> HRESULT;
    fn CimCreateFile(image: ImageHandle, path: PCWSTR, metadata: *const CimfsFileMetadata, stream: *mut StreamHandle) -> HRESULT;
    fn CimCloseStream(stream: StreamHandle);
    fn CimWriteStream(stream: StreamHandle, buffer: *const c_void, size: u32) -> HRESULT;
    fn CimDeletePath(image: ImageHandle, path: PCWSTR) -> HRESULT;
    fn CimCreateHardLink(image: ImageHandle, new: PCWSTR, existing: PCWSTR) -> HRESULT;
    fn CimCreateAlternateStream(image: ImageHandle, path: PCWSTR, size: u64, stream: *mut StreamHandle) -> HRESULT;
    fn CimMergeMountImage(count: u32, paths: *const CimfsImagePath, flags: u32, volume: *const GUID) -> HRESULT;

    // Windows Server 2025 has this, Windows Server 2022 doesn't.
    fn CimCreateImage2(path: PCWSTR, flags: u32, existing: PCWSTR, new: PCWSTR, image: *mut ImageHandle) -> HRESULT;

    // Newer than Windows Server 2025.
    fn CimAddFsToMergedImage2(image: ImageHandle, path: PCWSTR, flags: u32) -> HRESULT;
    fn CimMountVerifiedImage(path: PCWSTR, name: PCWSTR, flags: u32, volume: *const GUID, hash_size: u16, hash: *const u8) -> HRESULT;
    fn CimMergeMountVerifiedImage(count: u32, paths: *const CimfsImagePath, flags: u32, volume: *const GUID, hash_size: u16, hash: *const u8) -> HRESULT;
    fn CimTombstoneFile(image: ImageHandle, path: PCWSTR) -> HRESULT;
    fn CimCreateMergeLink(image: ImageHandle, new: PCWSTR, existing: PCWSTR) -> HRESULT;
    fn CimSealImage(path: PCWSTR, hash_size: *mut u64, header_size: *mut u64, hash: *mut u8) -> HRESULT;
    fn CimGetVerificationInformation(path: PCWSTR, sealed: *mut u32, hash_size: *mut u64, signature_size: *mut u64, header_size: *mut u64, hash: *mut u8, signature: *mut u8) -> HRESULT;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        let newer = [
            ("CimAddFsToMergedImage2", None),
            ("CimCreateImage2", Some(26100)),
            ("CimCreateMergeLink", None),
            ("CimGetVerificationInformation", None),
            ("CimMergeMountVerifiedImage", None),
            ("CimMountVerifiedImage", None),
            ("CimSealImage", None),
            ("CimTombstoneFile", None),
        ];
        CIMFS.check_versions(&[UNDECLARED], &newer);
    }
}
