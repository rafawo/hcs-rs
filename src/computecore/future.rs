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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Wake;
use std::thread::Thread;
use std::time::Instant;

use winerror_rs::{Result, codes};

use super::operation::{Operation, ProcessInfo};
use crate::sync::{Promise, Wait};

/// An HCS call in progress, to await. It resolves to the call's result
/// document, or to its error, as [`Operation::result`] returns them.
///
/// HCS wakes the task from one of its own threads, so this works with any
/// async runtime, and needs none in particular. The `*_async` methods cover
/// the common calls; use this for any other call that takes an operation:
///
/// ```no_run
/// # async fn example() -> hcs_rs::Result<()> {
/// use hcs_rs::computecore::{ComputeSystem, OperationFuture};
///
/// let system = ComputeSystem::open("my-vm")?;
/// let save = OperationFuture::start(|operation| system.save_with(operation, None))?;
/// save.await?;
/// # Ok(())
/// # }
/// ```
///
/// Dropping the future stops waiting. It doesn't cancel the call.
#[must_use = "the result is only known once the future is awaited"]
pub struct OperationFuture {
    operation: Operation,
    completed: Wait<()>,
}

impl OperationFuture {
    /// Runs `call`, which must start one HCS call on the operation it gets.
    /// The call is already running when this returns.
    pub fn start(call: impl FnOnce(&Operation) -> Result<()>) -> Result<Self> {
        let completed = Promise::new();
        let done = completed.clone();
        let operation = Operation::with_completion(move |_| done.set(()))?;
        call(&operation)?;
        // HCS may not call back about a call that is done already, and it never
        // does if `call` didn't start any.
        let pending = |error| codes::HCS_E_OPERATION_PENDING == error;
        if !operation.result().is_err_and(|error| pending(error.code())) {
            completed.set(());
        }
        Ok(Self {
            operation,
            completed: completed.wait(),
        })
    }

    /// The operation being awaited.
    pub fn operation(&self) -> &Operation {
        &self.operation
    }

    /// Waits as the future does, and also returns the process the call
    /// started or described.
    pub async fn with_process_info(self) -> Result<(ProcessInfo, String)> {
        self.completed.await;
        self.operation.result_with_process_info()
    }
}

impl Future for OperationFuture {
    type Output = Result<String>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.completed)
            .poll(context)
            .map(|()| self.operation.result())
    }
}

impl fmt::Debug for OperationFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationFuture")
            .field("operation", &self.operation)
            .field("done", &self.completed.is_ready())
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
    /// Remembers that it was woken: something else that blocks this thread, in
    /// the future itself, may use up the `unpark`.
    struct Task(Thread, AtomicBool);
    impl Wake for Task {
        fn wake(self: Arc<Self>) {
            self.1.store(true, Ordering::Release);
            self.0.unpark();
        }
    }
    let task = Arc::new(Task(std::thread::current(), AtomicBool::new(false)));
    let waker = Waker::from(Arc::clone(&task));
    let mut context = Context::from_waker(&waker);
    let mut future = core::pin::pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return Some(output);
        }
        while !task.1.swap(false, Ordering::Acquire) {
            match deadline {
                None => std::thread::park(),
                Some(deadline) => {
                    let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                        // One more look, as the value may have come just now.
                        return match future.as_mut().poll(&mut context) {
                            Poll::Ready(output) => Some(output),
                            Poll::Pending => None,
                        };
                    };
                    std::thread::park_timeout(left);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_wake_up_isnt_lost_to_something_that_blocks() {
        let [first, second] = [Promise::new(), Promise::new()];
        let (sets_first, sets_second) = (first.clone(), second.clone());
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            sets_first.set(());
            std::thread::sleep(Duration::from_millis(50));
            sets_second.set(());
        });
        let mut wait = first.wait();
        // In its first poll, it waits for the first value, and then blocks for
        // the second one. The first comes meanwhile.
        let future = core::future::poll_fn(|context| {
            let polled = Pin::new(&mut wait).poll(context);
            block_on(second.wait());
            polled
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        assert_eq!(block_on_until(future, Some(deadline)), Some(()));
        assert!(Instant::now() < deadline, "only the deadline woke it");
        setter.join().unwrap();
    }
}
