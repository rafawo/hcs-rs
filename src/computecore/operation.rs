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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::{Error, Result, codes};

use super::event::{Event, Registration, event_callback};
use super::ffi::{self, LocalString, WideArg, check, check_with_document, timeout_ms};
use super::pipe::{PipeReader, PipeWriter};
use super::process::Process;
use super::system::ComputeSystem;
use crate::handle::{Borrowed, RawHcsHandle};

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
    /// A value this crate doesn't know.
    Other(i32),
}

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
#[derive(Debug)]
pub struct ProcessInfo {
    /// The process ID inside the compute system.
    pub process_id: u32,
    /// The write end of the process's standard input, if it was requested
    /// with `CreateStdInPipe`.
    pub stdin: Option<PipeWriter>,
    /// The read end of the process's standard output, if it was requested
    /// with `CreateStdOutPipe`.
    pub stdout: Option<PipeReader>,
    /// The read end of the process's standard error, if it was requested
    /// with `CreateStdErrPipe`.
    pub stderr: Option<PipeReader>,
}

impl ProcessInfo {
    fn from_raw(info: &HCS_PROCESS_INFORMATION) -> Self {
        let own = |handle: HANDLE| {
            // SAFETY: HCS hands the caller new pipe handles, which the caller
            // must close; null or INVALID_HANDLE_VALUE means the pipe wasn't
            // requested.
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

type CompletionFn = Box<dyn FnOnce(&Operation) + Send + 'static>;

/// A completion callback shared between an [`Operation`] and HCS. HCS holds
/// one reference from the moment the operation is created and drops it when
/// the callback runs, so the callback never sees freed memory, even if the
/// operation was closed first.
struct Completion(Mutex<Option<CompletionFn>>);

/// Tracks one asynchronous HCS call: its progress, its result document, and
/// optionally a callback when it completes. Closed on drop.
///
/// Most methods in this crate have a blocking form that makes and waits on
/// an operation itself, and a `*_with` form that takes one, for callers that
/// want to wait later, cancel, or be called back. To await a call instead,
/// see the `*_async` methods and [`OperationFuture`](super::OperationFuture).
///
/// ```no_run
/// # fn main() -> winerror_rs::Result<()> {
/// use hcs_rs::computecore::{ComputeSystem, Operation};
///
/// let operation = Operation::with_completion(|operation| {
///     println!("enumerate finished: {:?}", operation.result());
/// })?;
/// ComputeSystem::enumerate_with(&operation, None)?;
/// # Ok(())
/// # }
/// ```
///
/// An operation with a callback can start only one call. Without a
/// callback, it can be reused once the previous call completes.
pub struct Operation {
    handle: HCS_OPERATION,
    completion: Option<Arc<Completion>>,
    events: Option<Registration>,
    started: AtomicBool,
}

// SAFETY: HCS operation handles can be used from any thread, and the
// callbacks are `Send`.
unsafe impl Send for Operation {}
// SAFETY: as above; every `&self` method is a thread-safe HCS call.
unsafe impl Sync for Operation {}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operation")
            .field("handle", &self.handle)
            .field("completion", &self.completion.is_some())
            .field("events", &self.events.is_some())
            .finish()
    }
}

impl Operation {
    /// Creates an operation to wait on with [`wait`](Self::wait).
    pub fn new() -> Result<Self> {
        // SAFETY: no context and no callback.
        let handle = unsafe { ffi::HcsCreateOperation(core::ptr::null(), None) }?;
        Self::created(handle, None, None)
    }

    /// Creates an operation that calls `callback` once, on an HCS thread,
    /// when its call completes. The callback can read the result with
    /// [`result`](Self::result). A panic in it is caught and ignored.
    pub fn with_completion<F>(callback: F) -> Result<Self>
    where
        F: FnOnce(&Operation) + Send + 'static,
    {
        let completion = Arc::new(Completion(Mutex::new(Some(Box::new(callback)))));
        let context = Arc::into_raw(Arc::clone(&completion));
        // SAFETY: `context` stays valid until the trampoline takes it back.
        let handle = unsafe { ffi::HcsCreateOperation(context.cast(), Some(completion_callback)) };
        match handle {
            Ok(handle) if !handle.is_null() => Self::created(handle, Some(completion), None),
            other => {
                // SAFETY: HCS didn't take the reference; give it back.
                unsafe { Arc::decrement_strong_count(context) };
                Self::created(other?, None, None)
            }
        }
    }

