// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Compute systems: containers and virtual machines.

use core::fmt;
use core::future::pending;
use std::os::windows::io::{AsRawHandle, AsSocket, BorrowedHandle, BorrowedSocket};
use std::time::Duration;

use windows_sys::Win32::System::HostComputeSystem::*;
use winerror_rs::Result;

use super::LIVE_MIGRATION_SOCKET;
use super::blocking::drop_on_pool;
use super::event::{Event, EventOptions, already_exited, waited};
use super::ffi::{self, LocalString, WideArg, check_with_document, timeout_ms};
use super::future::{call_on, start_blocking, start_on};
use super::object::{self, Kind, Object};
use super::operation::{Operation, ProcessInfo};
use super::process::Process;
use crate::handle::{Borrowed, RawHcsHandle};

/// `GENERIC_ALL`, the access every open in this crate asks for.
pub(crate) const GENERIC_ALL: u32 = 0x1000_0000;

/// A compute system: a container or a virtual machine. Closed on drop.
///
/// Every call takes and returns JSON documents from the
/// [HCS schema](https://learn.microsoft.com/virtualization/api/hcs/schemareference),
/// as text. With the `schema` feature, build and read them with the types of
/// [`crate::schema`] that each call names, and `serde_json`.
///
/// # Closing the last handle
///
/// Dropping a `ComputeSystem` closes its handle. If the document it was
/// created from sets `ShouldTerminateOnLastHandleClosed`, closing the last
/// handle also terminates the system, so dropping the value stops a running
/// container or VM. Use [`into_raw`](Self::into_raw) for a system that must
/// outlive the value, or [`open`](Self::open) for a second handle. Without
/// that field, a drop only closes the handle and the system keeps running.
///
/// The handle stays open for longer if the future of an `*_async` function was
/// dropped, until Windows [returns from its call](super#async). So
/// [`terminate`](Self::terminate) a system that has to stop now.
pub struct ComputeSystem {
    object: Object,
}

static KIND: Kind = Kind {
    close: ffi::HcsCloseComputeSystem,
    set_callback: ffi::HcsSetComputeSystemCallback,
};

impl fmt::Debug for ComputeSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComputeSystem")
            .field("handle", &self.as_raw())
            .field("callback", &self.object.has_callback())
            .finish()
    }
}

/// Defines a blocking method and its `*_with` and `*_async` forms for a call that takes a
/// handle, an operation and an optional options document.
macro_rules! options_call {
    ($(#[$doc:meta])* $name:ident, $name_with:ident, $name_async:ident, $function:ident) => {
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
                ffi::$function(self.as_raw(), operation, options.as_ptr())
            })
        }

        $(#[$doc])*
        ///
        /// Resolves when the call completes.
        pub async fn $name_async(&self, options: Option<&str>) -> Result<()> {
            let options = options.map(str::to_owned);
            let call = move |shared: &Self, operation: &Operation| {
                shared.$name_with(operation, options.as_deref())
            };
            call_on(self, self.share(), call).await.map(drop)
        }
    };
}
pub(crate) use options_call;

impl ComputeSystem {
    /// Creates a compute system with `id` from a
    /// [`ComputeSystem`](crate::schema::ComputeSystem) document. Blocks until
    /// the system is created; it isn't started yet.
    ///
    /// It gets the default security descriptor, and the handle has all access.
    /// For others, call `HcsCreateComputeSystem` yourself and pass the handle
    /// to [`from_raw`](Self::from_raw).
    pub fn create(id: &str, configuration: &str) -> Result<Self> {
        Self::created(|operation| Self::create_with(operation, id, configuration))
    }

    /// Creates a compute system as [`create`](Self::create) does. Resolves
    /// when it is created.
    ///
    /// Dropping the future closes the handle but doesn't stop HCS from creating
    /// the system. It then goes away by itself only if the document sets
    /// `ShouldTerminateOnLastHandleClosed`.
    pub async fn create_async(id: &str, configuration: &str) -> Result<Self> {
        let [id, configuration] = [id, configuration].map(str::to_owned);
        Self::created_async(move |operation| Self::create_with(operation, &id, &configuration))
            .await
    }

    fn created(create: impl FnOnce(&Operation) -> Result<Self>) -> Result<Self> {
        let operation = Operation::new()?;
        let system = create(&operation)?;
        operation.wait(None)?;
        Ok(system)
    }

