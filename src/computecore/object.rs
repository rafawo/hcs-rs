// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What a compute system and a process have in common: an open handle, and the
//! events that HCS reports about it.

use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::ERROR_VMCOMPUTE_TOO_MANY_NOTIFICATIONS;
use windows_sys::Win32::System::HostComputeSystem::{HCS_EVENT_CALLBACK, HCS_EVENT_OPTIONS};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    THREAD_PRIORITY_IDLE, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::core::HRESULT;
use winerror_rs::{Error, Result};

use super::blocking::drop_on_pool;
use super::event::{Event, EventOptions, Events, event_callback};
use super::ffi::check;
use super::future::block_on_until;
use crate::handle::RawHcsHandle;
use crate::sync::detach;

/// HCS's functions for one kind of handle.
pub(crate) struct Kind {
    pub(crate) close: unsafe fn(RawHcsHandle) -> Result<()>,
    pub(crate) set_callback: unsafe fn(
        RawHcsHandle,
        HCS_EVENT_OPTIONS,
        *const c_void,
        HCS_EVENT_CALLBACK,
    ) -> Result<HRESULT>,
}

/// Makes a call that gives a handle, with a priority that lets no other thread
/// overtake this one.
///
/// In such a call, computecore.dll signs up for the events, and then takes a note
/// of that. If a process ends in between, another thread gets the news. Should that
/// be faster than this one, it finds no note, and never signs off. When something
/// gets the same place in the library later, it can't sign up. Then it can't be
/// opened. If it is created, that succeeds, but HCS never reports its exit.
pub(crate) fn undisturbed<T>(call: impl FnOnce() -> T) -> T {
    struct Restore(i32);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: the handle means this thread.
            unsafe { SetThreadPriority(GetCurrentThread(), self.0) };
        }
    }

    // SAFETY: as above.
    let before = unsafe { GetThreadPriority(GetCurrentThread()) };
    // Others are for real-time programs and the background mode. Windows may not
    // take them back.
    let common = matches!(
        before,
        THREAD_PRIORITY_IDLE | THREAD_PRIORITY_LOWEST..=THREAD_PRIORITY_HIGHEST
    );
    let _restore = common.then(|| {
        // SAFETY: as above.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
        Restore(before)
    });
    call()
}

/// Opens something, [undisturbed]. If its place in the library is still taken by
/// something that is long gone, the next try gets another one.
pub(crate) fn open(
    mut open: impl FnMut(&mut RawHcsHandle) -> Result<HRESULT>,
) -> Result<RawHcsHandle> {
    const TAKEN: HRESULT = ERROR_VMCOMPUTE_TOO_MANY_NOTIFICATIONS as HRESULT;
    let mut handle = ptr::null_mut();
    for _ in 1..20 {
        match undisturbed(|| open(&mut handle))? {
            TAKEN => {}
            result => return check(result).map(|()| handle),
        }
    }
    check(undisturbed(|| open(&mut handle))?).map(|()| handle)
}

/// How long to wait until a handle is closed.
///
/// Windows needs less than a millisecond, or it is never done: if the system or the
/// process ends at the very moment when its handle closes, the thread that closes
/// it and the thread that has the news of the end each wait for the other one to
/// leave. In computecore.dll, the one that leaves last doesn't wake the first. If
/// that is the thread with the news, the other one waits for it as well. So another
/// thread closes the handles, and stays behind then.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// An open handle, which closes with the last of those who use it.
struct Handle {
    raw: RawHcsHandle,
    kind: &'static Kind,
    /// Whether to close it.
    owned: AtomicBool,
}

// SAFETY: any thread can use the handles of HCS.
unsafe impl Send for Handle {}
// SAFETY: as above, also several at the same time.
unsafe impl Sync for Handle {}

impl Handle {
    /// Has HCS report the handle's events to the callback with key `context`.
    fn register(&self, options: EventOptions, context: *const c_void) -> Result<()> {
        // SAFETY: the handle is open; the context is a registry key, and a late
        // event with it is ignored.
        check(unsafe {
            (self.kind.set_callback)(self.raw, options.bits(), context, Some(event_callback))
        }?)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if *self.owned.get_mut() {
            // SAFETY: the handle is open, and nobody uses it any more.
            let _ = unsafe { (self.kind.close)(self.raw) };
        }
    }
}

