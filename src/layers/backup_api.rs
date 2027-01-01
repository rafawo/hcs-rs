// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Backing up and restoring files with `BackupRead` and `BackupWrite`.

use core::ffi::c_void;
use core::ptr;
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};

use windows_sys::Win32::Storage::FileSystem::{BackupRead, BackupWrite};
use winerror_rs::{Error, Result};

// The portable backup module has its own copies of these.
const _: () = {
    use super::backup;
    use windows_sys::Win32::Storage::FileSystem as win32;

    assert!(backup::BACKUP_DATA == win32::BACKUP_DATA);
    assert!(backup::BACKUP_EA_DATA == win32::BACKUP_EA_DATA);
    assert!(backup::BACKUP_SECURITY_DATA == win32::BACKUP_SECURITY_DATA);
    assert!(backup::BACKUP_ALTERNATE_DATA == win32::BACKUP_ALTERNATE_DATA);
    assert!(backup::BACKUP_REPARSE_DATA == win32::BACKUP_REPARSE_DATA);
    assert!(backup::BACKUP_SPARSE_BLOCK == win32::BACKUP_SPARSE_BLOCK);
};

/// Restores backup stream records to a file with `BackupWrite`.
pub(crate) struct BackupStream {
    handle: OwnedHandle,
    context: *mut c_void,
    name: String,
    security: bool,
}

impl BackupStream {
    /// `name` is the entry's name, for errors. `security` is whether the
    /// security descriptor is restored too.
    pub(crate) fn new(handle: OwnedHandle, name: &str, security: bool) -> Self {
        Self {
            security,
            handle,
            context: ptr::null_mut(),
            name: name.to_owned(),
        }
    }

    pub(crate) fn handle(&self) -> &OwnedHandle {
        &self.handle
    }

    /// Writes the next bytes of the stream; `what` names the record they
    /// belong to, for errors.
    pub(crate) fn write(&mut self, mut bytes: &[u8], what: &str) -> Result<()> {
        while !bytes.is_empty() {
            let chunk = bytes.len().min(1 << 30);
            let mut written = 0u32;
            // SAFETY: the handle is open for writing, the buffer has `chunk`
            // bytes, and `context` is BackupWrite's own state for this file.
            if unsafe {
                BackupWrite(
                    self.handle.as_raw_handle(),
                    bytes.as_ptr(),
                    chunk as u32,
                    &mut written,
                    0,
                    self.security.into(),
                    &mut self.context,
                )
            } == 0
            {
                let error = Error::from_last_error();
                let what = format!("could not restore the {what} of {}", self.name);
                return Err(error.context(what));
            }
            if written == 0 {
                return Err(Error::with_detail(
                    winerror_rs::codes::E_FAIL,
                    "BackupWrite wrote nothing",
                ));
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

impl Drop for BackupStream {
    fn drop(&mut self) {
        if !self.context.is_null() {
            let mut written = 0u32;
            // SAFETY: a call with bAbort set frees BackupWrite's context.
            unsafe {
                BackupWrite(
                    self.handle.as_raw_handle(),
                    ptr::null(),
                    0,
                    &mut written,
                    1,
                    self.security.into(),
                    &mut self.context,
                )
            };
        }
    }
}

/// Reads a file as a backup stream with `BackupRead`.
pub(crate) struct FileBackup<'a> {
    handle: &'a OwnedHandle,
    context: *mut c_void,
    security: bool,
}

impl<'a> FileBackup<'a> {
    /// Starts a backup of `handle`, whose file pointer must be at the start
    /// of the file.
    pub(crate) fn new(handle: &'a OwnedHandle, security: bool) -> Self {
        Self {
            handle,
            context: ptr::null_mut(),
            security,
        }
    }
}

impl io::Read for FileBackup<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        // SAFETY: the handle is open for reading, the buffer is writable for
        // the length passed, and `context` is BackupRead's own state.
        let ok = unsafe {
            BackupRead(
                self.handle.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len().min(1 << 30) as u32,
                &mut read,
                0,
                self.security.into(),
                &mut self.context,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(read as usize)
    }
}

impl Drop for FileBackup<'_> {
    fn drop(&mut self) {
        if !self.context.is_null() {
            let mut read = 0u32;
            // SAFETY: a call with bAbort set frees BackupRead's context.
            unsafe {
                BackupRead(
                    self.handle.as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    &mut read,
                    1,
                    self.security.into(),
                    &mut self.context,
                )
            };
        }
    }
}
