// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The privileges that reading and writing layer files needs.

use winerror_rs::{Result, codes};
use winutils_rs::security::with_privileges;

/// Checks that this process has the rights to import and export Windows layers,
/// such as before a long download. Fails with `ERROR_NOT_ALL_ASSIGNED` if it
/// doesn't run as an administrator.
pub fn check_can_import() -> Result<()> {
    with_backup_privileges(|| Ok(()))
}

/// Runs `f` with the backup, restore, security and symbolic link privileges
/// enabled on this thread only. For as long as it runs, the thread acts as
/// the process does, even if it impersonated someone before.
pub(crate) fn with_backup_privileges<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let names = [
        "SeBackupPrivilege",
        "SeRestorePrivilege",
        "SeSecurityPrivilege",
        "SeCreateSymbolicLinkPrivilege",
    ];
    let mut started = false;
    with_privileges(&names, || {
        started = true;
        f()
    })
    .map_err(|error| match error.code() {
        codes::ERROR_NOT_ALL_ASSIGNED if !started => error.context(
            "layers need the backup, restore, security and symbolic link privileges (run as \
             administrator)",
        ),
        _ => error,
    })
}
