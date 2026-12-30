// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Awaiting HCS calls, with any async runtime.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Wake;
use std::thread::Thread;
use std::time::Instant;

use winerror_rs::Result;

use super::operation::{Operation, ProcessInfo};

/// An HCS call in progress, to await. It resolves to the call's result
/// document, or to its error, as [`Operation::result`] returns them.
///
/// HCS wakes the task from one of its own threads, so this works with any
/// async runtime, and needs none in particular. The `*_async` methods cover
/// the common calls; use this for any other call that takes an operation,
/// or to cancel one:
///
/// ```no_run
/// # async fn example() -> winerror_rs::Result<()> {
/// use hcs_rs::computecore::{ComputeSystem, OperationFuture};
///
/// let system = ComputeSystem::open("my-vm")?;
/// let save = OperationFuture::start(|operation| system.save_with(operation, None))?;
/// // `save.operation().cancel()` would ask HCS to cancel it.
/// save.await?;
/// # Ok(())
/// # }
/// ```
///
/// Dropping the future stops waiting. It doesn't cancel the call.
#[must_use = "the result is only known once the future is awaited"]
pub struct OperationFuture {
    operation: Operation,
    completed: Arc<Mutex<Completed>>,
}

#[derive(Default)]
struct Completed {
    done: bool,
    waker: Option<Waker>,
}

fn lock(completed: &Mutex<Completed>) -> MutexGuard<'_, Completed> {
    completed.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OperationFuture {
    /// Runs `call`, which must start one HCS call on the operation it gets.
    /// The call is already running when this returns.
    pub fn start(call: impl FnOnce(&Operation) -> Result<()>) -> Result<Self> {
        let completed = Arc::new(Mutex::new(Completed::default()));
        let shared = Arc::clone(&completed);
        let operation = Operation::with_completion(move |_| {
            let waker = {
                let mut completed = lock(&shared);
                completed.done = true;
                completed.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        })?;
        call(&operation)?;
        Ok(Self {
            operation,
            completed,
        })
    }

    /// The operation being awaited.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }

    /// Waits as the future does, and also returns the process the call
    /// started or described.
    pub async fn with_process_info(self) -> Result<(ProcessInfo, String)> {
        core::future::poll_fn(|context| self.poll_done(context)).await;
        self.operation.result_with_process_info()
    }

    fn poll_done(&self, context: &mut Context<'_>) -> Poll<()> {
        let mut completed = lock(&self.completed);
        if completed.done {
            return Poll::Ready(());
        }
        completed.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

impl Future for OperationFuture {
    type Output = Result<String>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        self.poll_done(context).map(|()| self.operation.result())
    }
}

impl fmt::Debug for OperationFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationFuture")
            .field("operation", &self.operation)
            .field("done", &lock(&self.completed).done)
            .finish()
    }
}

/// Blocks this thread until `future` is ready.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    match block_on_until(future, None) {
        Some(output) => output,
        None => unreachable!("there is no deadline"),
    }
}

/// Blocks this thread until `future` is ready, or gives up with `None` at
/// `deadline`.
pub(crate) fn block_on_until<F: Future>(future: F, deadline: Option<Instant>) -> Option<F::Output> {
    struct Unpark(Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = core::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return Some(output);
        }
        match deadline {
            None => std::thread::park(),
            Some(deadline) => {
                let left = deadline.checked_duration_since(Instant::now())?;
                std::thread::park_timeout(left);
            }
        }
    }
}
