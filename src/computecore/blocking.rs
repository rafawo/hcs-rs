// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Calls that block, for async code.

use core::ffi::c_void;
use core::mem::ManuallyDrop;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::System::Threading::{
    CallbackMayRunLong, CreateThreadpool, PTP_CALLBACK_INSTANCE, PTP_POOL,
    SetThreadpoolThreadMaximum, TP_CALLBACK_ENVIRON_V3, TP_CALLBACK_PRIORITY_NORMAL,
    TrySubmitThreadpoolCallback,
};

use crate::sync::{Promise, lock, may_block};

/// Runs `work`, which blocks, where that disturbs nobody: on [another
/// thread](on_pool), or right here if [a blocking function](may_block) waits
/// for it. So that makes its calls with the rights of its caller, whom the
/// thread may impersonate.
pub(crate) async fn run_blocking<T: Send + 'static, E: From<io::Error> + Send + 'static>(
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E> {
    match may_block() {
        true => work(),
        false => on_pool(work).await,
    }
}

/// Runs `work`, which blocks, on a thread of a pool for such work. Dropping the
/// future doesn't stop it.
pub(crate) async fn on_pool<T: Send + 'static, E: From<io::Error> + Send + 'static>(
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E> {
    let result = Arc::new(Mutex::new(None));
    let done = Promise::new();
    let (output, finished) = (Arc::clone(&result), done.clone());
    let job = Box::new(move |instance| {
        // SAFETY: the instance is the one of this callback.
        unsafe { CallbackMayRunLong(instance) };
        let result = catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| Err(io::Error::other("the blocking call panicked").into()));
        *lock(&output) = Some(result);
        finished.set(());
    });
    submit(job).map_err(|(error, _)| error)?;
    done.wait().await;
    let result = lock(&result).take();
    result.unwrap_or_else(|| unreachable!("it was set before `done`"))
}

/// What a thread of the pool does. It must not panic.
pub(super) type Job = Box<dyn FnOnce(PTP_CALLBACK_INSTANCE) + Send>;

/// Has a thread of the pool run `job`. Gives it back if that isn't possible, which
/// only a lack of memory can cause.
pub(super) fn submit(job: Job) -> Result<(), (io::Error, Job)> {
    unsafe extern "system" fn run(instance: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
        // SAFETY: the pointer comes from `Box::into_raw` below, once.
        let job = unsafe { Box::from_raw(context.cast::<Job>()) };
        job(instance);
    }

    let pool = environment();
    let context = Box::into_raw(Box::new(job));
    // SAFETY: `run` takes the pointer back, and the pool stays open.
    if unsafe { TrySubmitThreadpoolCallback(Some(run), context.cast(), &pool) } == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: `run` won't be called, so the pointer is ours again.
        return Err((error, *unsafe { Box::from_raw(context) }));
    }
    Ok(())
}

/// Where [`submit`] runs its jobs. Every call to a paused VM can keep a thread
/// until the VM goes on. The program's own pool has 500 threads at most, which
/// others use too, so this is another one, with enough for all of them.
fn environment() -> TP_CALLBACK_ENVIRON_V3 {
    const THREADS: u32 = 10_000;
    static POOL: OnceLock<PTP_POOL> = OnceLock::new();
    let pool = *POOL.get_or_init(|| {
        // SAFETY: the parameter is reserved.
        let pool = unsafe { CreateThreadpool(core::ptr::null()) };
        // If it fails, 0 means the program's own pool.
        if pool != 0 {
            // SAFETY: nobody closes the pool.
            unsafe { SetThreadpoolThreadMaximum(pool, THREADS) };
        }
        pool
    });
    // What the header's `InitializeThreadpoolEnvironment` does.
    TP_CALLBACK_ENVIRON_V3 {
        Version: 3,
        Pool: pool,
        CallbackPriority: TP_CALLBACK_PRIORITY_NORMAL,
        Size: size_of::<TP_CALLBACK_ENVIRON_V3>() as u32,
        ..TP_CALLBACK_ENVIRON_V3::default()
    }
}

/// Drops `value` on another thread, for what may run in a callback of HCS and
/// has a handle of it. Without another thread, it stays.
pub(crate) async fn drop_on_pool(value: impl Send + 'static) {
    let value = ManuallyDrop::new(value);
    let drop_value = move || {
        drop(ManuallyDrop::into_inner(value));
        io::Result::Ok(())
    };
    let _ = on_pool(drop_value).await;
}

#[cfg(test)]
mod tests {
    use std::sync::{Condvar, mpsc};
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::computecore::{block_on, block_on_until};
    use crate::sync::detach;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn blocks_only_who_waits_without_a_limit() {
        async fn where_it_runs() -> ThreadId {
            let work = run_blocking(|| io::Result::Ok(thread::current().id()));
            work.await.unwrap()
        }

        let here = thread::current().id();
        assert_eq!(block_on(where_it_runs()), here);
        let limited = block_on_until(where_it_runs(), Some(Instant::now() + MINUTE));
        assert_ne!(limited.unwrap(), here);
        // What goes on in the background isn't what somebody waits for here.
        let (sender, found) = mpsc::channel();
        block_on(async {
            detach(async move { sender.send(where_it_runs().await).unwrap() });
        });
        assert_ne!(found.recv_timeout(MINUTE).unwrap(), here);
    }

    /// Each of these calls waits until all of them have begun.
    #[test]
    fn has_a_thread_for_every_call() {
        // More than the program's own pool has.
        const CALLS: usize = 600;
        let begun = Arc::new((Mutex::new(0), Condvar::new()));
        let (sender, counts) = mpsc::channel();
        for _ in 0..CALLS {
            let (begun, sender) = (Arc::clone(&begun), sender.clone());
            let call = move || {
                let (count, changed) = &*begun;
                let mut count = lock(count);
                *count += 1;
                changed.notify_all();
                let waited = changed.wait_timeout_while(count, MINUTE, |count| *count < CALLS);
                io::Result::Ok(*waited.unwrap().0)
            };
            detach(async move { sender.send(on_pool(call).await.unwrap()).unwrap() });
        }
        drop(sender);
        let counts: Vec<_> = counts.iter().collect();
        assert_eq!(counts, [CALLS; CALLS]);
    }

    #[test]
    fn a_panic_is_an_error() {
        let work = || -> io::Result<()> { panic!("on purpose") };
        let error = block_on(on_pool(work)).unwrap_err();
        assert!(error.to_string().contains("panicked"), "{error}");
    }
}
