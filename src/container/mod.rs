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
//! # fn main() -> winerror_rs::Result<()> {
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
//! [`create_in`](ContainerBuilder::create_in) puts it in a
//! [`UtilityVm`]. Everything here needs
//! administrator rights.
//!
//! A [`LinuxContainer`] runs in a Linux VM.
//!
//! Calls that wait have a blocking and an `*_async` form. The async ones
//! work with any runtime.

mod command;
mod host_process;
mod job;
pub(crate) mod limits;
mod linux;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winerror_rs::{Error, Result, codes};

use crate::computecore::{ComputeSystem, block_on, block_on_until};
use crate::schema;
use crate::schema::common::resources::StorageQoS;
use crate::schema::containers::resources::{
    MappedDirectory, MappedPipe, Memory, Processor, Storage,
};
use crate::schema::layer_management::LayerData;
use crate::schema::responses::system::{Statistics, SystemExitStatus};
use crate::schema::utils::Guid;
use crate::storage::{MountedSandbox, Sandbox};
use crate::utility_vm::{Guest, Resources, UtilityVm};

pub use command::{Child, Command, ExitStatus, Output, Stdio};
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
            host_path: host.display().to_string(),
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

    /// Changes the container's document directly, for what the other methods
    /// don't cover. [`create`](Self::create) sets its storage.
    pub fn configure(mut self, change: impl FnOnce(&mut schema::Container)) -> Self {
        change(&mut self.container);
        self
    }

    fn document(mut self, sandbox: &MountedSandbox) -> String {
        self.container.storage = Storage {
            layers: sandbox.layers().layers.clone(),
            path: sandbox.path().display().to_string(),
            qos: self.container.storage.qos.take(),
        };
        let system = schema::ComputeSystem {
            owner: self.owner,
            container: Some(self.container),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        serde_json::to_string(&system).expect("ComputeSystem serializes")
    }

    /// Creates the container on `sandbox`, which it unmounts when it is
    /// closed. It isn't running yet: call [`Container::start`].
    pub fn create(self, sandbox: MountedSandbox) -> Result<Container> {
        block_on(self.create_async(sandbox))
    }

    /// Creates the container as [`create`](Self::create) does.
    pub async fn create_async(self, sandbox: MountedSandbox) -> Result<Container> {
        let id = self.id.clone();
        let system = ComputeSystem::create_async(&id, &self.document(&sandbox)).await?;
        Ok(Container {
            id,
            system: Some(system),
            root: Some(Root::Host(sandbox)),
        })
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
    /// [`network_namespace`](Self::network_namespace). Create the first of
    /// them before the others, not at the same time.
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
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                "a Windows container needs a Windows VM",
            ));
        }
        // Removes what it added if something fails.
        let mut resources = Resources::new(Arc::clone(&vm.machine));
        let qos = self.container.storage.qos.take();
        self.container.storage = resources.windows_storage(sandbox, layers).await?;
        self.container.storage.qos = qos;
        resources.mappings(&mut self.container).await?;
        let namespace = &self.container.networking.namespace;
        if !namespace.is_empty() {
            resources.network(namespace).await?;
        }
        let hosted = schema::HostedSystem {
            schema_version: schema::Version::default(),
            container: self.container,
        };
        let system = schema::ComputeSystem {
            owner: self.owner,
            hosting_system_id: resources.machine().id.clone(),
            hosted_system: serde_json::to_value(&hosted).expect("HostedSystem serializes"),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = serde_json::to_string(&system).expect("ComputeSystem serializes");
        let system = ComputeSystem::create_async(&self.id, &document).await?;
        Ok(Container {
            id: self.id,
            system: Some(system),
            root: Some(Root::Vm(resources)),
        })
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
}

impl Container {
    /// Describes a new container. No other compute system can have the same
    /// `id` at the same time.
    pub fn builder(id: &str) -> ContainerBuilder {
        ContainerBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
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
    /// command runs in it.
    pub fn start(&self) -> Result<()> {
        self.system().start(None)
    }

    /// Starts the container as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<()> {
        self.system().start_async(None).await
    }

    /// Prepares to run `program` in the container.
    pub fn command(&self, program: &str) -> Command<'_> {
        Command::new(self.system(), program)
    }

    /// The processor time, memory and storage the container used so far.
    pub fn statistics(&self) -> Result<Statistics> {
        block_on(self.statistics_async())
    }

    /// What the container used, as [`statistics`](Self::statistics) returns.
    pub async fn statistics_async(&self) -> Result<Statistics> {
        limits::statistics(self.system()).await
    }

    /// Changes the most memory the running container can use, in MiB.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        let update = limits::update(self.system(), "Container/Memory/SizeInMB", &size);
        block_on(update)
    }

    /// Changes the processor limits of the running container. Set one of
    /// the fields: HCS takes only one.
    pub fn set_processor_limits(&self, limits: &Processor) -> Result<()> {
        block_on(limits::update(self.system(), "Container/Processor", limits))
    }

    /// Keeps the container's processes on some of the host's processors: a
    /// processor group and a mask of the processors in it, for each group.
    /// Call it before or after [`start`](Self::start).
    ///
    /// HCS has no call for this, so it changes the container's job object,
    /// which only a program that runs as the system account can.
    pub fn set_processor_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        if !matches!(self.root, Some(Root::Host(_))) {
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                "only a process-isolated container has processor affinity",
            ));
        }
        job::Job::open_container(&self.id)?.set_affinity(processors)
    }

    /// Asks the container to shut down, so that its processes and services
    /// can finish. Use [`wait`](Self::wait) to know when it stopped.
    pub fn shutdown(&self) -> Result<()> {
        stopping(self.system().shutdown(None))
    }

    /// Asks the container to shut down as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        stopping(self.system().shutdown_async(None).await)
    }

    /// Stops the container at once.
    pub fn terminate(&self) -> Result<()> {
        stopping(self.system().terminate(None))
    }

    /// Stops the container at once.
    pub async fn terminate_async(&self) -> Result<()> {
        stopping(self.system().terminate_async(None).await)
    }

    /// Waits for the container to stop, forever if `timeout` is `None`. It
    /// fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<SystemExitStatus> {
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        block_on_until(self.wait_async(), deadline)
            .unwrap_or_else(|| Err(Error::new(codes::HCS_E_OPERATION_TIMEOUT)))
    }

    /// Resolves when the container stops.
    pub async fn wait_async(&self) -> Result<SystemExitStatus> {
        let document = self.system().wait_for_exit_async().await?;
        // A `Properties` document, on Windows Server 2019, has no status.
        Ok(serde_json::from_str(&document).unwrap_or_default())
    }

    /// Stops the container if it runs, unmounts its sandbox, and reports
    /// what went wrong.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        if self.system.is_none() {
            return Ok(());
        }
        // The sandbox is in use until the container stopped.
        let stopped = self
            .terminate()
            .and_then(|()| self.wait(Some(CLOSE_TIMEOUT)).map(drop));
        self.system = None;
        let unmounted = match self.root.take() {
            Some(Root::Host(sandbox)) => sandbox.unmount(),
            Some(Root::Vm(mut resources)) => block_on(resources.release()),
            None => Ok(()),
        };
        stopped.and(unmounted)
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}

/// Stopping a container that has already stopped is fine.
pub(crate) fn stopping(result: Result<()>) -> Result<()> {
    match result {
        Err(error) if error.code() == codes::HCS_E_SYSTEM_ALREADY_STOPPED => Ok(()),
        result => result,
    }
}
