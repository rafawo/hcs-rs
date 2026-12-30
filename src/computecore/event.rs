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
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows_sys::Win32::System::HostComputeSystem::*;
use winutils_rs::wide;

use super::operation::Operation;
use crate::handle::Borrowed;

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
    /// The process exited. The data is a `ProcessStatus` document.
    ProcessExited,
    /// An operation completed or reported progress.
    OperationCallback,
    /// The connection to the HCS service was lost.
    ServiceDisconnect,
    /// A value this crate doesn't know.
    Other(i32),
}

impl EventKind {
    fn from_raw(value: HCS_EVENT_TYPE) -> Self {
        match value {
            HcsEventSystemExited => Self::SystemExited,
            HcsEventSystemCrashInitiated => Self::SystemCrashInitiated,
            HcsEventSystemCrashReport => Self::SystemCrashReport,
            HcsEventSystemRdpEnhancedModeStateChanged => Self::SystemRdpEnhancedModeStateChanged,
            HcsEventSystemSiloJobCreated => Self::SystemSiloJobCreated,
            HcsEventSystemGuestConnectionClosed => Self::SystemGuestConnectionClosed,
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

/// Every live event callback, by the key HCS gets as its context. HCS never
/// sees a pointer: the callback looks its key up here, so an event that
/// arrives after a callback was unregistered finds nothing and is ignored.
static LIVE: Mutex<BTreeMap<usize, Arc<EventContext>>> = Mutex::new(BTreeMap::new());
static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

fn live() -> MutexGuard<'static, BTreeMap<usize, Arc<EventContext>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An event callback in [`LIVE`]. Dropping it unregisters the callback.
pub(crate) struct Registration {
    key: usize,
}

impl Registration {
    pub(crate) fn new<F>(callback: F, release_on_completion: bool) -> Self
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        let context = EventContext {
            callback: Mutex::new(Box::new(callback)),
            release_on_completion,
        };
        live().insert(key, Arc::new(context));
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
        live().remove(&self.key);
    }
}

/// Registers `callback` with HCS through `register`, which gets the context
/// to pass. If `register` fails, the callback is unregistered again.
pub(crate) fn register<F, R>(callback: F, register: R) -> winerror_rs::Result<Registration>
where
    F: FnMut(&Event<'_>) + Send + 'static,
    R: FnOnce(*const c_void) -> winerror_rs::Result<()>,
{
    let registration = Registration::new(callback, false);
    register(registration.context())?;
    Ok(registration)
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
    let Some(entry) = live().get(&key).cloned() else {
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
        live().remove(&key);
    }
}
