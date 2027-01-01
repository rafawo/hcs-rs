// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Calls that block, for async code.

use core::ffi::c_void;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::System::Threading::{
    CallbackMayRunLong, PTP_CALLBACK_INSTANCE, TrySubmitThreadpoolCallback,
};

use crate::sync::{Promise, lock};

/// Runs `work`, which blocks, on a thread of the Windows thread pool.
/// Dropping the future doesn't stop it.
pub(crate) async fn on_pool<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    type Job = Box<dyn FnOnce() + Send>;

    unsafe extern "system" fn run(instance: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
        // SAFETY: the pointer comes from `Box::into_raw` below, once.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        // SAFETY: the instance is the one of this callback.
        unsafe { CallbackMayRunLong(instance) };
        job();
    }

    let result = Arc::new(Mutex::new(None));
    let done = Promise::new();
    let (output, finished) = (Arc::clone(&result), done.clone());
    let job: Job = Box::new(move || {
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(io::Error::other("the blocking call panicked")));
        *lock(&output) = Some(result);
        finished.set(());
    });
    {
        let context = Box::into_raw(Box::new(job));
        // SAFETY: `run` takes the pointer back.
        if unsafe { TrySubmitThreadpoolCallback(Some(run), context.cast(), core::ptr::null()) } == 0
        {
            let error = io::Error::last_os_error();
            // SAFETY: `run` won't be called, so the pointer is ours again.
            drop(unsafe { Box::from_raw(context) });
            return Err(error);
        }
    }
    done.wait().await;
    let result = lock(&result).take();
    result.unwrap_or_else(|| unreachable!("it was set before `done`"))
}