    /// Creates an operation that reports its events to `callback`: its
    /// completion ([`EventKind::OperationCallback`](super::EventKind)) and,
    /// with `progress`, progress updates along the way. Calls to `callback`
    /// come from HCS threads, one at a time. A panic in it is caught and
    /// ignored. Added in Windows Server 2022.
    ///
    /// The callback is freed after the completion event, or on drop if the
    /// operation never started a call. Any event after the completion is
    /// ignored.
    pub fn with_notifications<F>(progress: bool, callback: F) -> Result<Self>
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        let options = if progress {
            HcsOperationOptionProgressUpdate
        } else {
            HcsOperationOptionNone
        };
        let events = Registration::new(callback, true);
        // SAFETY: the context is a registry key, not a pointer; a late
        // event with it is ignored.
        let handle = unsafe {
            ffi::HcsCreateOperationWithNotifications(
                options,
                events.context(),
                Some(event_callback),
            )
        }?;
        // On failure, `events` is dropped and unregistered.
        Self::created(handle, None, Some(events))
    }

    fn created(
        handle: HCS_OPERATION,
        completion: Option<Arc<Completion>>,
        events: Option<Registration>,
    ) -> Result<Self> {
        if handle.is_null() {
            return Err(ffi::null_handle("HcsCreateOperation"));
        }
        Ok(Self {
            handle,
            completion,
            events,
            started: AtomicBool::new(false),
        })
    }

    /// The handle to pass to an HCS call that starts the operation. With a
    /// callback, an operation starts only once.
    pub(crate) fn start(&self) -> Result<HCS_OPERATION> {
        let has_callback = self.completion.is_some() || self.events.is_some();
        if self.started.swap(true, Ordering::AcqRel) && has_callback {
            return Err(Error::with_detail(
                codes::HCS_E_OPERATION_ALREADY_STARTED,
                "an operation with a callback can start only one call",
            ));
        }
        Ok(self.handle)
    }

    /// The ID HCS gave the operation when a call started it, or `None`
    /// before that.
    pub fn id(&self) -> Result<Option<u64>> {
        // SAFETY: the handle is open.
        let id = unsafe { ffi::HcsGetOperationId(self.handle) }?;
        Ok((id != u64::MAX).then_some(id))
    }

    /// The kind of call the operation tracks.
    pub fn operation_type(&self) -> Result<OperationType> {
        // SAFETY: the handle is open.
        Ok(OperationType::from_raw(unsafe {
            ffi::HcsGetOperationType(self.handle)
        }?))
    }

