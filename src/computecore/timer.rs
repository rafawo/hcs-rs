// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Waiting for a time, in async code.

use core::ffi::c_void;
use std::time::Duration;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolTimer, CreateThreadpoolTimer, PTP_CALLBACK_INSTANCE, PTP_TIMER,
    SetThreadpoolTimer,
};

use crate::sync::Promise;

/// Resolves after `time`. No thread waits for that. Dropping the future
/// doesn't stop the timer, which then does nothing.
pub(crate) async fn sleep(time: Duration) {
    unsafe extern "system" fn ring(
        _: PTP_CALLBACK_INSTANCE,
        context: *mut c_void,
        timer: PTP_TIMER,
    ) {
        // SAFETY: the pointer comes from `Box::into_raw` below, and the
        // timer rings once.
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::computecore::block_on;
    use crate::sync::detach;

    #[test]
    fn many_sleep_at_the_same_time() {
        let time = Duration::from_millis(300);
        let start = Instant::now();
        // More than the program's pool has threads.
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
