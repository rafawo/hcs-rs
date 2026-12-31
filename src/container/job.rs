// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The job object that a process-isolated container's processes are in.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, RtlNtStatusToDosError, UNICODE_STRING};
use windows_sys::Win32::System::JobObjects::{
    JobObjectGroupInformationEx, SetInformationJobObject,
};
use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
use winerror_rs::{Error, Result};

use crate::dll::{Dll, dll_functions};

const JOB_OBJECT_QUERY: u32 = 4;
const JOB_OBJECT_SET_ATTRIBUTES: u32 = 2;

static NTDLL: Dll = Dll::new("ntdll.dll", "Windows");

dll_functions! {
    undeclared from NTDLL;

    fn NtOpenJobObject(handle: *mut HANDLE, access: u32, attributes: *const OBJECT_ATTRIBUTES) -> NTSTATUS;
}

pub(super) struct ContainerJob(OwnedHandle);

impl ContainerJob {
    /// Opens the job object HCS made for the container `id`. Only the system
    /// account can.
    pub(super) fn open(id: &str) -> Result<Self> {
        let mut name: Vec<u16> = format!(r"\Container_{id}").encode_utf16().collect();
        let bytes = size_of_val(name.as_slice());
        let name = UNICODE_STRING {
            Length: bytes as u16,
            MaximumLength: bytes as u16,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            ObjectName: &name,
            ..OBJECT_ATTRIBUTES::default()
        };
        let mut handle: HANDLE = core::ptr::null_mut();
        let access = JOB_OBJECT_QUERY | JOB_OBJECT_SET_ATTRIBUTES;
        // SAFETY: the name's buffer and the attributes live across the call,
        // and `handle` is a valid output.
        let status = unsafe { NtOpenJobObject(&mut handle, access, &attributes) }?;
        if status < 0 {
            // SAFETY: the function only converts a number.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(Error::from_win32(code).set_detail(format!(
                "could not open the job object of container {id}, which only the system account can"
            )));
        }
        // SAFETY: the call returned a new handle, which nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    /// Keeps the job's processes on some of the processors: a group and a
    /// mask of the processors in it, for each group.
    pub(super) fn set_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        let affinities: Vec<_> = processors
            .iter()
            .map(|&(group, mask)| GROUP_AFFINITY {
                Mask: mask as usize,
                Group: group,
                ..GROUP_AFFINITY::default()
            })
            .collect();
        // SAFETY: the handle is open, and the buffer has the size that is
        // passed with it.
        let done = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectGroupInformationEx,
                affinities.as_ptr().cast(),
                size_of_val(affinities.as_slice()) as u32,
            )
        };
        if done == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}
