// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Compute systems: containers and virtual machines.

use core::ffi::c_void;
use core::fmt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::time::Duration;

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::Result;

use super::event::{Event, EventOptions, Events, already_exited, event_callback};
use super::ffi::{self, LocalString, WideArg, check, check_with_document, timeout_ms};
use super::future::OperationFuture;
use super::operation::{Operation, ProcessInfo};
use super::process::Process;
use crate::handle::{Borrowed, RawHcsHandle};

/// `GENERIC_ALL`, the access every open in this crate asks for.
pub(crate) const GENERIC_ALL: u32 = 0x1000_0000;

/// A compute system: a container or a virtual machine. Closed on drop.
///
/// Every call takes and returns JSON documents from the
/// [HCS schema](https://learn.microsoft.com/virtualization/api/hcs/schemareference),
/// as text. With the `schema` feature, build them with
/// [`crate::schema`] and `serde_json`.
///
/// # Closing the last handle
///
/// Dropping a `ComputeSystem` closes its handle. If the document it was
/// created from sets `ShouldTerminateOnLastHandleClosed`, closing the last
/// handle also terminates the system, so dropping the value stops a running
/// container or VM. Use [`into_raw`](Self::into_raw) for a system that must
/// outlive the value, or [`open`](Self::open) for a second handle. Without
/// that field, a drop only closes the handle and the system keeps running.
pub struct ComputeSystem {
    handle: HCS_SYSTEM,
    /// Whether to close the handle.
    owned: bool,
    events: Events,
}

// SAFETY: HCS compute system handles can be used from any thread, and the
// callback is `Send`.
unsafe impl Send for ComputeSystem {}
// SAFETY: as above; every `&self` method is a thread-safe HCS call.
unsafe impl Sync for ComputeSystem {}

impl fmt::Debug for ComputeSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComputeSystem")
            .field("handle", &self.handle)
            .field("callback", &self.events.has_callback())
            .finish()
    }
}