    /// The properties of the operation, as a JSON document, such as its
    /// progress. `options` says which ones. Not in Microsoft's reference;
    /// only newer Windows versions have it.
    pub fn properties(&self, options: Option<&str>) -> Result<String> {
        let options = WideArg::optional(options);
        let mut document = LocalString::new();
        // SAFETY: the handle is open, `options` is null or NUL-terminated,
        // and `document` receives a string HCS allocates.
        let hresult = unsafe {
            ffi::HcsGetOperationProperties(self.handle, options.as_ptr(), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// The result document of a completed call. An error has the call's
    /// HRESULT, with the HCS error document as its detail. While the call
    /// runs, this fails with `HCS_E_OPERATION_PENDING`.
    pub fn result(&self) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe { ffi::HcsGetOperationResult(self.handle, &mut document.0) }?;
        check_with_document(hresult, &document)
    }

    /// The result document and the new process of a completed
    /// `create_process` or `Process::info` call.
    pub fn result_with_process_info(&self) -> Result<(ProcessInfo, String)> {
        let mut info = HCS_PROCESS_INFORMATION::default();
        let mut document = LocalString::new();
        // SAFETY: the handle is open; `info` and `document` are valid outputs.
        let hresult = unsafe {
            ffi::HcsGetOperationResultAndProcessInfo(self.handle, &mut info, &mut document.0)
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
            ffi::HcsWaitForOperationResult(self.handle, timeout_ms(timeout), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// Waits as [`wait`](Self::wait) does, and also returns the process the
    /// call started or described.
    pub fn wait_with_process_info(
        &self,
        timeout: Option<Duration>,
    ) -> Result<(ProcessInfo, String)> {
        let mut info = HCS_PROCESS_INFORMATION::default();
        let mut document = LocalString::new();
        // SAFETY: the handle is open; `info` and `document` are valid outputs.
        let hresult = unsafe {
            ffi::HcsWaitForOperationResultAndProcessInfo(
                self.handle,
                timeout_ms(timeout),
                &mut info,
                &mut document.0,
            )
        }?;
        let text = check_with_document(hresult, &document)?;
        Ok((ProcessInfo::from_raw(&info), text))
    }

    /// Asks HCS to cancel the call.
    pub fn cancel(&self) -> Result<()> {
        // SAFETY: the handle is open.
        check(unsafe { ffi::HcsCancelOperation(self.handle) }?)
    }

    /// The compute system the call was made on, if any. HCS keeps owning
    /// the handle.
    pub fn compute_system(&self) -> Result<Option<Borrowed<'_, ComputeSystem>>> {
        // SAFETY: the handle is open.
        let system = unsafe { ffi::HcsGetComputeSystemFromOperation(self.handle) }?;
        // SAFETY: the handle belongs to the call and outlives this borrow of
        // the operation.
        Ok((!system.is_null()).then(|| unsafe { ComputeSystem::borrow_raw(system) }))
    }

    /// The process the call was made on, if any. HCS keeps owning the
    /// handle.
    pub fn process(&self) -> Result<Option<Borrowed<'_, Process>>> {
        // SAFETY: the handle is open.
        let process = unsafe { ffi::HcsGetProcessFromOperation(self.handle) }?;
        // SAFETY: as for `compute_system`.
        Ok((!process.is_null()).then(|| unsafe { Process::borrow_raw(process) }))
    }

    /// Hands a file or job object to the call the operation starts next,
    /// under `uri`. Added in Windows Server 2022.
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
        let uri = WideArg::new(uri);
        // SAFETY: the handle is open, `uri` is NUL-terminated, and the
        // borrowed handle is valid for the call.
        check(unsafe {
            ffi::HcsAddResourceToOperation(self.handle, kind, uri.as_ptr(), handle.as_raw_handle())
        }?)
    }

    /// Hands a socket to the call the operation starts next, under `uri`,
    /// such as [`LIVE_MIGRATION_SOCKET`](super::LIVE_MIGRATION_SOCKET). Not
    /// in Microsoft's reference; only newer Windows versions take one.
    pub fn add_socket(&self, uri: &str, socket: BorrowedSocket<'_>) -> Result<()> {
        /// hcsshim's `HcsResourceTypeSocket`.
        const SOCKET: HCS_RESOURCE_TYPE = 4;
        let uri = WideArg::new(uri);
        let socket = socket.as_raw_socket() as HANDLE;
        // SAFETY: the handle is open, `uri` is NUL-terminated, and the
        // borrowed socket is open for the call.
        check(unsafe { ffi::HcsAddResourceToOperation(self.handle, SOCKET, uri.as_ptr(), socket) }?)
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseOperation`.
    ///
    /// A callback stays registered, and its context is freed when it runs.
    pub fn into_raw(self) -> RawHcsHandle {
        let mut this = core::mem::ManuallyDrop::new(self);
        // The completion context's own reference stays with HCS; drop ours.
        drop(this.completion.take());
        if let Some(events) = this.events.take() {
            events.keep();
        }
        this.handle
    }

    /// Takes ownership of an operation handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_OPERATION` that nobody else owns. It is
    /// closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self {
            handle,
            completion: None,
            events: None,
            started: AtomicBool::new(false),
        }
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of an operation handle the caller doesn't own.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_OPERATION` that stays open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        // SAFETY: the caller promised the handle is open for `'a`, and the
        // view never closes it.
        Borrowed::new(unsafe { Self::from_raw(handle) })
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: the handle is open and owned by `self`.
        let _ = unsafe { ffi::HcsCloseOperation(self.handle) };
        if !self.started.load(Ordering::Acquire) {
            // HCS never ran the call, so it will never run the callback:
            // free the reference it was given.
            if let Some(completion) = &self.completion {
                // SAFETY: the reference made in `with_completion` is unused.
                unsafe { Arc::decrement_strong_count(Arc::as_ptr(completion)) };
            }
            // Dropping `events` unregisters the notification callback.
        } else if let Some(events) = self.events.take() {
            // HCS may still report on the call: the callback stays
            // registered until its completion event.
            events.keep();
        }
    }
}

unsafe extern "system" fn completion_callback(operation: HCS_OPERATION, context: *const c_void) {
    // SAFETY: `context` is the reference `with_completion` gave HCS, which
    // HCS passes back once; taking it here frees it after the call.
    let completion = unsafe { Arc::from_raw(context.cast::<Completion>()) };
    let callback = completion.0.lock().ok().and_then(|mut slot| slot.take());
    if let Some(callback) = callback {
        // SAFETY: HCS keeps the operation open while its callback runs.
        let operation = unsafe { Operation::borrow_raw(operation) };
        let _ = catch_unwind(AssertUnwindSafe(|| callback(&operation)));
    }
}
