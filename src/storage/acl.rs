// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Access for the "Virtual Machines" group (`NT VIRTUAL MACHINE\Virtual
//! Machines`, `S-1-5-83-0`), which every VM's worker process belongs to.

use core::ptr;
use std::path::Path;

use windows_sys::Win32::Foundation::{LocalFree, WIN32_ERROR};
use windows_sys::Win32::Security::Authorization::{
    ACCESS_MODE, ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, NO_INHERITANCE, OBJECT_INHERIT_ACE,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use winerror_rs::{Error, Result};
use winutils_rs::wide;

use crate::ffi::WideArg;

/// The well-known SID of the Virtual Machines group.
pub(crate) const VM_GROUP_SID: &str = "S-1-5-83-0";

/// What [`grant_vm_group_access`] lets VMs do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VmAccess {
    /// Read and execute, as for image layers and their VHDs.
    Read,
    /// Read, execute and write, as for a VM's own disks.
    ReadWrite,
}

impl VmAccess {
    fn mask(self) -> u32 {
        match self {
            VmAccess::Read => FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
            VmAccess::ReadWrite => FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | FILE_GENERIC_WRITE,
        }
    }
}

/// Frees a `LocalAlloc` pointer on drop.
struct Local<T>(*mut T);

impl<T> Drop for Local<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a function that allocates with
            // LocalAlloc, and is freed once.
            unsafe { LocalFree(self.0.cast()) };
        }
    }
}

fn win32(code: WIN32_ERROR, what: &str, path: &Path) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::from_win32(code).set_detail(format!("{what} {}", path.display())))
    }
}

/// Lets every VM open `path` with `access`: adds an allow entry for the
/// Virtual Machines group to its DACL. For a folder, the entry is inherited
/// by everything in it.
///
/// This edits the ACL directly, so it works on every supported Windows,
/// unlike `HcsGrantVmGroupAccess` (see
/// [`computecore::grant_vm_group_access`](crate::computecore::grant_vm_group_access)).
pub fn grant_vm_group_access(path: &Path, access: VmAccess) -> Result<()> {
    update(path, GRANT_ACCESS, access.mask())
}

/// Removes every entry for the Virtual Machines group from the DACL of
/// `path`.
pub fn revoke_vm_group_access(path: &Path) -> Result<()> {
    update(path, REVOKE_ACCESS, 0)
}

fn update(path: &Path, mode: ACCESS_MODE, mask: u32) -> Result<()> {
    let is_dir = path.is_dir();
    let sid_text = wide::to_wide(VM_GROUP_SID);
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: the string is NUL-terminated and `sid` is a valid out pointer.
    if unsafe { ConvertStringSidToSidW(sid_text.as_ptr(), &mut sid) } == 0 {
        return Err(Error::from_last_error());
    }
    let sid = Local(sid);

    let name = WideArg::path(path);
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the name is NUL-terminated; the out pointers are valid.
    // `dacl` points into `descriptor`, which is freed after its last use.
    let code = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    win32(code, "could not read the ACL of", path)?;
    let _descriptor = Local(descriptor);

    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: if is_dir {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            NO_INHERITANCE
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.0.cast(),
        },
    };
    let mut new_dacl: *mut ACL = ptr::null_mut();
    // SAFETY: one entry whose SID lives across the call; `dacl` is the
    // object's current DACL, or null.
    let code = unsafe { SetEntriesInAclW(1, &entry, dacl, &mut new_dacl) };
    win32(code, "could not build the ACL of", path)?;
    let new_dacl = Local(new_dacl);

    // SAFETY: the name is NUL-terminated and `new_dacl` is a valid ACL.
    let code = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl.0,
            ptr::null(),
        )
    };
    win32(code, "could not set the ACL of", path)
}
