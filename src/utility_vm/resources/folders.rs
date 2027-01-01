// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The folders of a guest where something is mounted.

use std::collections::BTreeSet;

use winerror_rs::Result;

use crate::error::invalid;
use crate::utility_vm::Guest;

/// The folders of a guest where something is mounted.
#[derive(Debug, Default)]
pub(super) struct Folders(BTreeSet<String>);

impl Folders {
    /// Reserves the folder `path`. Returns what [`free`](Self::free) needs.
    ///
    /// It must not be in use, and nothing below it: the guest would hide what
    /// is there, and delete it when it unmounts this one.
    pub(super) fn take(&mut self, guest: Guest, path: &str) -> Result<String> {
        let folder = normalize(guest, path).ok_or_else(|| {
            invalid(format!(
                "nothing can be mounted at {path:?}, which needs the absolute path of a folder"
            ))
        })?;
        if let Some(used) = self.0.iter().find(|used| used.starts_with(&folder)) {
            return Err(invalid(format!(
                "nothing can be mounted at {path:?}, because the guest already has something \
                 at {used:?}"
            )));
        }
        self.0.insert(folder.clone());
        Ok(folder)
    }

    pub(super) fn free(&mut self, folder: &str) {
        self.0.remove(folder);
    }
}

/// The same text for all ways to write `path`. It ends with a separator, so
/// that only what is in a folder starts with the folder's text.
fn normalize(guest: Guest, path: &str) -> Option<String> {
    let path = match guest {
        Guest::Linux => path.to_owned(),
        // It ignores the case, and has two separators.
        Guest::Windows => path.to_lowercase().replace('\\', "/"),
    };
    let (root, parts) = path.split_once('/')?;
    let absolute = match guest {
        Guest::Linux => root.is_empty(),
        Guest::Windows => root.ends_with(':'),
    };
    let parts: Vec<_> = parts
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    (absolute && !parts.is_empty() && !parts.contains(&".."))
        .then(|| format!("{root}/{}/", parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_mounted_over_something_else() {
        let mut folders = Folders::default();
        let data = folders.take(Guest::Linux, "/data/one").unwrap();
        for taken in ["/data/one", "/data//./one/", "/data"] {
            let error = folders.take(Guest::Linux, taken).unwrap_err();
            assert!(error.detail().unwrap().contains("/data/one/"), "{error:?}");
        }
        for free in ["/data/one/below", "/data/on", "/data/One"] {
            folders.take(Guest::Linux, free).unwrap();
        }
        folders.free("/data/one/below/");
        folders.free(&data);
        folders.take(Guest::Linux, "/data/one/").unwrap();
    }

    #[test]
    fn windows_ignores_the_case() {
        let mut folders = Folders::default();
        folders.take(Guest::Windows, r"C:\Mounts\One").unwrap();
        assert!(folders.take(Guest::Windows, "c:/mounts").is_err());
        folders.take(Guest::Windows, r"C:\Mounts\Two").unwrap();
    }

    #[test]
    fn only_absolute_paths_are_folders() {
        let mut folders = Folders::default();
        for path in ["", "/", "data", "data/one", "/data/../one"] {
            assert!(folders.take(Guest::Linux, path).is_err(), "{path}");
        }
        for path in [r"C:\", r"\mounts", r"mounts\one", r"C:\mounts\..\one"] {
            assert!(folders.take(Guest::Windows, path).is_err(), "{path}");
        }
    }
}
