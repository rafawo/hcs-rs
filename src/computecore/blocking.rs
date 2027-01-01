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
#[cfg(feature = "containers")]
use std::time::Duration;

#[cfg(feature = "containers")]
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{
    CallbackMayRunLong, PTP_CALLBACK_INSTANCE, TrySubmitThreadpoolCallback,
};
#[cfg(feature = "containers")]
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolTimer, CreateThreadpoolTimer, PTP_TIMER, SetThreadpoolTimer,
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

/// Resolves after `time`. No thread waits for that. Dropping the future doesn't
/// stop the timer, which then does nothing.
#[cfg(feature = "containers")]
pub(crate) async fn sleep(time: Duration) {
    unsafe extern "system" fn ring(
        _: PTP_CALLBACK_INSTANCE,
        context: *mut c_void,
        timer: PTP_TIMER,
    ) {
        // SAFETY: the pointer comes from `Box::into_raw` below, and the timer
        // rings once.
        let over = unsafe { Box::from_raw(context.cast::<Promise<()>>()) };
        // SAFETY: nobody else has the timer. Windows frees it after this.
        unsafe { CloseThreadpoolTimer(timer) };
        over.set(());
    }

    let over = Promise::<()>::new();
    {
        let context = Box::into_raw(Box::new(over.clone()));
        // SAFETY: `ring` takes the pointer back.
        let timer = unsafe { CreateThreadpoolTimer(Some(ring), context.cast(), core::ptr::null()) };
        if timer == 0 {
            // SAFETY: `ring` won't be called, so the pointer is ours again.
            drop(unsafe { Box::from_raw(context) });
            return std::thread::sleep(time);
        }
        // In units of 100 ns. A negative time counts from now.
        let due = -i64::try_from(time.as_nanos() / 100).unwrap_or(i64::MAX);
        let due = FILETIME {
            dwLowDateTime: due as u32,
            dwHighDateTime: (due >> 32) as u32,
        };
        // SAFETY: the timer is open until it rings.
        unsafe { SetThreadpoolTimer(timer, &due, 0, 0) };
    }
    over.wait().await;
}

/// Drops `value` on another thread, for what may run in a callback of HCS and
/// has a handle of it.
#[cfg(feature = "containers")]
pub(crate) async fn drop_on_pool(value: impl Send + 'static) {
    let drop_value = move || {
        drop(value);
        Ok(())
    };
    let _ = on_pool(drop_value).await;
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::computecore::block_on;
    use crate::sync::detach;

    #[test]
    fn many_sleep_at_the_same_time() {
        let time = Duration::from_millis(300);
        let start = Instant::now();
        // More than the pool has threads.
        let sleeping: Vec<_> = (0..1000)
            .map(|_| {
                let awake = Promise::new();
                let wake = awake.clone();
                detach(async move {
                    sleep(time).await;
                    wake.set(start.elapsed());
                });
                awake
            })
            .collect();
        // Windows's clock for timers ticks every 16 ms at most.
        let tick = Duration::from_millis(16);
        for awake in sleeping {
            let slept = block_on(awake.wait());
            assert!(slept + tick >= time, "{slept:?}");
        }
    }
}
