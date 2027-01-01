// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes running in a compute system.

use core::ffi::c_void;
use core::fmt;
use std::time::Duration;

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::Result;

use super::event::{Event, EventOptions, Events, already_exited, event_callback, waited};
use super::ffi::{self, LocalString, WideArg, check, check_with_document, timeout_ms};
use super::future::OperationFuture;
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
    /// Whether to close the handle.
    owned: bool,
    events: Events,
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
            .field("callback", &self.events.has_callback())
            .finish()
    }
}

impl Process {
    options_call!(
        /// Stops the process at once. The schema has no options for this.
        terminate,
        terminate_with,
        terminate_async,
        HcsTerminateProcess,
        handle
    );
    options_call!(
        /// Sends the process a signal. `options` is a
        /// [`SignalProcessOptions`](crate::schema::options::SignalProcessOptions)
        /// document, such as `{"Signal": "CtrlC"}`. A process in a Linux guest
        /// takes the signal's number instead: `{"Signal": 15}`.
        ///
        /// In a process-isolated container, signals only reach a process without
        /// a console. For one with a console, this does nothing and succeeds.
        signal,
        signal_with,
        signal_async,
        HcsSignalProcess,
        handle
    );

    /// The process ID and new handles to its standard pipes, if it was
    /// started with them.
    ///
    /// These are more handles to the same pipes that
    /// [`create_process`](super::ComputeSystem::create_process) returned. Once
    /// one of them has read or written asynchronously, the same on another
    /// fails with `ERROR_INVALID_PARAMETER`, so use them only if nobody uses the
    /// others. They aren't there any more when the process exited:
    /// `HCS_E_PROCESS_ALREADY_STOPPED`.
    pub fn info(&self) -> Result<ProcessInfo> {
        let operation = Operation::new()?;
        self.info_with(&operation)?;
        Ok(operation.wait_with_process_info(None)?.0)
    }

    /// Resolves to what [`info`](Self::info) returns.
    pub async fn info_async(&self) -> Result<ProcessInfo> {
        let info = OperationFuture::start(|operation| self.info_with(operation))?;
        Ok(info.with_process_info().await?.0)
    }

    /// Starts asking for what [`info`](Self::info) returns on `operation`,
    /// which has it in [`Operation::wait_with_process_info`].
    pub fn info_with(&self, operation: &Operation) -> Result<()> {
        // SAFETY: both handles are open.
        operation.run(|operation| unsafe { ffi::HcsGetProcessInfo(self.handle, operation) })
    }

    /// The process's properties, as a
    /// [`ProcessStatus`](crate::schema::responses::system::ProcessStatus)
    /// document. The schema has no document for `query`.
    pub fn properties(&self, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        self.properties_with(&operation, query)?;
        operation.wait(None)
    }

    /// Resolves to what [`properties`](Self::properties) returns.
    pub async fn properties_async(&self, query: Option<&str>) -> Result<String> {
        OperationFuture::start(|operation| self.properties_with(operation, query))?.await
    }

