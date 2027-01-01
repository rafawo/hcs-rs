// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The users that host-process containers run as.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_NO_SUCH_ALIAS, HANDLE};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    LOCALGROUP_MEMBERS_INFO_3, NERR_GroupNotFound, NetApiBufferFree, NetLocalGroupAddMembers,
    NetLocalGroupGetInfo, NetUserAdd, NetUserDel, UF_DONT_EXPIRE_PASSWD, UF_NORMAL_ACCOUNT,
    USER_INFO_1, USER_PRIV_USER,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LOGON32_LOGON_INTERACTIVE, LOGON32_LOGON_SERVICE,
    LOGON32_PROVIDER_DEFAULT, LogonUserW, TOKEN_DUPLICATE, TOKEN_ELEVATION_TYPE,
    TOKEN_INFORMATION_CLASS, TOKEN_LINKED_TOKEN, TOKEN_QUERY, TokenElevationType,
    TokenElevationTypeLimited, TokenLinkedToken,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use winerror_rs::{Error, Result};
use winutils_rs::guid::Guid;
use winutils_rs::wide::to_wide;

use crate::error::check_win32;
use crate::ffi::{WideArg, check_bool};

/// The user of a container's processes.
#[derive(Debug)]
pub(super) struct Account {
    /// `None` runs them as this program's user.
    token: Option<OwnedHandle>,
    /// A user that was made for the container.
    temporary: Option<String>,
}

fn is_local_group(name: &str) -> Result<bool> {
    // An account in a domain.
    if name.contains('\\') {
        return Ok(false);
    }
    let name_arg = WideArg::new(name)?;
    let mut information = core::ptr::null_mut();
    // SAFETY: the name lives across the call, and the output is valid.
    let code =
        unsafe { NetLocalGroupGetInfo(core::ptr::null(), name_arg.as_ptr(), 1, &mut information) };
    if [NERR_GroupNotFound, ERROR_NO_SUCH_ALIAS].contains(&code) {
        return Ok(false);
    }
    check_win32(code, || format!("could not look for the group {name}"))?;
    // SAFETY: the call allocated the buffer, which isn't used.
    unsafe { NetApiBufferFree(information.cast()) };
    Ok(true)
}

