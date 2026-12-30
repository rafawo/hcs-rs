// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Conversions from the `HRESULT`s the API modules get back to
//! [`winerror_rs::Error`].

use winerror_rs::{Error, HResult};

/// The error for a failed `HRESULT`.
pub(crate) fn hresult_to_result_code(hresult: &i32) -> Error {
    Error::new(HResult(*hresult))
}

/// The error for a failed `HRESULT`, with the error record or result
/// document the API returned as its detail.
pub(crate) fn with_detail(detail: String, hresult: i32) -> Error {
    let error = Error::new(HResult(hresult));
    if detail.is_empty() {
        error
    } else {
        error.set_detail(detail)
    }
}

/// The `HRESULT` to hand back to Windows for an error.
pub(crate) fn result_code_to_hresult(error: Error) -> i32 {
    error.code().0
}
