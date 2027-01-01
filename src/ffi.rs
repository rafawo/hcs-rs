// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! String, result and timeout helpers shared by the API modules.

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR, PWSTR};
use winerror_rs::{Error, HResult, Result};
use winutils_rs::guid::Guid;
use winutils_rs::wide;

use crate::error::unexpected;

/// `path` as an absolute path. Windows services do much of what this crate
/// asks for, and they have a current folder of their own.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(path)?)
}

/// A NUL-terminated UTF-16 copy of an optional string. `None` passes a null
/// pointer. A text that has a NUL itself is an error, as Windows would only see
/// the part before it.
pub(crate) struct WideArg(Option<Vec<u16>>);

impl WideArg {
    pub(crate) fn new(text: &str) -> Result<Self> {
        Self::optional(Some(text))
    }

    pub(crate) fn optional(text: Option<&str>) -> Result<Self> {
        text.map(wide::argument).transpose().map(Self)
    }

    pub(crate) fn path(path: &Path) -> Result<Self> {
        wide::argument(absolute(path)?).map(|path| Self(Some(path)))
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
    check_with_detail(hresult, || document.take()).map(|()| document.take())
}

/// Turns an HRESULT into a `Result`, with `detail`, if there is any, as the
/// error's detail.
pub(crate) fn check_with_detail(hresult: HRESULT, detail: impl FnOnce() -> String) -> Result<()> {
    check(hresult).map_err(|error| match detail() {
        detail if detail.is_empty() => error,
        detail => Error::with_detail(error.code(), detail),
    })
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
        // Rounded up, so that a short timeout still waits. One that is too long
        // for Windows, 49 days, never ends.
        Some(timeout) => u32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(INFINITE),
    }
}

/// An error for a call that returned a null handle without an HRESULT.
pub(crate) fn null_handle(function: &str) -> Error {
    unexpected(format!("{function} returned no handle"))
}

/// The pointer to pass for a GUID; valid while `id` is.
pub(crate) fn raw_guid(id: &Guid) -> *const GUID {
    const {
        assert!(size_of::<Guid>() == size_of::<GUID>());
        assert!(align_of::<Guid>() == align_of::<GUID>());
    }
    // `Guid` is `#[repr(C)]` with the same fields as `GUID`.
    (id as *const Guid).cast()
}

pub(crate) fn from_raw_guid(id: &GUID) -> Guid {
    Guid::from_fields(id.data1, id.data2, id.data3, id.data4)
}

/// The result of a Win32 function that returns whether it succeeded, and
/// sets the thread's last error if it didn't.
#[allow(dead_code, reason = "not every feature needs it")]
pub(crate) fn check_bool(result: BOOL) -> Result<()> {
    match result {
        0 => Err(Error::from_last_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use winerror_rs::codes;

    use super::*;

    #[test]
    fn texts_arent_cut_off() {
        for argument in [
            WideArg::new("web\0x"),
            WideArg::optional(Some("\0")),
            WideArg::path(Path::new("C:\\a\0b")),
            WideArg::path(Path::new("")),
        ] {
            let error = argument.err().unwrap();
            assert_eq!(error.code(), codes::E_INVALIDARG, "{error:?}");
        }
        assert!(WideArg::optional(None).unwrap().as_ptr().is_null());
    }

    #[test]
    fn timeouts_round_up() {
        for (timeout, expected) in [
            (None, u32::MAX),
            (Some(Duration::ZERO), 0),
            (Some(Duration::from_nanos(1)), 1),
            (Some(Duration::from_millis(7)), 7),
            (Some(Duration::from_micros(7001)), 8),
            (Some(Duration::from_millis(u32::MAX.into())), u32::MAX),
            (Some(Duration::MAX), u32::MAX),
        ] {
            assert_eq!(timeout_ms(timeout), expected, "{timeout:?}");
        }
    }
}
