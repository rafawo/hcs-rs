// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Turns to change the access lists of files.
//!
//! Windows reads a list, and writes it back with the change. So if two threads or
//! programs change the list of a file at the same time, one of them fails, or its
//! change gets lost.

use core::ptr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateMutexExW, MUTEX_MODIFY_STATE, ReleaseMutex, SYNCHRONIZATION_SYNCHRONIZE,
    WaitForSingleObject,
};
use winutils_rs::wide;

use crate::sync::lock;

/// The mutex of all programs that use this crate.
const NAME: &str = r"Global\hcs-rs-access-lists";

/// How long to wait for the other programs, in milliseconds. After that, this one
/// goes on without them: any user can make a mutex with this name, and keep it.
const LIMIT: u32 = 10_000;

/// This thread's turn to change access lists, which ends when this is dropped.
pub(crate) struct Turn {
    /// The mutex, if this thread has it.
    mutex: Option<OwnedHandle>,
    /// This also keeps the turn on its thread, the only one that can release the
    /// mutex.
    _threads: MutexGuard<'static, ()>,
}

impl Turn {
    /// Waits for the other threads, and for the other programs.
    pub(crate) fn wait() -> Self {
        static THREADS: Mutex<()> = Mutex::new(());
        let threads = lock(&THREADS);
        Self {
            mutex: mutex(),
            _threads: threads,
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(mutex) = &self.mutex {
            // SAFETY: the handle is open.
            unsafe { ReleaseMutex(mutex.as_raw_handle()) };
        }
    }
}

/// Takes the mutex, unless another user keeps this program from that.
fn mutex() -> Option<OwnedHandle> {
    let name = wide::to_wide(NAME);
    let access = SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE;
    // SAFETY: the name is NUL-terminated.
    let mutex = unsafe { CreateMutexExW(ptr::null(), name.as_ptr(), 0, access) };
    if mutex.is_null() {
        return None;
    }
    // SAFETY: the handle is new, and nobody else has it.
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    // SAFETY: the handle is open.
    let waited = unsafe { WaitForSingleObject(mutex.as_raw_handle(), LIMIT) };
    // Windows gives it away as abandoned if a program ended in its turn.
    matches!(waited, WAIT_OBJECT_0 | WAIT_ABANDONED).then_some(mutex)
}
