// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Running containers, and commands in them.
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! # fn layers() -> hcs_rs::schema::layer_management::LayerData { todo!() }
//! use std::path::Path;
//!
//! use hcs_rs::container::Container;
//! use hcs_rs::storage::Sandbox;
//!
//! let sandbox = Sandbox::create(
//!     Path::new(r"C:\containers\one.vhdx"),
//!     Path::new(r"C:\layers\nanoserver"),
//! )?;
//! let container = Container::builder("one")
//!     .hostname("one")
//!     .memory_mb(512)
//!     .create(sandbox.mount(&layers())?)?;
//! container.start()?;
//!
//! let output = container.command("cmd").args(["/c", "ver"]).output()?;
//! assert!(output.status.success());
//! println!("{}", String::from_utf8_lossy(&output.stdout));
//!
//! container.close()?;
//! # Ok(())
//! # }
//! ```
//!
//! With the `layers` feature, a
//! [`LayerStore`](crate::layers::LayerStore) holds the image's layers and
//! creates sandboxes on them.
//!
//! A container like this one is process isolated: it shares the host's
//! kernel, so the image's Windows build must match the host's. For Hyper-V
//! isolation, which needs no match,
//! [`create_in`](ContainerBuilder::create_in) puts it in a [`UtilityVm`].
//! Everything here needs administrator rights.
//!
//! A [`LinuxContainer`] runs in a Linux VM. A [`HostProcessContainer`] runs
//! an image's programs among those of the host, and
//! [`host_process`](ContainerBuilder::host_process) runs them among those of
//! a VM.
//!
//! Calls that wait have a blocking and an `*_async` form. The async ones
//! work with any runtime.

mod child;
mod command;
mod credentials;
mod host_process;
mod job;
mod linux;
pub(crate) mod service;
pub(crate) mod system;

use std::path::Path;
use std::sync::Arc;
#[cfg(feature = "sockets")]
use std::sync::Mutex;
use std::time::Duration;

use winerror_rs::Result;

use crate::Guid;
use crate::computecore::{ComputeSystem, block_on};
use crate::error::invalid;
#[cfg(feature = "sockets")]
use crate::error::unexpected;
use crate::json::{host_path, to_json, to_value};
use crate::schema;
use crate::schema::common::resources::StorageQoS;
use crate::schema::containers::credential_guard::{CcgHvSocketServiceConfig, CcgTransport};
use crate::schema::containers::resources::{
    IsolationType, MappedDirectory, MappedPipe, Memory, Processor,
};
use crate::schema::layer_management::LayerData;
#[cfg(feature = "sockets")]
use crate::schema::requests::system::PropertyType;
use crate::schema::responses::system::{ProcessDetails, Statistics, SystemExitStatus};
#[cfg(feature = "sockets")]
use crate::sockets::ContainerAddress;
use crate::storage::{MountedSandbox, Sandbox};
#[cfg(feature = "sockets")]
use crate::sync::lock;
use crate::utility_vm::{Guest, Resources, UtilityVm};
use credentials::CredentialGuard;

pub use child::{Child, ExitStatus, Output};
pub use command::{Command, Stdio};
pub use host_process::{HostChild, HostCommand, HostProcessContainer, HostProcessContainerBuilder};
pub use linux::{LinuxContainer, LinuxContainerBuilder};

/// How long [`Container::close`] waits for the container to stop.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(60);

/// How to create a [`Container`]. Start with [`Container::builder`].
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `create` is called"]
pub struct ContainerBuilder {
    id: String,
    owner: String,
    credential_spec: Option<String>,
    container: schema::Container,
}

impl ContainerBuilder {
    /// Who the container belongs to, which
    /// [`ComputeSystem::enumerate`] can filter by. Default `hcs-rs`.
    pub fn owner(mut self, owner: &str) -> Self {
        owner.clone_into(&mut self.owner);
        self
    }

    /// The computer name inside the container.
    pub fn hostname(mut self, name: &str) -> Self {
        name.clone_into(&mut self.container.guest_os.hostname);
        self
    }

