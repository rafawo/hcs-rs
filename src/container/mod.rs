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
//! kernel, so its image has to be made for the host's build of Windows. Builds
//! after Windows Server 2022 also run images of earlier ones, back to the
//! long-term release before them: Windows Server 2025 runs images of Windows
//! Server 2022. For Hyper-V isolation,
//! [`create_in`](ContainerBuilder::create_in) puts the container in a
//! [`UtilityVm`]. Then its image has to fit the VM's image, which can be older
//! than the host, but not newer. Everything here needs administrator rights.
//!
//! A [`LinuxContainer`] runs in a Linux VM. A [`HostProcessContainer`] runs
//! an image's programs among those of the host, and
//! [`host_process`](ContainerBuilder::host_process) runs them among those of
//! a VM.
//!
//! Calls that wait have a blocking and an `*_async` form. The async ones
//! work with any runtime, and don't block its threads: what takes its time in
//! Windows runs on other threads, with the rights of this process, as
//! [`computecore`](crate::computecore#async) describes. So do the calls of
//! blocking functions that have a limit, such as [`Container::close`].

mod child;
mod command;
mod credentials;
mod host_process;
mod job;
mod linux;
mod namespace;
pub(crate) mod oci;
mod quoting;
pub(crate) mod service;
mod stdin;
pub(crate) mod system;

use core::future::poll_fn;
use std::path::Path;
#[cfg(feature = "sockets")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use winerror_rs::{Error, Result, codes};

use crate::Guid;
use crate::computecore::{ComputeSystem, Held, block_on, run_blocking, to_the_end};
use crate::error::{invalid, io_error, unexpected};
use crate::json::{host_path, to_json, to_value};
use crate::schema;
use crate::schema::containers::credential_guard::{CcgHvSocketServiceConfig, CcgTransport};
use crate::schema::containers::resources::{
    IsolationType, MappedDirectory, MappedPipe, Memory, Processor,
};
use crate::schema::layer_management::{FileSystemFilterType, LayerData};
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
use namespace::OwnNamespace;

#[cfg(feature = "guest")]
pub(crate) use child::Place;
use child::Running;
pub(crate) use command::Runner;

pub use child::{Child, ExitStatus, Output, Signal};
pub use command::{Command, Stdio};
pub use host_process::{HostChild, HostCommand, HostProcessContainer, HostProcessContainerBuilder};
pub use linux::{LinuxContainer, LinuxContainerBuilder};
pub use stdin::ChildStdin;

/// How long `close` waits for a container to stop.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(60);

/// How to create a [`Container`]. Start with [`Container::builder`].
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `create` is called"]
pub struct ContainerBuilder {
    id: String,
    owner: String,
    credential_spec: Option<String>,
    keep_running: bool,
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

