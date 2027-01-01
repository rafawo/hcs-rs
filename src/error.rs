// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Building errors, so that every module words them the same way.

#![allow(dead_code, reason = "not every feature needs all of them")]

use std::fmt::Display;
use std::io;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{ERROR_MR_MID_NOT_FOUND, NTSTATUS, RtlNtStatusToDosError};
use winerror_rs::{Error, HResult, Result, codes};

/// The caller passed something that can't work.
pub(crate) fn invalid(detail: impl Into<String>) -> Error {
    Error::with_detail(codes::E_INVALIDARG, detail.into())
}

/// Windows, or a guest's agent, answered something that makes no sense.
pub(crate) fn unexpected(detail: impl Into<String>) -> Error {
    Error::with_detail(codes::E_UNEXPECTED, detail.into())
}

/// An error's code in a document of HCS, or from a guest's agent. They write
/// HCS's own codes as Windows' other functions do: 0xC0370107, where HCS's
/// functions return `HCS_E_TERMINATED`, 0x80370107.
pub(crate) fn from_document(code: i32) -> HResult {
    HResult::from(match code as u32 {
        other @ 0xC037_0000..=0xC037_FFFF => (other & !0x4000_0000) as i32,
        _ => code,
    })
}

/// Whether a file, or the folder that it would be in, doesn't exist.
pub(crate) fn is_not_found(error: &Error) -> bool {
    [codes::ERROR_FILE_NOT_FOUND, codes::ERROR_PATH_NOT_FOUND].contains(&error.code())
}

/// Says what failed with `error`, such as the path of the file.
pub(crate) fn io_error(error: io::Error, what: impl Display) -> Error {
    Error::from(error).context(what)
}

/// The result of a function that returns a Win32 error code. `what` says what
/// failed.
pub(crate) fn check_win32(code: u32, what: impl FnOnce() -> String) -> Result<()> {
    match code {
        0 => Ok(()),
        code => Err(Error::with_detail(HResult::from_win32(code), what())),
    }
}

/// The result of a function that returns an `NTSTATUS`. `what` says what
/// failed. The error has the code that a Win32 function would give, as callers
/// of this crate don't know which of the two it used.
#[cfg(windows)]
pub(crate) fn check_nt(status: NTSTATUS, what: impl FnOnce() -> String) -> Result<()> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: the function only converts a number.
    let code = match unsafe { RtlNtStatusToDosError(status) } {
        // No Win32 error stands for it.
        ERROR_MR_MID_NOT_FOUND => HResult::from_nt(status),
        code => HResult::from_win32(code),
    };
    Err(Error::with_detail(code, what()))
}

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::Foundation::{STATUS_NO_SUCH_FILE, STATUS_OBJECT_NAME_NOT_FOUND};

    use super::*;

    #[test]
    fn native_errors_get_the_code_of_win32() {
        check_nt(0, || unreachable!()).unwrap();
        for status in [STATUS_OBJECT_NAME_NOT_FOUND, STATUS_NO_SUCH_FILE] {
            let error = check_nt(status, || "could not open it".to_owned()).unwrap_err();
            assert_eq!(error.code(), codes::ERROR_FILE_NOT_FOUND);
            assert_eq!(error.detail(), Some("could not open it"));
        }
        // A number that no status has.
        let error = check_nt(0xC0DE_0001_u32 as i32, String::new).unwrap_err();
        assert_eq!(error.code().as_u32(), 0xD0DE_0001);
    }
}
