// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Calls on the HCS service itself, and on files a VM uses.

use std::path::Path;

use winerror_rs::Result;

use super::ffi::{self, LocalString, WideArg, check, check_with_document};
use crate::access_lists::Turn;

/// The HCS service's properties, as a
/// [`ServiceProperties`](crate::schema::responses::service::ServiceProperties)
/// document. `query` is a
/// [`PropertyQuery`](crate::schema::requests::service::PropertyQuery)
/// document, such as `{"PropertyTypes":["Basic"]}`; `None` returns the basic
/// properties.
pub fn service_properties(query: Option<&str>) -> Result<String> {
    let query = WideArg::optional(query)?;
    let mut document = LocalString::new();
    // SAFETY: `query` is null or NUL-terminated and `document` receives a
    // string HCS allocates.
    let hresult = unsafe { ffi::HcsGetServiceProperties(query.as_ptr(), &mut document.0) }?;
    check_with_document(hresult, &document)
}

/// Changes the HCS service's settings with a
/// [`ModificationRequest`](crate::schema::requests::service::ModificationRequest)
/// document, and returns the result document.
pub fn modify_service_settings(settings: &str) -> Result<String> {
    let settings = WideArg::new(settings)?;
    let mut document = LocalString::new();
    // SAFETY: as in `service_properties`.
    let hresult = unsafe { ffi::HcsModifyServiceSettings(settings.as_ptr(), &mut document.0) }?;
    check_with_document(hresult, &document)
}

/// Submits a Windows Error Reporting report for a guest crash, from a
/// [`CrashReport`](crate::schema::responses::system::CrashReport) document.
/// **Not tested.**
pub fn submit_wer_report(settings: &str) -> Result<()> {
    let settings = WideArg::new(settings)?;
    // SAFETY: `settings` is NUL-terminated.
    check(unsafe { ffi::HcsSubmitWerReport(settings.as_ptr()) }?)
}

/// Creates an empty guest state file (`.vmgs`) for a new VM. It replaces a file that
/// is there.
pub fn create_empty_guest_state_file(path: &Path) -> Result<()> {
    let path = WideArg::path(path)?;
    // SAFETY: `path` is NUL-terminated.
    check(unsafe { ffi::HcsCreateEmptyGuestStateFile(path.as_ptr()) }?)
}

/// Creates an empty runtime state file (`.vmrs`) for a new VM. It replaces a file that
/// is there.
pub fn create_empty_runtime_state_file(path: &Path) -> Result<()> {
    let path = WideArg::path(path)?;
    // SAFETY: `path` is NUL-terminated.
    check(unsafe { ffi::HcsCreateEmptyRuntimeStateFile(path.as_ptr()) }?)
}

/// Lets the VM `vm_id` open `path`, by adding the VM's SID to the file's
/// access list.
pub fn grant_vm_access(vm_id: &str, path: &Path) -> Result<()> {
    grant_access(&Turn::wait(), vm_id, path)
}

/// What [`grant_vm_access`] does in its turn.
pub(crate) fn grant_access(_turn: &Turn, vm_id: &str, path: &Path) -> Result<()> {
    let vm_id = WideArg::new(vm_id)?;
    let path = WideArg::path(path)?;
    // SAFETY: the strings are NUL-terminated.
    check(unsafe { ffi::HcsGrantVmAccess(vm_id.as_ptr(), path.as_ptr()) }?)
}

/// Undoes [`grant_vm_access`].
pub fn revoke_vm_access(vm_id: &str, path: &Path) -> Result<()> {
    revoke_access(&Turn::wait(), vm_id, path)
}

/// What [`revoke_vm_access`] does in its turn.
pub(crate) fn revoke_access(_turn: &Turn, vm_id: &str, path: &Path) -> Result<()> {
    let vm_id = WideArg::new(vm_id)?;
    let path = WideArg::path(path)?;
    // SAFETY: the strings are NUL-terminated.
    check(unsafe { ffi::HcsRevokeVmAccess(vm_id.as_ptr(), path.as_ptr()) }?)
}

/// Lets every VM read `path`, by adding the VM group's SID to the file's
/// access list. Added in Windows Server 2022.
pub fn grant_vm_group_access(path: &Path) -> Result<()> {
    let path = WideArg::path(path)?;
    let _turn = Turn::wait();
    // SAFETY: `path` is NUL-terminated.
    check(unsafe { ffi::HcsGrantVmGroupAccess(path.as_ptr()) }?)
}

/// Undoes [`grant_vm_group_access`]. Added in Windows Server 2022.
pub fn revoke_vm_group_access(path: &Path) -> Result<()> {
    let path = WideArg::path(path)?;
    let _turn = Turn::wait();
    // SAFETY: `path` is NUL-terminated.
    check(unsafe { ffi::HcsRevokeVmGroupAccess(path.as_ptr()) }?)
}

/// What the VM saved in the runtime state file `path` needs of its host's
/// processors, as a
/// [`VmProcessorRequirements`](crate::schema::processors::VmProcessorRequirements)
/// document. Compare it with the other host's processors before restoring the
/// VM there.
pub fn processor_compatibility_from_saved_state(path: &Path) -> Result<String> {
    let path = WideArg::path(path)?;
    let mut document = LocalString::new();
    let mut features = core::ptr::null();
    // SAFETY: `path` is NUL-terminated and `features` receives a string HCS
    // allocates.
    let hresult =
        unsafe { ffi::HcsGetProcessorCompatibilityFromSavedState(path.as_ptr(), &mut features) }?;
    // The string is the caller's to free, like every HCS output string.
    document.0 = features.cast_mut();
    check_with_document(hresult, &document)
}
