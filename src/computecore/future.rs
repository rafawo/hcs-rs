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

use super::blocking::run_blocking;
use super::operation::{Operation, ProcessInfo};
use crate::sync::{Promise, Wait, poll_with};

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
/// `start` makes the call on this thread. [Some calls](super#async) only return
/// once most of their work is done.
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

/// Makes an HCS call that may take its time to return, as [`run_blocking`] runs
/// it, also if this is dropped meanwhile. Gives what the call returned with the
/// future for its result.
pub(crate) async fn start_blocking<T: Send + 'static>(
    call: impl FnOnce(&Operation) -> Result<T> + Send + 'static,
) -> Result<(OperationFuture, T)> {
    run_blocking(|| start_with(call)).await
}

/// [`start_blocking`] for a call on the handle of `target`. The future doesn't
/// need that any more.
///
/// `shared` is another value with the same handle, which then stays open until
/// the call has returned. There is none if the handle is somebody else's, who
/// may close it as soon as the future is gone. So this makes the call itself.
pub(crate) fn start_on<S, T, F>(
    target: &S,
    shared: Option<S>,
    call: F,
) -> impl Future<Output = Result<(OperationFuture, T)>> + Send + use<S, T, F>
where
    S: Send + 'static,
    T: Send + 'static,
    F: FnOnce(&S, &Operation) -> Result<T> + Send + 'static,
{
    let started = match shared {
        Some(shared) => Err((shared, call)),
        None => Ok(start_with(|operation| call(target, operation))),
    };
    async {
        match started {
            Ok(started) => started,
            Err((shared, call)) => start_blocking(move |operation| call(&shared, operation)).await,
        }
    }
}

/// [`start_on`] with the result of the call, which returns nothing else.
pub(crate) fn call_on<S, F>(
    target: &S,
    shared: Option<S>,
    call: F,
) -> impl Future<Output = Result<String>> + Send + use<S, F>
where
    S: Send + 'static,
    F: FnOnce(&S, &Operation) -> Result<()> + Send + 'static,
{
    let started = start_on(target, shared, call);
    async { started.await?.0.await }
}

/// [`OperationFuture::start`] for a call that returns something.
fn start_with<T>(call: impl FnOnce(&Operation) -> Result<T>) -> Result<(OperationFuture, T)> {
    let mut value = None;
    let started = OperationFuture::start(|operation| {
        value = Some(call(operation)?);
        Ok(())
    })?;
    Ok((started, value.expect("the call was made")))
}

/// Blocks this thread until `future` is ready.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    match block_on_until(future, None) {
        Some(output) => output,
        None => unreachable!("there is no deadline"),
    }
}

/// Blocks this thread until `future` is ready, or gives up with `None` at
/// `deadline`. So with a deadline, the future itself [must not
/// block](may_block).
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
    let mut poll = || poll_with(deadline.is_none(), || future.as_mut().poll(&mut context));
    let mut is_over = false;
    loop {
        if let Poll::Ready(output) = poll() {
            return Some(output);
        }
        if is_over {
            return None;
        }
        loop {
            let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            // This counts even if the future wakes itself again and again. There is
            // one more look then, as the value may have come just now.
            is_over = left.is_some_and(|left| left.is_zero());
            if task.1.swap(false, Ordering::Acquire) || is_over {
                break;
            }
            match left {
                None => std::thread::park(),
                Some(left) => std::thread::park_timeout(left),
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

    #[test]
    fn a_deadline_also_ends_what_wakes_itself() {
        let busy = core::future::poll_fn(|context| {
            context.waker().wake_by_ref();
            Poll::<()>::Pending
        });
        let limit = Duration::from_millis(50);
        let start = Instant::now();
        assert_eq!(block_on_until(busy, Some(start + limit)), None);
        assert!(start.elapsed() >= limit);

        // Without any time left, a value that is there still counts.
        let mut polls = 0;
        let second = core::future::poll_fn(|_| {
            polls += 1;
            if polls == 2 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        assert_eq!(block_on_until(second, Some(start)), Some(()));
    }
}
