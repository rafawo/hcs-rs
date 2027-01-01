// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Turning typed documents into JSON and back, with one wording for errors.

#![allow(dead_code, reason = "not every feature needs all of them")]

use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use winerror_rs::Result;

use crate::error::unexpected;
use crate::ffi::absolute;

const SERIALIZES: &str = "documents have only string keys, and nothing that fails to serialize";

/// The text of a document.
pub(crate) fn to_json(document: &impl Serialize) -> String {
    serde_json::to_string(document).expect(SERIALIZES)
}

/// A document as a part of another one.
pub(crate) fn to_value(document: &impl Serialize) -> Value {
    serde_json::to_value(document).expect(SERIALIZES)
}

/// A path of this computer in a document. What can't be in a path, or in a
/// document, becomes a character that no file has in its name, so that it never
/// means another file.
pub(crate) fn host_path(path: &Path) -> String {
    let path = absolute(path).unwrap_or_else(|_| path.to_owned());
    path.display().to_string().replace('\0', "\u{FFFD}")
}

/// Reads what Windows or a guest answered. `what` is what it should be, for
/// the error.
pub(crate) fn from_json<T: DeserializeOwned>(text: &str, what: &str) -> Result<T> {
    serde_json::from_str(text)
        .map_err(|error| unexpected(format!("{what} can't be read: {error}: {text}")))
}
