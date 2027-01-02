// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

#![allow(non_upper_case_globals)]

//! HCS operations: tracking an asynchronous HCS call.

use core::ffi::c_void;
use core::fmt;
use std::os::windows::io::{
    AsRawHandle, AsRawSocket, BorrowedHandle, BorrowedSocket, FromRawHandle, OwnedHandle,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::HostComputeSystem::*;
use windows_sys::core::HRESULT;
use winerror_rs::{Error, Result, codes};

use super::event::{Event, EventContext, event_callback, register_callback};
use super::ffi::{self, LocalString, WideArg, check, check_with_document, timeout_ms};
use super::pipe::{PipeReader, PipeWriter};
use crate::handle::{Borrowed, RawHcsHandle};
use crate::sync::{Registration, Registry, lock};

/// The kind of HCS call an operation tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OperationType {
    /// Not used by any call yet.
    None,
    /// `HcsEnumerateComputeSystems`.
    Enumerate,
    /// `HcsCreateComputeSystem`.
    Create,
    /// `HcsStartComputeSystem`.
    Start,
    /// `HcsShutDownComputeSystem`.
    Shutdown,
    /// `HcsPauseComputeSystem`.
    Pause,
    /// `HcsResumeComputeSystem`.
    Resume,
    /// `HcsSaveComputeSystem`.
    Save,
    /// `HcsTerminateComputeSystem`.
    Terminate,
    /// `HcsModifyComputeSystem`.
    Modify,
    /// `HcsGetComputeSystemProperties`.
    GetProperties,
    /// `HcsCreateProcess`.
    CreateProcess,
    /// `HcsSignalProcess`.
    SignalProcess,
    /// `HcsGetProcessInfo`.
    GetProcessInfo,
    /// `HcsGetProcessProperties`.
    GetProcessProperties,
    /// `HcsModifyProcess`.
    ModifyProcess,
    /// `HcsCrashComputeSystem`.
    Crash,
    /// A step of a live migration.
    LiveMigration,
    /// A value this crate doesn't know.
    Other(i32),
}

/// Of Microsoft's newer headers.
const LIVE_MIGRATION: HCS_OPERATION_TYPE = 19;

impl OperationType {
    fn from_raw(value: HCS_OPERATION_TYPE) -> Self {
        match value {
            HcsOperationTypeNone => Self::None,
            HcsOperationTypeEnumerate => Self::Enumerate,
            HcsOperationTypeCreate => Self::Create,
            HcsOperationTypeStart => Self::Start,
            HcsOperationTypeShutdown => Self::Shutdown,
            HcsOperationTypePause => Self::Pause,
            HcsOperationTypeResume => Self::Resume,
            HcsOperationTypeSave => Self::Save,
            HcsOperationTypeTerminate => Self::Terminate,
            HcsOperationTypeModify => Self::Modify,
            HcsOperationTypeGetProperties => Self::GetProperties,
            HcsOperationTypeCreateProcess => Self::CreateProcess,
            HcsOperationTypeSignalProcess => Self::SignalProcess,
            HcsOperationTypeGetProcessInfo => Self::GetProcessInfo,
            HcsOperationTypeGetProcessProperties => Self::GetProcessProperties,
            HcsOperationTypeModifyProcess => Self::ModifyProcess,
            HcsOperationTypeCrash => Self::Crash,
            LIVE_MIGRATION => Self::LiveMigration,
            other => Self::Other(other),
        }
    }
}

/// What can be attached to an operation with [`Operation::add_resource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResourceType {
    /// A file handle.
    File,
    /// A job object handle.
    Job,
}

