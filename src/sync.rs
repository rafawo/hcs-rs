// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What the callbacks of Windows and the futures that wait for them share.

#![allow(dead_code, reason = "not every feature needs all of them")]

use core::cell::Cell;
use core::ffi::c_void;
use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Wake;

/// Locks `mutex`, also after a panic: nothing here is left half changed by
/// one.
pub(crate) fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps other threads from changing the access lists of files meanwhile.
/// Windows reads a list and writes it back with the change, so of two changes to
/// one file at the same time, one fails or gets lost.
pub(crate) fn lock_access_lists() -> MutexGuard<'static, ()> {
    static CHANGES: Mutex<()> = Mutex::new(());
    lock(&CHANGES)
}

/// Keeps other threads from attaching the storage filter of a layer meanwhile.
/// Windows sometimes times out if several do at once, which is why hcsshim lets
/// only one do it too.
pub(crate) fn lock_layer_filters() -> MutexGuard<'static, ()> {
    static ATTACHING: Mutex<()> = Mutex::new(());
    lock(&ATTACHING)
}

/// The live callbacks of one kind. Windows gets the key of a callback as its
/// context, never a pointer, so a call that arrives after the callback was
/// removed finds nothing and is ignored.
pub(crate) struct Registry<T> {
    live: Mutex<BTreeMap<usize, Arc<T>>>,
    next: AtomicUsize,
}

impl<T> Registry<T> {
    pub(crate) const fn new() -> Self {
        Self {
            live: Mutex::new(BTreeMap::new()),
            next: AtomicUsize::new(1),
        }
    }

    /// Adds a callback, until the returned value is dropped.
    pub(crate) fn register(&'static self, callback: T) -> Registration<T> {
        let key = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.live).insert(key, Arc::new(callback));
        Registration {
            registry: self,
            key,
        }
    }

    /// The callback for which Windows passed `context`.
    pub(crate) fn get(&self, context: *const c_void) -> Option<Arc<T>> {
        lock(&self.live).get(&(context as usize)).cloned()
    }

    /// Removes the callback for which Windows passed `context`, because this
    /// was its last call.
    pub(crate) fn take(&self, context: *const c_void) -> Option<Arc<T>> {
        // The caller drops it after the lock is released: a callback may own
        // something that removes another one when it is dropped.
        lock(&self.live).remove(&(context as usize))
    }
}

/// A callback in a [`Registry`]. Dropping this removes it.
pub(crate) struct Registration<T: 'static> {
    registry: &'static Registry<T>,
    key: usize,
}

impl<T> Registration<T> {
    /// The context to give Windows with the callback.
    pub(crate) fn context(&self) -> *const c_void {
        self.key as *const c_void
    }

    /// Leaves the callback in the registry, until its last call takes it out.
    pub(crate) fn keep(self) {
        core::mem::forget(self);
    }
}

impl<T> Drop for Registration<T> {
    fn drop(&mut self) {
        drop(self.registry.take(self.context()));
    }
}

enum State<T> {
    /// The tasks to wake, by the key of their [`Wait`].
    Waiting(BTreeMap<usize, Waker>, usize),
    Done(T),
}

/// A value that arrives later, and can be waited for by any number of tasks.
/// Clones share it.
pub(crate) struct Promise<T>(Arc<Mutex<State<T>>>);

impl<T> Clone for Promise<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> fmt::Debug for Promise<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Promise")
    }
}

impl<T> Promise<T> {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(State::Waiting(BTreeMap::new(), 0))))
    }

    /// Wakes every task that waits. Only the first value counts.
    pub(crate) fn set(&self, value: T) {
        let wakers = {
            let mut state = lock(&self.0);
            match &mut *state {
                State::Done(_) => return,
                State::Waiting(wakers, _) => {
                    let wakers = core::mem::take(wakers);
                    *state = State::Done(value);
                    wakers
                }
            }
        };
        wakers.into_values().for_each(Waker::wake);
    }

    pub(crate) fn is_set(&self) -> bool {
        matches!(*lock(&self.0), State::Done(_))
    }

    /// Resolves to the value. Each task that waits needs its own.
    pub(crate) fn wait(&self) -> Wait<T> {
        Wait {
            promise: self.clone(),
            key: None,
        }
    }
}

/// Resolves to the value of a [`Promise`]. Dropping it stops waiting.
pub(crate) struct Wait<T> {
    promise: Promise<T>,
    /// Finds the waker, once there is one.
    key: Option<usize>,
}

