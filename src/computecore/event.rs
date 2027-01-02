// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

#![allow(non_upper_case_globals)]

//! Events HCS reports about compute systems, processes and operations.

use core::cell::RefCell;
use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::{Error, Result, codes};
use winutils_rs::wide;

use crate::handle::RawHcsHandle;
use crate::sync::{Promise, Registration, Registry, lock, race};

/// What an [`Event`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EventKind {
    /// The compute system stopped. The data is a
    /// [`SystemExitStatus`](crate::schema::responses::system::SystemExitStatus)
    /// document.
    SystemExited,
    /// The guest started to crash. The data is a
    /// [`CrashReport`](crate::schema::responses::system::CrashReport) document.
    SystemCrashInitiated,
    /// A guest crash report is available. The data is a
    /// [`CrashReport`](crate::schema::responses::system::CrashReport) document,
    /// which [`submit_wer_report`](super::submit_wer_report) takes.
    SystemCrashReport,
    /// RDP enhanced mode was turned on or off.
    SystemRdpEnhancedModeStateChanged,
    /// The job object of a process-isolated container was created.
    SystemSiloJobCreated,
    /// The connection to the guest agent closed.
    SystemGuestConnectionClosed,
    /// A call changed the state of a VM, with
    /// [`EventOptions::VM_LIFECYCLE`]. The data is an
    /// [`OperationInfo`](crate::schema::responses::system::OperationInfo)
    /// document.
    VmLifecycle,
    /// A live migration made progress, with [`EventOptions::LIVE_MIGRATION`].
    /// The data is an
    /// [`OperationSystemMigrationNotificationInfo`](crate::schema::migration::OperationSystemMigrationNotificationInfo)
    /// document. Windows Server 2025 also reports some without data.
    LiveMigration,
    /// The process exited. The data is a
    /// [`ProcessStatus`](crate::schema::responses::system::ProcessStatus)
    /// document.
    ProcessExited,
    /// An operation completed, with [`EventOptions::OPERATION_CALLBACKS`] or
    /// for [`Operation::with_notifications`].
    ///
    /// [`Operation::with_notifications`]: super::Operation::with_notifications
    OperationCallback,
    /// How far an operation is, for
    /// [`Operation::with_notifications`](super::Operation::with_notifications)
    /// with progress.
    OperationProgress,
    /// The connection to the HCS service was lost.
    ServiceDisconnect,
    /// A value this crate doesn't know.
    Other(i32),
}

// The groups of events in Microsoft's newer headers.
const VM_LIFECYCLE: HCS_EVENT_TYPE = 0x8000_0002_u32 as HCS_EVENT_TYPE;
const LIVE_MIGRATION: HCS_EVENT_TYPE = 0x8000_0003_u32 as HCS_EVENT_TYPE;
const OPERATION_INFO: HCS_EVENT_TYPE = 0xC000_0001_u32 as HCS_EVENT_TYPE;

impl EventKind {
    fn from_raw(value: HCS_EVENT_TYPE) -> Self {
        match value {
            HcsEventSystemExited => Self::SystemExited,
            HcsEventSystemCrashInitiated => Self::SystemCrashInitiated,
            HcsEventSystemCrashReport => Self::SystemCrashReport,
            HcsEventSystemRdpEnhancedModeStateChanged => Self::SystemRdpEnhancedModeStateChanged,
            HcsEventSystemSiloJobCreated => Self::SystemSiloJobCreated,
            HcsEventSystemGuestConnectionClosed => Self::SystemGuestConnectionClosed,
            VM_LIFECYCLE => Self::VmLifecycle,
            LIVE_MIGRATION => Self::LiveMigration,
            HcsEventProcessExited => Self::ProcessExited,
            HcsEventOperationCallback => Self::OperationCallback,
            OPERATION_INFO => Self::OperationProgress,
            HcsEventServiceDisconnect => Self::ServiceDisconnect,
            other => Self::Other(other),
        }
    }
}