    /// The most memory the container can use, in MiB.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.container.memory = Some(Memory { size_in_mb: size });
        self
    }

    /// Limits the container to the processor time of `count` processors.
    /// Replaces [`processor_maximum`](Self::processor_maximum) and
    /// [`processor_weight`](Self::processor_weight): HCS takes only one.
    pub fn processor_count(mut self, count: u32) -> Self {
        self.container.processor = Some(Processor {
            count: Some(count),
            ..Processor::default()
        });
        self
    }

    /// Limits the container to a share of the host's processor time, from 1
    /// to 10,000: hundredths of a percent. Replaces the other processor
    /// limits.
    pub fn processor_maximum(mut self, maximum: u64) -> Self {
        self.container.processor = Some(Processor {
            maximum: Some(maximum),
            ..Processor::default()
        });
        self
    }

    /// The container's processor time relative to others when they compete,
    /// up to 10,000. Replaces the other processor limits.
    pub fn processor_weight(mut self, weight: u64) -> Self {
        self.container.processor = Some(Processor {
            weight: Some(weight),
            ..Processor::default()
        });
        self
    }

    /// Limits how fast the container reads and writes its own disk, in
    /// operations and bytes per second. 0 is no limit.
    pub fn storage_limits(mut self, operations: u64, bytes: u64) -> Self {
        self.container.storage.qos = Some(StorageQoS {
            iops_maximum: operations,
            bandwidth_maximum: bytes,
        });
        self
    }

    /// Makes the host folder `host` visible at `container`, such as
    /// `C:\data`, in the container.
    pub fn map_directory(mut self, host: &Path, container: &str, read_only: bool) -> Self {
        self.container.mapped_directories.push(MappedDirectory {
            host_path: host_path(host),
            container_path: container.to_owned(),
            read_only,
            ..MappedDirectory::default()
        });
        self
    }

    /// Makes the host's named pipe `host`, such as `\\.\pipe\service`,
    /// available as `\\.\pipe\<name>` in the container.
    pub fn map_pipe(mut self, host: &str, name: &str) -> Self {
        self.container.mapped_pipes.push(MappedPipe {
            host_path: host.to_owned(),
            container_pipe_name: name.to_owned(),
            ..MappedPipe::default()
        });
        self
    }

    /// Connects the container to the endpoints in an HCN
    /// [`Namespace`](crate::computenetwork::Namespace). Without it, the
    /// container has no network.
    pub fn network_namespace(mut self, id: Guid) -> Self {
        self.container.networking.namespace = id.to_string();
        self
    }

    /// Lets the container act on the network as a group managed service
    /// account (gMSA): its programs that run as `NT AUTHORITY\SYSTEM` or
    /// `NT AUTHORITY\NETWORK SERVICE` do. `spec` is the text of a
    /// [credential specification], a JSON document that says which account
    /// that is. The host gets the account's password, so it must be allowed
    /// to.
    ///
    /// **Not fully tested:** the machines that run this crate's tests are in
    /// no domain, so they only check that such a container runs, and not that
    /// it can log on.
    ///
    /// [credential specification]: https://learn.microsoft.com/virtualization/windowscontainers/manage-containers/manage-serviceaccounts
    pub fn credential_spec(mut self, spec: &str) -> Self {
        self.credential_spec = Some(spec.to_owned());
        self
    }

    /// Runs the container's programs among those of the VM that it is
    /// [created in](Self::create_in): they see the VM's files, network and
    /// devices, and can change them. The container's own files are in
    /// `C:\hpc` there, or in the `privileged_container_root_path` that
    /// [`configure`](Self::configure) sets in its storage. A program without a
    /// path is one of the VM's.
    ///
    /// The container stops when the last of its processes ends, so keep one
    /// running if others follow. The VM needs the files of an image of Windows
    /// Server 2025: the agent in older ones refuses such a container.
    ///
    /// Kubernetes calls this a host process container. For one without a VM,
    /// see [`HostProcessContainer`].
    pub fn host_process(mut self) -> Self {
        self.container.isolation_type = Some(IsolationType::HostProcess);
        self
    }

    /// Changes the container's document directly, for what the other methods
    /// don't cover. [`create`](Self::create) sets its layers and their path.
    pub fn configure(mut self, change: impl FnOnce(&mut schema::Container)) -> Self {
        change(&mut self.container);
        self
    }

    /// Gets the credentials that the container needs, if any. A container in
    /// a VM reaches them with the Hyper-V socket that this returns.
    fn credentials(
        &mut self,
        transport: CcgTransport,
    ) -> Result<(Option<CredentialGuard>, Option<CcgHvSocketServiceConfig>)> {
        let Some(spec) = &self.credential_spec else {
            return Ok((None, None));
        };
        let (guard, instance) = CredentialGuard::add(&self.id, spec, transport)?;
        self.container.container_credential_guard = Some(instance.credential_guard);
        Ok((Some(guard), instance.hvsocket_config))
    }

    /// Creates the container on `sandbox`, which it unmounts when it is
    /// closed. It isn't running yet: call [`Container::start`].
    pub fn create(self, sandbox: MountedSandbox) -> Result<Container> {
        block_on(self.create_async(sandbox))
    }

    /// Creates the container as [`create`](Self::create) does.
    pub async fn create_async(mut self, sandbox: MountedSandbox) -> Result<Container> {
        if self.container.isolation_type.is_some() {
            return Err(invalid(
                "without a VM, a host process container is a `HostProcessContainer`",
            ));
        }
        let (credentials, _) = self.credentials(CcgTransport::LRPC)?;
        let storage = &mut self.container.storage;
        storage.layers = sandbox.layers().layers.clone();
        storage.path = sandbox.path().display().to_string();
        let system = schema::ComputeSystem {
            owner: self.owner,
            container: Some(self.container),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = to_json(&system);
        let system = ComputeSystem::create_async(&self.id, &document).await?;
        let mut container = Container::new(self.id, system, Root::Host(sandbox));
        container.credentials = credentials;
        Ok(container)
    }

    /// Creates the container in `vm`, which must be running, on `sandbox`
    /// and the read-only `layers` under it. Don't mount the sandbox: the VM
    /// does. Paths given to [`map_directory`](Self::map_directory) and
    /// [`map_pipe`](Self::map_pipe) are the host's, as for other containers.
    ///
    /// What the container needs is attached to the VM, unless
    /// [`UtilityVm::disk`], [`share`](UtilityVm::share) or
    /// [`network`](UtilityVm::network) already did, with the same path or ID.
    ///
    /// Containers in the same VM can share a
    /// [`network_namespace`](Self::network_namespace).
    ///
    /// It isn't running yet: call [`Container::start`]. It keeps the VM
    /// running, even if `vm` is dropped, until it is closed.
    pub fn create_in(
        self,
        vm: &UtilityVm,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<Container> {
        block_on(self.create_in_async(vm, sandbox, layers))
    }

    /// Creates the container in `vm` as [`create_in`](Self::create_in) does.
    pub async fn create_in_async(
        mut self,
        vm: &UtilityVm,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<Container> {
        if vm.machine.guest != Guest::Windows {
            return Err(invalid("a Windows container needs a Windows VM"));
        }
        // Removes what it added if something fails.
        let mut resources = Resources::new(Arc::clone(&vm.machine));
        let (credentials, socket) = self.credentials(CcgTransport::HvSocket)?;
        if let Some(socket) = socket {
            let config = socket.service_config.unwrap_or_default();
            resources.socket_service(socket.service_id, &config).await?;
        }
        let (layers, path) = resources.windows_storage(sandbox, layers).await?;
        self.container.storage.layers = layers;
        self.container.storage.path = path;
        resources.mappings(&mut self.container).await?;
        let namespace = &self.container.networking.namespace;
        if !namespace.is_empty() {
            resources.network(namespace).await?;
        }
        let host_process = self.container.isolation_type == Some(IsolationType::HostProcess);
        let hosted = schema::HostedSystem {
            schema_version: schema::Version::default(),
            container: self.container,
        };
        let system = schema::ComputeSystem {
            owner: self.owner,
            hosting_system_id: resources.machine().id.clone(),
            hosted_system: to_value(&hosted),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = to_json(&system);
        let system = ComputeSystem::create_async(&self.id, &document).await?;
        let mut container = Container::new(self.id, system, Root::Vm(resources));
        container.credentials = credentials;
        container.host_process = host_process;
        Ok(container)
    }
}

/// What a container's file system is on.
#[derive(Debug)]
enum Root {
    Host(MountedSandbox),
    Vm(Resources),
}

/// A Windows container. For Linux, see [`LinuxContainer`].
///
/// Dropping it stops the container and unmounts its sandbox, ignoring
/// errors; call [`close`](Self::close) to see them. What the container
/// changed stays in the sandbox's VHD.
#[derive(Debug)]
pub struct Container {
    id: String,
    /// `None` once closed.
    system: Option<ComputeSystem>,
    root: Option<Root>,
    credentials: Option<CredentialGuard>,
    /// Whether its programs run among the VM's.
    host_process: bool,
    /// What [`socket_id`](Self::socket_id) told Windows.
    #[cfg(feature = "sockets")]
    address: Mutex<Option<ContainerAddress>>,
}

impl Container {
    fn new(id: String, system: ComputeSystem, root: Root) -> Self {
        Self {
            id,
            system: Some(system),
            root: Some(root),
            credentials: None,
            host_process: false,
            #[cfg(feature = "sockets")]
            address: Mutex::default(),
        }
    }

    /// Describes a new container. No other compute system can have the same
    /// `id` at the same time.
    pub fn builder(id: &str) -> ContainerBuilder {
        ContainerBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
            credential_spec: None,
            container: schema::Container::default(),
        }
    }

    /// The container's ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The compute system, for calls this type doesn't have.
    pub fn system(&self) -> &ComputeSystem {
        self.system.as_ref().expect("only `close` takes it")
    }

    /// Starts the container. It runs until it is stopped, whether or not a
    /// command runs in it. Only a
    /// [host process container](ContainerBuilder::host_process) stops with the
    /// last of its commands.
    pub fn start(&self) -> Result<()> {
        self.system().start(None)
    }

    /// Starts the container as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<()> {
        self.system().start_async(None).await
    }

    /// Prepares to run `program` in the container. In a
    /// [host process container](ContainerBuilder::host_process) it runs as
    /// `NT AUTHORITY\SYSTEM`, unless [`Command::user`] says otherwise.
    pub fn command(&self, program: &str) -> Command<'_> {
        let command = Command::new(self.system(), program);
        match self.host_process {
            true => command.user(r"NT AUTHORITY\SYSTEM"),
            false => command,
        }
    }

    /// The processes in the container, also those that this program didn't
    /// start.
    pub fn processes(&self) -> Result<Vec<ProcessDetails>> {
        block_on(self.processes_async())
    }

    /// The processes, as [`processes`](Self::processes) returns.
    pub async fn processes_async(&self) -> Result<Vec<ProcessDetails>> {
        system::processes(self.system()).await
    }

    /// The ID that the host's Hyper-V sockets have for the container, for
    /// [`HvSocketAddr::vm_id`](crate::sockets::HvSocketAddr::vm_id). A program
    /// on the host connects to one in the container with it.
    ///
    /// If the container is in a VM, Windows only knows the ID after this was
    /// called, and until the container is closed.
    #[cfg(feature = "sockets")]
    pub fn socket_id(&self) -> Result<Guid> {
        block_on(self.socket_id_async())
    }

    /// The ID, as [`socket_id`](Self::socket_id) returns.
    #[cfg(feature = "sockets")]
    pub async fn socket_id_async(&self) -> Result<Guid> {
        let properties = system::properties(self.system(), Some(PropertyType::SystemGUID)).await?;
        let id = properties
            .system_guid
            .ok_or_else(|| unexpected("Windows returned no ID for the container's sockets"))?;
        if let Some(Root::Vm(resources)) = &self.root {
            let vm = system::runtime_id(&resources.machine().system).await?;
            let mut address = lock(&self.address);
            if address.is_none() {
                *address = Some(ContainerAddress::new(id, vm)?);
            }
        }
        Ok(id)
    }

    /// The processor time, memory and storage the container used so far.
    pub fn statistics(&self) -> Result<Statistics> {
        block_on(self.statistics_async())
    }

    /// What the container used, as [`statistics`](Self::statistics) returns.
    pub async fn statistics_async(&self) -> Result<Statistics> {
        system::statistics(self.system()).await
    }

    /// Changes the most memory the running container can use, in MiB.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        block_on(self.set_memory_mb_async(size))
    }

    /// Changes the memory as [`set_memory_mb`](Self::set_memory_mb) does.
    pub async fn set_memory_mb_async(&self, size: u64) -> Result<()> {
        system::update(self.system(), "Container/Memory/SizeInMB", &size).await
    }

    /// Changes the processor limits of the running container. Set one of
    /// the fields: HCS takes only one.
    pub fn set_processor_limits(&self, limits: &Processor) -> Result<()> {
        block_on(self.set_processor_limits_async(limits))
    }

    /// Changes the limits as
    /// [`set_processor_limits`](Self::set_processor_limits) does.
    pub async fn set_processor_limits_async(&self, limits: &Processor) -> Result<()> {
        system::update(self.system(), "Container/Processor", limits).await
    }

    /// Keeps the container's processes on some of the host's processors: a
    /// processor group and a mask of the processors in it, for each group.
    /// Call it before or after [`start`](Self::start).
    ///
    /// HCS has no call for this, so it changes the container's job object,
    /// which only a program that runs as the system account can.
    pub fn set_processor_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        if !matches!(self.root, Some(Root::Host(_))) {
            return Err(invalid(
                "only a process-isolated container has processor affinity",
            ));
        }
        job::Job::open_container(&self.id)?.set_affinity(processors)
    }

    /// Asks the container to shut down, so that its processes and services
    /// can finish. Use [`wait`](Self::wait) to know when it stopped.
    pub fn shutdown(&self) -> Result<()> {
        system::stopping(self.system().shutdown(None))
    }

    /// Asks the container to shut down as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        system::stopping(self.system().shutdown_async(None).await)
    }

    /// Stops the container at once.
    pub fn terminate(&self) -> Result<()> {
        system::stopping(self.system().terminate(None))
    }

    /// Stops the container at once.
    pub async fn terminate_async(&self) -> Result<()> {
        system::stopping(self.system().terminate_async(None).await)
    }

    /// Waits for the container to stop, forever if `timeout` is `None`. It
    /// fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<SystemExitStatus> {
        system::wait(self.system(), timeout)
    }

    /// Resolves when the container stops.
    pub async fn wait_async(&self) -> Result<SystemExitStatus> {
        system::stopped(self.system()).await
    }

    /// Stops the container if it runs, unmounts its sandbox, and reports
    /// what went wrong.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    /// Closes the container as [`close`](Self::close) does, but waits for it
    /// to stop as long as it takes.
    pub async fn close_async(mut self) -> Result<()> {
        let stopped = match self.terminate_async().await {
            Ok(()) => self.wait_async().await.map(drop),
            error => error,
        };
        stopped.and(self.unmount().await)
    }

    fn close_inner(&mut self) -> Result<()> {
        if self.system.is_none() {
            return Ok(());
        }
        let stopped = self
            .terminate()
            .and_then(|()| self.wait(Some(CLOSE_TIMEOUT)).map(drop));
        stopped.and(block_on(self.unmount()))
    }

    /// The last step, since the container uses the sandbox until it stopped.
    async fn unmount(&mut self) -> Result<()> {
        self.system = None;
        let unmounted = match self.root.take() {
            Some(Root::Host(sandbox)) => sandbox.unmount(),
            Some(Root::Vm(mut resources)) => resources.release().await,
            None => Ok(()),
        };
        let removed = self
            .credentials
            .take()
            .map_or(Ok(()), CredentialGuard::close);
        unmounted.and(removed)
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}