/// The process a [`ComputeSystem::create_process`] call started, or that
/// [`Process::info`] describes.
///
/// [`ComputeSystem::create_process`]: super::ComputeSystem::create_process
/// [`Process::info`]: super::Process::info
#[derive(Debug)]
#[non_exhaustive]
pub struct ProcessInfo {
    /// The process ID inside the compute system.
    pub process_id: u32,
    /// The write end of the process's standard input, if it was requested
    /// with `CreateStdInPipe`. HCS has a handle to it too: to end the
    /// process's input, close this one, and call
    /// [`Process::close_stdin`](super::Process::close_stdin) for the other.
    pub stdin: Option<PipeWriter>,
    /// The read end of the process's standard output, if it was requested
    /// with `CreateStdOutPipe`. Don't close it early: [`PipeReader`] says why.
    pub stdout: Option<PipeReader>,
    /// The read end of the process's standard error, if it was requested
    /// with `CreateStdErrPipe`. Don't close it early either.
    pub stderr: Option<PipeReader>,
}

impl ProcessInfo {
    /// What HCS returned about a process.
    fn from_raw(info: &HCS_PROCESS_INFORMATION) -> Self {
        let own = |handle: HANDLE| {
            // SAFETY: HCS hands the caller new pipe handles, which the caller
            // must close, and only once for a call; null or
            // INVALID_HANDLE_VALUE means the pipe wasn't requested.
            (!handle.is_null() && handle != INVALID_HANDLE_VALUE)
                .then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
        };
        Self {
            process_id: info.ProcessId,
            stdin: own(info.StdInput).map(PipeWriter::from),
            stdout: own(info.StdOutput).map(PipeReader::from),
            stderr: own(info.StdError).map(PipeReader::from),
        }
    }
}

/// A completion callback, which runs once.
type Completion = Mutex<Option<Box<dyn FnOnce() + Send + 'static>>>;

/// The completion callbacks that HCS may still call.
static COMPLETIONS: Registry<Completion> = Registry::new();

/// What HCS calls about an operation.
enum Callback {
    Completion(Registration<Completion>),
    Notifications(Registration<EventContext>),
}

impl Callback {
    fn context(&self) -> *const c_void {
        match self {
            Self::Completion(registration) => registration.context(),
            Self::Notifications(registration) => registration.context(),
        }
    }
}

/// What an operation shares with its callback, and with the view of itself that
/// the callback gets. HCS's handles can be used from any thread.
struct State {
    /// Null until HCS created the operation.
    handle: AtomicPtr<c_void>,
    /// Whether it has a callback, and so can start only one call.
    has_callback: bool,
    /// Whether HCS took a call on it.
    started: AtomicBool,
    callbacks: Mutex<Callbacks>,
    /// Copies of the handles that its calls were given. Nobody says for how long
    /// HCS uses them.
    lent: Mutex<Vec<Box<dyn Send>>>,
}

/// HCS may call back while another thread drops the operation. So that the
/// callback never uses a closed handle, whichever of the two ends last closes
/// it.
#[derive(Default)]
struct Callbacks {
    running: usize,
    dropped: bool,
}

impl State {
    fn new(handle: HCS_OPERATION, has_callback: bool) -> Arc<Self> {
        Arc::new(Self {
            handle: AtomicPtr::new(handle),
            has_callback,
            started: AtomicBool::new(false),
            callbacks: Mutex::default(),
            lent: Mutex::default(),
        })
    }

    /// Calls `callback` with the operation, unless that was dropped already.
    fn call(self: &Arc<Self>, callback: impl FnOnce(&Operation)) {
        {
            let mut callbacks = lock(&self.callbacks);
            if callbacks.dropped {
                return;
            }
            callbacks.running += 1;
        }
        let operation = Operation {
            state: Arc::clone(self),
            owned: false,
            callback: None,
        };
        let _ = catch_unwind(AssertUnwindSafe(|| callback(&operation)));
        let close = {
            let mut callbacks = lock(&self.callbacks);
            callbacks.running -= 1;
            callbacks.dropped && callbacks.running == 0
        };
        if close {
            self.close();
        }
    }

