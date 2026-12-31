// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The privileges that reading and writing layer files needs.

use core::ptr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    RevertToSelf, SE_BACKUP_NAME, SE_CREATE_SYMBOLIC_LINK_NAME, SE_PRIVILEGE_ENABLED,
    SE_RESTORE_NAME, SE_SECURITY_NAME, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use windows_sys::core::PCWSTR;
use winerror_rs::{Error, HResult, Result};

use crate::ffi::check_bool;

/// Makes this thread stop impersonating.
struct Revert;

impl Drop for Revert {
    fn drop(&mut self) {
        // SAFETY: undoes an `ImpersonateSelf` on the same thread.
        unsafe { RevertToSelf() };
    }
}

/// Runs `f` with the backup, restore, security and symbolic link privileges
/// enabled on this thread only, by impersonating the process's own token.
pub(crate) fn with_backup_privileges<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: no pointers; it gives this thread an impersonation token.
    check_bool(unsafe { ImpersonateSelf(SecurityImpersonation) })?;
    let _revert = Revert;
    let token = thread_token()?;
    for name in [
        SE_BACKUP_NAME,
        SE_RESTORE_NAME,
        SE_SECURITY_NAME,
        SE_CREATE_SYMBOLIC_LINK_NAME,
    ] {
        enable(&token, name)?;
    }
    f()
}

fn thread_token() -> Result<OwnedHandle> {
    let mut token: HANDLE = ptr::null_mut();
    let access = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
    // SAFETY: the pseudo handle names this thread; `token` is a valid out
    // pointer.
    check_bool(unsafe { OpenThreadToken(GetCurrentThread(), access, 1, &mut token) })?;
    // SAFETY: the token was just opened and is owned here.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// Enables the privilege `name`, one of the `SE_*_NAME` constants.
fn enable(token: &OwnedHandle, name: PCWSTR) -> Result<()> {
    let mut luid = LUID::default();
    // SAFETY: the name is a NUL-terminated constant.
    check_bool(unsafe { LookupPrivilegeValueW(ptr::null(), name, &mut luid) })?;
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: the token is open with TOKEN_ADJUST_PRIVILEGES; one privilege
    // is passed and no previous state asked for.
    let adjusted = unsafe {
        AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &privileges,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    // It also succeeds, with this error, if the user doesn't have the
    // privilege.
    // SAFETY: reads this thread's last error.
    let last = unsafe { GetLastError() };
    if adjusted == 0 || last == ERROR_NOT_ALL_ASSIGNED {
        return Err(Error::with_detail(
            HResult::from_win32(last),
            "layers need the backup, restore, security and symbolic link privileges (run as administrator)",
        ));
    }
    Ok(())
}
