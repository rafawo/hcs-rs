// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! String, result and timeout helpers shared by the API modules.

use std::path::Path;
use std::time::Duration;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::core::{HRESULT, PCWSTR, PWSTR};
use winerror_rs::{Error, HResult, Result};
use winutils_rs::wide;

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

/// Defines an output string type that frees what the API allocated on drop.
macro_rules! out_string {
    ($(#[$doc:meta])* $name:ident, $free:expr) => {
        $(#[$doc])*
        pub(crate) struct $name(pub(crate) PWSTR);

        impl $name {
            pub(crate) fn new() -> Self {
                Self(core::ptr::null_mut())
            }

            /// Takes the text as an `OsString`, keeping any unpaired
            /// surrogates.
            #[allow(dead_code)]
            pub(crate) fn take_os(&self) -> std::ffi::OsString {
                // SAFETY: the API returned null or a NUL-terminated string
                // that lives until it is freed in `drop`.
                wide::os_from_wide(unsafe { wide::wide_slice(self.0) })
            }

            /// Takes the text, or an empty string if the API returned none.
            pub(crate) fn take(&self) -> String {
                // SAFETY: as in `take_os`.
                unsafe { wide::from_wide_ptr_lossy(self.0) }
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: the API allocated the string with the matching
                    // allocator and handed ownership to the caller; it is
                    // freed once.
                    unsafe { $free(self.0.cast()) };
                }
            }
        }
    };
}

out_string!(
    /// A string HCS allocated with `LocalAlloc`, freed on drop.
    LocalString,
    LocalFree
);
out_string!(
    /// A string HCN allocated with `CoTaskMemAlloc`, freed on drop.
    CoTaskString,
    CoTaskMemFree
);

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
