// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Lets VMs open files of the host. Each VM has an account of its own, which
//! needs an entry in the access list of every file that the VM opens.

use core::ptr;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, REVOKE_ACCESS};
use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, GetAce};
use winerror_rs::{Result, codes};
use winutils_rs::mem::LocalMem;

use super::sharing::normalize;
use crate::access_lists::Turn;
use crate::computecore::{grant_access, revoke_access};
use crate::ffi::{absolute, check_bool};
use crate::storage::acl;
use crate::sync::lock;

/// How the SIDs of all VMs start. `S-1-5-83-0` is the group of them, and the
/// ones of single VMs start with `S-1-5-83-1-`.
const VMS: &str = "S-1-5-83-";

/// What this program lets VMs open, by the VM's ID and the file.
static GRANTS: Mutex<BTreeMap<(String, String), Grant>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Default)]
struct Grant {
    /// How many [`Access`] there are. A new VM can get the ID of one that
    /// stopped, before that is dropped.
    users: u32,
    /// The VM's SID, unless it had access before.
    sid: Option<String>,
}

/// Lets a VM open a file until this is dropped. An access list takes about
/// 1,600 VMs, so the entries of those that are gone must not stay.
#[derive(Debug)]
pub(in crate::utility_vm) struct Access {
    path: PathBuf,
    /// Its key in [`GRANTS`], until the access is taken back.
    key: Option<(String, String)>,
}

impl Access {
    pub(in crate::utility_vm) fn grant(vm: &str, path: &Path) -> Result<Self> {
        let path = absolute(path)?;
        let key = (vm.to_owned(), normalize(&path));
        let mut grants = lock(&GRANTS);
        let turn = Turn::wait();
        let before = sids(&path)?;
        grant_access(&turn, vm, &path).map_err(|error| {
            // Windows doesn't say either that there is no room for another entry.
            let why = match error.code() {
                codes::E_INVALIDARG => ", whose access list may be full",
                _ => "",
            };
            error.context(format_args!(
                "could not let the VM open {}{why}",
                path.display()
            ))
        })?;
        let mut added = sids(&path)?;
        added.retain(|sid| sid.starts_with("S-1-5-83-1-") && !before.contains(sid));
        let grant = grants.entry(key.clone()).or_default();
        grant.users += 1;
        // If a program without this crate lets another VM open the file at the same
        // time, nobody knows which entry is whose.
        if added.len() == 1 {
            grant.sid = added.pop();
        }
        Ok(Self {
            path,
            key: Some(key),
        })
    }

    /// Takes the access back, as dropping this does, and returns the error.
    pub(super) fn take_back(&mut self) -> Result<()> {
        let Some(key) = self.key.take() else {
            return Ok(());
        };
        let mut grants = lock(&GRANTS);
        let Some(grant) = grants.get_mut(&key) else {
            return Ok(());
        };
        grant.users -= 1;
        if grant.users > 0 {
            return Ok(());
        }
        let Some(sid) = grants.remove(&key).and_then(|grant| grant.sid) else {
            return Ok(());
        };
        let turn = Turn::wait();
        let others = sids(&self.path)?;
        if others.iter().any(|it| it.starts_with(VMS) && *it != sid) {
            // `revoke_access` also removes an entry that all VMs share.
            acl::update(&turn, &self.path, &sid, REVOKE_ACCESS, 0)
        } else {
            revoke_access(&turn, &key.0, &self.path)
        }
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        let _ = self.take_back();
    }
}

/// The SIDs that the access list of `path` lets in.
fn sids(path: &Path) -> Result<Vec<String>> {
    /// `ACCESS_ALLOWED_ACE_TYPE`, the type of an [`ACCESS_ALLOWED_ACE`].
    const ALLOWED: u8 = 0;

    let (dacl, _descriptor) = acl::dacl(path)?;
    // SAFETY: the list is null, or valid as long as its descriptor.
    let count = unsafe { dacl.as_ref() }.map_or(0, |dacl| dacl.AceCount);
    let mut sids = Vec::new();
    for index in 0..count.into() {
        let mut entry = ptr::null_mut();
        // SAFETY: the list is valid, and so is the out pointer.
        check_bool(unsafe { GetAce(dacl, index, &mut entry) })?;
        let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: entries of all types start with the same header.
        if unsafe { (*entry).Header.AceType } != ALLOWED {
            continue;
        }
        let mut sid = LocalMem::<u16>::null();
        // SAFETY: an entry of this type ends with a SID.
        check_bool(unsafe {
            ConvertSidToStringSidW((&raw mut (*entry).SidStart).cast(), sid.as_out_ptr())
        })?;
        // SAFETY: Windows wrote a NUL-terminated string.
        sids.push(unsafe { sid.to_string_lossy() });
    }
    Ok(sids)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new file, with the function that returns who can open it.
    fn file(name: &str) -> (PathBuf, impl Fn() -> Vec<String>) {
        let name = format!("hcs-rs-access-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "").unwrap();
        (path.clone(), move || {
            let mut sids = sids(&path).unwrap();
            sids.sort();
            sids
        })
    }

    #[test]
    fn a_vm_keeps_its_access_when_another_one_is_gone() {
        let (path, list) = file("two");
        let before = list();
        let two = Access::grant("two", &path).unwrap();
        let with_two = list();
        assert!(with_two.len() > before.len());
        drop(two);
        assert_eq!(list(), before);

        let mut one = Access::grant("one", &path).unwrap();
        let two = Access::grant("two", &path).unwrap();
        assert!(list().len() > with_two.len());
        one.take_back().unwrap();
        assert_eq!(list(), with_two);
        drop(one);
        assert_eq!(list(), with_two);
        drop(two);
        assert_eq!(list(), before);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn what_was_there_before_stays() {
        let (path, list) = file("before");
        grant_access(&Turn::wait(), "one", &path).unwrap();
        let before = list();
        drop(Access::grant("one", &path).unwrap());
        assert_eq!(list(), before);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_new_vm_can_have_the_id_of_an_old_one() {
        let (path, list) = file("again");
        let before = list();
        let old = Access::grant("one", &path).unwrap();
        let with_one = list();
        let new = Access::grant("one", &path).unwrap();
        drop(old);
        assert_eq!(list(), with_one);
        drop(new);
        assert_eq!(list(), before);
        std::fs::remove_file(path).unwrap();
    }

    /// Otherwise some of these changes would fail, or get lost.
    #[test]
    fn programs_take_turns() {
        const FILE: &str = "HCS_RS_TEST_TURNS";
        if let Some(path) = std::env::var_os(FILE) {
            let path = Path::new(&path);
            for round in 0..100 {
                let vm = format!("{}-{round}", std::process::id());
                let access = Access::grant(&vm, path).unwrap();
                let sid = lock(&GRANTS).values().next().unwrap().sid.clone();
                let sid = sid.expect("nobody else added an entry");
                assert!(sids(path).unwrap().contains(&sid), "{round}");
                drop(access);
            }
            return;
        }

        let (path, list) = file("turns");
        let before = list();
        let this = std::env::current_exe().unwrap();
        let name = "utility_vm::resources::access::tests::programs_take_turns";
        let programs = [(); 4].map(|()| {
            let mut program = std::process::Command::new(&this);
            program.args(["--exact", name, "--nocapture"]);
            program.env(FILE, &path).spawn().unwrap()
        });
        for mut program in programs {
            assert!(program.wait().unwrap().success());
        }
        assert_eq!(list(), before);
        std::fs::remove_file(path).unwrap();
    }
}
