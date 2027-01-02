// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes running in a compute system.

use core::{fmt, iter};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::{Error, HResult, Result, codes};

use super::event::{Event, EventOptions, already_exited, waited};
use super::ffi::{self, LocalString, WideArg, check_with_document, timeout_ms};
use super::future::{call_on, start_on};
use super::object::{Kind, Object};
use super::operation::{Operation, ProcessInfo};
use super::system::options_call;
use super::timer::sleep;
use crate::handle::{Borrowed, RawHcsHandle};

/// A process in a compute system, from [`ComputeSystem::create_process`]
/// or [`ComputeSystem::open_process`]. Closed on drop; closing the handle
/// doesn't stop the process.
///
/// [`ComputeSystem::create_process`]: super::ComputeSystem::create_process
/// [`ComputeSystem::open_process`]: super::ComputeSystem::open_process
pub struct Process {
    object: Object,
}

static KIND: Kind = Kind {
    close: ffi::HcsCloseProcess,
    set_callback: ffi::HcsSetProcessCallback,
};

impl fmt::Debug for Process {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Process")
            .field("handle", &self.as_raw())
            .field("callback", &self.object.has_callback())
            .finish()
    }
}

impl Process {
    options_call!(
        /// Stops the process at once. The schema has no options for this.
        terminate,
        terminate_with,
        terminate_async,
        HcsTerminateProcess
    );
    options_call!(
        /// Sends the process a signal. `options` is a
        /// [`SignalProcessOptions`](crate::schema::options::SignalProcessOptions)
        /// document, such as `{"Signal": "CtrlC"}`. A process in a Linux guest
        /// takes the signal's number instead: `{"Signal": 15}`.
        ///
        /// In a process-isolated container, signals only reach a process without
        /// a console. For one with a console, this does nothing and succeeds.
        ///
        /// For `CtrlClose`, `CtrlLogOff` and `CtrlShutdown` in a Server Core
        /// image, even `signal_with` blocks until the process has exited, which
        /// Windows enforces after 5 seconds.
        signal,
        signal_with,
        signal_async,
        HcsSignalProcess
    );

    /// The process ID and new handles to its standard pipes, if it was
    /// started with them.
    ///
    /// These are more handles to the same pipes that
    /// [`create_process`](super::ComputeSystem::create_process) returned. Once
    /// one of them has read or written asynchronously, the same on another
    /// fails with `ERROR_INVALID_PARAMETER`, so use them only if nobody uses the
    /// others. They aren't there any more when the process exited:
    /// `HCS_E_PROCESS_ALREADY_STOPPED`, or `ERROR_NOT_FOUND` for a moment after
    /// the end.
    pub fn info(&self) -> Result<ProcessInfo> {
        let operation = Operation::new()?;
        self.info_with(&operation)?;
        Ok(operation.wait_with_process_info(None)?.0)
    }

    /// Resolves to what [`info`](Self::info) returns.
    pub async fn info_async(&self) -> Result<ProcessInfo> {
        let call = |process: &Self, operation: &Operation| process.info_with(operation);
        let (started, ()) = start_on(self, self.share(), call).await?;
        Ok(started.with_process_info().await?.0)
    }

    /// Starts asking for what [`info`](Self::info) returns on `operation`,
    /// which has it in [`Operation::wait_with_process_info`].
    pub fn info_with(&self, operation: &Operation) -> Result<()> {
        // SAFETY: both handles are open.
        operation.run(|operation| unsafe { ffi::HcsGetProcessInfo(self.as_raw(), operation) })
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
        let query = query.map(str::to_owned);
        let call = move |process: &Self, operation: &Operation| {
            process.properties_with(operation, query.as_deref())
        };
        call_on(self, self.share(), call).await
    }

    /// Starts a property query on `operation`; its result is what
    /// [`properties`](Self::properties) returns.
    pub fn properties_with(&self, operation: &Operation, query: Option<&str>) -> Result<()> {
        let query = WideArg::optional(query)?;
        // SAFETY: both handles are open and `query` is null or NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsGetProcessProperties(self.as_raw(), operation, query.as_ptr())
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
        let settings = settings.to_owned();
        let call =
            move |process: &Self, operation: &Operation| process.modify_with(operation, &settings);
        call_on(self, self.share(), call).await.map(drop)
    }

