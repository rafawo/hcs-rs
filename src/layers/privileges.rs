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

use windows_sys::Win32::Foundation::{
    ERROR_NO_TOKEN, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_BACKUP_NAME, SE_CREATE_SYMBOLIC_LINK_NAME, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME,
    SE_SECURITY_NAME, SecurityImpersonation, TOKEN_ACCESS_MASK, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_IMPERSONATE, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken, SetThreadToken};
use windows_sys::core::PCWSTR;
use winerror_rs::{Error, HResult, Result};

use crate::ffi::check_bool;

/// Gives this thread the token back that it had, if any.
struct Restore(Option<OwnedHandle>);

impl Drop for Restore {
    fn drop(&mut self) {
        let before = self.0.as_ref();
        let before = before.map_or(ptr::null_mut(), |token| token.as_raw_handle());
        // SAFETY: a null thread is this one. The token is open, or null for
        // none.
        let restored = unsafe { SetThreadToken(ptr::null(), before) };
        // The thread must not go on with rights that its caller doesn't
        // expect.
        assert!(restored != 0, "the thread can't get its own token back");
    }
}

/// Runs `f` with the backup, restore, security and symbolic link privileges
/// enabled on this thread only. For as long as it runs, the thread acts as
/// the process does, even if it impersonated someone before.
pub(crate) fn with_backup_privileges<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let before = match thread_token(TOKEN_IMPERSONATE) {
        Ok(token) => Some(token),
        Err(error) if error.code() == HResult::from_win32(ERROR_NO_TOKEN) => None,
        Err(error) => return Err(error),
    };
    // SAFETY: no pointers; it gives this thread an impersonation token.
    check_bool(unsafe { ImpersonateSelf(SecurityImpersonation) })?;
    let _restore = Restore(before);
    let token = thread_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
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

/// The token of this thread, if it impersonates someone.
fn thread_token(access: TOKEN_ACCESS_MASK) -> Result<OwnedHandle> {
    let mut token: HANDLE = ptr::null_mut();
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

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_STATISTICS, TokenStatistics};

    use super::*;

    /// Tells this thread's token from others.
    fn token_id() -> Result<(u32, i32)> {
        let token = thread_token(TOKEN_QUERY)?;
        let mut statistics = TOKEN_STATISTICS::default();
        let size = size_of_val(&statistics) as u32;
        let mut used = 0;
        // SAFETY: the token is open, and the buffer has the size passed.
        check_bool(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenStatistics,
                ptr::from_mut(&mut statistics).cast(),
                size,
                &mut used,
            )
        })?;
        Ok((statistics.TokenId.LowPart, statistics.TokenId.HighPart))
    }

    #[test]
    fn a_thread_gets_its_own_token_back() {
        with_backup_privileges(|| {
            let outer = token_id()?;
            with_backup_privileges(|| {
                assert_ne!(token_id()?, outer);
                Ok(())
            })?;
            assert_eq!(token_id()?, outer);
            Ok(())
        })
        .unwrap();
        let error = token_id().unwrap_err();
        assert_eq!(error.code(), HResult::from_win32(ERROR_NO_TOKEN));
    }
}