    /// Closes the handle, unless a callback is using it: then that closes it.
    fn drop_operation(&self) {
        let close = {
            let mut callbacks = lock(&self.callbacks);
            callbacks.dropped = true;
            callbacks.running == 0
        };
        if close {
            self.close();
        }
    }

    fn close(&self) {
        // SAFETY: the handle is open, and nobody uses it any more. HCS allows
        // this in the operation's own callback too.
        let _ = unsafe { ffi::HcsCloseOperation(self.handle.load(Ordering::Acquire)) };
    }
}

/// Tracks one asynchronous HCS call: its progress, its result document, and
/// optionally a callback when it completes.
///
/// Closed on drop. A call that is still running goes on, but HCS doesn't
/// report on it any more, so a callback is dropped without being called.
///
/// Most methods in this crate have a blocking form that makes and waits on
/// an operation itself, and a `*_with` form that takes one, for callers that
/// want to wait later or be called back. To await a call instead, see the
/// `*_async` methods and [`OperationFuture`](super::OperationFuture).
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// use std::sync::mpsc;
///
/// use hcs_rs::computecore::{ComputeSystem, Operation};
///
/// let (sender, receiver) = mpsc::channel();
/// let operation = Operation::with_completion(move |operation| {
///     let _ = sender.send(operation.result());
/// })?;
/// ComputeSystem::enumerate_with(&operation, None)?;
/// // Something else could happen here, as long as `operation` is there.
/// println!("{}", receiver.recv().expect("the callback sends the result")?);
/// # Ok(())
/// # }
/// ```
///
/// An operation with a callback can start only one call. Without a
/// callback, it can be reused once the previous call completes.
pub struct Operation {
    state: Arc<State>,
    /// Whether to close the handle.
    owned: bool,
    /// What HCS calls, until this is dropped.
    callback: Option<Callback>,
}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operation")
            .field("handle", &self.as_raw())
            .field("callback", &self.state.has_callback)
            .finish()
    }
}

impl Operation {
    /// Creates an operation to wait on with [`wait`](Self::wait).
    pub fn new() -> Result<Self> {
        Self::created(State::new(core::ptr::null_mut(), false), None, |_| {
            // SAFETY: no context and no callback.
            unsafe { ffi::HcsCreateOperation(core::ptr::null(), None) }
        })
    }

    /// Creates an operation that calls `callback` once, on an HCS thread,
    /// when its call completes. The callback can read the result with
    /// [`result`](Self::result). A panic in it is caught and ignored.
    pub fn with_completion<F>(callback: F) -> Result<Self>
    where
        F: FnOnce(&Operation) + Send + 'static,
    {
        let state = State::new(core::ptr::null_mut(), true);
        let called = Arc::clone(&state);
        let completion = Box::new(move || called.call(callback));
        let completion = COMPLETIONS.register(Mutex::new(Some(completion)));
        Self::created(state, Some(Callback::Completion(completion)), |context| {
            // SAFETY: the context is a registry key, not a pointer; a late call
            // with it is ignored.
            unsafe { ffi::HcsCreateOperation(context, Some(completion_callback)) }
        })
    }

    /// Creates an operation that reports its events to `callback`: its
    /// completion ([`EventKind::OperationCallback`]) and, with `progress`,
    /// also how far the call is ([`EventKind::OperationProgress`]). The
    /// callback gets the operation too, and can read the result with
    /// [`result`](Self::result) on completion. Calls to it come from HCS
    /// threads, one at a time. A panic in it is caught and ignored. Windows
    /// Server 2025 has this, Windows Server 2022 doesn't.
    ///
    /// The callback is dropped after the completion event, or with the
    /// operation. Any event after that is ignored.
    ///
    /// [`EventKind::OperationCallback`]: super::EventKind::OperationCallback
    /// [`EventKind::OperationProgress`]: super::EventKind::OperationProgress
    pub fn with_notifications<F>(progress: bool, mut callback: F) -> Result<Self>
    where
        F: FnMut(&Operation, &Event) + Send + 'static,
    {
        let options = if progress {
            HcsOperationOptionProgressUpdate
        } else {
            HcsOperationOptionNone
        };
        let state = State::new(core::ptr::null_mut(), true);
        let called = Arc::clone(&state);
        let events = register_callback(
            move |event| called.call(|operation| callback(operation, event)),
            true,
        );
        Self::created(state, Some(Callback::Notifications(events)), |context| {
            // SAFETY: the context is a registry key, not a pointer; a late
            // event with it is ignored.
            unsafe {
                ffi::HcsCreateOperationWithNotifications(options, context, Some(event_callback))
            }
        })
    }