bitflags::bitflags! {
    /// Which events a compute system or process callback receives, besides
    /// those that it always gets, such as the exit and a crash.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct EventOptions: i32 {
        /// Also report the completion of every operation started on it, as
        /// [`EventKind::OperationCallback`]. Windows Server 2025 only does this
        /// if no other option is set.
        const OPERATION_CALLBACKS = HcsEventOptionEnableOperationCallbacks;
        /// Also report the calls that change the state of a VM, as
        /// [`EventKind::VmLifecycle`]. Windows Server 2022 and 2025 take this
        /// option, but didn't report when a VM started, paused, resumed or
        /// stopped.
        const VM_LIFECYCLE = HcsEventOptionEnableVmLifecycle;
        /// Also report the progress of a live migration, as
        /// [`EventKind::LiveMigration`]. Not in Microsoft's reference.
        const LIVE_MIGRATION = 4;
    }
}

/// An event HCS reported to a callback.
#[derive(Debug, Clone)]
pub struct Event {
    kind: EventKind,
    data: Option<String>,
    /// The handle, as a number that any thread can have.
    operation: Option<usize>,
}

impl Event {
    /// What the event is about.
    pub fn kind(&self) -> EventKind {
        self.kind
    }

    /// The JSON document that came with the event, if any.
    pub fn data(&self) -> Option<&str> {
        self.data.as_deref()
    }

    /// The handle of the operation that completed, for
    /// [`EventKind::OperationCallback`]. It belongs to whoever made the call,
    /// who may close it at any time: compare it with [`Operation::as_raw`] of
    /// an operation that you have.
    ///
    /// [`Operation::as_raw`]: super::Operation::as_raw
    pub fn operation(&self) -> Option<RawHcsHandle> {
        self.operation.map(|handle| handle as RawHcsHandle)
    }

    /// Whether the system or process is gone, so that no more events come.
    fn is_last(&self) -> bool {
        matches!(
            self.kind,
            EventKind::SystemExited | EventKind::ProcessExited | EventKind::ServiceDisconnect
        )
    }
}

type EventFn = Box<dyn FnMut(&Event) + Send + 'static>;

/// A registered event callback.
pub(crate) struct EventContext {
    callback: Mutex<EventFn>,
    /// Whether nobody wants any more events.
    ended: AtomicBool,
    /// For an operation's notifications: unregister after the completion
    /// event, the last one the operation reports.
    release_on_completion: bool,
}

/// Every live event callback.
static LIVE: Registry<EventContext> = Registry::new();

thread_local! {
    /// The contexts of the callbacks that run on this thread.
    static RUNNING: RefCell<Vec<*const c_void>> = const { RefCell::new(Vec::new()) };
}

/// Registers `callback`. Its context goes to HCS with [`event_callback`].
pub(crate) fn register_callback<F>(
    callback: F,
    release_on_completion: bool,
) -> Registration<EventContext>
where
    F: FnMut(&Event) + Send + 'static,
{
    LIVE.register(EventContext {
        callback: Mutex::new(Box::new(callback)),
        ended: AtomicBool::new(false),
        release_on_completion,
    })
}

/// The events of a compute system or process handle. HCS allows one callback
/// per handle, so the caller's callback and the futures waiting for the exit
/// share it. It is registered when the first of them needs it.
#[derive(Default)]
pub(crate) struct Events {
    registered: Mutex<Option<(Registration<EventContext>, EventOptions)>>,
    shared: Arc<SharedEvents>,
    /// Whether the caller set a callback. Unlike the callback itself, this
    /// can be read while the callback runs.
    has_callback: bool,
}

struct SharedEvents {
    callback: Mutex<CallerCallback>,
    /// The exit document, or why no exit event will come.
    exit: Promise<Result<String>>,
    /// Whether it was checked that no exit came before the registration.
    checked: AtomicBool,
}