/// The handle of a compute system or a process, and its events.
pub(crate) struct Object {
    /// Calls that go on in the background share it.
    handle: ManuallyDrop<Arc<Handle>>,
    events: Events,
}

impl Object {
    /// `owned` says whether to close the handle.
    pub(crate) fn new(raw: RawHcsHandle, kind: &'static Kind, owned: bool) -> Self {
        Self::with(Arc::new(Handle {
            raw,
            kind,
            owned: AtomicBool::new(owned),
        }))
    }

    fn with(handle: Arc<Handle>) -> Self {
        Self {
            handle: ManuallyDrop::new(handle),
            events: Events::default(),
        }
    }

    pub(crate) fn raw(&self) -> RawHcsHandle {
        self.handle.raw
    }

    /// The same handle again, without the events. It stays open for as long as
    /// either of them is there. `None` if the handle is somebody else's.
    pub(crate) fn share(&self) -> Option<Self> {
        let owned = self.handle.owned.load(Ordering::Relaxed);
        owned.then(|| Self::with(Arc::clone(&self.handle)))
    }

    /// Gives up the handle. Its callback stays registered, as HCS calls it for
    /// as long as the handle is open.
    pub(crate) fn into_raw(mut self) -> RawHcsHandle {
        self.events.keep();
        self.handle.owned.store(false, Ordering::Relaxed);
        self.raw()
    }

    pub(crate) fn has_callback(&self) -> bool {
        self.events.has_callback()
    }

    pub(crate) fn set_callback<F>(&mut self, options: EventOptions, callback: F) -> Result<()>
    where
        F: FnMut(&Event) + Send + 'static,
    {
        let handle = &self.handle;
        self.events
            .set_callback(options, callback, |options, context| {
                handle.register(options, context)
            })
    }

    /// Has HCS report the exit from now on, for a later [`exit`](Self::exit).
    #[cfg(feature = "containers")]
    pub(crate) fn watch(&self) -> Result<()> {
        self.events
            .watch(|options, context| self.handle.register(options, context))
    }