    /// Starts a property query on `operation`; its result is what
    /// [`properties`](Self::properties) returns.
    pub fn properties_with(&self, operation: &Operation, query: Option<&str>) -> Result<()> {
        let query = WideArg::optional(query)?;
        // SAFETY: both handles are open and `query` is null or NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsGetProcessProperties(self.handle, operation, query.as_ptr())
        })
    }

    /// Changes the process with a
    /// [`ProcessModifyRequest`](crate::schema::process::ProcessModifyRequest)
    /// document, for example to resize its console or close its standard input.
    pub fn modify(&self, settings: &str) -> Result<()> {
        let operation = Operation::new()?;
        self.modify_with(&operation, settings)?;
        operation.wait(None).map(drop)
    }

    /// Changes the process as [`modify`](Self::modify) does. Resolves when
    /// the change is made.
    pub async fn modify_async(&self, settings: &str) -> Result<()> {
        OperationFuture::start(|operation| self.modify_with(operation, settings))?
            .await
            .map(drop)
    }

    /// Starts a change on `operation`.
    pub fn modify_with(&self, operation: &Operation, settings: &str) -> Result<()> {
        let settings = WideArg::new(settings)?;
        // SAFETY: both handles are open and `settings` is NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsModifyProcess(self.handle, operation, settings.as_ptr())
        })
    }

    /// Closes HCS's handle to the process's standard input. The process reads
    /// the end of its input once [`ProcessInfo::stdin`] is closed as well, in
    /// either order: one of the two isn't enough. Write everything before, and
    /// flush an async writer.
    ///
    /// If both are closed while a Windows VM is paused, a process in one of its
    /// containers never reads the end, although this succeeds.
    pub fn close_stdin(&self) -> Result<()> {
        self.modify(CLOSE_STDIN)
    }

    /// Closes HCS's handle as [`close_stdin`](Self::close_stdin) does.
    pub async fn close_stdin_async(&self) -> Result<()> {
        self.modify_async(CLOSE_STDIN).await
    }

    /// Starts closing HCS's handle to the standard input on `operation`.
    pub fn close_stdin_with(&self, operation: &Operation) -> Result<()> {
        self.modify_with(operation, CLOSE_STDIN)
    }

    /// Waits for the process to exit, forever if `timeout` is `None`, and
    /// returns its
    /// [`ProcessStatus`](crate::schema::responses::system::ProcessStatus)
    /// document. It fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes
    /// first. Added in Windows Server 2022.
    pub fn wait_for_exit(&self, timeout: Option<Duration>) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForProcessExit(self.handle, timeout_ms(timeout), &mut document.0)
        }?;
        waited(check_with_document(hresult, &document))
    }

    /// Resolves when the process exits, to its
    /// [`ProcessStatus`](crate::schema::responses::system::ProcessStatus)
    /// document. Works on every supported Windows. Any number of tasks can
    /// wait, before or after the exit.
    ///
    /// To also use [`set_callback`](Self::set_callback) with options, call
    /// that first.
    pub async fn wait_for_exit_async(&self) -> Result<String> {
        self.events
            .exit(
                |options, context| register(self.handle, options, context),
                async {
                    already_exited(
                        self.wait_for_exit(Some(Duration::ZERO)),
                        self.properties_async(None),
                        r#""Exited":true"#,
                    )
                    .await
                },
            )
            .await
    }

    /// Calls `callback` for the process's events, such as
    /// [`ProcessExited`](super::EventKind::ProcessExited), until the handle
    /// is closed. An exit that already happened is reported too, if need be
    /// before this returns.
    ///
    /// Calls come from HCS threads, one at a time. A panic in the callback is
    /// caught and ignored. HCS allows one callback per handle.
    ///
    /// Dropping this value waits for a call that is running, unless it is that
    /// call that drops it. So don't drop it while you hold a lock that the
    /// callback takes.
    pub fn set_callback<F>(&mut self, options: EventOptions, callback: F) -> Result<()>
    where
        F: FnMut(&Event) + Send + 'static,
    {
        let handle = self.handle;
        self.events
            .set_callback(options, callback, |options, context| {
                register(handle, options, context)
            })
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseProcess`.
    ///
    /// A callback set with [`set_callback`](Self::set_callback) keeps
    /// firing until then, and what it captures is never freed.
    pub fn into_raw(mut self) -> RawHcsHandle {
        // HCS may call back for as long as the handle is open, so the
        // callback stays registered on purpose.
        self.events.keep();
        self.owned = false;
        self.handle
    }

    /// Takes ownership of a process handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_PROCESS` that nobody else owns. It is
    /// closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self::from_handle(handle, true)
    }

    fn from_handle(handle: HCS_PROCESS, owned: bool) -> Self {
        Self {
            handle,
            owned,
            events: Events::default(),
        }
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a process handle the caller doesn't own.
    ///
    /// Waiting for the exit with
    /// [`wait_for_exit_async`](Self::wait_for_exit_async) uses up the one
    /// callback that HCS allows for the handle, also for its owner and for
    /// later views.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_PROCESS` that stays open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self::from_handle(handle, false))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.owned {
            let handle = self.handle as usize;
            // SAFETY: the handle is open, and `self` owned it.
            self.events
                .close(move || unsafe { ffi::HcsCloseProcess(handle as HCS_PROCESS) }.is_ok());
        }
    }
}

/// The `ProcessModifyRequest` that ends a process's standard input.
const CLOSE_STDIN: &str = r#"{"Operation":"CloseHandle","CloseHandle":{"Handle":"StdIn"}}"#;

/// Has HCS report the handle's events to the callback with key `context`.
fn register(handle: HCS_PROCESS, options: EventOptions, context: *const c_void) -> Result<()> {
    // SAFETY: the handle is open; the context is a registry key, and a late
    // event with it is ignored.
    check(unsafe {
        ffi::HcsSetProcessCallback(handle, options.bits(), context, Some(event_callback))
    }?)
}