#[derive(Default)]
struct CallerCallback {
    function: Option<EventFn>,
    /// The event that said that the system or process is gone, for a callback
    /// that is set after it came.
    last: Option<Event>,
}

impl Default for SharedEvents {
    fn default() -> Self {
        Self {
            callback: Mutex::default(),
            exit: Promise::new(),
            checked: AtomicBool::new(false),
        }
    }
}

impl SharedEvents {
    fn dispatch(&self, event: &Event) {
        match event.kind() {
            EventKind::SystemExited | EventKind::ProcessExited => {
                self.exit
                    .set(Ok(event.data().unwrap_or_default().to_owned()));
            }
            EventKind::ServiceDisconnect => {
                self.exit
                    .set(Err(Error::new(codes::HCS_E_SERVICE_DISCONNECT)));
            }
            _ => {}
        }
        let mut callback = lock(&self.callback);
        if event.is_last() && callback.last.is_none() {
            callback.last = Some(event.clone());
        }
        if let Some(function) = &mut callback.function {
            function(event);
        }
    }
}

impl Events {
    /// Registers with HCS through `register`, which gets the options and the
    /// context to pass, unless that is already done.
    fn register(
        &self,
        options: EventOptions,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
    ) -> Result<()> {
        let mut registered = lock(&self.registered);
        if let Some((_, current)) = &*registered {
            if current.contains(options) {
                return Ok(());
            }
            return Err(Error::with_detail(
                codes::HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET,
                "HCS is already reporting events without these options; set the callback before waiting for the exit",
            ));
        }
        let shared = Arc::clone(&self.shared);
        let registration = register_callback(move |event| shared.dispatch(event), false);
        register(options, registration.context())?;
        *registered = Some((registration, options));
        Ok(())
    }

    /// Sets the caller's callback. If the exit was already reported, because a
    /// future waited for it, the callback gets it now: HCS reports it only once.
    pub(crate) fn set_callback<F>(
        &mut self,
        options: EventOptions,
        mut callback: F,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
    ) -> Result<()>
    where
        F: FnMut(&Event) + Send + 'static,
    {
        if self.has_callback {
            return Err(Error::new(
                codes::HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET,
            ));
        }
        {
            let mut current = lock(&self.shared.callback);
            if let Some(last) = &current.last {
                let _ = catch_unwind(AssertUnwindSafe(|| callback(last)));
            }
            current.function = Some(Box::new(callback));
        }
        let result = self.register(options, register);
        self.has_callback = result.is_ok();
        if !self.has_callback {
            lock(&self.shared.callback).function = None;
        }
        result
    }

    pub(crate) fn has_callback(&self) -> bool {
        self.has_callback
    }

    /// Has HCS report the exit from now on, for a later [`exit`](Self::exit).
    pub(crate) fn watch(
        &self,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
    ) -> Result<()> {
        self.register(EventOptions::empty(), register)
    }

    /// Waits for the exit event. The event may have come before HCS had a
    /// callback to report it to, so `already_exited` is awaited once, after
    /// registering, for the exit document. `lost` resolves if the event won't
    /// come any more, to what everybody who waits for it gets then.
    pub(crate) async fn exit(
        &self,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
        already_exited: impl Future<Output = Result<Option<String>>>,
        lost: impl Future<Output = Error>,
    ) -> Result<String> {
        match self.watch(register) {
            Err(error) if says_exited(&error) => return Ok(String::new()),
            result => result?,
        }
        let shared = &self.shared;
        if !shared.checked.load(Ordering::Acquire) && !shared.exit.is_set() {
            match already_exited.await {
                Ok(document) => {
                    if let Some(document) = document {
                        shared.exit.set(Ok(document));
                    }
                    shared.checked.store(true, Ordering::Release);
                }
                // Unless the event came while asking.
                Err(error) if !shared.exit.is_set() => return Err(error),
                Err(_) => {}
            }
        }
        let lost = async {
            shared.exit.set(Err(lost.await));
            shared.exit.wait().await
        };
        race(shared.exit.wait(), lost).await
    }