impl<T> Wait<T> {
    pub(crate) fn is_ready(&self) -> bool {
        self.promise.is_set()
    }
}

impl<T: Clone> Future for Wait<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        // Dropped after the lock is released: a waker may own a task that
        // waits here too.
        let _replaced;
        let mut state = lock(&this.promise.0);
        match &mut *state {
            State::Done(value) => Poll::Ready(value.clone()),
            State::Waiting(wakers, next) => {
                let key = *this.key.get_or_insert_with(|| {
                    *next += 1;
                    *next
                });
                _replaced = wakers.insert(key, context.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl<T> Drop for Wait<T> {
    fn drop(&mut self) {
        let Some(key) = self.key else { return };
        let waker = match &mut *lock(&self.promise.0) {
            State::Waiting(wakers, _) => wakers.remove(&key),
            State::Done(_) => None,
        };
        // Only now that the lock is released, as in `poll`.
        drop(waker);
    }
}

/// Resolves to what the future that is ready first resolves to, or to what
/// `first` does if both are.
pub(crate) async fn race<T>(first: impl Future<Output = T>, second: impl Future<Output = T>) -> T {
    let mut first = pin!(first);
    let mut second = pin!(second);
    poll_fn(|context| match first.as_mut().poll(context) {
        Poll::Pending => second.as_mut().poll(context),
        ready => ready,
    })
    .await
}

thread_local! {
    static MAY_BLOCK: Cell<bool> = const { Cell::new(false) };
}

/// Whether the future that is being polled may block this thread, because a
/// blocking function without a time limit waits for it here. An async runtime
/// has other tasks for its threads, and a callback of Windows has to return.
pub(crate) fn may_block() -> bool {
    MAY_BLOCK.get()
}

/// Calls `poll`, which polls a future that [`may_block`] this thread or not.
pub(crate) fn poll_with<T>(may_block: bool, poll: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MAY_BLOCK.set(self.0);
        }
    }
    let _restore = Restore(MAY_BLOCK.replace(may_block));
    poll()
}

/// Runs `future` in the background, without a runtime or a thread for it:
/// whoever wakes it polls it. It must not block, as that can be a callback of
/// Windows.
pub(crate) fn detach(future: impl Future<Output = ()> + Send + 'static) {
    let task = Detached {
        future: Mutex::new(Some(Box::pin(future))),
        wakes: AtomicUsize::new(0),
    };
    Arc::new(task).wake();
}

/// A future that runs in the background.
struct Detached {
    /// `None` once it is done.
    future: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
    /// How often it was woken since whoever polls it began to.
    wakes: AtomicUsize,
}

impl Wake for Detached {
    fn wake(self: Arc<Self>) {
        // Whoever polls it now does so again because of this. Waiting for them
        // instead would never end if the future wakes itself.
        if self.wakes.fetch_add(1, Ordering::AcqRel) != 0 {
            return;
        }
        let waker = Waker::from(Arc::clone(&self));
        let mut context = Context::from_waker(&waker);
        loop {
            let seen = self.wakes.load(Ordering::Acquire);
            {
                let mut future = lock(&self.future);
                let done = future.as_mut().is_some_and(|future| {
                    poll_with(false, || future.as_mut().poll(&mut context)).is_ready()
                });
                if done {
                    *future = None;
                }
            }
            if self.wakes.fetch_sub(seen, Ordering::AcqRel) == seen {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_callback_may_remove_another() {
        struct Callback(#[allow(dead_code)] Option<Registration<Callback>>);
        static REGISTRY: Registry<Callback> = Registry::new();
        let inner = REGISTRY.register(Callback(None));
        let context = inner.context();
        let outer = REGISTRY.register(Callback(Some(inner)));
        assert!(REGISTRY.get(context).is_some());
        drop(outer);
        assert!(REGISTRY.get(context).is_none());
    }

    #[test]
    fn a_kept_callback_goes_with_its_last_call() {
        static REGISTRY: Registry<Arc<()>> = Registry::new();
        let captured = Arc::new(());
        let registration = REGISTRY.register(Arc::clone(&captured));
        let context = registration.context();
        registration.keep();
        assert!(REGISTRY.get(context).is_some());
        drop(REGISTRY.take(context));
        assert!(REGISTRY.take(context).is_none());
        assert_eq!(Arc::strong_count(&captured), 1);
    }

    #[test]
    fn a_promise_keeps_the_first_value() {
        let promise = Promise::new();
        let mut task = Context::from_waker(Waker::noop());
        let mut wait = pin!(promise.wait());
        assert!(wait.as_mut().poll(&mut task).is_pending());
        promise.set(1);
        promise.set(2);
        assert!(promise.is_set());
        assert_eq!(wait.poll(&mut task), Poll::Ready(1));
        assert_eq!(pin!(promise.wait()).poll(&mut task), Poll::Ready(1));
    }

    /// Counts how often it was woken.
    #[derive(Default)]
    struct Task(AtomicUsize);

    impl Wake for Task {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_promise_wakes_whoever_still_waits() {
        let promise = Promise::new();
        let task = Arc::new(Task::default());
        let waker = Waker::from(Arc::clone(&task));
        let mut context = Context::from_waker(&waker);
        let idle = Arc::strong_count(&task);
        let mut waits = [promise.wait(), promise.wait()];
        for wait in &mut waits {
            for _ in 0..2 {
                assert!(Pin::new(&mut *wait).poll(&mut context).is_pending());
            }
        }
        assert_eq!(Arc::strong_count(&task), idle + 2);
        let [left, stopped] = waits;
        drop(stopped);
        assert_eq!(Arc::strong_count(&task), idle + 1);
        promise.set(());
        assert_eq!(task.0.load(Ordering::Relaxed), 1);
        assert_eq!(Arc::strong_count(&task), idle);
        assert!(left.is_ready());
    }

    #[test]
    fn a_race_ends_with_the_first() {
        let [first, second] = [Promise::new(), Promise::new()];
        let mut task = Context::from_waker(Waker::noop());
        let mut raced = pin!(race(first.wait(), second.wait()));
        assert!(raced.as_mut().poll(&mut task).is_pending());
        second.set(2);
        assert_eq!(raced.poll(&mut task), Poll::Ready(2));
        first.set(1);
        let both = pin!(race(first.wait(), second.wait()));
        assert_eq!(both.poll(&mut task), Poll::Ready(1));
    }

    #[test]
    fn who_polls_says_whether_to_block() {
        assert!(!may_block());
        poll_with(true, || {
            assert!(may_block());
            let (sender, in_background) = std::sync::mpsc::channel();
            detach(async move { sender.send(may_block()).unwrap() });
            assert_eq!(in_background.try_recv(), Ok(false));
            let panicked = std::panic::catch_unwind(|| poll_with(false, || panic!("on purpose")));
            assert!(panicked.is_err());
            assert!(may_block());
        });
        assert!(!may_block());
    }

    #[test]
    fn a_detached_future_runs_where_it_is_woken() {
        let [first, second, done] = [Promise::new(), Promise::new(), Promise::new()];
        let waits = [first.wait(), second.wait()];
        let owned = Arc::new(());
        let (held, finished) = (Arc::clone(&owned), done.clone());
        detach(async move {
            let _held = held;
            for wait in waits {
                wait.await;
            }
            finished.set(());
        });
        first.set(());
        assert!(!done.is_set());
        std::thread::spawn(move || second.set(())).join().unwrap();
        assert!(done.is_set());
        // What it owned went with it.
        assert_eq!(Arc::strong_count(&owned), 1);
    }

    #[test]
    fn a_detached_future_can_wake_itself() {
        let polls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&polls);
        detach(poll_fn(move |context| {
            if count.fetch_add(1, Ordering::Relaxed) == 3 {
                return Poll::Ready(());
            }
            context.waker().wake_by_ref();
            Poll::Pending
        }));
        assert_eq!(polls.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn a_detached_future_misses_no_wake_up() {
        const THREADS: usize = 4;
        for _ in 0..1000 {
            let woken = Arc::new(AtomicUsize::new(0));
            let waker = Arc::new(Mutex::new(None));
            let done = Promise::new();
            let (count, slot, finished) = (Arc::clone(&woken), Arc::clone(&waker), done.clone());
            detach(poll_fn(move |context| {
                lock(&slot).get_or_insert_with(|| context.waker().clone());
                let woken = count.load(Ordering::Relaxed);
                // Others may wake it between this and the end of the poll.
                std::thread::yield_now();
                if woken < THREADS {
                    return Poll::Pending;
                }
                finished.set(());
                Poll::Ready(())
            }));
            let waker: Waker = lock(&waker).take().unwrap();
            std::thread::scope(|scope| {
                for _ in 0..THREADS {
                    scope.spawn(|| {
                        woken.fetch_add(1, Ordering::Relaxed);
                        waker.wake_by_ref();
                    });
                }
            });
            assert!(done.is_set());
        }
    }
}