    /// Creates the operation with `create`, which gets the context to pass. If
    /// that fails, the callback is dropped and unregistered.
    fn created(
        state: Arc<State>,
        callback: Option<Callback>,
        create: impl FnOnce(*const c_void) -> Result<HCS_OPERATION>,
    ) -> Result<Self> {
        let handle = create(
            callback
                .as_ref()
                .map_or(core::ptr::null(), Callback::context),
        )?;
        if handle.is_null() {
            return Err(ffi::null_handle("HcsCreateOperation"));
        }
        state.handle.store(handle, Ordering::Release);
        Ok(Self {
            state,
            owned: true,
            callback,
        })
    }

    /// Starts the operation with `call`, one HCS call that takes its handle.
    /// With a callback, an operation starts only once.
    pub(crate) fn run(&self, call: impl FnOnce(HCS_OPERATION) -> Result<HRESULT>) -> Result<()> {
        let state = &self.state;
        if state.started.swap(true, Ordering::AcqRel) && state.has_callback {
            return Err(Error::with_detail(
                codes::HCS_E_OPERATION_ALREADY_STARTED,
                "an operation with a callback can start only one call",
            ));
        }
        let result = call(self.as_raw()).and_then(|hresult| {
            check(hresult).or_else(|_| {
                // HCS may say why it refused the call.
                let mut document = LocalString::new();
                // SAFETY: as in `result`.
                let _ = unsafe { ffi::HcsGetOperationResult(self.as_raw(), &mut document.0) };
                check_with_document(hresult, &document).map(drop)
            })
        });
        if result.is_err() {
            // It has nothing to report, so the next call can use the operation.
            state.started.store(false, Ordering::Release);
        }
        result
    }

    /// The ID HCS gave the operation when a call started it, or `None`
    /// before that.
    pub fn id(&self) -> Result<Option<u64>> {
        // SAFETY: the handle is open.
        let id = unsafe { ffi::HcsGetOperationId(self.as_raw()) }?;
        Ok((id != u64::MAX).then_some(id))
    }

    /// The kind of call the operation tracks.
    pub fn operation_type(&self) -> Result<OperationType> {
        // SAFETY: the handle is open.
        Ok(OperationType::from_raw(unsafe {
            ffi::HcsGetOperationType(self.as_raw())
        }?))
    }

