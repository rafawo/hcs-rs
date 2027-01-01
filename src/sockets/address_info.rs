// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`ContainerAddress`].

use core::ptr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::GUID;
use winerror_rs::{Error, Result};
use winutils_rs::guid::Guid;

use crate::ffi::{WideArg, check_bool};

/// Windows doesn't document this, nor [`AddressInfo`]: they are from
/// hcsshim's `internal/hvsocket`.
const UPDATE_ADDRESS_INFO: u32 = 0x0021_c004;

/// The address is of something in the VM, and not of the VM itself.
const IN_VM: u32 = 1;

#[repr(C)]
struct AddressInfo {
    system: GUID,
    vm: GUID,
    silo: GUID,
    flags: u32,
}

/// Tells Windows which VM a container is in, so that Hyper-V sockets on the
/// host find it by its own ID. That lasts until this is dropped.
#[derive(Debug)]
pub(crate) struct ContainerAddress(#[expect(dead_code, reason = "only kept open")] OwnedHandle);

impl ContainerAddress {
    pub(crate) fn new(container: Guid, vm: Guid) -> Result<Self> {
        let path = WideArg::new(&format!(r"\\.\HvSocketSystem\AddressInfo\{{{container}}}"))?;
        // SAFETY: `path` is NUL-terminated, and the other pointers are
        // optional.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                CREATE_NEW,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(Error::from_last_error());
        }
        // SAFETY: the handle is new and owned by nobody else.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let info = AddressInfo {
            system: GUID::from_u128(container.to_u128()),
            vm: GUID::from_u128(vm.to_u128()),
            silo: GUID::from_u128(0),
            flags: IN_VM,
        };
        let mut returned = 0;
        // SAFETY: the handle is open, `info` has the size passed, and there
        // is no output.
        check_bool(unsafe {
            DeviceIoControl(
                handle.as_raw_handle(),
                UPDATE_ADDRESS_INFO,
                (&raw const info).cast(),
                size_of::<AddressInfo>() as u32,
                ptr::null_mut(),
                0,
                &mut returned,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(handle))
    }
}
