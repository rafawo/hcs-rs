//! Step 1 spike (throwaway): HCS calls through windows-sys, returning the
//! shared winerror-rs error type. Not part of the public API going forward.

use std::ptr;
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::System::HostComputeSystem as sys;
use windows_sys::core::PWSTR;
use winerror_rs::{Error, HResult, Result};

/// Timeout value that waits forever.
pub const INFINITE: u32 = u32::MAX;

/// A wide string allocated by HCS that must be released with `LocalFree`.
struct LocalWideString(PWSTR);

impl LocalWideString {
    fn null() -> Self {
        LocalWideString(ptr::null_mut())
    }

    fn take(&mut self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        // SAFETY: HCS returns a valid, NUL-terminated UTF-16 string.
        let text = unsafe {
            let mut len = 0;
            while *self.0.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(self.0, len))
        };
        // SAFETY: the pointer was allocated by HCS with LocalAlloc.
        unsafe { LocalFree(self.0 as HLOCAL) };
        self.0 = ptr::null_mut();
        text
    }
}

impl Drop for LocalWideString {
    fn drop(&mut self) {
        self.take();
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Turns an HCS call's HRESULT and result document into a `Result`.
fn check(hr: i32, document: String) -> Result<String> {
    let hr = HResult(hr);
    if hr.is_ok() {
        Ok(document)
    } else if document.is_empty() {
        Err(Error::new(hr))
    } else {
        Err(Error::with_detail(hr, document))
    }
}

/// An HCS operation handle, closed on drop.
pub struct Operation(sys::HCS_OPERATION);

impl Operation {
    /// Creates an operation with no callback.
    pub fn new() -> Result<Self> {
        // SAFETY: a null context with no callback is allowed.
        let handle = unsafe { sys::HcsCreateOperation(ptr::null(), None) };
        if handle.is_null() {
            Err(Error::from_last_error())
        } else {
            Ok(Operation(handle))
        }
    }

    /// Waits for the operation and returns its result document.
    pub fn wait(&self, timeout_ms: u32) -> Result<String> {
        let mut document = LocalWideString::null();
        // SAFETY: the handle is valid for the lifetime of self.
        let hr = unsafe { sys::HcsWaitForOperationResult(self.0, timeout_ms, &mut document.0) };
        check(hr, document.take())
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and closed exactly once.
        unsafe { sys::HcsCloseOperation(self.0) };
    }
}

/// `HcsEnumerateComputeSystems`: the JSON array of compute systems.
pub fn enumerate_compute_systems(query: Option<&str>) -> Result<String> {
    let operation = Operation::new()?;
    let query = query.map(wide);
    let query_ptr = query.as_ref().map_or(ptr::null(), |q| q.as_ptr());
    // SAFETY: the query buffer outlives the call; the operation is valid.
    let hr = unsafe { sys::HcsEnumerateComputeSystems(query_ptr, operation.0) };
    check(hr, String::new())?;
    operation.wait(INFINITE)
}

/// `HcsGetServiceProperties`: the JSON service properties document.
pub fn get_service_properties(query: Option<&str>) -> Result<String> {
    let query = query.map(wide);
    let query_ptr = query.as_ref().map_or(ptr::null(), |q| q.as_ptr());
    let mut document = LocalWideString::null();
    // SAFETY: the query buffer outlives the call; the result is an out pointer.
    let hr = unsafe { sys::HcsGetServiceProperties(query_ptr, &mut document.0) };
    check(hr, document.take())
}