fn log_on(name: &str, domain: &str, password: Option<&str>, kind: u32) -> Result<OwnedHandle> {
    let (name_arg, domain_arg) = (WideArg::new(name)?, WideArg::new(domain)?);
    let password = WideArg::optional(password)?;
    let mut token = core::ptr::null_mut();
    // SAFETY: the strings live across the call, and the output is valid.
    let done = unsafe {
        LogonUserW(
            name_arg.as_ptr(),
            domain_arg.as_ptr(),
            password.as_ptr(),
            kind,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    if done == 0 {
        let error = Error::from_last_error();
        return Err(error.context(format_args!("could not log on as {domain}\\{name}")));
    }
    // SAFETY: the call returned a new handle, which nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// Reads the information `class` of a token, which `T` must be for.
fn query<T: Default>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Result<T> {
    let (mut information, mut size) = (T::default(), 0);
    // SAFETY: the token is open, and the buffer is writable for the size that
    // is passed with it.
    check_bool(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            (&raw mut information).cast(),
            size_of::<T>() as u32,
            &mut size,
        )
    })?;
    Ok(information)
}

/// The token with all of the user's rights. With User Account Control, an
/// administrator logs on with one that lacks them, and is linked to the other.
fn full_token(token: OwnedHandle) -> Result<OwnedHandle> {
    let kind: TOKEN_ELEVATION_TYPE = query(&token, TokenElevationType)?;
    if kind != TokenElevationTypeLimited {
        return Ok(token);
    }
    let linked: TOKEN_LINKED_TOKEN = query(&token, TokenLinkedToken)?;
    // SAFETY: the call returned a new handle, which nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(linked.LinkedToken) })
}

impl Account {
    pub(super) fn open(user: Option<&str>) -> Result<Self> {
        let Some(user) = user else {
            return Ok(Self {
                token: None,
                temporary: None,
            });
        };
        if is_local_group(user)? {
            return Self::temporary_member(user);
        }
        let (domain, name) = user.split_once('\\').unwrap_or((".", user));
        let kind = if domain.eq_ignore_ascii_case("NT AUTHORITY") {
            LOGON32_LOGON_SERVICE
        } else {
            LOGON32_LOGON_INTERACTIVE
        };
        let token = log_on(name, domain, None, kind).map_err(|error| {
            error.context(
                "only the system account can run a container as another user, which must be \
                 a local group or an account of NT AUTHORITY",
            )
        })?;
        Ok(Self {
            token: Some(token),
            temporary: None,
        })
    }

    /// Makes a user in the local group `group`.
    fn temporary_member(group: &str) -> Result<Self> {
        // At most 20 characters.
        let id = Guid::new()?.to_string().replace('-', "").to_lowercase();
        let name = format!("hcs-rs-{}", &id[..13]);
        // Meets the usual rules for passwords, and nobody else gets it.
        let password = format!("Aa1!{}", Guid::new()?);
        let (mut name_wide, mut password_wide) = (to_wide(&name), to_wide(&password));
        // For whoever finds the user after a crash.
        let mut comment =
            to_wide("Made by hcs-rs for a host-process container. Can be deleted if none runs.");
        let information = USER_INFO_1 {
            usri1_name: name_wide.as_mut_ptr(),
            usri1_password: password_wide.as_mut_ptr(),
            usri1_comment: comment.as_mut_ptr(),
            usri1_priv: USER_PRIV_USER,
            usri1_flags: UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
            ..USER_INFO_1::default()
        };
        // SAFETY: level 1 takes a `USER_INFO_1`, whose strings live across
        // the call.
        let code = unsafe {
            NetUserAdd(
                core::ptr::null(),
                1,
                (&raw const information).cast(),
                core::ptr::null_mut(),
            )
        };
        check_win32(code, || format!("could not create the user {name}"))?;
        let mut account = Self {
            token: None,
            temporary: Some(name.clone()),
        };

        let member = LOCALGROUP_MEMBERS_INFO_3 {
            lgrmi3_domainandname: name_wide.as_mut_ptr(),
        };
        let group_arg = WideArg::new(group)?;
        // SAFETY: level 3 takes a `LOCALGROUP_MEMBERS_INFO_3`, whose string
        // lives across the call.
        let code = unsafe {
            NetLocalGroupAddMembers(
                core::ptr::null(),
                group_arg.as_ptr(),
                3,
                (&raw const member).cast(),
                1,
            )
        };
        check_win32(code, || format!("could not add {name} to {group}"))?;
        let token = log_on(&name, ".", Some(&password), LOGON32_LOGON_INTERACTIVE)?;
        account.token = Some(full_token(token)?);
        Ok(account)
    }

    /// The token to start processes with, if not this program's.
    pub(super) fn token(&self) -> Option<HANDLE> {
        self.token.as_ref().map(AsRawHandle::as_raw_handle)
    }

    /// Runs `work` with a token of the user.
    pub(super) fn with_token<T>(&self, work: impl FnOnce(HANDLE) -> Result<T>) -> Result<T> {
        if let Some(token) = self.token() {
            return work(token);
        }
        let mut token = core::ptr::null_mut();
        let access = TOKEN_QUERY | TOKEN_DUPLICATE;
        // SAFETY: the pseudo handle needs no closing, and the output is valid.
        check_bool(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) })?;
        // SAFETY: the call returned a new handle, which nothing else owns.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        work(token.as_raw_handle())
    }

    /// Deletes the user if it was made for the container.
    pub(super) fn delete(&mut self) -> Result<()> {
        let Some(name) = self.temporary.take() else {
            return Ok(());
        };
        let name_arg = WideArg::new(&name)?;
        // SAFETY: the name lives across the call.
        let code = unsafe { NetUserDel(core::ptr::null(), name_arg.as_ptr()) };
        check_win32(code, || format!("could not delete the user {name}"))
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        let _ = self.delete();
    }
}