    /// The properties of the operation, as a JSON document, such as its
    /// progress. `options` says which ones. Not in Microsoft's reference;
    /// Windows Server 2022 doesn't have it. Windows Server 2025 fails with
    /// `HCS_E_INVALID_STATE` for the calls that this crate's tests make, so it
    /// isn't known which calls have any.
    pub fn properties(&self, options: Option<&str>) -> Result<String> {
        let options = WideArg::new(options.unwrap_or("{}"))?;
        let mut document = LocalString::new();
        // SAFETY: the handle is open, `options` is NUL-terminated, and
        // `document` receives a string HCS allocates.
        let hresult = unsafe {
            ffi::HcsGetOperationProperties(self.as_raw(), options.as_ptr(), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// The result document of a completed call. An error has the call's
    /// HRESULT, with the HCS error document as its detail: a
    /// [`ResultError`](crate::schema::responses::service::ResultError). While
    /// the call runs, this fails with `HCS_E_OPERATION_PENDING`.
    pub fn result(&self) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe { ffi::HcsGetOperationResult(self.as_raw(), &mut document.0) }?;
        check_with_document(hresult, &document)
    }

    /// The result document and the process of a completed `create_process` or
    /// `Process::info` call. HCS hands out the process's pipes once: asking for
    /// the same call again fails with `HCS_E_PROCESS_INFO_NOT_AVAILABLE`.
    pub fn result_with_process_info(&self) -> Result<(ProcessInfo, String)> {
        let mut info = HCS_PROCESS_INFORMATION::default();
        let mut document = LocalString::new();
        // SAFETY: the handle is open; `info` and `document` are valid outputs.
        let hresult = unsafe {
            ffi::HcsGetOperationResultAndProcessInfo(self.as_raw(), &mut info, &mut document.0)
        }?;
        let text = check_with_document(hresult, &document)?;
        Ok((ProcessInfo::from_raw(&info), text))
    }

    /// Waits for the call to complete, forever if `timeout` is `None`, and
    /// returns its result document, as [`result`](Self::result) does. It
    /// fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForOperationResult(self.as_raw(), timeout_ms(timeout), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// Waits as [`wait`](Self::wait) does, and also returns the process the
    /// call started or described, as
    /// [`result_with_process_info`](Self::result_with_process_info) does.
    pub fn wait_with_process_info(
        &self,
        timeout: Option<Duration>,
    ) -> Result<(ProcessInfo, String)> {
        let mut info = HCS_PROCESS_INFORMATION::default();
        let mut document = LocalString::new();
        // SAFETY: the handle is open; `info` and `document` are valid outputs.
        let hresult = unsafe {
            ffi::HcsWaitForOperationResultAndProcessInfo(
                self.as_raw(),
                timeout_ms(timeout),
                &mut info,
                &mut document.0,
            )
        }?;
        let text = check_with_document(hresult, &document)?;
        Ok((ProcessInfo::from_raw(&info), text))
    }

    /// Asks HCS to cancel the call. It may complete nevertheless: a VM that was
    /// starting on Windows Server 2025 did. After it completed, this fails with
    /// `ERROR_NOT_FOUND`, or `E_INVALIDARG` if it was
    /// [`ComputeSystem::enumerate_with`](super::ComputeSystem::enumerate_with).
    /// Windows Server 2022 can't cancel calls, and always fails with `E_NOTIMPL`.
    pub fn cancel(&self) -> Result<()> {
        // SAFETY: the handle is open.
        check(unsafe { ffi::HcsCancelOperation(self.as_raw()) }?)
    }

    /// The handle of the compute system the call was made on, if any. It
    /// belongs to the [`ComputeSystem`](super::ComputeSystem) that made the
    /// call, and is closed with that.
    pub fn compute_system(&self) -> Result<Option<RawHcsHandle>> {
        // SAFETY: the handle is open.
        let system = unsafe { ffi::HcsGetComputeSystemFromOperation(self.as_raw()) }?;
        Ok((!system.is_null()).then_some(system))
    }

    /// The handle of the process the call was made on, if any. It belongs to
    /// the [`Process`](super::Process) that made the call, and is closed with
    /// that.
    pub fn process(&self) -> Result<Option<RawHcsHandle>> {
        // SAFETY: the handle is open.
        let process = unsafe { ffi::HcsGetProcessFromOperation(self.as_raw()) }?;
        Ok((!process.is_null()).then_some(process))
    }

    /// Hands a file or job object to the call the operation starts next, under
    /// `uri`. HCS gets a copy of the handle, which is closed with the
    /// operation. Windows Server 2025 has this, Windows Server 2022 doesn't.
    /// **Not tested.**
    pub fn add_resource(
        &self,
        resource_type: ResourceType,
        uri: &str,
        handle: BorrowedHandle<'_>,
    ) -> Result<()> {
        let kind = match resource_type {
            ResourceType::File => HcsResourceTypeFile,
            ResourceType::Job => HcsResourceTypeJob,
        };
        let copy = handle.try_clone_to_owned()?;
        self.lend(kind, uri, copy.as_raw_handle(), copy)
    }

    /// Hands a socket to the call the operation starts next, under `uri`,
    /// such as [`LIVE_MIGRATION_SOCKET`](super::LIVE_MIGRATION_SOCKET). HCS gets
    /// a copy of the handle, which is closed with the operation. Not in
    /// Microsoft's reference, and not in Windows Server 2022.
    pub fn add_socket(&self, uri: &str, socket: BorrowedSocket<'_>) -> Result<()> {
        /// hcsshim's `HcsResourceTypeSocket`.
        const SOCKET: HCS_RESOURCE_TYPE = 4;
        let copy = socket.try_clone_to_owned()?;
        self.lend(SOCKET, uri, copy.as_raw_socket() as HANDLE, copy)
    }

    /// Gives HCS `handle`, which `owner` closes.
    fn lend(
        &self,
        kind: HCS_RESOURCE_TYPE,
        uri: &str,
        handle: HANDLE,
        owner: impl Send + 'static,
    ) -> Result<()> {
        let uri = WideArg::new(uri)?;
        // SAFETY: both handles are open, and `uri` is NUL-terminated.
        check(unsafe {
            ffi::HcsAddResourceToOperation(self.as_raw(), kind, uri.as_ptr(), handle)
        }?)?;
        lock(&self.state.lent).push(Box::new(owner));
        Ok(())
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseOperation`, which its callback can do, but no other thread
    /// while that runs.
    ///
    /// A callback stays registered until HCS has reported the completion, for
    /// good if the handle is closed before that. Copies of handles that its
    /// calls were given stay open for good.
    pub fn into_raw(mut self) -> RawHcsHandle {
        match self.callback.take() {
            Some(Callback::Completion(completion)) => completion.keep(),
            Some(Callback::Notifications(events)) => events.keep(),
            None => {}
        }
        core::mem::forget(core::mem::take(&mut *lock(&self.state.lent)));
        self.owned = false;
        self.as_raw()
    }

    /// Takes ownership of an operation handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_OPERATION` that nobody else owns. It is
    /// closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self::from_handle(handle, true)
    }

    fn from_handle(handle: HCS_OPERATION, owned: bool) -> Self {
        Self {
            state: State::new(handle, false),
            owned,
            callback: None,
        }
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.state.handle.load(Ordering::Acquire)
    }

    /// A view of an operation handle the caller doesn't own.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_OPERATION` that stays open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self::from_handle(handle, false))
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // HCS doesn't call back about a closed operation. A call that is
        // already on its way finds nothing.
        drop(self.callback.take());
        if self.owned {
            self.state.drop_operation();
        }
    }
}

unsafe extern "system" fn completion_callback(_operation: HCS_OPERATION, context: *const c_void) {
    let Some(completion) = COMPLETIONS.take(context) else {
        return;
    };
    let callback = lock(&completion).take();
    if let Some(callback) = callback {
        let _ = catch_unwind(AssertUnwindSafe(callback));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn a_refused_call_frees_the_callback() {
        let captured = Arc::new(());
        let completion = {
            let captured = Arc::clone(&captured);
            Operation::with_completion(move |_| drop(captured)).unwrap()
        };
        let mut operations = vec![completion];
        // Windows Server 2019 doesn't have these.
        let notified = Arc::clone(&captured);
        operations.extend(Operation::with_notifications(false, move |_, _| {
            let _ = &notified;
        }));
        for operation in &operations {
            // It isn't used up by calls that never started.
            for _ in 0..2 {
                let error = operation.run(|_| Ok(codes::E_FAIL.0)).unwrap_err();
                assert_eq!(error.code(), codes::E_FAIL);
            }
        }
        drop(operations);
        assert_eq!(Arc::strong_count(&captured), 1);
    }
}
