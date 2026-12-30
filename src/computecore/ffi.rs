// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! computecore.dll, loaded at run time, and the string and timeout helpers
//! its wrappers share.

use core::ffi::c_void;
use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
use windows_sys::Win32::Security::SECURITY_DESCRIPTOR;
use windows_sys::Win32::System::HostComputeSystem::*;
use windows_sys::core::{HRESULT, PCWSTR, PWSTR};
use winerror_rs::{Error, HResult, Result};
use winutils_rs::wide;

use crate::dll::{Dll, dll_functions};

static COMPUTECORE: Dll = Dll::new(
    "computecore.dll",
    "the Windows Containers or Hyper-V feature (Windows 10 1809 / Server 2019 or later)",
);

dll_functions! {
    COMPUTECORE from windows_sys::Win32::System::HostComputeSystem;

    fn HcsAddResourceToOperation(operation: HCS_OPERATION, r#type: HCS_RESOURCE_TYPE, uri: PCWSTR, handle: HANDLE) -> HRESULT;
    fn HcsCancelOperation(operation: HCS_OPERATION) -> HRESULT;
    fn HcsCloseComputeSystem(computesystem: HCS_SYSTEM);
    fn HcsCloseOperation(operation: HCS_OPERATION);
    fn HcsCloseProcess(process: HCS_PROCESS);
    fn HcsCrashComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsCreateComputeSystem(id: PCWSTR, configuration: PCWSTR, operation: HCS_OPERATION, securitydescriptor: *const SECURITY_DESCRIPTOR, computesystem: *mut HCS_SYSTEM) -> HRESULT;
    fn HcsCreateComputeSystemInNamespace(idnamespace: PCWSTR, id: PCWSTR, configuration: PCWSTR, operation: HCS_OPERATION, options: *const HCS_CREATE_OPTIONS, computesystem: *mut HCS_SYSTEM) -> HRESULT;
    fn HcsCreateEmptyGuestStateFile(gueststatefilepath: PCWSTR) -> HRESULT;
    fn HcsCreateEmptyRuntimeStateFile(runtimestatefilepath: PCWSTR) -> HRESULT;
    fn HcsCreateOperation(context: *const c_void, callback: HCS_OPERATION_COMPLETION) -> HCS_OPERATION;
    fn HcsCreateOperationWithNotifications(eventtypes: HCS_OPERATION_OPTIONS, context: *const c_void, callback: HCS_EVENT_CALLBACK) -> HCS_OPERATION;
    fn HcsCreateProcess(computesystem: HCS_SYSTEM, processparameters: PCWSTR, operation: HCS_OPERATION, securitydescriptor: *const SECURITY_DESCRIPTOR, process: *mut HCS_PROCESS) -> HRESULT;
    fn HcsEnumerateComputeSystems(query: PCWSTR, operation: HCS_OPERATION) -> HRESULT;
    fn HcsEnumerateComputeSystemsInNamespace(idnamespace: PCWSTR, query: PCWSTR, operation: HCS_OPERATION) -> HRESULT;
    fn HcsGetComputeSystemFromOperation(operation: HCS_OPERATION) -> HCS_SYSTEM;
    fn HcsGetComputeSystemProperties(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, propertyquery: PCWSTR) -> HRESULT;
    fn HcsGetOperationId(operation: HCS_OPERATION) -> u64;
    fn HcsGetOperationResult(operation: HCS_OPERATION, resultdocument: *mut PWSTR) -> HRESULT;
    fn HcsGetOperationResultAndProcessInfo(operation: HCS_OPERATION, processinformation: *mut HCS_PROCESS_INFORMATION, resultdocument: *mut PWSTR) -> HRESULT;
    fn HcsGetOperationType(operation: HCS_OPERATION) -> HCS_OPERATION_TYPE;
    fn HcsGetProcessFromOperation(operation: HCS_OPERATION) -> HCS_PROCESS;
    fn HcsGetProcessInfo(process: HCS_PROCESS, operation: HCS_OPERATION) -> HRESULT;
    fn HcsGetProcessProperties(process: HCS_PROCESS, operation: HCS_OPERATION, propertyquery: PCWSTR) -> HRESULT;
    fn HcsGetProcessorCompatibilityFromSavedState(runtimefilename: PCWSTR, processorfeaturesstring: *mut PCWSTR) -> HRESULT;
    fn HcsGetServiceProperties(propertyquery: PCWSTR, result: *mut PWSTR) -> HRESULT;
    fn HcsGrantVmAccess(vmid: PCWSTR, filepath: PCWSTR) -> HRESULT;
    fn HcsGrantVmGroupAccess(filepath: PCWSTR) -> HRESULT;
    fn HcsModifyComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, configuration: PCWSTR, identity: HANDLE) -> HRESULT;
    fn HcsModifyProcess(process: HCS_PROCESS, operation: HCS_OPERATION, settings: PCWSTR) -> HRESULT;
    fn HcsModifyServiceSettings(settings: PCWSTR, result: *mut PWSTR) -> HRESULT;
    fn HcsOpenComputeSystem(id: PCWSTR, requestedaccess: u32, computesystem: *mut HCS_SYSTEM) -> HRESULT;
    fn HcsOpenComputeSystemInNamespace(idnamespace: PCWSTR, id: PCWSTR, requestedaccess: u32, computesystem: *mut HCS_SYSTEM) -> HRESULT;
    fn HcsOpenProcess(computesystem: HCS_SYSTEM, processid: u32, requestedaccess: u32, process: *mut HCS_PROCESS) -> HRESULT;
    fn HcsPauseComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsResumeComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsRevokeVmAccess(vmid: PCWSTR, filepath: PCWSTR) -> HRESULT;
    fn HcsRevokeVmGroupAccess(filepath: PCWSTR) -> HRESULT;
    fn HcsSaveComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsSetComputeSystemCallback(computesystem: HCS_SYSTEM, callbackoptions: HCS_EVENT_OPTIONS, context: *const c_void, callback: HCS_EVENT_CALLBACK) -> HRESULT;
    fn HcsSetProcessCallback(process: HCS_PROCESS, callbackoptions: HCS_EVENT_OPTIONS, context: *const c_void, callback: HCS_EVENT_CALLBACK) -> HRESULT;
    fn HcsShutDownComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsSignalProcess(process: HCS_PROCESS, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsStartComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsSubmitWerReport(settings: PCWSTR) -> HRESULT;
    fn HcsTerminateComputeSystem(computesystem: HCS_SYSTEM, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsTerminateProcess(process: HCS_PROCESS, operation: HCS_OPERATION, options: PCWSTR) -> HRESULT;
    fn HcsWaitForComputeSystemExit(computesystem: HCS_SYSTEM, timeoutms: u32, result: *mut PWSTR) -> HRESULT;
    fn HcsWaitForOperationResult(operation: HCS_OPERATION, timeoutms: u32, resultdocument: *mut PWSTR) -> HRESULT;
    fn HcsWaitForOperationResultAndProcessInfo(operation: HCS_OPERATION, timeoutms: u32, processinformation: *mut HCS_PROCESS_INFORMATION, resultdocument: *mut PWSTR) -> HRESULT;
    fn HcsWaitForProcessExit(computesystem: HCS_PROCESS, timeoutms: u32, result: *mut PWSTR) -> HRESULT;
}

/// A NUL-terminated UTF-16 copy of an optional string. `None` passes a null
/// pointer.
pub(crate) struct WideArg(Option<Vec<u16>>);

impl WideArg {
    pub(crate) fn new(text: &str) -> Self {
        Self(Some(wide::to_wide(text)))
    }

    pub(crate) fn optional(text: Option<&str>) -> Self {
        Self(text.map(wide::to_wide))
    }

    pub(crate) fn path(path: &Path) -> Self {
        Self(Some(wide::os_to_wide(path.as_os_str())))
    }

    /// The pointer to pass; valid while `self` lives.
    pub(crate) fn as_ptr(&self) -> PCWSTR {
        self.0
            .as_ref()
            .map_or(core::ptr::null(), |text| text.as_ptr())
    }
}

/// A string HCS allocated with `LocalAlloc`, freed on drop.
pub(crate) struct LocalString(pub(crate) PWSTR);

impl LocalString {
    pub(crate) fn new() -> Self {
        Self(core::ptr::null_mut())
    }

    /// Takes the text, or an empty string if HCS returned none.
    pub(crate) fn take(&self) -> String {
        // SAFETY: HCS returns null or a NUL-terminated string that lives
        // until it is freed in `drop`.
        unsafe { wide::from_wide_ptr_lossy(self.0) }
    }
}

impl Drop for LocalString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: HCS allocated the string with LocalAlloc and handed
            // ownership to the caller; it is freed once.
            unsafe { LocalFree(self.0.cast()) };
        }
    }
}

/// Turns an HRESULT and the result document that came with it into a
/// `Result`. On failure the document, if any, becomes the error's detail.
pub(crate) fn check_with_document(hresult: HRESULT, document: &LocalString) -> Result<String> {
    let text = document.take();
    match HResult(hresult).ok() {
        Ok(()) => Ok(text),
        Err(error) if text.is_empty() => Err(error),
        Err(error) => Err(error.set_detail(text)),
    }
}

/// Turns an HRESULT into a `Result`.
pub(crate) fn check(hresult: HRESULT) -> Result<()> {
    HResult(hresult).ok()
}

/// A timeout in milliseconds, where `None` waits forever.
pub(crate) fn timeout_ms(timeout: Option<Duration>) -> u32 {
    const INFINITE: u32 = u32::MAX;
    match timeout {
        None => INFINITE,
        Some(timeout) => {
            u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
        }
    }
}

/// An error for a call that returned a null handle without an HRESULT.
pub(crate) fn null_handle(function: &str) -> Error {
    Error::with_detail(
        winerror_rs::codes::E_UNEXPECTED,
        format!("{function} returned no handle"),
    )
}