/// Defines a blocking method and its `*_with` and `*_async` forms for a call that takes a
/// handle, an operation and an optional options document.
macro_rules! options_call {
    ($(#[$doc:meta])* $name:ident, $name_with:ident, $name_async:ident, $function:ident, $handle:ident) => {
        $(#[$doc])*
        ///
        /// Blocks until the call completes.
        pub fn $name(&self, options: Option<&str>) -> Result<()> {
            let operation = Operation::new()?;
            self.$name_with(&operation, options)?;
            operation.wait(None).map(drop)
        }

        $(#[$doc])*
        ///
        /// Starts the call on `operation` and returns without waiting.
        pub fn $name_with(&self, operation: &Operation, options: Option<&str>) -> Result<()> {
            let options = WideArg::optional(options)?;
            // SAFETY: both handles are open and `options` is null or
            // NUL-terminated.
            operation.run(|operation| unsafe {
                ffi::$function(self.$handle, operation, options.as_ptr())
            })
        }

        $(#[$doc])*
        ///
        /// Resolves when the call completes.
        pub async fn $name_async(&self, options: Option<&str>) -> Result<()> {
            OperationFuture::start(|operation| self.$name_with(operation, options))?
                .await
                .map(drop)
        }
    };
}
pub(crate) use options_call;

impl ComputeSystem {
    /// Creates a compute system with `id` from a `ComputeSystem` document.
    /// Blocks until the system is created; it isn't started yet.
    pub fn create(id: &str, configuration: &str) -> Result<Self> {
        Self::created(|operation| Self::create_with(operation, id, configuration))
    }

    /// Creates a compute system as [`create`](Self::create) does. Resolves
    /// when it is created.
    pub async fn create_async(id: &str, configuration: &str) -> Result<Self> {
        Self::created_async(|operation| Self::create_with(operation, id, configuration)).await
    }

    fn created(create: impl FnOnce(&Operation) -> Result<Self>) -> Result<Self> {
        let operation = Operation::new()?;
        let system = create(&operation)?;
        operation.wait(None)?;
        Ok(system)
    }

    async fn created_async(create: impl FnOnce(&Operation) -> Result<Self>) -> Result<Self> {
        let mut system = None;
        OperationFuture::start(|operation| {
            system = Some(create(operation)?);
            Ok(())
        })?
        .await?;
        Ok(system.expect("the call returned a handle"))
    }

    /// Starts creating a compute system on `operation`. The handle is
    /// usable once the operation completes.
    pub fn create_with(operation: &Operation, id: &str, configuration: &str) -> Result<Self> {
        let id = WideArg::new(id)?;
        let configuration = WideArg::new(configuration)?;
        let mut handle = core::ptr::null_mut();
        // SAFETY: the strings are NUL-terminated, the operation is open, a
        // null security descriptor means the default one, and `handle`
        // receives the new handle.
        operation.run(|operation| unsafe {
            ffi::HcsCreateComputeSystem(
                id.as_ptr(),
                configuration.as_ptr(),
                operation,
                core::ptr::null(),
                &mut handle,
            )
        })?;
        Ok(Self::from_handle(handle, true))
    }

    /// Creates a compute system as [`create`](Self::create) does, in the
    /// namespace `namespace`. Added in Windows Server 2022.
    pub fn create_in_namespace(namespace: &str, id: &str, configuration: &str) -> Result<Self> {
        Self::created(|operation| {
            Self::create_in_namespace_with(operation, namespace, id, configuration)
        })
    }

    /// Creates a compute system as
    /// [`create_in_namespace`](Self::create_in_namespace) does. Resolves when
    /// it is created. Added in Windows Server 2022.
    pub async fn create_in_namespace_async(
        namespace: &str,
        id: &str,
        configuration: &str,
    ) -> Result<Self> {
        Self::created_async(|operation| {
            Self::create_in_namespace_with(operation, namespace, id, configuration)
        })
        .await
    }

    /// Starts creating a compute system in the namespace `namespace` on
    /// `operation`. Added in Windows Server 2022.
    pub fn create_in_namespace_with(
        operation: &Operation,
        namespace: &str,
        id: &str,
        configuration: &str,
    ) -> Result<Self> {
        let namespace = WideArg::new(namespace)?;
        let id = WideArg::new(id)?;
        let configuration = WideArg::new(configuration)?;
        let mut handle = core::ptr::null_mut();
        // SAFETY: as in `create_with`; null options mean the defaults.
        operation.run(|operation| unsafe {
            ffi::HcsCreateComputeSystemInNamespace(
                namespace.as_ptr(),
                id.as_ptr(),
                configuration.as_ptr(),
                operation,
                core::ptr::null(),
                &mut handle,
            )
        })?;
        Ok(Self::from_handle(handle, true))
    }

    /// Opens the existing compute system `id`.
    pub fn open(id: &str) -> Result<Self> {
        let id = WideArg::new(id)?;
        let mut handle = core::ptr::null_mut();
        // SAFETY: `id` is NUL-terminated and `handle` receives the handle.
        check(unsafe { ffi::HcsOpenComputeSystem(id.as_ptr(), GENERIC_ALL, &mut handle) }?)?;
        Ok(Self::from_handle(handle, true))
    }

    /// Opens the existing compute system `id` in the namespace `namespace`.
    /// Added in Windows Server 2022.
    pub fn open_in_namespace(namespace: &str, id: &str) -> Result<Self> {
        let namespace = WideArg::new(namespace)?;
        let id = WideArg::new(id)?;
        let mut handle = core::ptr::null_mut();
        // SAFETY: as in `open`.
        check(unsafe {
            ffi::HcsOpenComputeSystemInNamespace(
                namespace.as_ptr(),
                id.as_ptr(),
                GENERIC_ALL,
                &mut handle,
            )
        }?)?;
        Ok(Self::from_handle(handle, true))
    }

    /// Lists the compute systems the caller can see, as a JSON array of
    /// `Properties` documents. `query` is a `SystemQuery` document; `None`
    /// lists them all.
    pub fn enumerate(query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        Self::enumerate_with(&operation, query)?;
        operation.wait(None)
    }

    /// Lists the compute systems as [`enumerate`](Self::enumerate) does.
    /// Resolves to the list.
    pub async fn enumerate_async(query: Option<&str>) -> Result<String> {
        OperationFuture::start(|operation| Self::enumerate_with(operation, query))?.await
    }

    /// Starts listing the compute systems on `operation`; its result is the
    /// list.
    pub fn enumerate_with(operation: &Operation, query: Option<&str>) -> Result<()> {
        let query = WideArg::new(query.unwrap_or("{}"))?;
        // SAFETY: `query` is NUL-terminated and the operation is open.
        operation
            .run(|operation| unsafe { ffi::HcsEnumerateComputeSystems(query.as_ptr(), operation) })
    }

    /// Lists the compute systems in the namespace `namespace`, as
    /// [`enumerate`](Self::enumerate) does. Added in Windows Server 2022.
    pub fn enumerate_in_namespace(namespace: &str, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        Self::enumerate_in_namespace_with(&operation, namespace, query)?;
        operation.wait(None)
    }

    /// Lists the compute systems as
    /// [`enumerate_in_namespace`](Self::enumerate_in_namespace) does.
    /// Resolves to the list. Added in Windows Server 2022.
    pub async fn enumerate_in_namespace_async(
        namespace: &str,
        query: Option<&str>,
    ) -> Result<String> {
        OperationFuture::start(|operation| {
            Self::enumerate_in_namespace_with(operation, namespace, query)
        })?
        .await
    }

    /// Starts listing the compute systems in the namespace `namespace` on
    /// `operation`; its result is the list. Added in Windows Server 2022.
    pub fn enumerate_in_namespace_with(
        operation: &Operation,
        namespace: &str,
        query: Option<&str>,
    ) -> Result<()> {
        let namespace = WideArg::new(namespace)?;
        let query = WideArg::new(query.unwrap_or("{}"))?;
        // SAFETY: the strings are NUL-terminated and the operation is open.
        operation.run(|operation| unsafe {
            ffi::HcsEnumerateComputeSystemsInNamespace(
                namespace.as_ptr(),
                query.as_ptr(),
                operation,
            )
        })
    }

    options_call!(
        /// Starts the compute system.
        start,
        start_with,
        start_async,
        HcsStartComputeSystem,
        handle
    );
    options_call!(
        /// Asks the guest to shut down cleanly.
        shutdown,
        shutdown_with,
        shutdown_async,
        HcsShutDownComputeSystem,
        handle
    );
    options_call!(
        /// Stops the compute system at once.
        terminate,
        terminate_with,
        terminate_async,
        HcsTerminateComputeSystem,
        handle
    );
    options_call!(
        /// Pauses the compute system. `options` is a `PauseOptions` document.
        pause,
        pause_with,
        pause_async,
        HcsPauseComputeSystem,
        handle
    );
    options_call!(
        /// Resumes a paused compute system.
        resume,
        resume_with,
        resume_async,
        HcsResumeComputeSystem,
        handle
    );
    options_call!(
        /// Saves the compute system's state. `options` is a `SaveOptions`
        /// document.
        save,
        save_with,
        save_async,
        HcsSaveComputeSystem,
        handle
    );
    options_call!(
        /// Crashes the guest, for a crash dump. `options` is a
        /// `CrashOptions` document. Added in Windows Server 2022.
        crash,
        crash_with,
        crash_async,
        HcsCrashComputeSystem,
        handle
    );

    options_call!(
        /// Prepares a running VM to migrate to another host. `options` is a
        /// `MigrationInitializeOptions` document. Not in Microsoft's
        /// reference; only newer Windows versions have it.
        initialize_live_migration_on_source,
        initialize_live_migration_on_source_with,
        initialize_live_migration_on_source_async,
        HcsInitializeLiveMigrationOnSource,
        handle
    );
    options_call!(
        /// Starts the source's side of a live migration. The operation needs
        /// the connection to the other host, from
        /// [`Operation::add_socket`], so use the `_with` form. `options` is
        /// a `MigrationStartOptions` document. Not in Microsoft's reference;
        /// only newer Windows versions have it.
        start_live_migration_on_source,
        start_live_migration_on_source_with,
        start_live_migration_on_source_async,
        HcsStartLiveMigrationOnSource,
        handle
    );
    options_call!(
        /// Sends or receives the VM's memory, on either side of a live
        /// migration. `options` is a `MigrationTransferOptions` document.
        /// Not in Microsoft's reference; only newer Windows versions have
        /// it.
        start_live_migration_transfer,
        start_live_migration_transfer_with,
        start_live_migration_transfer_async,
        HcsStartLiveMigrationTransfer,
        handle
    );
    options_call!(
        /// Ends a live migration, by resuming or stopping the VM on this
        /// side. `options` is a `MigrationFinalizedOptions` document. Not in
        /// Microsoft's reference; only newer Windows versions have it.
        finalize_live_migration,
        finalize_live_migration_with,
        finalize_live_migration_async,
        HcsFinalizeLiveMigration,
        handle
    );
    options_call!(
        /// Cancels a live migration. `options` is a `MigrationCancelOptions`
        /// document. Not in Microsoft's reference; only newer Windows
        /// versions have it.
        cancel_live_migration,
        cancel_live_migration_with,
        cancel_live_migration_async,
        HcsCancelLiveMigration,
        handle
    );

    /// The compute system's properties, as a `Properties` document.
    /// `query` is a `System_PropertyQuery` document; `None` returns the
    /// basic properties.
    pub fn properties(&self, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        self.properties_with(&operation, query)?;
        operation.wait(None)
    }

    /// Resolves to the compute system's properties, as
    /// [`properties`](Self::properties) returns them.
    pub async fn properties_async(&self, query: Option<&str>) -> Result<String> {
        OperationFuture::start(|operation| self.properties_with(operation, query))?.await
    }

    /// Starts a property query on `operation`; its result is the
    /// `Properties` document.
    pub fn properties_with(&self, operation: &Operation, query: Option<&str>) -> Result<()> {
        let query = WideArg::optional(query)?;
        // SAFETY: both handles are open and `query` is null or NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsGetComputeSystemProperties(self.handle, operation, query.as_ptr())
        })
    }

    /// Changes the running compute system with a `ModifySettingRequest`
    /// document. Blocks until the change is made.
    pub fn modify(&self, configuration: &str) -> Result<()> {
        let operation = Operation::new()?;
        self.modify_with(&operation, configuration, None)?;
        operation.wait(None).map(drop)
    }

    /// Changes the running compute system as [`modify`](Self::modify) does.
    /// Resolves when the change is made.
    pub async fn modify_async(&self, configuration: &str) -> Result<()> {
        OperationFuture::start(|operation| self.modify_with(operation, configuration, None))?
            .await
            .map(drop)
    }

    /// Starts a change on `operation`. `identity` is a token handle the
    /// change runs as, if any.
    pub fn modify_with(
        &self,
        operation: &Operation,
        configuration: &str,
        identity: Option<BorrowedHandle<'_>>,
    ) -> Result<()> {
        let configuration = WideArg::new(configuration)?;
        let identity = identity.map_or(core::ptr::null_mut(), |handle| handle.as_raw_handle());
        // SAFETY: the handles are open (or the identity is null) and the
        // configuration is NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsModifyComputeSystem(self.handle, operation, configuration.as_ptr(), identity)
        })
    }

    /// Waits for the compute system to stop, forever if `timeout` is
    /// `None`, and returns its `SystemExitStatus` document. Added in
    /// Windows Server 2022.
    pub fn wait_for_exit(&self, timeout: Option<Duration>) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForComputeSystemExit(self.handle, timeout_ms(timeout), &mut document.0)
        }?;
        check_with_document(hresult, &document)
    }

    /// Resolves when the compute system stops, to its `SystemExitStatus`
    /// document. Works on every supported Windows. Any number of tasks can
    /// wait, before or after the exit.
    ///
    /// On Windows Server 2019, if the system stopped before the first wait
    /// on this value, the result is its `Properties` document instead.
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
                        r#""State":"Stopped""#,
                    )
                    .await
                },
            )
            .await
    }

    /// Calls `callback` for the compute system's events, such as
    /// [`SystemExited`](super::EventKind::SystemExited), until the handle is
    /// closed. Calls come from HCS threads, one at a time. A panic in the
    /// callback is caught and ignored.
    ///
    /// HCS allows one callback per handle; a second call fails with
    /// `HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET`.
    pub fn set_callback<F>(&mut self, options: EventOptions, callback: F) -> Result<()>
    where
        F: FnMut(&Event<'_>) + Send + 'static,
    {
        let handle = self.handle;
        self.events
            .set_callback(options, callback, |options, context| {
                register(handle, options, context)
            })
    }

    /// Starts a process in the compute system from a `ProcessParameters`
    /// document, and waits until it has started.
    pub fn create_process(&self, parameters: &str) -> Result<(Process, ProcessInfo)> {
        let operation = Operation::new()?;
        let process = self.create_process_with(&operation, parameters)?;
        let (info, _) = operation.wait_with_process_info(None)?;
        Ok((process, info))
    }

    /// Starts a process as [`create_process`](Self::create_process) does.
    /// Resolves when it has started.
    pub async fn create_process_async(&self, parameters: &str) -> Result<(Process, ProcessInfo)> {
        let mut process = None;
        let (info, _) = OperationFuture::start(|operation| {
            process = Some(self.create_process_with(operation, parameters)?);
            Ok(())
        })?
        .with_process_info()
        .await?;
        Ok((process.expect("the call returned a handle"), info))
    }

    /// Starts creating a process on `operation`. Its pipes come from
    /// [`Operation::wait_with_process_info`] once it completes.
    pub fn create_process_with(&self, operation: &Operation, parameters: &str) -> Result<Process> {
        let parameters = WideArg::new(parameters)?;
        let mut process = core::ptr::null_mut();
        // SAFETY: both handles are open, the parameters are NUL-terminated,
        // a null security descriptor means the default, and `process`
        // receives the handle.
        operation.run(|operation| unsafe {
            ffi::HcsCreateProcess(
                self.handle,
                parameters.as_ptr(),
                operation,
                core::ptr::null(),
                &mut process,
            )
        })?;
        // SAFETY: HCS returned a new process handle the caller owns.
        Ok(unsafe { Process::from_raw(process) })
    }

    /// Opens the process `process_id` in the compute system.
    pub fn open_process(&self, process_id: u32) -> Result<Process> {
        let mut process = core::ptr::null_mut();
        // SAFETY: the handle is open and `process` receives the handle.
        check(unsafe { ffi::HcsOpenProcess(self.handle, process_id, GENERIC_ALL, &mut process) }?)?;
        // SAFETY: HCS returned a new process handle the caller owns.
        Ok(unsafe { Process::from_raw(process) })
    }

    fn from_handle(handle: HCS_SYSTEM, owned: bool) -> Self {
        Self {
            handle,
            owned,
            events: Events::default(),
        }
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseComputeSystem`.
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

    /// Takes ownership of a compute system handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_SYSTEM` that nobody else owns. It is
    /// closed on drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self::from_handle(handle, true)
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a compute system handle the caller doesn't own.
    ///
    /// Waiting for the exit with
    /// [`wait_for_exit_async`](Self::wait_for_exit_async) uses up the one
    /// callback that HCS allows for the handle, also for its owner and for
    /// later views.
    ///
    /// # Safety
    ///
    /// `handle` must be an open `HCS_SYSTEM` that stays open for `'a`.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self::from_handle(handle, false))
    }
}

impl Drop for ComputeSystem {
    /// Closes the handle. See [Closing the last handle](ComputeSystem#closing-the-last-handle).
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        // SAFETY: the handle is open and owned by `self`. HCS doesn't call
        // a handle's callback once `HcsCloseComputeSystem` has returned.
        let closed = unsafe { ffi::HcsCloseComputeSystem(self.handle) }.is_ok();
        // If the close never ran, HCS may still call back: keep the callback
        // registered. Otherwise dropping `events` unregisters it.
        if !closed {
            self.events.keep();
        }
    }
}

/// Has HCS report the handle's events to the callback with key `context`.
fn register(handle: HCS_SYSTEM, options: EventOptions, context: *const c_void) -> Result<()> {
    // SAFETY: the handle is open; the context is a registry key, and a late
    // event with it is ignored.
    check(unsafe {
        ffi::HcsSetComputeSystemCallback(handle, options.bits(), context, Some(event_callback))
    }?)
}