    /// The most memory the container can use, in MiB. 0 is no limit.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.container.memory = (size != 0).then_some(Memory { size_in_mb: size });
        self
    }

    /// Limits the container to the processor time of `count` processors. The
    /// host, or the VM that the container is [created in](Self::create_in),
    /// must have that many. 0 is no limit.
    ///
    /// Replaces [`processor_maximum`](Self::processor_maximum) and
    /// [`processor_weight`](Self::processor_weight): HCS takes only one.
    pub fn processor_count(mut self, count: u32) -> Self {
        self.container.processor = (count != 0).then(|| Processor {
            count: Some(count),
            ..Processor::default()
        });
        self
    }

    /// Limits the container to a share of the processor time of the host, or
    /// of the VM that it is [created in](Self::create_in), from 1 to 10,000:
    /// hundredths of a percent. 0 is no limit. Replaces the other processor
    /// limits.
    pub fn processor_maximum(mut self, maximum: u64) -> Self {
        self.container.processor = (maximum != 0).then(|| Processor {
            maximum: Some(maximum),
            ..Processor::default()
        });
        self
    }

    /// The container's processor time relative to others when they compete,
    /// from 1 to 10,000. 0 leaves that to Windows. Replaces the other
    /// processor limits.
    pub fn processor_weight(mut self, weight: u64) -> Self {
        self.container.processor = (weight != 0).then(|| Processor {
            weight: Some(weight),
            ..Processor::default()
        });
        self
    }

    /// Makes the host's folder or file `host` visible at `container`, such as
    /// `C:\data`, in the container.
    pub fn map_path(mut self, host: &Path, container: &str, read_only: bool) -> Self {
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
    /// [`Namespace`](crate::computenetwork::Namespace).
    ///
    /// Without it, the container has no network. It then gets an empty namespace
    /// of its own, which is deleted when the container is closed, and stays if the
    /// program is killed. For a container without any, Windows keeps a network
    /// compartment until it restarts, and can't create more containers after 4,095
    /// of them. So does the Windows in a VM.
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
    /// A process on the host logs on for the container, until that is closed or
    /// dropped. If this program crashes before, it stays until the HCS service
    /// stops.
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
    /// [`configure`](Self::configure) sets in its storage.
    ///
    /// [`Container::command`] looks a program up among the VM's files, such as
    /// `cmd`. One that only the container's files have needs its path in them,
    /// such as `Windows\System32\ping.exe`. What runs in the container sees
    /// both, so `cmd /c C:\hpc\Windows\System32\ping.exe` also works.
    ///
    /// The VM needs the files of an image of Windows Server 2025: the agent in
    /// older ones refuses such a container.
    ///
    /// Windows stops such a container when the last of its processes ends. So
    /// [`Container::start`] also starts a `cmd.exe` in it, which waits until the
    /// container is stopped, and is one of its [`processes`](Container::processes).
    /// For a container that stops by itself, set the isolation type with
    /// [`configure`](Self::configure) instead:
    ///
    /// ```no_run
    /// use hcs_rs::container::Container;
    /// use hcs_rs::schema::containers::resources::IsolationType;
    ///
    /// let builder = Container::builder("one").configure(|container| {
    ///     container.isolation_type = Some(IsolationType::HostProcess);
    /// });
    /// ```
    ///
    /// Then keep a process running for as long as others follow. If HCS works on a
    /// request for the container when that stops, such as to run one more command, it
    /// may never hear from the VM's agent again, and nothing in the VM can be reached
    /// any more. Right after the last process had ended, that happened in 1 of 70
    /// tries. HCS also loses the exit code of the last process in about 1 of 250 such
    /// containers, and waiting for it fails.
    ///
    /// Kubernetes calls this a host process container. For one without a VM,
    /// see [`HostProcessContainer`].
    pub fn host_process(mut self) -> Self {
        self.container.isolation_type = Some(IsolationType::HostProcess);
        self.keep_running = true;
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
    async fn credentials(
        &mut self,
        transport: CcgTransport,
    ) -> Result<(
        Held<Option<CredentialGuard>>,
        Option<CcgHvSocketServiceConfig>,
    )> {
        let Some(spec) = self.credential_spec.take() else {
            return Ok((Held::new(None), None));
        };
        let id = self.id.clone();
        let add = move || CredentialGuard::add(&id, &spec, transport);
        let (guard, instance) = run_blocking(add).await?;
        self.container.container_credential_guard = Some(instance.credential_guard);
        Ok((Held::new(Some(guard)), instance.hvsocket_config))
    }

    /// Gives the container an empty namespace, unless its document says where
    /// its network is, or it uses the VM's. The container also works without one,
    /// if the Host Network Service is disabled.
    async fn own_namespace(&mut self) -> Option<OwnNamespace> {
        let networking = &mut self.container.networking;
        if self.container.isolation_type == Some(IsolationType::HostProcess)
            || !networking.namespace.is_empty()
            || !networking.network_shared_container_name.is_empty()
            || !networking.network_adapters.is_empty()
        {
            return None;
        }
        let (namespace, id) = OwnNamespace::create().await.ok()?;
        networking.namespace = id.to_string();
        Some(namespace)
    }

    /// Creates the container on `sandbox`, which it unmounts when it is
    /// closed. It isn't running yet: call [`Container::start`].
    pub fn create(self, sandbox: MountedSandbox) -> Result<Container> {
        block_on(self.create_async(sandbox))
    }

    /// Creates the container as [`create`](Self::create) does. If the future is
    /// dropped, another thread closes the container as soon as it is there.
    pub async fn create_async(mut self, sandbox: MountedSandbox) -> Result<Container> {
        let sandbox = Held::new(sandbox);
        let prepared = async {
            if self.container.isolation_type.is_some() {
                return Err(invalid(
                    "without a VM, a host process container is a `HostProcessContainer`",
                ));
            }
            let (credentials, _) = self.credentials(CcgTransport::LRPC).await?;
            Ok((credentials, self.own_namespace().await))
        };
        let prepared = prepared.await;
        let (sandbox, (credentials, namespace)) = sandbox.unless_failed(prepared).await?;
        for mapped in &mut self.container.mapped_directories {
            if let Some(path) = real_file(Path::new(&mapped.host_path)) {
                mapped.host_path = path;
            }
        }
        let storage = &mut self.container.storage;
        storage.layers = sandbox.layers().layers.clone();
        storage.path = sandbox.path().display().to_string();
        let root = Root::Host {
            sandbox,
            namespace: self.container.networking.namespace.parse().ok(),
        };
        let system = schema::ComputeSystem {
            owner: self.owner,
            container: Some(self.container),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let credentials = credentials.take();
        Container::create(self.id, to_json(&system), root, namespace, credentials).await
    }

    /// Creates the container in `vm`, which must be running, on `sandbox`
    /// and the read-only `layers` under it, which are folders and no CimFS
    /// image. Don't mount the sandbox: the VM does. Paths given to
    /// [`map_path`](Self::map_path) and [`map_pipe`](Self::map_pipe) are the
    /// host's, as for other containers.
    ///
    /// What the container needs is attached to the VM, unless
    /// [`UtilityVm::disk`], [`share`](UtilityVm::share) or
    /// [`network`](UtilityVm::network) already did, with the same path or ID.
    /// The container gets that as it is, such as a share that is read-only.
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
    /// If the future is dropped, another thread closes the container as soon as
    /// it is there, and detaches what it needed from the VM.
    pub async fn create_in_async(
        mut self,
        vm: &UtilityVm,
        sandbox: &Sandbox,
        layers: &LayerData,
    ) -> Result<Container> {
        if vm.machine.guest != Guest::Windows {
            return Err(invalid("a Windows container needs a Windows VM"));
        }
        if !matches!(layers.filter_type, None | Some(FileSystemFilterType::Wcifs)) {
            return Err(invalid(
                "a container in a VM needs layers in folders, not in a CimFS image",
            ));
        }
        let own_namespace = self.own_namespace().await;
        // Removes what it added if something fails, and then the namespace.
        let mut used = Held::new((Resources::new(Arc::clone(&vm.machine)), own_namespace));
        let (resources, _) = &mut *used;
        let attached = async {
            let (credentials, socket) = self.credentials(CcgTransport::HvSocket).await?;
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
            Ok(credentials)
        };
        let attached = attached.await;
        let ((resources, own_namespace), credentials) = used.unless_failed(attached).await?;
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
        let root = Root::Vm(resources);
        let document = to_json(&system);
        let credentials = credentials.take();
        let container = Container::create(self.id, document, root, own_namespace, credentials);
        let mut container = container.await?;
        container.host_process = host_process;
        container.keep_running = host_process && self.keep_running;
        Ok(container)
    }
}

/// Where the file `path` really is, if that is on a drive. A process-isolated
/// container can't map a file if a folder in its path is a link.
fn real_file(path: &Path) -> Option<String> {
    let real = std::fs::canonicalize(path).ok()?;
    let on_drive = real.to_str()?.strip_prefix(r"\\?\")?;
    (real.is_file() && on_drive.get(1..2) == Some(":")).then(|| on_drive.to_owned())
}

/// Where a container is, and what it has there.
#[derive(Debug)]
enum Root {
    Host {
        sandbox: MountedSandbox,
        /// The HCN namespace that it is in.
        namespace: Option<Guid>,
    },
    Vm(Resources),
}

/// A Windows container. For Linux, see [`LinuxContainer`].
///
/// Dropping it does what [`close`](Self::close) does, and ignores errors. The
/// thread waits for that, so async code should call
/// [`close_async`](Self::close_async) before. What the container changed stays
/// in the sandbox's VHD.
///
/// It also stops when this program ends, or is killed. For a container that runs
/// on, use [`ComputeSystem::create`] with a [document] of your own.
///
/// [document]: ComputeSystem#closing-the-last-handle
#[derive(Debug)]
#[must_use = "dropping it stops the container"]
pub struct Container {
    id: String,
    /// `None` once closed. Another thread may still wait for HCS's answer to
    /// [`shutdown`](Self::shutdown), which comes before the container stops.
    system: Option<Arc<ComputeSystem>>,
    root: Option<Root>,
    /// What a container without a network has instead of one.
    namespace: Option<OwnNamespace>,
    credentials: Option<CredentialGuard>,
    /// Whether its programs run among the VM's. Then it stops with the last one.
    host_process: bool,
    /// Whether [`start`](Self::start) also starts one that runs for as long as the
    /// container.
    keep_running: bool,
    /// The process that the container stops with, if that is known: that one, with
    /// the input that it waits for, or the first one of a Linux container.
    stops_with: OnceLock<(Running, Option<ChildStdin>)>,
    /// Whether it is in a VM, and somebody has asked it to stop.
    is_ending: AtomicBool,
    /// What [`socket_id`](Self::socket_id) told Windows.
    #[cfg(feature = "sockets")]
    address: Mutex<Option<ContainerAddress>>,
}

impl Container {
    /// Creates the container that `document` describes. If the future is
    /// dropped, HCS goes on. Then the container is closed as soon as it is
    /// there, and keeps what it uses until then.
    async fn create(
        id: String,
        document: String,
        root: Root,
        namespace: Option<OwnNamespace>,
        credentials: Option<CredentialGuard>,
    ) -> Result<Self> {
        let mut container = Self {
            id,
            system: None,
            root: Some(root),
            namespace,
            credentials,
            host_process: false,
            keep_running: false,
            stops_with: OnceLock::new(),
            is_ending: AtomicBool::new(false),
            #[cfg(feature = "sockets")]
            address: Mutex::default(),
        };
        let creating = to_the_end(async move {
            let system = ComputeSystem::create_async(&container.id, &document).await;
            if let Some(Root::Vm(resources)) = &mut container.root {
                match &system {
                    Ok(_) => resources.container_created(&container.id),
                    Err(error) => resources.container_failed(&container.id, error),
                }
            }
            let created = system.map(|system| container.system = Some(Arc::new(system)));
            (container, created)
        });
        let (container, created) = creating.await;
        let (container, ()) = Held::new(container).unless_failed(created).await?;
        Ok(container)
    }

    /// Describes a new container. No other compute system can have the same
    /// `id` at the same time.
    pub fn builder(id: &str) -> ContainerBuilder {
        ContainerBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
            credential_spec: None,
            keep_running: false,
            container: schema::Container::default(),
        }
    }

    /// The container's ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The compute system, for calls this type doesn't have. For a
    /// [callback](ComputeSystem::set_callback) of your own,
    /// [open](ComputeSystem::open) it once more by its ID, and keep that handle.
    pub fn system(&self) -> &ComputeSystem {
        self.shared_system()
    }

    fn shared_system(&self) -> &Arc<ComputeSystem> {
        self.system.as_ref().expect("only `close` takes it")
    }

    /// Starts the container. It runs until it is stopped, whether or not a
    /// command runs in it.
    pub fn start(&self) -> Result<()> {
        block_on(self.start_async())
    }

    /// Starts the container as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<()> {
        self.system().start_async(None).await?;
        if self.keep_running {
            let mut keeper = self.start_keeper().await.map_err(|error| {
                error.context("the process that keeps the container running doesn't start")
            })?;
            let input = keeper.stdin.take();
            self.stops_with(&keeper, input);
        }
        Ok(())
    }

    /// Notes that the container stops when `process` ends, which may wait for
    /// `input`.
    fn stops_with(&self, process: &Child, input: Option<ChildStdin>) {
        let _ = self.stops_with.set((process.running(), input));
    }

    /// Starts a process that waits for its input, which never comes.
    async fn start_keeper(&self) -> Result<Child> {
        let keeper = self.command("cmd").arg("/d").stdin(Stdio::Piped);
        let mut keeper = keeper.stdout(Stdio::Piped).spawn_async().await?;
        // It misses a `shutdown` of the container until it is ready. Then it
        // greets.
        if let Some(mut output) = keeper.stdout.take() {
            let greeting = poll_fn(|context| output.poll_read_into(context, &mut [0])).await;
            match greeting {
                Ok(1..) => {}
                Ok(0) => return Err(unexpected("it ended at once")),
                Err(error) => return Err(io_error(error, "could not read its output")),
            }
        }
        Ok(keeper)
    }

    /// Prepares to run `program` in the container. In a
    /// [host process container](ContainerBuilder::host_process), which finds
    /// programs in another way, it runs as `NT AUTHORITY\SYSTEM`, unless
    /// [`Command::user`] says otherwise.
    pub fn command(&self, program: &str) -> Command<'_> {
        let command = Command::windows_on(self.runner(), program);
        match self.host_process {
            true => command.user(r"NT AUTHORITY\SYSTEM").needs_output(),
            false => command,
        }
    }

    /// The VM that the container is in.
    fn vm(&self) -> Option<&Arc<ComputeSystem>> {
        match &self.root {
            Some(Root::Vm(resources)) => Some(&resources.machine().system),
            _ => None,
        }
    }

    /// What runs the container's commands.
    fn runner(&self) -> Runner<'_> {
        Runner::Container(self)
    }

    /// The compute system, for a request for the container.
    ///
    /// If a container in a VM stops while HCS waits until the VM's agent answers a
    /// request for it, HCS may never hear from the agent again. So this fails once
    /// somebody has asked the container to stop. If that is just stopping by itself,
    /// this waits for it first, but only for a moment.
    async fn settled(&self) -> Result<&Arc<ComputeSystem>> {
        if self.is_ending.load(Ordering::Relaxed) {
            let why = "the container is shutting down, or it has stopped";
            return Err(Error::with_detail(codes::HCS_E_INVALID_STATE, why));
        }
        if self.is_stopping() == Some(true) {
            system::let_it_stop(self.system()).await;
        }
        Ok(self.shared_system())
    }

    /// Makes `request`, which stops the container. In a VM, other requests fail from
    /// then on, unless this one does.
    async fn end(&self, request: impl Future<Output = Result<()>>) -> Result<()> {
        let before = self.is_ending.swap(self.vm().is_some(), Ordering::Relaxed);
        let result = request.await;
        if result.is_err() {
            self.is_ending.store(before, Ordering::Relaxed);
        }
        result
    }

    /// Whether the container is stopping by itself, or has done so. `None` if nobody
    /// knows which process is the last one.
    fn is_stopping(&self) -> Option<bool> {
        match self.stops_with.get() {
            Some((process, _)) => Some(process.has_exited()),
            None if self.host_process => None,
            None => Some(false),
        }
    }

    /// The processes in the container, also those that this program didn't
    /// start.
    pub fn processes(&self) -> Result<Vec<ProcessDetails>> {
        block_on(self.processes_async())
    }

    /// The processes, as [`processes`](Self::processes) returns.
    pub async fn processes_async(&self) -> Result<Vec<ProcessDetails>> {
        system::processes(self.settled().await?).await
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
        let system = self.settled().await?;
        let properties = system::properties(system, Some(PropertyType::SystemGUID)).await?;
        let id = properties
            .system_guid
            .ok_or_else(|| unexpected("Windows returned no ID for the container's sockets"))?;
        if let Some(vm) = self.vm() {
            let vm = system::runtime_id(vm).await?;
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
        system::statistics(self.settled().await?).await
    }

    /// Changes the most memory the running container can use, in MiB. 0 is no
    /// limit.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        block_on(self.set_memory_mb_async(size))
    }

    /// Changes the memory as [`set_memory_mb`](Self::set_memory_mb) does.
    pub async fn set_memory_mb_async(&self, size: u64) -> Result<()> {
        // HCS refuses 0, and takes this, the most bytes there can be, as no
        // limit.
        let size = if size == 0 { u64::MAX >> 20 } else { size };
        let system = self.settled().await?;
        system::update(system, "Container/Memory/SizeInMB", &size).await
    }

    /// Changes the processor limits of the running container. Set one of
    /// the fields, which replaces the limits that it had: HCS takes only one.
    /// A `maximum` of 10,000, all of the processor time, is no limit. Needs
    /// Windows build 19042 or newer.
    pub fn set_processor_limits(&self, limits: &Processor) -> Result<()> {
        block_on(self.set_processor_limits_async(limits))
    }

    /// Changes the limits as
    /// [`set_processor_limits`](Self::set_processor_limits) does.
    pub async fn set_processor_limits_async(&self, limits: &Processor) -> Result<()> {
        system::update(self.settled().await?, "Container/Processor", limits).await
    }

    /// Keeps the container's processes on some of the host's processors: a
    /// processor group and a mask of the processors in it, for each group. No
    /// mask can be 0. Before Windows Server 2022, only group 0 is possible.
    /// Call it before or after [`start`](Self::start).
    ///
    /// HCS has no call for this, so it changes the container's job object,
    /// which only a program that runs as the system account can.
    pub fn set_processor_affinity(&self, processors: &[(u16, u64)]) -> Result<()> {
        self.job()?.set_affinity(processors)
    }

    /// Limits how fast the container reads and writes its disk and the host's
    /// folders, in operations and bytes per second. 0 is no limit. Call it
    /// before or after [`start`](Self::start).
    ///
    /// HCS takes such limits in a container's document, but neither Windows
    /// Server 2022 nor 2025 applies them. So this changes the container's job
    /// object, which only a program that runs as the system account can.
    pub fn set_storage_limits(&self, operations: u64, bytes: u64) -> Result<()> {
        self.job()?.set_storage(operations, bytes)
    }

    /// The job object that the container's processes are in.
    fn job(&self) -> Result<job::Job> {
        match self.root {
            Some(Root::Host { .. }) => job::Job::open_container(&self.id),
            _ => Err(invalid("only for a process-isolated container")),
        }
    }

    /// Asks the container to shut down, so that its programs and services can
    /// finish, and returns at once. [`wait`](Self::wait) until it has stopped,
    /// and [`terminate`](Self::terminate) it if that takes too long.
    ///
    /// Programs get [`Signal::CtrlShutdown`], and have 5 seconds. Then Windows
    /// ends them, with the exit code 0xC000026B. A value in the container's
    /// registry changes this limit, here to a minute:
    ///
    /// ```no_run
    /// use hcs_rs::container::Container;
    /// use hcs_rs::schema::registry::{
    ///     RegistryHive, RegistryKey, RegistryValue, RegistryValueType,
    /// };
    ///
    /// let builder = Container::builder("one").configure(|container| {
    ///     container.registry_changes.add_values.push(RegistryValue {
    ///         key: RegistryKey {
    ///             hive: RegistryHive::System,
    ///             name: r"ControlSet001\Services\cexecsvc".to_owned(),
    ///             ..RegistryKey::default()
    ///         },
    ///         name: "ProcessShutdownTimeoutSeconds".to_owned(),
    ///         value_type: RegistryValueType::DWord,
    ///         dword_value: Some(60),
    ///         ..RegistryValue::default()
    ///     });
    /// });
    /// ```
    ///
    /// Services have a limit of their own: the text `WaitToKillServiceTimeout`
    /// in `ControlSet001\Control`, in milliseconds.
    ///
    /// In a [host process container](ContainerBuilder::host_process), a program that
    /// doesn't handle the signal ends at once, with 0xC000013A. One that has only just
    /// started can miss it, and the container runs on.
    ///
    /// In a VM, nothing else can be asked of the container from then on:
    /// [`processes`](Self::processes) and the like fail with `HCS_E_INVALID_STATE`. If
    /// HCS worked on a request when the container stops, it might never hear from the
    /// VM's agent again, and nothing in the VM could be reached any more. In a test
    /// that listed the processes all the time, that happened with 1 of 30 containers.
    /// To ask anyway, use [`system`](Self::system).
    pub fn shutdown(&self) -> Result<()> {
        block_on(self.shutdown_async())
    }

    /// Asks the container to shut down as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        self.end(self.ask_to_shut_down()).await
    }

    /// Asks the container to shut down, which a Linux container may ignore.
    async fn ask_to_shut_down(&self) -> Result<()> {
        if self.is_stopping() == Some(true) {
            system::let_it_stop(self.system()).await;
        }
        system::shutdown(self.shared_system()).await
    }

    /// Stops the container at once. A
    /// [host process container](ContainerBuilder::host_process) that stops with its
    /// last process gets half a second to do so first.
    pub fn terminate(&self) -> Result<()> {
        block_on(self.terminate_async())
    }

    /// Stops the container as [`terminate`](Self::terminate) does.
    pub async fn terminate_async(&self) -> Result<()> {
        if self.is_stopping() != Some(false) {
            system::let_it_stop(self.system()).await;
        }
        let terminate = async { system::stopping(self.system().terminate_async(None).await) };
        self.end(terminate).await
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
    ///
    /// It is stopped at once, as [`terminate`](Self::terminate) does. To keep
    /// everything that its programs and services have to write, call
    /// [`shutdown`](Self::shutdown) and [`wait`](Self::wait) first.
    ///
    /// This waits for a minute at most until the container has stopped, and for
    /// another one until what it used is free, and then fails with
    /// `HCS_E_OPERATION_TIMEOUT`. In a VM, that happens if a program has written
    /// more than its pipe holds and nobody reads it: read its output or drop the
    /// [`Child`] before. What the container uses in the VM then stays there.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    /// Closes the container as [`close`](Self::close) does, but waits for it
    /// to stop as long as it takes. If the future is dropped, another thread does
    /// the rest as `close` does. To limit the wait and still see the end, spawn
    /// the future as a task, and wait for the task with a timeout.
    pub async fn close_async(self) -> Result<()> {
        let mut container = Held::new(self);
        let stopped = container.stop().await;
        let freed = container.free().await;
        drop(container.take());
        stopped.and(freed)
    }

    fn close_inner(&mut self) -> Result<()> {
        let stopped = system::within(Some(CLOSE_TIMEOUT), self.stop());
        if self.system.take().is_some() {
            // It didn't stop in time, so it still uses what it has in a VM.
            self.leave();
        }
        let freed = system::within(Some(CLOSE_TIMEOUT), self.free());
        // Nobody waits any longer for an agent that doesn't answer.
        self.leave();
        stopped.and(freed)
    }

    /// Stops the container, unless that is done already.
    async fn stop(&mut self) -> Result<()> {
        let mut stopped = match &self.system {
            Some(system) => {
                if self.is_stopping() != Some(false) {
                    system::let_it_stop(system).await;
                }
                system::stop(system).await
            }
            None => Ok(()),
        };
        if let (Err(error), Some(Root::Host { namespace, .. })) = (&stopped, &self.root) {
            // Without a VM, it ends with the service of HCS. If there is one
            // with its ID again, that is somebody else's.
            let reopened = system::reopen(&self.id, error.clone()).await;
            if matches!(reopened, Ok(None)) {
                stopped = Ok(());
                if let Some(namespace) = *namespace {
                    namespace::take_out(self.id.clone(), namespace).await;
                }
            }
        }
        self.system = None;
        stopped
    }

    /// Lets go of what the container used, unless that is done already.
    async fn free(&mut self) -> Result<()> {
        let released = match &mut self.root {
            Some(Root::Vm(resources)) => resources.release().await,
            _ => Ok(()),
        };
        let unmounted = match self.root.take() {
            Some(Root::Host { sandbox, .. }) => run_blocking(move || sandbox.unmount()).await,
            Some(Root::Vm(resources)) => {
                resources.let_go().await;
                Ok(())
            }
            None => Ok(()),
        };
        let deleted = match self.namespace.take() {
            Some(namespace) => namespace.close().await,
            None => Ok(()),
        };
        let removed = match self.credentials.take() {
            Some(credentials) => run_blocking(move || credentials.close()).await,
            None => Ok(()),
        };
        released.and(unmounted).and(deleted).and(removed)
    }

    /// Leaves in the VM what the container still has there.
    fn leave(&mut self) {
        if let Some(Root::Vm(resources)) = &mut self.root {
            resources.leave();
        }
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_is_no_limit() {
        let builder = || Container::builder("one");
        let limited = [
            builder().memory_mb(1),
            builder().processor_count(1),
            builder().processor_maximum(1),
            builder().processor_weight(1),
        ];
        for builder in limited {
            assert_ne!(builder.container, schema::Container::default());
            let builder = builder.memory_mb(0);
            for unlimited in [
                builder.clone().processor_count(0),
                builder.clone().processor_maximum(0),
                builder.processor_weight(0),
            ] {
                assert_eq!(unlimited.container, schema::Container::default());
            }
        }
    }
}
