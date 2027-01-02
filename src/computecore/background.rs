// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What goes on in the background, also when nobody waits for it any more.

use core::future::Future;
use core::ops::{Deref, DerefMut};
use core::pin::Pin;
use core::task::{Context, Poll, ready};

use winerror_rs::Result;

use super::blocking::drop_on_pool;
use crate::sync::detach;

/// Resolves as `work` does, which goes on in the background if this is dropped
/// before. Then its result is dropped as soon as it is there, on another thread.
/// A callback of HCS may be what ends `work`. So if dropping something waits,
/// `work` has to return it.
pub(crate) fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> ToTheEnd<T> {
    ToTheEnd(Some(Box::pin(work)))
}

/// See [`to_the_end`].
pub(crate) struct ToTheEnd<T: Send + 'static>(Option<Pin<Box<dyn Future<Output = T> + Send>>>);

impl<T: Send + 'static> Future for ToTheEnd<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<T> {
        let work = self.0.as_mut().expect("it isn't done yet");
        let result = ready!(work.as_mut().poll(context));
        self.0 = None;
        Poll::Ready(result)
    }
}

impl<T: Send + 'static> Drop for ToTheEnd<T> {
    fn drop(&mut self) {
        if let Some(work) = self.0.take() {
            detach(async { drop_on_pool(work.await).await });
        }
    }
}

/// What an async function works on, if dropping it waits, for HCS or for the
/// agent in a VM. If the function's future is dropped, that happens on
/// another thread: a runtime has others to run on this one, and what the
/// drop waits for may be among them.
pub(crate) struct Held<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Held<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Some(value))
    }

    /// Gives the value back, when dropping it doesn't wait any more, or is
    /// up to the caller.
    pub(crate) fn take(mut self) -> T {
        self.0.take().expect("only this takes it")
    }

    /// Gives the value back if `result` is fine. Otherwise this drops it
    /// first, so that everything is free again when the caller gets the
    /// error.
    pub(crate) async fn unless_failed<O>(self, result: Result<O>) -> Result<(T, O)> {
        let value = self.take();
        match result {
            Ok(output) => Ok((value, output)),
            Err(error) => {
                drop_on_pool(value).await;
                Err(error)
            }
        }
    }
}

impl<T: Send + 'static> Deref for Held<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("`take` consumes this")
    }
}

impl<T: Send + 'static> DerefMut for Held<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().expect("`take` consumes this")
    }
}

impl<T: Send + 'static> Drop for Held<T> {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            detach(drop_on_pool(value));
        }
    }
}

#[cfg(test)]
mod tests {
    use core::task::Waker;
    use std::sync::mpsc;
    use std::thread::{self, ThreadId};
    use std::time::Duration;

    use winerror_rs::codes;

    use super::*;
    use crate::computecore::block_on;
    use crate::sync::Promise;

    /// Tells which thread drops it.
    struct Tell(mpsc::Sender<ThreadId>);

    impl Drop for Tell {
        fn drop(&mut self) {
            self.0.send(thread::current().id()).unwrap();
        }
    }

    #[test]
    fn a_held_value_is_dropped_on_another_thread() {
        let here = thread::current().id();
        let (sender, dropped) = mpsc::channel();
        let held = || Held::new(Tell(sender.clone()));
        let minute = Duration::from_secs(60);

        drop(held());
        assert_ne!(dropped.recv_timeout(minute).unwrap(), here);
        drop(held().take());
        assert_eq!(dropped.try_recv(), Ok(here));

        let (value, output) = block_on(held().unless_failed(Ok(5))).unwrap();
        assert_eq!(output, 5);
        assert!(dropped.try_recv().is_err());
        drop(value);
        assert_eq!(dropped.try_recv(), Ok(here));

        // It is gone by the time that the caller knows of the error.
        let failed: Result<()> = Err(codes::E_FAIL.into());
        let error = block_on(held().unless_failed(failed)).err().unwrap();
        assert_eq!(error.code(), codes::E_FAIL);
        assert_ne!(dropped.try_recv().unwrap(), here);
    }

    #[test]
    fn work_goes_on_if_nobody_waits_for_it() {
        let here = thread::current().id();
        let (sender, dropped) = mpsc::channel();
        let more = Promise::new();
        let start = || {
            let (sender, more) = (sender.clone(), more.wait());
            let work = async move {
                more.await;
                Tell(sender)
            };
            let mut work = Box::pin(to_the_end(work));
            let mut context = Context::from_waker(Waker::noop());
            assert!(work.as_mut().poll(&mut context).is_pending());
            work
        };
        let (waited_for, left) = (start(), start());
        drop(left);
        assert!(dropped.try_recv().is_err());
        more.set(());
        let minute = Duration::from_secs(60);
        assert_ne!(dropped.recv_timeout(minute).unwrap(), here);
        drop(block_on(waited_for));
        assert_eq!(dropped.try_recv(), Ok(here));
    }
}