    /// Leaves the callback registered for good, because HCS may still use
    /// it.
    pub(crate) fn keep(&mut self) {
        if let Some((registration, _)) = lock(&self.registered).take() {
            registration.keep();
        }
    }

    /// Ends the callback, which isn't called any more once this has returned.
    /// This waits for a call that runs, unless it is that call which ends it:
    /// then it returns true.
    pub(crate) fn end(&mut self) -> bool {
        let Some((registration, _)) = lock(&self.registered).take() else {
            return false;
        };
        let context = registration.context();
        let here = RUNNING.with_borrow(|running| running.contains(&context));
        if let Some(entry) = LIVE.take(context) {
            entry.ended.store(true, Ordering::Relaxed);
            if !here {
                drop(lock(&entry.callback));
            }
        }
        here
    }
}

/// The outcome of a blocking wait for an exit, which has more than one code for
/// a timeout that passed.
pub(crate) fn waited(result: Result<String>) -> Result<String> {
    let passed = [codes::WAIT_TIMEOUT, codes::ERROR_TIMEOUT];
    result.map_err(|error| match passed.contains(&error.code()) {
        true => Error::new(codes::HCS_E_OPERATION_TIMEOUT),
        false => error,
    })
}

/// Whether HCS refused a call because the system or process isn't there any
/// more.
fn says_exited(error: &Error) -> bool {
    [
        codes::HCS_E_SYSTEM_ALREADY_STOPPED,
        codes::HCS_E_PROCESS_ALREADY_STOPPED,
    ]
    .contains(&error.code())
}

/// Whether a system or process has already exited, for [`Events::exit`].
/// `wait` is the outcome of the blocking wait with no timeout. Windows
/// Server 2019 doesn't have that call, so there `properties` are searched
/// for `exited`, which has no spaces.
pub(crate) async fn already_exited(
    wait: Result<String>,
    properties: impl Future<Output = Result<String>>,
    exited: &str,
) -> Result<Option<String>> {
    let error = match wait {
        Ok(document) => return Ok(Some(document)),
        Err(error) => error,
    };
    if error.code() == codes::HCS_E_OPERATION_TIMEOUT {
        return Ok(None);
    }
    if error.code() != codes::ERROR_PROC_NOT_FOUND {
        return Err(error);
    }
    match properties.await {
        Ok(document) => {
            let compact: String = document.split_whitespace().collect();
            Ok(compact.contains(exited).then_some(document))
        }
        // There is nothing left that knows how it ended.
        Err(error) if says_exited(&error) => Ok(Some(String::new())),
        Err(error) => Err(error),
    }
}

/// The `HCS_EVENT_CALLBACK` every event callback in this crate goes through.
pub(crate) unsafe extern "system" fn event_callback(
    event: *const HCS_EVENT,
    context: *const c_void,
) {
    if event.is_null() {
        return;
    }
    // Nothing is found for a callback that was already unregistered.
    let Some(entry) = LIVE.get(context) else {
        return;
    };
    // SAFETY: HCS passes a valid event for the duration of the call.
    let raw = unsafe { &*event };
    let kind = EventKind::from_raw(raw.Type);
    let event = Event {
        kind,
        // SAFETY: HCS passes null or a NUL-terminated string valid for the
        // call.
        data: (!raw.EventData.is_null())
            .then(|| unsafe { wide::from_wide_ptr_lossy(raw.EventData) }),
        // The field means something only for this kind.
        operation: (kind == EventKind::OperationCallback && !raw.Operation.is_null())
            .then_some(raw.Operation as usize),
    };
    RUNNING.with_borrow_mut(|running| running.push(context));
    // A panic can come from the callback, from a task that it wakes, or from
    // dropping it. It must not leave this function, which Windows calls.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut callback = lock(&entry.callback);
        if !entry.ended.load(Ordering::Relaxed) {
            callback(&event);
        }
    }));
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if entry.release_on_completion && kind == EventKind::OperationCallback {
            drop(LIVE.take(context));
        }
        drop(entry);
    }));
    RUNNING.with_borrow_mut(|running| running.pop());
}

