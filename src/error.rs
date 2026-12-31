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

use winerror_rs::{Error, HResult, codes};

/// The caller passed something that can't work.
pub(crate) fn invalid(detail: impl Into<String>) -> Error {
    Error::with_detail(codes::E_INVALIDARG, detail.into())
}

/// Windows, or a guest's agent, answered something that makes no sense.
pub(crate) fn unexpected(detail: impl Into<String>) -> Error {
    Error::with_detail(codes::E_UNEXPECTED, detail.into())
}

/// Says what failed with `error`, such as the path of the file.
pub(crate) fn io_error(error: &io::Error, what: impl Display) -> Error {
    let code = error
        .raw_os_error()
        .map_or(codes::E_FAIL, |code| HResult::from_win32(code as u32));
    Error::with_detail(code, format!("{what}: {error}"))
}

/// The result of a function that returns a Win32 error code. `what` says what
/// failed.
pub(crate) fn check_win32(code: u32, what: impl FnOnce() -> String) -> winerror_rs::Result<()> {
    match code {
        0 => Ok(()),
        code => Err(Error::with_detail(HResult::from_win32(code), what())),
    }
}
