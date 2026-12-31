// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

#![allow(non_upper_case_globals)]

//! Events HCS reports about compute systems, processes and operations.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{ERROR_PROC_NOT_FOUND, ERROR_TIMEOUT, WAIT_TIMEOUT};
use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::{Error, HResult, Result, codes};
use winutils_rs::wide;

use super::operation::Operation;
use crate::handle::Borrowed;
use crate::sync::{Promise, Registry, lock};

/// What an [`Event`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EventKind {
    /// The compute system stopped. The data is a `SystemExitStatus` document.
    SystemExited,
    /// The guest started to crash.
    SystemCrashInitiated,
    /// A guest crash report is available.
    SystemCrashReport,
    /// RDP enhanced mode was turned on or off.
    SystemRdpEnhancedModeStateChanged,
    /// The job object of a process-isolated container was created.
    SystemSiloJobCreated,
    /// The connection to the guest agent closed.
    SystemGuestConnectionClosed,
    /// A live migration made progress. The data is an
    /// `OperationSystemMigrationNotificationInfo` document.
    LiveMigration,
    /// The process exited. The data is a `ProcessStatus` document.
    ProcessExited,
    /// An operation completed or reported progress.
    OperationCallback,
    /// The connection to the HCS service was lost.
    ServiceDisconnect,
    /// A value this crate doesn't know.
    Other(i32),
}

/// hcsshim's `HcsEventTypeGroupLiveMigration`.
const LIVE_MIGRATION: HCS_EVENT_TYPE = 0x8000_0003_u32 as HCS_EVENT_TYPE;

impl EventKind {
    fn from_raw(value: HCS_EVENT_TYPE) -> Self {
        match value {
            HcsEventSystemExited => Self::SystemExited,
            HcsEventSystemCrashInitiated => Self::SystemCrashInitiated,
            HcsEventSystemCrashReport => Self::SystemCrashReport,
            HcsEventSystemRdpEnhancedModeStateChanged => Self::SystemRdpEnhancedModeStateChanged,
            HcsEventSystemSiloJobCreated => Self::SystemSiloJobCreated,
            HcsEventSystemGuestConnectionClosed => Self::SystemGuestConnectionClosed,
            LIVE_MIGRATION => Self::LiveMigration,
            HcsEventProcessExited => Self::ProcessExited,
            HcsEventOperationCallback => Self::OperationCallback,
            HcsEventServiceDisconnect => Self::ServiceDisconnect,
            other => Self::Other(other),
        }
    }
}

bitflags::bitflags! {
    /// Which events a compute system or process callback receives, besides
    /// the default ones (exit and service disconnect).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct EventOptions: i32 {
        /// Also report the completion of every operation started on it.
        const OPERATION_CALLBACKS = HcsEventOptionEnableOperationCallbacks;
        /// Also report VM lifecycle events such as crashes.
        const VM_LIFECYCLE = HcsEventOptionEnableVmLifecycle;
        /// Also report the progress of a live migration. Not in Microsoft's
        /// reference; only newer Windows versions take it.
        const LIVE_MIGRATION = 4;
    }
}

/// An event HCS reported to a callback.
#[derive(Debug)]
pub struct Event<'a> {
    kind: EventKind,
    data: Option<String>,
    operation: Option<Borrowed<'a, Operation>>,
}

impl Event<'_> {
    /// What the event is about.
    pub fn kind(&self) -> EventKind {
        self.kind
    }

    /// The JSON document that came with the event, if any.
    pub fn data(&self) -> Option<&str> {
        self.data.as_deref()
    }

    /// The operation the event is about, for an operation event.
    pub fn operation(&self) -> Option<&Operation> {
        self.operation.as_deref()
    }
}

type EventFn = Box<dyn FnMut(&Event<'_>) + Send + 'static>;

/// A registered event callback.
struct EventContext {
    callback: Mutex<EventFn>,
    /// For an operation's notifications: unregister after the completion
    /// event, the last one the operation reports.
    release_on_completion: bool,
}

/// Every live event callback.
static LIVE: Registry<EventContext> = Registry::new();

/// An event callback in [`LIVE`]. Dropping it unregisters the callback.
pub(crate) struct Registration {
    key: usize,
}

impl Registration {
    pub(crate) fn new<F>(callback: F, release_on_completion: bool) -> Self
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        let key = LIVE.insert(EventContext {
            callback: Mutex::new(Box::new(callback)),
            release_on_completion,
        });
        Self { key }
    }

    /// The context value to give HCS with [`event_callback`].
    pub(crate) fn context(&self) -> *const c_void {
        self.key as *const c_void
    }

    /// Keeps the callback registered after this value is gone: until the
    /// completion event for an operation's notifications, or for good.
    pub(crate) fn keep(self) {
        core::mem::forget(self);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        LIVE.remove(self.key);
    }
}