    /// Resolves to the document of the exit event, as [`Events::exit`] does.
    pub(crate) async fn exit(
        &self,
        already_exited: impl Future<Output = Result<Option<String>>>,
        lost: impl Future<Output = Error>,
    ) -> Result<String> {
        let register = |options, context| self.handle.register(options, context);
        self.events.exit(register, already_exited, lost).await
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: nothing uses the field any more.
        let handle = unsafe { ManuallyDrop::take(&mut self.handle) };
        let is_own_callback = self.events.end();
        // Somebody else may still use the handle, and closes it then.
        let Some(handle) = Arc::into_inner(handle) else {
            return;
        };
        let closing = drop_on_pool(handle);
        match is_own_callback {
            // HCS waits for its end before it closes the handle.
            true => detach(closing),
            false => {
                block_on_until(closing, Some(Instant::now() + CLOSE_LIMIT));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Barrier, Mutex, mpsc};
    use std::thread::{self, ThreadId};

    use windows_sys::Win32::System::HostComputeSystem::HcsEventProcessExited;
    use winerror_rs::{HResult, codes};

    use super::super::event::tests::report;
    use super::*;
    use crate::sync::lock;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn a_call_runs_with_a_high_priority() {
        // SAFETY: the handle means this thread.
        let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
        for before in [THREAD_PRIORITY_IDLE, 2, 0] {
            // SAFETY: as above.
            assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), before) }, 0);
            assert_eq!(undisturbed(priority), THREAD_PRIORITY_TIME_CRITICAL);
            assert_eq!(priority(), before);
        }
    }

    #[test]
    fn opening_tries_again_if_the_place_is_taken() {
        let taken = HResult(0xC037_0104_u32 as i32);
        // Fails with `code` before the try with number `last`.
        let open = |last: usize, code: HResult| {
            let mut tries = 0;
            let result = open(|handle| {
                tries += 1;
                *handle = ptr::without_provenance_mut(tries);
                Ok(if tries == last { 0 } else { code.0 })
            });
            (
                result.map(|handle| handle.addr()).map_err(|e| e.code()),
                tries,
            )
        };
        assert_eq!(open(1, taken), (Ok(1), 1));
        assert_eq!(open(20, taken), (Ok(20), 20));
        assert_eq!(open(21, taken), (Err(taken), 20));
        assert_eq!(open(2, codes::E_FAIL), (Err(codes::E_FAIL), 1));
    }

    /// What the handles of these tests point to.
    struct Fake {
        /// Gets the thread that closes the handle.
        closed: mpsc::Sender<ThreadId>,
        /// The context of the callback.
        context: AtomicUsize,
    }

    static FAKE: Kind = Kind {
        close: |handle| {
            // SAFETY: a test keeps what its handles point to until its end.
            let fake = unsafe { &*handle.cast::<Fake>() };
            fake.closed.send(thread::current().id()).unwrap();
            Ok(())
        },
        set_callback: |handle, _, context, _| {
            // SAFETY: as above.
            let fake = unsafe { &*handle.cast::<Fake>() };
            fake.context.store(context as usize, Ordering::Relaxed);
            Ok(0)
        },
    };

    impl Fake {
        fn new() -> (Self, mpsc::Receiver<ThreadId>) {
            let (closed, receiver) = mpsc::channel();
            let context = AtomicUsize::new(0);
            (Self { closed, context }, receiver)
        }

        fn open(&self, owned: bool) -> Object {
            Object::new((&raw const *self).cast_mut().cast(), &FAKE, owned)
        }

        /// Reports an event to the callback, on this thread.
        fn report(&self) {
            let context = self.context.load(Ordering::Relaxed);
            report(context as *const c_void, HcsEventProcessExited, "{}");
        }
    }

    #[test]
    fn a_handle_closes_with_the_last_that_shares_it() {
        let (fake, closed) = Fake::new();
        let object = fake.open(true);
        let shared = object.share().unwrap();
        drop(object);
        assert!(closed.try_recv().is_err());
        drop(shared);
        closed.recv_timeout(MINUTE).unwrap();

        let object = fake.open(true);
        let shared = object.share().unwrap();
        assert_eq!(object.into_raw(), shared.raw());
        assert!(shared.share().is_none());
        drop(shared);
        assert!(closed.try_recv().is_err());

        let object = fake.open(false);
        assert!(object.share().is_none());
        drop(object);
        assert!(closed.try_recv().is_err());
    }

    #[test]
    fn nobody_waits_forever_until_a_handle_is_closed() {
        static GATE: Barrier = Barrier::new(2);
        static STUCK: Kind = Kind {
            close: |_| {
                GATE.wait();
                Ok(())
            },
            set_callback: |_, _, _, _| Ok(0),
        };
        let start = Instant::now();
        drop(Object::new(ptr::null_mut(), &STUCK, true));
        assert!(start.elapsed() >= CLOSE_LIMIT);
        GATE.wait();
    }

    #[test]
    fn a_callback_ends_before_its_handle_closes() {
        let (fake, closed) = Fake::new();
        let mut object = fake.open(true);
        let (runs, running) = mpsc::channel();
        let (sender, over) = mpsc::channel();
        let callback = move |_: &Event| {
            runs.send(()).unwrap();
            thread::sleep(Duration::from_millis(100));
            sender.send(()).unwrap();
        };
        let options = EventOptions::empty();
        object.set_callback(options, callback).unwrap();
        // Something that goes on in the background doesn't get the events.
        let shared = object.share().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| fake.report());
            running.recv_timeout(MINUTE).unwrap();
            drop(object);
            assert!(over.try_recv().is_ok());
        });
        fake.report();
        assert_eq!(running.try_iter().count(), 0);
        assert!(closed.try_recv().is_err());
        drop(shared);
        closed.recv_timeout(MINUTE).unwrap();
    }

    #[test]
    fn a_callback_can_drop_what_it_belongs_to() {
        let (fake, closed) = Fake::new();
        let mut object = fake.open(true);
        let slot = Arc::new(Mutex::new(None));
        let owned = Arc::clone(&slot);
        let callback = move |_: &Event| {
            let object: Option<Object> = lock(&owned).take();
            assert!(object.is_some());
        };
        object
            .set_callback(EventOptions::empty(), callback)
            .unwrap();
        *lock(&slot) = Some(object);
        fake.report();
        assert!(lock(&slot).is_none());
        // HCS would wait for the callback, so that is another thread.
        let closed_by = closed.recv_timeout(MINUTE).unwrap();
        assert_ne!(closed_by, thread::current().id());
    }
}
