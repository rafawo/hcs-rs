// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes running in a compute system.

use core::fmt;
use std::time::Duration;

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::{Error, Result, codes};

use super::event::{Event, EventOptions, Registration, event_callback, register};
use super::ffi::{self, LocalString, WideArg, check, check_with_document, timeout_ms};
use super::operation::{Operation, ProcessInfo};
use super::system::options_call;
use crate::handle::{Borrowed, RawHcsHandle};

/// A process in a compute system, from [`ComputeSystem::create_process`]
/// or [`ComputeSystem::open_process`]. Closed on drop; closing the handle
/// doesn't stop the process.
///
/// [`ComputeSystem::create_process`]: super::ComputeSystem::create_process
/// [`ComputeSystem::open_process`]: super::ComputeSystem::open_process
pub struct Process {
    handle: HCS_PROCESS,
    events: Option<Registration>,
}

// SAFETY: HCS process handles can be used from any thread, and the callback
// is `Send`.
unsafe impl Send for Process {}
// SAFETY: as above; every `&self` method is a thread-safe HCS call.
unsafe impl Sync for Process {}

impl fmt::Debug for Process {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Process")
            .field("handle", &self.handle)
            .field("callback", &self.events.is_some())
            .finish()
    }
}

impl Process {
    options_call!(
        /// Stops the process at once.
        terminate,
        terminate_with,
        HcsTerminateProcess,
        handle
    );
    options_call!(
        /// Sends the process a signal. `options` is a `SignalProcessOptions`
        /// document, such as `{"Signal": "CtrlC"}`.
        signal,
        signal_with,
        HcsSignalProcess,
        handle
    );

    /// The process ID and new handles to its standard pipes, if it was
    /// started with them.
    pub fn info(&self) -> Result<ProcessInfo> {
        let operation = Operation::new()?;
        // SAFETY: both handles are open.
        check(unsafe { ffi::HcsGetProcessInfo(self.handle, operation.start()?) }?)?;
        Ok(operation.wait_with_process_info(None)?.0)
    }

    /// The process's properties, as a `ProcessStatus` document. `query` is a
    /// `ProcessPropertyQuery` document, if any.
    pub fn properties(&self, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        let query = WideArg::optional(query);
        // SAFETY: both handles are open and `query` is null or NUL-terminated.
        check(unsafe {
            ffi::HcsGetProcessProperties(self.handle, operation.start()?, query.as_ptr())
        }?)?;
        operation.wait(None)
    }

    /// Changes the process with a `ProcessModifyRequest` document, for
    /// example to resize its console or close its standard input.
    pub fn modify(&self, settings: &str) -> Result<()> {
        let operation = Operation::new()?;
        let settings = WideArg::new(settings);
        // SAFETY: both handles are open and `settings` is NUL-terminated.
        check(unsafe {
            ffi::HcsModifyProcess(self.handle, operation.start()?, settings.as_ptr())
        }?)?;
        operation.wait(None).map(drop)
    }

    /// Waits for the process to exit, forever if `timeout` is `None`, and
    /// returns its `ProcessStatus` document. Added in Windows Server 2022.
    pub fn wait_for_exit(&self, timeout: Option<Duration>) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForProcessExit(self.handle, timeout_ms(timeout), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// Calls `callback` for the process's events, such as
    /// [`ProcessExited`](super::EventKind::ProcessExited), until the handle
    /// is closed. Calls come from HCS threads, one at a time. A panic in the
    /// callback is caught and ignored. HCS allows one callback per handle.
    pub fn set_callback<F>(&mut self, options: EventOptions, callback: F) -> Result<()>
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        if self.events.is_some() {
            return Err(Error::new(
                codes::HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET,
            ));
        }
        let handle = self.handle;
        self.events = Some(register(callback, |context| {
            // SAFETY: the handle is open; the context is a registry key,
            // and a late event with it is ignored.
            check(unsafe {
                ffi::HcsSetProcessCallback(handle, options.bits(), context, Some(event_callback))
            }?)
        })?);
        Ok(())
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseProcess`.
    ///
    /// A callback set with [`set_callback`](Self::set_callback) keeps
    /// firing until then, and what it captures is never freed.
    pub fn into_raw(self) -> RawHcsHandle {
        let mut this = core::mem::ManuallyDrop::new(self);
        // HCS may call back for as long as the handle is open, so the
        // callback stays registered on purpose.
        if let Some(events) = this.events.take() {
            events.keep();
        }
        this.handle
    }

    /// Takes ownership of a process handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_PROCESS` that nobody else owns. It is
    /// closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self {
            handle,
            events: None,
        }
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a process handle the caller doesn't own.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_PROCESS` that stays open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self {
            handle,
            events: None,
        })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by `self`. HCS doesn't call a
        // handle's callback once `HcsCloseProcess` has returned.
        let closed = unsafe { ffi::HcsCloseProcess(self.handle) }.is_ok();
        // If the close never ran, HCS may still call back: keep the callback
        // registered. Otherwise dropping `events` unregisters it.
        if !closed {
            if let Some(events) = self.events.take() {
                events.keep();
            }
        }
    }
}