/// The events of a compute system or process handle. HCS allows one callback
/// per handle, so the caller's callback and the futures waiting for the exit
/// share it. It is registered when the first of them needs it.
#[derive(Default)]
pub(crate) struct Events {
    registered: Mutex<Option<(Registration, EventOptions)>>,
    shared: Arc<SharedEvents>,
}

struct SharedEvents {
    callback: Mutex<Option<EventFn>>,
    /// The exit document, or why no exit event will come.
    exit: Promise<Result<String>>,
    /// Whether it was checked that no exit came before the registration.
    checked: AtomicBool,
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
    fn dispatch(&self, event: &Event<'_>) {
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
        if let Some(callback) = lock(&self.callback).as_mut() {
            callback(event);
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
        let registration = Registration::new(move |event| shared.dispatch(event), false);
        register(options, registration.context())?;
        *registered = Some((registration, options));
        Ok(())
    }

    /// Sets the caller's callback.
    pub(crate) fn set_callback<F>(
        &mut self,
        options: EventOptions,
        callback: F,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
    ) -> Result<()>
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        if self.has_callback() {
            return Err(Error::new(
                codes::HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET,
            ));
        }
        *lock(&self.shared.callback) = Some(Box::new(callback));
        let result = self.register(options, register);
        if result.is_err() {
            *lock(&self.shared.callback) = None;
        }
        result
    }

    pub(crate) fn has_callback(&self) -> bool {
        lock(&self.shared.callback).is_some()
    }

    /// Waits for the exit event. The event may have come before HCS had a
    /// callback to report it to, so `already_exited` is awaited once, after
    /// registering, for the exit document.
    pub(crate) async fn exit(
        &self,
        register: impl FnOnce(EventOptions, *const c_void) -> Result<()>,
        already_exited: impl Future<Output = Result<Option<String>>>,
    ) -> Result<String> {
        self.register(EventOptions::empty(), register)?;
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
        shared.exit.wait().await
    }

    /// Leaves the callback registered for good, because HCS may still use
    /// it.
    pub(crate) fn keep(&mut self) {
        if let Some((registration, _)) = lock(&self.registered).take() {
            registration.keep();
        }
    }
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
    let running = [
        codes::HCS_E_OPERATION_TIMEOUT,
        HResult::from_win32(WAIT_TIMEOUT),
        HResult::from_win32(ERROR_TIMEOUT),
    ];
    if running.contains(&error.code()) {
        return Ok(None);
    }
    if error.code() != HResult::from_win32(ERROR_PROC_NOT_FOUND) {
        return Err(error);
    }
    let document = properties.await?;
    let compact: String = document.split_whitespace().collect();
    Ok(compact.contains(exited).then_some(document))
}

/// The `HCS_EVENT_CALLBACK` every event callback in this crate goes through.
pub(crate) unsafe extern "system" fn event_callback(
    event: *const HCS_EVENT,
    context: *const c_void,
) {
    if event.is_null() {
        return;
    }
    let key = context as usize;
    // An unknown key is a callback that was already unregistered.
    let Some(entry) = LIVE.get(key) else {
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
        // SAFETY: HCS keeps the operation open while it reports on it.
        operation: (!raw.Operation.is_null())
            .then(|| unsafe { Operation::borrow_raw(raw.Operation) }),
    };
    if let Ok(mut callback) = entry.callback.lock() {
        let _ = catch_unwind(AssertUnwindSafe(|| callback(&event)));
    }
    if entry.release_on_completion && kind == EventKind::OperationCallback {
        LIVE.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    /// Reports an event the way HCS does.
    fn report(context: *const c_void, kind: HCS_EVENT_TYPE, data: &str) {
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
            let exit = pin!(events.exit(|_, _| unreachable!(), async { unreachable!() }));
            let mut task = Context::from_waker(Waker::noop());
            assert_eq!(exit.poll(&mut task), Poll::Ready(Ok("{}".to_owned())));
        }
    }

    #[test]
    fn exit_before_registering_is_found() {
        let events = Events::default();
        let exit = pin!(events.exit(|_, _| Ok(()), async { Ok(Some("done".to_owned())) }));
        let mut task = Context::from_waker(Waker::noop());
        assert_eq!(exit.poll(&mut task), Poll::Ready(Ok("done".to_owned())));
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