#[cfg(test)]
pub(super) mod tests {
    use core::future::{pending, ready};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Reports an event the way HCS does.
    pub(crate) fn report(context: *const c_void, kind: HCS_EVENT_TYPE, data: &str) {
        let data: Vec<u16> = data.encode_utf16().chain([0]).collect();
        let event = HCS_EVENT {
            Type: kind,
            EventData: data.as_ptr(),
            Operation: core::ptr::null_mut(),
        };
        // SAFETY: the event and its data are valid for the call.
        unsafe { event_callback(&event, context) };
    }

    #[test]
    fn exit_and_callback_share_the_registration() {
        let mut events = Events::default();
        let mut context = core::ptr::null();
        let seen = Arc::new(Mutex::new(Vec::new()));
        {
            let mut exit = pin!(events.exit(
                |_, value| {
                    context = value;
                    Ok(())
                },
                async { Ok(None) },
                pending(),
            ));
            let mut task = Context::from_waker(Waker::noop());
            assert!(exit.as_mut().poll(&mut task).is_pending());
        }
        let sink = Arc::clone(&seen);
        events
            .set_callback(
                EventOptions::empty(),
                move |event| sink.lock().unwrap().push(event.kind()),
                |_, _| panic!("already registered"),
            )
            .unwrap();
        report(context, HcsEventProcessExited, "{}");
        assert_eq!(*seen.lock().unwrap(), [EventKind::ProcessExited]);

        // Every later wait gets the same document, without asking HCS.
        for _ in 0..2 {
            let exit = events.exit(|_, _| unreachable!(), async { unreachable!() }, pending());
            let exit = pin!(exit);
            let mut task = Context::from_waker(Waker::noop());
            assert_eq!(exit.poll(&mut task), Poll::Ready(Ok("{}".to_owned())));
        }
    }

    #[test]
    fn exit_before_registering_is_found() {
        let events = Events::default();
        let done = async { Ok(Some("done".to_owned())) };
        let exit = pin!(events.exit(|_, _| Ok(()), done, pending()));
        let mut task = Context::from_waker(Waker::noop());
        assert_eq!(exit.poll(&mut task), Poll::Ready(Ok("done".to_owned())));
    }

    #[test]
    fn a_lost_exit_ends_every_wait() {
        let events = Events::default();
        let mut task = Context::from_waker(Waker::noop());
        let wait = || events.exit(|_, _| Ok(()), async { Ok(None) }, pending());
        let mut before = pin!(wait());
        assert!(before.as_mut().poll(&mut task).is_pending());
        {
            let lost = ready(Error::new(codes::E_ABORT));
            let noticed = pin!(events.exit(|_, _| Ok(()), async { Ok(None) }, lost));
            let error = Error::new(codes::E_ABORT);
            assert_eq!(noticed.poll(&mut task), Poll::Ready(Err(error)));
        }
        for wait in [before, pin!(wait())] {
            let error = Error::new(codes::E_ABORT);
            assert_eq!(wait.poll(&mut task), Poll::Ready(Err(error)));
        }
    }

    #[test]
    fn options_after_registering_are_refused() {
        let mut events = Events::default();
        events
            .register(EventOptions::empty(), |_, _| Ok(()))
            .unwrap();
        let error = events
            .set_callback(EventOptions::VM_LIFECYCLE, |_| {}, |_, _| Ok(()))
            .unwrap_err();
        assert!(error.detail().unwrap().contains("before waiting"));
        assert!(!events.has_callback());
    }
}