    /// Starts a change on `operation`.
    pub fn modify_with(&self, operation: &Operation, settings: &str) -> Result<()> {
        let settings = WideArg::new(settings)?;
        // SAFETY: both handles are open and `settings` is NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsModifyProcess(self.as_raw(), operation, settings.as_ptr())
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
    ///
    /// Very rarely, Windows loses the exit of a process, and would let this wait
    /// forever. So every now and then, half a minute apart at most, this asks
    /// whether the process is still there. It fails with
    /// `HCS_E_PROCESS_INFO_NOT_AVAILABLE` if it is gone, and 10 seconds later there
    /// is still no exit.
    pub fn wait_for_exit(&self, timeout: Option<Duration>) -> Result<String> {
        let end = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        // `None` if `time` passed without an exit, and there is more time.
        let wait = |time: Duration| {
            let left = end.map(|end| end.saturating_duration_since(Instant::now()));
            let left = left.unwrap_or(Duration::MAX);
            let result = self.wait_once(time.min(left));
            let passed = |error: &Error| error.code() == codes::HCS_E_OPERATION_TIMEOUT;
            (time >= left || !result.as_ref().is_err_and(passed)).then_some(result)
        };
        for pause in pauses() {
            if let Some(result) = wait(pause) {
                return result;
            }
            if is_gone(&self.info()) {
                break;
            }
        }
        wait(DELIVERY).unwrap_or_else(|| Err(lost()))
    }

    fn wait_once(&self, limit: Duration) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForProcessExit(self.as_raw(), timeout_ms(Some(limit)), &mut document.0)
        }?;
        waited(check_with_document(hresult, &document))
    }

    /// Resolves when the process exits, to its
    /// [`ProcessStatus`](crate::schema::responses::system::ProcessStatus)
    /// document. Works on every supported Windows. Any number of tasks can
    /// wait, before or after the exit. If Windows loses the exit, this fails as
    /// [`wait_for_exit`](Self::wait_for_exit) does.
    ///
    /// To also use [`set_callback`](Self::set_callback) with options, call
    /// that first.
    pub async fn wait_for_exit_async(&self) -> Result<String> {
        let already_exited = async {
            let ended = self.wait_once(Duration::ZERO);
            already_exited(ended, self.properties_async(None), r#""Exited":true"#).await
        };
        let lost = async {
            for pause in pauses() {
                sleep(pause).await;
                if is_gone(&self.info_async().await) {
                    break;
                }
            }
            sleep(DELIVERY).await;
            lost()
        };
        self.object.exit(already_exited, lost).await
    }

    /// Calls `callback` for the process's events, such as
    /// [`ProcessExited`](super::EventKind::ProcessExited), until the handle
    /// is closed. An exit that already happened is reported too, if need be
    /// before this returns. Very rarely, Windows loses an exit. Only the functions
    /// that [wait for it](Self::wait_for_exit_async) notice that, and they work
    /// with a callback too.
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
        self.object.set_callback(options, callback)
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseProcess`, which may never return if the process ends at that
    /// very moment. The call of an `*_async` function whose future was dropped
    /// [may still use it](super#async).
    ///
    /// A callback set with [`set_callback`](Self::set_callback) keeps
    /// firing until then, and what it captures is never freed.
    pub fn into_raw(self) -> RawHcsHandle {
        self.object.into_raw()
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
            object: Object::new(handle, &KIND, owned),
        }
    }

    /// The same handle again, for a call that goes on in the background. `None`
    /// if it is somebody else's.
    fn share(&self) -> Option<Self> {
        let object = self.object.share()?;
        Some(Self { object })
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.object.raw()
    }

    /// A view of a process handle the caller doesn't own. Its `*_async`
    /// functions [can block](super#async).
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

/// How long to wait for the exit of a process, again and again, before asking
/// whether it is still there.
fn pauses() -> impl Iterator<Item = Duration> {
    let next = |pause: &Duration| Some((*pause * 2).min(Duration::from_secs(30)));
    iter::successors(Some(Duration::from_secs(1)), next)
}

/// How long the exit of a process that is gone may still be on its way.
const DELIVERY: Duration = Duration::from_secs(10);

/// Whether HCS knows nothing of the process any more. Other errors don't say that:
/// if its VM is paused, for example, the process is still there.
fn is_gone(info: &Result<ProcessInfo>) -> bool {
    info.as_ref()
        .is_err_and(|error| GONE.contains(&error.code()))
}

/// What HCS and the agents answer if the process has exited, or if its container
/// or VM has stopped.
pub(crate) const GONE: [HResult; 4] = [
    codes::HCS_E_PROCESS_ALREADY_STOPPED,
    codes::ERROR_NOT_FOUND,
    codes::HCS_E_SYSTEM_ALREADY_STOPPED,
    codes::HCS_E_SYSTEM_NOT_FOUND,
];

/// The error of waiting for an exit that Windows lost.
fn lost() -> Error {
    let error = Error::new(codes::HCS_E_PROCESS_INFO_NOT_AVAILABLE);
    error.context("the process is gone, but HCS didn't say how it ended")
}

/// The `ProcessModifyRequest` that ends a process's standard input.
const CLOSE_STDIN: &str = r#"{"Operation":"CloseHandle","CloseHandle":{"Handle":"StdIn"}}"#;