    async fn created_async(
        create: impl FnOnce(&Operation) -> Result<Self> + Send + 'static,
    ) -> Result<Self> {
        let (created, system) = start_blocking(create).await?;
        created.await?;
        Ok(system)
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
    /// namespace `namespace`.
    ///
    /// The three functions for namespaces are in Microsoft's reference since
    /// Windows Server 2022, but that and Windows Server 2025 don't implement
    /// them yet: they fail with `E_NOTIMPL`.
    pub fn create_in_namespace(namespace: &str, id: &str, configuration: &str) -> Result<Self> {
        Self::created(|operation| {
            Self::create_in_namespace_with(operation, namespace, id, configuration)
        })
    }

    /// Creates a compute system as
    /// [`create_in_namespace`](Self::create_in_namespace) does. Resolves when
    /// it is created.
    pub async fn create_in_namespace_async(
        namespace: &str,
        id: &str,
        configuration: &str,
    ) -> Result<Self> {
        let [namespace, id, configuration] = [namespace, id, configuration].map(str::to_owned);
        Self::created_async(move |operation| {
            Self::create_in_namespace_with(operation, &namespace, &id, &configuration)
        })
        .await
    }

    /// Starts creating a compute system in the namespace `namespace` on
    /// `operation`. See [`create_in_namespace`](Self::create_in_namespace).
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

    /// Opens the existing compute system `id`, with all access.
    pub fn open(id: &str) -> Result<Self> {
        let id = WideArg::new(id)?;
        // SAFETY: `id` is NUL-terminated and `handle` receives the handle.
        let handle = object::open(|handle| unsafe {
            ffi::HcsOpenComputeSystem(id.as_ptr(), GENERIC_ALL, handle)
        })?;
        Ok(Self::from_handle(handle, true))
    }

    /// Opens the existing compute system `id` in the namespace `namespace`.
    /// See [`create_in_namespace`](Self::create_in_namespace).
    pub fn open_in_namespace(namespace: &str, id: &str) -> Result<Self> {
        let namespace = WideArg::new(namespace)?;
        let id = WideArg::new(id)?;
        // SAFETY: as in `open`.
        let handle = object::open(|handle| unsafe {
            ffi::HcsOpenComputeSystemInNamespace(
                namespace.as_ptr(),
                id.as_ptr(),
                GENERIC_ALL,
                handle,
            )
        })?;
        Ok(Self::from_handle(handle, true))
    }

    /// Lists the compute systems the caller can see, as a JSON array of
    /// [`Properties`](crate::schema::responses::system::Properties) documents.
    /// `query` is a
    /// [`SystemQuery`](crate::schema::requests::system::SystemQuery) document;
    /// `None` lists them all.
    ///
    /// While a Linux VM with a container in it is paused, by any program, this
    /// waits until the VM is resumed or stopped.
    pub fn enumerate(query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        Self::enumerate_with(&operation, query)?;
        operation.wait(None)
    }

    /// Lists the compute systems as [`enumerate`](Self::enumerate) does.
    /// Resolves to the list.
    pub async fn enumerate_async(query: Option<&str>) -> Result<String> {
        let query = query.map(str::to_owned);
        let list = move |operation: &Operation| Self::enumerate_with(operation, query.as_deref());
        start_blocking(list).await?.0.await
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
    /// [`enumerate`](Self::enumerate) does. See
    /// [`create_in_namespace`](Self::create_in_namespace).
    pub fn enumerate_in_namespace(namespace: &str, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        Self::enumerate_in_namespace_with(&operation, namespace, query)?;
        operation.wait(None)
    }

    /// Lists the compute systems as
    /// [`enumerate_in_namespace`](Self::enumerate_in_namespace) does.
    /// Resolves to the list.
    pub async fn enumerate_in_namespace_async(
        namespace: &str,
        query: Option<&str>,
    ) -> Result<String> {
        let (namespace, query) = (namespace.to_owned(), query.map(str::to_owned));
        let list = move |operation: &Operation| {
            Self::enumerate_in_namespace_with(operation, &namespace, query.as_deref())
        };
        start_blocking(list).await?.0.await
    }

    /// Starts listing the compute systems in the namespace `namespace` on
    /// `operation`; its result is the list. See
    /// [`create_in_namespace`](Self::create_in_namespace).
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
        /// Starts the compute system. `options` is a
        /// [`StartOptions`](crate::schema::options::StartOptions) document,
        /// which only the destination of a live migration needs.
        start,
        start_with,
        start_async,
        HcsStartComputeSystem
    );
    options_call!(
        /// Asks the guest to shut down cleanly. The call completes when the
        /// guest has, or refused to, so this takes as long as the guest's
        /// programs need, without a limit. To have one, start the call with
        /// `shutdown_with` and a new operation, which can be dropped at once,
        /// and then [`wait_for_exit`](Self::wait_for_exit).
        ///
        /// For a container without a VM, even `shutdown_with` blocks its thread
        /// until the container's programs are done, so use one of your own.
        /// [`terminate`](Self::terminate) ends that.
        ///
        /// `options` is a
        /// [`ShutdownOptions`](crate::schema::options::ShutdownOptions)
        /// document.
        shutdown,
        shutdown_with,
        shutdown_async,
        HcsShutDownComputeSystem
    );
    options_call!(
        /// Stops the compute system at once. The schema has no options for
        /// this.
        terminate,
        terminate_with,
        terminate_async,
        HcsTerminateComputeSystem
    );
    options_call!(
        /// Pauses the compute system. `options` is a
        /// [`PauseOptions`](crate::schema::options::PauseOptions) document.
        ///
        /// Never do that in the middle of a
        /// [live migration](Self::initialize_live_migration_on_source).
        pause,
        pause_with,
        pause_async,
        HcsPauseComputeSystem
    );
    options_call!(
        /// Resumes a paused compute system. The schema has no options for
        /// this.
        ///
        /// Never do that in the middle of a
        /// [live migration](Self::initialize_live_migration_on_source).
        resume,
        resume_with,
        resume_async,
        HcsResumeComputeSystem
    );
    options_call!(
        /// Saves the compute system's state. `options` is a
        /// [`SaveOptions`](crate::schema::options::SaveOptions) document.
        save,
        save_with,
        save_async,
        HcsSaveComputeSystem
    );
    options_call!(
        /// Crashes the guest, with an interrupt that it can't mask. `options` is
        /// a [`CrashOptions`](crate::schema::options::CrashOptions) document.
        /// Added in Windows Server 2022.
        ///
        /// Windows stops with the bug check `NMI_HARDWARE_FAILURE`. Linux only logs
        /// the interrupt and goes on, unless `kernel.panic_on_unrecovered_nmi` is 1.
        crash,
        crash_with,
        crash_async,
        HcsCrashComputeSystem
    );

    /// Fails if this version of Windows has no live migration.
    #[cfg(feature = "containers")]
    pub(crate) fn require_live_migration() -> Result<()> {
        ffi::COMPUTECORE.require("HcsInitializeLiveMigrationOnSource")
    }

    /// Whether this version of Windows can cancel a live migration.
    #[cfg(feature = "containers")]
    pub(crate) fn can_cancel_live_migration() -> bool {
        let function = ffi::COMPUTECORE.require("HcsCancelLiveMigration");
        function.is_ok()
    }

    options_call!(
        /// Prepares a running VM to migrate to another host. `options` is a
        /// [`MigrationInitializeOptions`](crate::schema::migration::MigrationInitializeOptions)
        /// document. Not in Microsoft's reference. Windows Server 2025 has it,
        /// Windows Server 2022 doesn't.
        ///
        /// Neither pause nor resume the VM from now on, until its migration is
        /// [finalized](Self::finalize_live_migration). Windows Server 2025 gets
        /// stuck then, and can't end the VM any more until somebody ends its
        /// worker process, `vmwp.exe`.
        initialize_live_migration_on_source,
        initialize_live_migration_on_source_with,
        initialize_live_migration_on_source_async,
        HcsInitializeLiveMigrationOnSource
    );

    /// Starts the source's side of a live migration over `connection`, the
    /// connection to the other host. `options` is a
    /// [`MigrationStartOptions`](crate::schema::migration::MigrationStartOptions)
    /// document. Not in Microsoft's reference. Windows Server 2025 has it,
    /// Windows Server 2022 doesn't.
    ///
    /// Blocks until the call completes. The connection must stay open until the
    /// migration ends.
    pub fn start_live_migration_on_source(
        &self,
        connection: BorrowedSocket<'_>,
        options: Option<&str>,
    ) -> Result<()> {
        let operation = Operation::new()?;
        operation.add_socket(LIVE_MIGRATION_SOCKET, connection)?;
        self.start_live_migration_on_source_with(&operation, options)?;
        operation.wait(None).map(drop)
    }

    /// Starts a live migration as
    /// [`start_live_migration_on_source`](Self::start_live_migration_on_source)
    /// does. Resolves when the call completes.
    pub async fn start_live_migration_on_source_async(
        &self,
        connection: BorrowedSocket<'_>,
        options: Option<&str>,
    ) -> Result<()> {
        let connection = connection.try_clone_to_owned()?;
        let options = options.map(str::to_owned);
        let call = move |system: &Self, operation: &Operation| {
            operation.add_socket(LIVE_MIGRATION_SOCKET, connection.as_socket())?;
            system.start_live_migration_on_source_with(operation, options.as_deref())
        };
        self.call_async(call).await.map(drop)
    }

    /// Starts a live migration on `operation`, which needs the connection to
    /// the other host from [`Operation::add_socket`], under
    /// [`LIVE_MIGRATION_SOCKET`]. Otherwise as
    /// [`start_live_migration_on_source`](Self::start_live_migration_on_source).
    pub fn start_live_migration_on_source_with(
        &self,
        operation: &Operation,
        options: Option<&str>,
    ) -> Result<()> {
        let options = WideArg::optional(options)?;
        // SAFETY: both handles are open and `options` is null or
        // NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsStartLiveMigrationOnSource(self.as_raw(), operation, options.as_ptr())
        })
    }

    options_call!(
        /// Sends or receives the VM's memory, on either side of a live
        /// migration. `options` is a
        /// [`MigrationTransferOptions`](crate::schema::migration::MigrationTransferOptions)
        /// document. Not in Microsoft's reference. Windows Server 2025 has it,
        /// Windows Server 2022 doesn't.
        ///
        /// **That this succeeds doesn't mean that the VM has moved.** Windows
        /// Server 2025 also says so if the other side failed at the end. Only the
        /// event [`MigrationDone`] tells, with its result. A second handle of the
        /// VM gets it, with the option [`EventOptions::LIVE_MIGRATION`]. If the
        /// connection breaks, this may wait until Windows ends the VM, which takes
        /// five minutes. `UtilityVm::send` and `UtilityVm::receive` take care of
        /// both.
        ///
        /// [`MigrationDone`]: crate::schema::migration::MigrationEvent::MigrationDone
        start_live_migration_transfer,
        start_live_migration_transfer_with,
        start_live_migration_transfer_async,
        HcsStartLiveMigrationTransfer
    );
    options_call!(
        /// Ends a live migration, by resuming or stopping the VM on this
        /// side. `options` is a
        /// [`MigrationFinalizedOptions`](crate::schema::migration::MigrationFinalizedOptions)
        /// document. Not in Microsoft's reference. Windows Server 2025 has it,
        /// Windows Server 2022 doesn't.
        ///
        /// Call this only after a transfer that worked, as
        /// [its event](Self::start_live_migration_transfer) says. After one that
        /// failed, the Host Compute Service of Windows Server 2025 crashes. All
        /// containers without a VM end then. The VMs run on, but have to be opened
        /// again.
        finalize_live_migration,
        finalize_live_migration_with,
        finalize_live_migration_async,
        HcsFinalizeLiveMigration
    );
    options_call!(
        /// Cancels a live migration. `options` is a
        /// [`MigrationCancelOptions`](crate::schema::migration::MigrationCancelOptions)
        /// document. Not in Microsoft's reference. **Not tested**, as not even
        /// Windows Server 2025 has it.
        cancel_live_migration,
        cancel_live_migration_with,
        cancel_live_migration_async,
        HcsCancelLiveMigration
    );

    /// The compute system's properties, as a
    /// [`Properties`](crate::schema::responses::system::Properties) document.
    /// `query` is a
    /// [`PropertyQuery`](crate::schema::requests::system::PropertyQuery)
    /// document; `None` returns the basic properties.
    pub fn properties(&self, query: Option<&str>) -> Result<String> {
        let operation = Operation::new()?;
        self.properties_with(&operation, query)?;
        operation.wait(None)
    }

    /// Resolves to the compute system's properties, as
    /// [`properties`](Self::properties) returns them.
    pub async fn properties_async(&self, query: Option<&str>) -> Result<String> {
        let query = query.map(str::to_owned);
        self.call_async(move |system, operation| {
            system.properties_with(operation, query.as_deref())
        })
        .await
    }

    /// Starts a property query on `operation`; its result is what
    /// [`properties`](Self::properties) returns.
    pub fn properties_with(&self, operation: &Operation, query: Option<&str>) -> Result<()> {
        let query = WideArg::optional(query)?;
        // SAFETY: both handles are open and `query` is null or NUL-terminated.
        operation.run(|operation| unsafe {
            ffi::HcsGetComputeSystemProperties(self.as_raw(), operation, query.as_ptr())
        })
    }

    /// Changes the running compute system with a
    /// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
    /// document. Blocks until the change is made.
    pub fn modify(&self, configuration: &str) -> Result<()> {
        let operation = Operation::new()?;
        self.modify_with(&operation, configuration, None)?;
        operation.wait(None).map(drop)
    }

    /// Changes the running compute system as [`modify`](Self::modify) does.
    /// Resolves when the change is made.
    pub async fn modify_async(&self, configuration: &str) -> Result<()> {
        let configuration = configuration.to_owned();
        self.call_async(move |system, operation| {
            system.modify_with(operation, &configuration, None)
        })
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
            ffi::HcsModifyComputeSystem(self.as_raw(), operation, configuration.as_ptr(), identity)
        })
    }

    /// Waits for the compute system to stop, forever if `timeout` is
    /// `None`, and returns its
    /// [`SystemExitStatus`](crate::schema::responses::system::SystemExitStatus)
    /// document. It fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes
    /// first. Added in Windows Server 2022.
    pub fn wait_for_exit(&self, timeout: Option<Duration>) -> Result<String> {
        let mut document = LocalString::new();
        // SAFETY: the handle is open and `document` receives a string HCS
        // allocates.
        let hresult = unsafe {
            ffi::HcsWaitForComputeSystemExit(self.as_raw(), timeout_ms(timeout), &mut document.0)
        }?;
        waited(check_with_document(hresult, &document))
    }

    /// Resolves when the compute system stops, to its
    /// [`SystemExitStatus`](crate::schema::responses::system::SystemExitStatus)
    /// document. Works on every supported Windows. Any number of tasks can
    /// wait, before or after the exit.
    ///
    /// On Windows Server 2019, if the system stopped before the first wait
    /// on this value, the result is its
    /// [`Properties`](crate::schema::responses::system::Properties) document
    /// instead, or empty if it doesn't have that any more.
    ///
    /// To also use [`set_callback`](Self::set_callback) with options, call
    /// that first.
    pub async fn wait_for_exit_async(&self) -> Result<String> {
        let already_exited = async {
            let ended = self.wait_for_exit(Some(Duration::ZERO));
            already_exited(ended, self.properties_async(None), r#""State":"Stopped""#).await
        };
        self.object.exit(already_exited, pending()).await
    }

    /// Has HCS report the exit to this handle from now on. Windows Server 2019
    /// may not say anything about a system that stopped before.
    #[cfg(feature = "containers")]
    pub(crate) fn watch_exit(&self) -> Result<()> {
        self.object.watch()
    }

    /// Calls `callback` for the compute system's events, such as
    /// [`SystemExited`](super::EventKind::SystemExited), until the handle is
    /// closed. An exit that already happened is reported too, if need be
    /// before this returns.
    ///
    /// Calls come from HCS threads, one at a time. A panic in the callback is
    /// caught and ignored. HCS allows one callback per handle; a second call
    /// fails with `HCS_E_OPERATION_SYSTEM_CALLBACK_ALREADY_SET`.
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

    /// Starts a process in the compute system from a
    /// [`ProcessParameters`](crate::schema::process::ProcessParameters)
    /// document, and waits until it has started.
    pub fn create_process(&self, parameters: &str) -> Result<(Process, ProcessInfo)> {
        let operation = Operation::new()?;
        let process = self.create_process_with(&operation, parameters)?;
        let info = match operation.wait_with_process_info(None) {
            Ok((info, _)) => info,
            // On Windows Server 2022, waiting can fail although the process
            // runs. Then the process knows the rest.
            Err(error) => process.info().map_err(|_| error)?,
        };
        Ok((process, info))
    }

    /// Starts a process as [`create_process`](Self::create_process) does.
    /// Resolves when it has started.
    ///
    /// Dropping the future doesn't stop HCS from starting the process.
    pub async fn create_process_async(&self, parameters: &str) -> Result<(Process, ProcessInfo)> {
        self.start_process(parameters).await
    }

    /// Starts a process. The future resolves when it has started, and doesn't
    /// borrow this value.
    pub(crate) fn start_process(
        &self,
        parameters: &str,
    ) -> impl Future<Output = Result<(Process, ProcessInfo)>> + Send + use<> {
        let parameters = parameters.to_owned();
        let created = start_on(self, self.share(), move |system, operation| {
            system.create_process_with(operation, &parameters)
        });
        async move {
            let (started, process) = created.await?;
            let error = match started.with_process_info().await {
                Ok((info, _)) => return Ok((process, info)),
                Err(error) => error,
            };
            // As in `create_process`.
            match process.info_async().await {
                Ok(info) => Ok((process, info)),
                Err(_) => {
                    // This may run in a callback of HCS.
                    drop_on_pool(process).await;
                    Err(error)
                }
            }
        }
    }

    /// Starts creating a process on `operation`. Once it completes, take the
    /// process's pipes, if it has any, with
    /// [`Operation::wait_with_process_info`] or
    /// [`Operation::result_with_process_info`]. The process can't write more
    /// than its pipes hold until somebody reads them.
    pub fn create_process_with(&self, operation: &Operation, parameters: &str) -> Result<Process> {
        let parameters = WideArg::new(parameters)?;
        let mut process = core::ptr::null_mut();
        // SAFETY: both handles are open, the parameters are NUL-terminated,
        // a null security descriptor means the default, and `process`
        // receives the handle.
        let mut create = |operation| unsafe {
            ffi::HcsCreateProcess(
                self.as_raw(),
                parameters.as_ptr(),
                operation,
                core::ptr::null(),
                &mut process,
            )
        };
        operation.run(|operation| object::undisturbed(|| create(operation)))?;
        // SAFETY: HCS returned a new process handle the caller owns.
        Ok(unsafe { Process::from_raw(process) })
    }

    /// Opens the process `process_id` in the compute system, with all access.
    ///
    /// Of one that had ended before, HCS mostly doesn't know the exit code. Then
    /// its status has the `ExitCode` 0 and the `LastWaitResult` 0x80070490.
    ///
    /// Don't open the first process of a container in a Linux VM when it may be about
    /// to end. Each handle has the VM's agent wait for the process once more. If that
    /// begins just when the process ends, the agent can crash, and the VM with it. In a
    /// test with a process that ended at once, this happened in 1 of 250 tries.
    pub fn open_process(&self, process_id: u32) -> Result<Process> {
        // SAFETY: the handle is open and `process` receives the handle.
        let process = object::open(|process| unsafe {
            ffi::HcsOpenProcess(self.as_raw(), process_id, GENERIC_ALL, process)
        })?;
        // SAFETY: HCS returned a new process handle the caller owns.
        Ok(unsafe { Process::from_raw(process) })
    }

    fn from_handle(handle: HCS_SYSTEM, owned: bool) -> Self {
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

    /// Makes `call` as the `*_async` forms make theirs, and resolves to its
    /// result. The future doesn't borrow this value.
    pub(crate) fn call_async<F>(
        &self,
        call: F,
    ) -> impl Future<Output = Result<String>> + Send + use<F>
    where
        F: FnOnce(&Self, &Operation) -> Result<()> + Send + 'static,
    {
        call_on(self, self.share(), call)
    }

    /// Gives up ownership of the handle. Nothing closes it; close it later
    /// with `HcsCloseComputeSystem`, which may never return if the system ends at
    /// that very moment. The call of an `*_async` function whose future was dropped
    /// [may still use it](super#async).
    ///
    /// A callback set with [`set_callback`](Self::set_callback) keeps
    /// firing until then, and what it captures is never freed.
    pub fn into_raw(self) -> RawHcsHandle {
        self.object.into_raw()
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
        self.object.raw()
    }

    /// A view of a compute system handle the caller doesn't own. Its `*_async`
    /// functions [can block](super#async).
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
