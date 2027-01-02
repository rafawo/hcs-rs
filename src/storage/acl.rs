// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Who has access to files: the "Virtual Machines" group (`NT VIRTUAL
//! MACHINE\Virtual Machines`, `S-1-5-83-0`), which every VM's worker process
//! belongs to, and folders that only administrators can open.

use core::ffi::c_void;
use core::ptr;
use std::path::Path;

use windows_sys::Win32::Security::Authorization::{
    ACCESS_MODE, ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, NO_INHERITANCE, OBJECT_INHERIT_ACE,
    SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use winerror_rs::Result;
use winutils_rs::mem::LocalMem;
use winutils_rs::security::SecurityDescriptor;
use winutils_rs::wide;

use crate::access_lists::Turn;
use crate::error::check_win32;
use crate::ffi::{WideArg, check_bool};

/// The well-known SID of the Virtual Machines group.
pub(crate) const VM_GROUP_SID: &str = "S-1-5-83-0";

/// What [`grant_vm_group_access`] lets VMs do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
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

/// Lets every VM open `path` with `access`: adds an allow entry for the
/// Virtual Machines group to its DACL. For a folder, the entry is inherited
/// by everything in it. VMs also keep the access that they had: to take some of
/// it from them, [revoke](revoke_vm_group_access) it first.
///
/// This edits the ACL directly, so it works on every supported Windows,
/// unlike `HcsGrantVmGroupAccess` (see
/// [`computecore::grant_vm_group_access`](crate::computecore::grant_vm_group_access)).
pub fn grant_vm_group_access(path: &Path, access: VmAccess) -> Result<()> {
    update(
        &Turn::wait(),
        path,
        VM_GROUP_SID,
        GRANT_ACCESS,
        access.mask(),
    )
}

/// Takes back what [`grant_vm_group_access`] gave to VMs on `path`: removes the
/// Virtual Machines group's allow entries from its DACL. VMs keep what `path`
/// inherits from its folder, without an error, so revoke access where it was
/// granted.
pub fn revoke_vm_group_access(path: &Path) -> Result<()> {
    update(&Turn::wait(), path, VM_GROUP_SID, REVOKE_ACCESS, 0)
}

/// Creates the folder `path`, with access for the system, administrators and its
/// owner only, from the start.
pub(crate) fn create_private_folder(path: &Path) -> Result<()> {
    let list = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)";
    let security = SecurityDescriptor::from_sddl(list)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.as_ptr(),
        bInheritHandle: 0,
    };
    let name = WideArg::path(path)?;
    // SAFETY: the name is NUL-terminated, and the security descriptor lives across
    // the call.
    check_bool(unsafe { CreateDirectoryW(name.as_ptr(), &attributes) })
        .map_err(|error| error.context(format_args!("could not create {}", path.display())))
}

/// Creates the folder `path`, and those above it that don't exist, as
/// [`create_private_folder`] does.
pub(crate) fn create_private_folders(path: &Path) -> Result<()> {
    let missing = path
        .ancestors()
        .take_while(|folder| !folder.as_os_str().is_empty() && !folder.is_dir());
    for folder in missing.collect::<Vec<_>>().into_iter().rev() {
        let created = create_private_folder(folder);
        // Another program can have created it in the meantime.
        if !folder.is_dir() {
            created?;
        }
    }
    Ok(())
}

/// Creates the folder of the file `path`, as [`create_private_folders`] does.
pub(crate) fn create_folder_of(path: &Path) -> Result<()> {
    path.parent().map_or(Ok(()), create_private_folders)
}

/// The DACL of `path`, which points into the descriptor that comes with it.
/// It is null if `path` has none.
pub(crate) fn dacl(path: &Path) -> Result<(*mut ACL, LocalMem<c_void>)> {
    let name = WideArg::path(path)?;
    let mut dacl = ptr::null_mut();
    let mut descriptor = LocalMem::<c_void>::null();
    // SAFETY: the name is NUL-terminated; the out pointers are valid.
    let code = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            descriptor.as_out_ptr(),
        )
    };
    check_win32(code, || {
        format!("could not read the ACL of {}", path.display())
    })?;
    Ok((dacl, descriptor))
}

/// Gives `path` a DACL, which must be valid, or none if it is null.
fn set_dacl(path: &Path, dacl: *const ACL) -> Result<()> {
    let name = WideArg::path(path)?;
    // SAFETY: the name is NUL-terminated, and the caller has the DACL.
    let code = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    check_win32(code, || {
        format!("could not set the ACL of {}", path.display())
    })
}

/// Changes the entries for `sid` in the DACL of `path`.
pub(crate) fn update(
    _turn: &Turn,
    path: &Path,
    sid: &str,
    mode: ACCESS_MODE,
    mask: u32,
) -> Result<()> {
    let sid_text = wide::to_wide(sid);
    let mut sid = LocalMem::<c_void>::null();
    // SAFETY: the string is NUL-terminated and `sid` is a valid out pointer.
    check_bool(unsafe { ConvertStringSidToSidW(sid_text.as_ptr(), sid.as_out_ptr()) })?;

    let (dacl, _descriptor) = dacl(path)?;
    if dacl.is_null() {
        // Everyone has access, and only an entry would take it from them.
        return Ok(());
    }

    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: if path.is_dir() {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            NO_INHERITANCE
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.as_ptr().cast(),
        },
    };
    let mut new_dacl = LocalMem::<ACL>::null();
    // SAFETY: one entry whose SID lives across the call; `dacl` is the
    // object's current DACL.
    let code = unsafe { SetEntriesInAclW(1, &entry, dacl, new_dacl.as_out_ptr()) };
    check_win32(code, || {
        format!("could not build the ACL of {}", path.display())
    })?;
    set_dacl(path, new_dacl.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_everyone_can_use_stays_so() {
        let path = std::env::temp_dir().join(format!("hcs-rs-no-dacl-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        set_dacl(&path, ptr::null()).unwrap();
        grant_vm_group_access(&path, VmAccess::Read).unwrap();
        assert!(dacl(&path).unwrap().0.is_null());
        std::fs::remove_file(&path).unwrap();
    }
}
