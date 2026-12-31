// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What the callbacks of Windows and the futures that wait for them share.

#![allow(dead_code, reason = "not every feature needs all of them")]

use core::fmt;
use core::future::poll_fn;
use core::task::{Context, Poll, Waker};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, also after a panic: nothing here is left half changed by
/// one.
pub(crate) fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// Adds a callback, and returns its key.
    pub(crate) fn insert(&self, callback: T) -> usize {
        let key = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.live).insert(key, Arc::new(callback));
        key
    }

    pub(crate) fn get(&self, key: usize) -> Option<Arc<T>> {
        lock(&self.live).get(&key).cloned()
    }

    pub(crate) fn remove(&self, key: usize) {
        let removed = lock(&self.live).remove(&key);
        // Only now that the lock is released: the callback may own something
        // that removes another callback when it is dropped.
        drop(removed);
    }
}

enum State<T> {
    Waiting(Vec<Waker>),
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
        Self(Arc::new(Mutex::new(State::Waiting(Vec::new()))))
    }

    /// Wakes every task that waits. Only the first value counts.
    pub(crate) fn set(&self, value: T) {
        let wakers = {
            let mut state = lock(&self.0);
            match &mut *state {
                State::Done(_) => return,
                State::Waiting(wakers) => {
                    let wakers = core::mem::take(wakers);
                    *state = State::Done(value);
                    wakers
                }
            }
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    pub(crate) fn is_set(&self) -> bool {
        matches!(*lock(&self.0), State::Done(_))
    }
}

impl<T: Clone> Promise<T> {
    pub(crate) fn poll(&self, context: &mut Context<'_>) -> Poll<T> {
        let mut state = lock(&self.0);
        match &mut *state {
            State::Done(value) => Poll::Ready(value.clone()),
            State::Waiting(wakers) => {
                if !wakers.iter().any(|waker| waker.will_wake(context.waker())) {
                    wakers.push(context.waker().clone());
                }
                Poll::Pending
            }
        }
    }

    pub(crate) async fn wait(&self) -> T {
        poll_fn(|context| self.poll(context)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_callback_may_remove_another() {
        static REGISTRY: Registry<Option<Owner>> = Registry::new();
        struct Owner(usize);
        impl Drop for Owner {
            fn drop(&mut self) {
                REGISTRY.remove(self.0);
            }
        }
        let inner = REGISTRY.insert(None);
        let outer = REGISTRY.insert(Some(Owner(inner)));
        assert!(REGISTRY.get(inner).is_some());
        REGISTRY.remove(outer);
        assert!(REGISTRY.get(inner).is_none());
    }

    #[test]
    fn a_promise_keeps_the_first_value() {
        let promise = Promise::new();
        let mut task = Context::from_waker(Waker::noop());
        assert!(promise.poll(&mut task).is_pending());
        promise.set(1);
        promise.set(2);
        assert!(promise.is_set());
        assert_eq!(promise.clone().poll(&mut task), Poll::Ready(1));
    }
}
