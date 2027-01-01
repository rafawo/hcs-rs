// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`LinuxContainer`].

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::{Child, Command, Container, Root, Stdio};
use crate::Guid;
use crate::computecore::{ComputeSystem, block_on};
use crate::error::invalid;
use crate::json::to_json;
use crate::schema;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::responses::system::{ProcessDetails, SystemExitStatus};
use crate::utility_vm::{AssignedDevice, Guest, Resources, UtilityVm, oci_device};

const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// What root can do in a container, as in Docker and containerd.
const CAPABILITIES: [&str; 14] = [
    "CAP_AUDIT_WRITE",
    "CAP_CHOWN",
    "CAP_DAC_OVERRIDE",
    "CAP_FOWNER",
    "CAP_FSETID",
    "CAP_KILL",
    "CAP_MKNOD",
    "CAP_NET_BIND_SERVICE",
    "CAP_NET_RAW",
    "CAP_SETFCAP",
    "CAP_SETGID",
    "CAP_SETPCAP",
    "CAP_SETUID",
    "CAP_SYS_CHROOT",
];

/// How to create a [`LinuxContainer`]. Start with
/// [`LinuxContainer::builder`].
#[derive(Clone)]
#[must_use = "a builder does nothing until `create_in` is called"]
pub struct LinuxContainerBuilder {
    id: String,
    owner: String,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
    shares: Vec<Share>,
    root_path: Option<String>,
    bundle_path: Option<String>,
    /// The OCI runtime specification of the container.
    spec: Value,
}

impl fmt::Debug for LinuxContainerBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the environment, which often has secrets.
        f.debug_struct("LinuxContainerBuilder")
            .field("id", &self.id)
            .field("command", &self.spec["process"]["args"])
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct Share {
    host: PathBuf,
    container: String,
    read_only: bool,
}

/// The `process` of an OCI specification.
pub(super) fn process(args: &[String], env: &BTreeMap<String, String>, cwd: &str) -> Value {
    json!({
        "args": args,
        "cwd": cwd,
        "env": variables(env),
        "user": { "uid": 0, "gid": 0 },
        "capabilities": {
            "bounding": CAPABILITIES,
            "effective": CAPABILITIES,
            "permitted": CAPABILITIES,
        },
    })
}

fn variables(env: &BTreeMap<String, String>) -> Vec<String> {
    env.iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}

/// The environment of the process that `spec` describes.
fn environment(spec: &Value) -> BTreeMap<String, String> {
    let variables = spec["process"]["env"].as_array().into_iter().flatten();
    variables
        .filter_map(|variable| variable.as_str()?.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// `count` MiB in bytes.
fn mib(count: u64) -> u64 {
    count.saturating_mul(1 << 20)
}

/// `size` is the height and the width.
pub(super) fn set_console(process: &mut Value, size: [u16; 2]) {
    process["terminal"] = true.into();
    process["consoleSize"] = json!({ "height": size[0], "width": size[1] });
}

/// A specification with the mounts, namespaces and hidden files of
/// containerd's default one.
fn default_spec() -> Value {
    let mount = |destination: &str, kind: &str, source: &str, options: &[&str]| {
        json!({
            "destination": destination,
            "type": kind,
            "source": source,
            "options": options,
        })
    };
    let safe = ["nosuid", "noexec", "nodev"];
    let env = BTreeMap::from([("PATH".to_owned(), PATH.to_owned())]);
    let mut process = process(&["/bin/sh".to_owned()], &env, "/");
    process["noNewPrivileges"] = true.into();
    json!({
        "ociVersion": "1.0.2",
        "process": process,
        "root": { "path": "", "readonly": false },
        "mounts": [
            mount("/proc", "proc", "proc", &safe),
            mount("/dev", "tmpfs", "tmpfs", &["nosuid", "strictatime", "mode=755", "size=65536k"]),
            mount("/dev/pts", "devpts", "devpts",
                &["nosuid", "noexec", "newinstance", "ptmxmode=0666", "mode=0620", "gid=5"]),
            mount("/dev/shm", "tmpfs", "shm",
                &["nosuid", "noexec", "nodev", "mode=1777", "size=65536k"]),
            mount("/dev/mqueue", "mqueue", "mqueue", &safe),
            mount("/sys", "sysfs", "sysfs", &["nosuid", "noexec", "nodev", "ro"]),
            mount("/sys/fs/cgroup", "cgroup", "cgroup", &["nosuid", "noexec", "nodev", "ro"]),
            mount("/run", "tmpfs", "tmpfs", &["nosuid", "strictatime", "mode=755", "size=65536k"]),
        ],
        "linux": {
            "resources": {},
            "namespaces": [
                { "type": "pid" },
                { "type": "ipc" },
                { "type": "uts" },
                { "type": "mount" },
                { "type": "network" },
                { "type": "cgroup" },
            ],
            "maskedPaths": [
                "/proc/acpi",
                "/proc/asound",
                "/proc/kcore",
                "/proc/keys",
                "/proc/latency_stats",
                "/proc/timer_list",
                "/proc/timer_stats",
                "/proc/sched_debug",
                "/proc/scsi",
                "/sys/firmware",
            ],
            "readonlyPaths": [
                "/proc/bus",
                "/proc/fs",
                "/proc/irq",
                "/proc/sys",
                "/proc/sysrq-trigger",
            ],
        },
    })
}

impl LinuxContainerBuilder {
    /// Who the container belongs to, which
    /// [`ComputeSystem::enumerate`] can filter by. Default `hcs-rs`.
    pub fn owner(mut self, owner: &str) -> Self {
        owner.clone_into(&mut self.owner);
        self
    }

    /// The host name inside the container. Default the VM's.
    pub fn hostname(mut self, name: &str) -> Self {
        self.spec["hostname"] = name.into();
        self
    }

    /// The container's first process and its arguments. The container runs
    /// until it exits. Default `/bin/sh`.
    pub fn command<S: AsRef<str>>(mut self, args: impl IntoIterator<Item = S>) -> Self {
        let args: Vec<_> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_owned())
            .collect();
        self.spec["process"]["args"] = args.into();
        self
    }

    /// Sets an environment variable, for every process in the container.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        let mut env = environment(&self.spec);
        env.insert(name.to_owned(), value.to_owned());
        self.spec["process"]["env"] = variables(&env).into();
        self
    }

    /// The folder where the first process starts. Default `/`.
    pub fn current_dir(mut self, path: &str) -> Self {
        self.spec["process"]["cwd"] = path.into();
        self
    }

    /// The user and group that the first process runs as. Default root.
    pub fn user(mut self, uid: u32, gid: u32) -> Self {
        self.spec["process"]["user"] = json!({ "uid": uid, "gid": gid });
        self
    }

    /// Sets the first process's standard input. Default [`Stdio::Null`].
    pub fn stdin(mut self, stdio: Stdio) -> Self {
        self.stdin = stdio;
        self
    }

    /// Sets the first process's standard output. Default [`Stdio::Null`].
    pub fn stdout(mut self, stdio: Stdio) -> Self {
        self.stdout = stdio;
        self
    }

    /// Sets the first process's standard error. Default [`Stdio::Null`].
    pub fn stderr(mut self, stdio: Stdio) -> Self {
        self.stderr = stdio;
        self
    }

    /// Gives the first process a terminal of this size, in characters.
    /// Standard error is then part of the output.
    pub fn console(mut self, width: u16, height: u16) -> Self {
        set_console(&mut self.spec["process"], [height, width]);
        self
    }

    /// The most memory the container can use, in MiB.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.spec["linux"]["resources"]["memory"]["limit"] = mib(size).into();
        self
    }

    /// Limits the container to the processor time of `count` processors.
    pub fn processor_count(mut self, count: u32) -> Self {
        let period = 100_000;
        let cpu = &mut self.spec["linux"]["resources"]["cpu"];
        cpu["period"] = period.into();
        cpu["quota"] = (u64::from(count) * period).into();
        self
    }

    /// Makes the host's folder or file `host` visible at `container`, such
    /// as `/data`, in the container.
    pub fn map_path(mut self, host: &Path, container: &str, read_only: bool) -> Self {
        self.shares.push(Share {
            host: host.to_owned(),
            container: container.to_owned(),
            read_only,
        });
        self
    }

    /// Lets the container use the device files of a PCI device that the VM
    /// has. **Not tested**, see [`AssignedDevice`].
    pub fn device(mut self, device: &AssignedDevice) -> Self {
        let devices = &mut self.spec["windows"]["devices"];
        if !devices.is_array() {
            *devices = json!([]);
        }
        if let Some(devices) = devices.as_array_mut() {
            devices.push(oci_device(device));
        }
        self
    }

    /// Connects the container to the endpoints in an HCN
    /// [`Namespace`](crate::computenetwork::Namespace), which no other
    /// container can use. Without it, the container has no network.
    pub fn network_namespace(mut self, id: Guid) -> Self {
        self.spec["windows"]["network"]["networkNamespace"] = id.to_string().into();
        self
    }

    /// Where the VM puts the container's root file system together. It is on
    /// the scratch disk otherwise.
    pub fn root_path(mut self, path: &str) -> Self {
        self.root_path = Some(path.to_owned());
        self
    }

    /// The folder in the VM for the container's OCI bundle, `/run/gcs/c/<id>`
    /// otherwise. The VM's agent deletes it with the container, so don't put
    /// anything else there, such as the [root](Self::root_path).
    pub fn bundle_path(mut self, path: &str) -> Self {
        self.bundle_path = Some(path.to_owned());
        self
    }

    /// Changes the container's [OCI runtime specification] directly, for
    /// what the other methods don't cover.
    /// [`create_in`](Self::create_in) sets its root.
    ///
    /// [OCI runtime specification]: https://github.com/opencontainers/runtime-spec/blob/main/config.md
    pub fn configure(mut self, change: impl FnOnce(&mut Value)) -> Self {
        change(&mut self.spec);
        self
    }

    /// Creates the container in `vm`, a running Linux VM.
    ///
    /// What the container needs is attached to the VM, unless
    /// [`UtilityVm::disk`], [`pmem`](UtilityVm::pmem),
    /// [`share`](UtilityVm::share) or [`network`](UtilityVm::network) already
    /// did, with the same path or ID.
    ///
    /// `layers` are the image's layers as ext4 disks, the base first, which
    /// [`import_layer`] makes. Containers can share them. If a layer hides
    /// everything below it, as the import's result says, leave out the layers
    /// below. `scratch` is the container's own disk, from
    /// [`create_linux_scratch`], and keeps what the container changes.
    ///
    /// It isn't running yet: call [`LinuxContainer::start`]. It keeps the VM
    /// running, even if `vm` is dropped, until it is closed.
    ///
    /// [`import_layer`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/layers/linux/fn.import_layer.html
    /// [`create_linux_scratch`]: crate::storage::create_linux_scratch
    pub fn create_in<P: AsRef<Path>>(
        self,
        vm: &UtilityVm,
        scratch: &Path,
        layers: &[P],
    ) -> Result<LinuxContainer> {
        block_on(self.create_in_async(vm, scratch, layers))
    }

    /// Creates the container as [`create_in`](Self::create_in) does.
    pub async fn create_in_async<P: AsRef<Path>>(
        mut self,
        vm: &UtilityVm,
        scratch: &Path,
        layers: &[P],
    ) -> Result<LinuxContainer> {
        if vm.machine.guest != Guest::Linux {
            return Err(invalid("a Linux container needs a Linux VM"));
        }
        let layers: Vec<_> = layers.iter().map(|path| path.as_ref().to_owned()).collect();
        // Removes what it added if something fails.
        let mut resources = Resources::new(Arc::clone(&vm.machine));
        let root = resources
            .linux_storage(&self.id, scratch, &layers, self.root_path)
            .await?;
        self.spec["root"]["path"] = root.into();
        for share in &self.shares {
            let source = resources.linux_folder(&share.host, share.read_only).await?;
            let access = if share.read_only { "ro" } else { "rw" };
            let mount = json!({
                "destination": share.container,
                "type": "bind",
                "source": source,
                "options": ["rbind", access],
            });
            if let Some(mounts) = self.spec["mounts"].as_array_mut() {
                mounts.push(mount);
            }
        }
        if let Some(namespace) = self
            .spec
            .pointer("/windows/network/networkNamespace")
            .and_then(Value::as_str)
        {
            resources.network(namespace).await?;
        } else {
            // The guest gives each namespace to one container, and takes all
            // containers without an ID to be in the same one.
            let id = Guid::new()?.to_string();
            self.spec["windows"]["network"]["networkNamespace"] = id.into();
        }
        let env = environment(&self.spec);
        let console = self.spec["process"]["terminal"] == true;

        let bundle_path = self
            .bundle_path
            .unwrap_or_else(|| format!("/run/gcs/c/{}", self.id));
        let system = schema::ComputeSystem {
            owner: self.owner,
            hosting_system_id: resources.machine().id.clone(),
            hosted_system: json!({
                "SchemaVersion": schema::Version::default(),
                "OciBundlePath": bundle_path,
                "OciSpecification": self.spec,
            }),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = to_json(&system);
        let system = ComputeSystem::create_async(&self.id, &document).await?;
        Ok(LinuxContainer {
            container: Container::new(self.id, system, Root::Vm(resources)),
            env,
            stdin: self.stdin,
            stdout: self.stdout,
            stderr: if console { Stdio::Null } else { self.stderr },
            console,
        })
    }
}

/// A Linux container, in a Linux [`UtilityVm`].
///
/// It runs until its first process exits. Dropping it stops it and unmounts
/// its disks, ignoring errors; call [`close`](Self::close) to see them. What
/// the container changed stays on its scratch disk, which
/// [`export_scratch`] makes into a layer.
///
/// How much processor time and memory it uses only the agent in the VM knows.
/// HCS doesn't pass that on, but a program that talks with the agent itself
/// gets it from [`GuestContainer::properties`].
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// use std::path::Path;
///
/// use hcs_rs::container::LinuxContainer;
/// use hcs_rs::storage;
/// use hcs_rs::utility_vm::UtilityVm;
///
/// let vm = UtilityVm::linux("vm", Path::new(r"C:\lcow\kernel"), Path::new(r"C:\lcow\initrd.img"))
///     .create()?;
/// vm.start()?;
///
/// // `hcs_rs::layers::linux::import_layer` made this from the image's layer.
/// let layers = [r"C:\layers\alpine.vhd"];
/// let scratch = Path::new(r"C:\containers\one.vhdx");
/// storage::create_linux_scratch(scratch, 20 << 30)?;
/// let container = LinuxContainer::builder("one")
///     .command(["sleep", "infinity"])
///     .create_in(&vm, scratch, &layers)?;
/// container.start()?;
///
/// let output = container.command("cat").arg("/etc/os-release").output()?;
/// println!("{}", String::from_utf8_lossy(&output.stdout));
///
/// container.close()?;
/// vm.close()?;
/// # Ok(())
/// # }
/// ```
///
/// [`export_scratch`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/layers/linux/fn.export_scratch.html
/// [`GuestContainer::properties`]: https://docs.rs/hcs-rs/latest/x86_64-pc-windows-msvc/hcs_rs/guest/struct.GuestContainer.html#method.properties
pub struct LinuxContainer {
    container: Container,
    env: BTreeMap<String, String>,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
    console: bool,
}

impl fmt::Debug for LinuxContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinuxContainer")
            .field("container", &self.container)
            .finish_non_exhaustive()
    }
}

impl LinuxContainer {
    /// Describes a new container. No other compute system can have the same
    /// `id` at the same time.
    pub fn builder(id: &str) -> LinuxContainerBuilder {
        LinuxContainerBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
            stdin: Stdio::Null,
            stdout: Stdio::Null,
            stderr: Stdio::Null,
            shares: Vec::new(),
            root_path: None,
            bundle_path: None,
            spec: default_spec(),
        }
    }

    /// The container's ID.
    pub fn id(&self) -> &str {
        self.container.id()
    }

    /// The compute system, for calls this type doesn't have.
    pub fn system(&self) -> &ComputeSystem {
        self.container.system()
    }

    /// Starts the container and its first process, which it returns. The
    /// process keeps running if that is dropped.
    pub fn start(&self) -> Result<Child> {
        block_on(self.start_async())
    }

    /// Starts the container as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<Child> {
        self.container.start_async().await?;
        let console = self.console;
        Command::linux_init(self.system())
            .stdin(self.stdin)
            .stdout(self.stdout)
            .stderr(self.stderr)
            .configure(|parameters| parameters.emulate_console = console)
            .spawn_async()
            .await
    }

    /// Prepares to run `program` in the container, besides its first
    /// process. It runs as root, with the container's environment, and
    /// starts in `/`.
    pub fn command(&self, program: &str) -> Command<'_> {
        Command::in_linux_container(self.system(), program, self.env.clone())
    }

    /// The processes in the container, also those that this program didn't
    /// start. Only their IDs are known, which are those in the VM.
    pub fn processes(&self) -> Result<Vec<ProcessDetails>> {
        block_on(self.processes_async())
    }

    /// The processes, as [`processes`](Self::processes) returns.
    pub async fn processes_async(&self) -> Result<Vec<ProcessDetails>> {
        self.container.processes_async().await
    }

    /// The most memory the container can use from now on, in MiB.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        block_on(self.set_memory_mb_async(size))
    }

    /// Changes the memory as [`set_memory_mb`](Self::set_memory_mb) does.
    pub async fn set_memory_mb_async(&self, size: u64) -> Result<()> {
        let limits = json!({ "memory": { "limit": mib(size) } });
        self.set_limits_async(limits).await
    }

    /// Changes the running container's limits: the `resources` of the
    /// `linux` part of an [OCI runtime specification].
    ///
    /// [OCI runtime specification]: https://github.com/opencontainers/runtime-spec/blob/main/config-linux.md#control-groups
    pub fn set_limits(&self, resources: Value) -> Result<()> {
        block_on(self.set_limits_async(resources))
    }

    /// Changes the limits as [`set_limits`](Self::set_limits) does.
    pub async fn set_limits_async(&self, resources: Value) -> Result<()> {
        // HCS passes the request to the guest as it is.
        let request = GuestModifySettingRequest {
            resource_type: ModifyResourceType::ContainerConstraints,
            request_type: ModifyRequestType::Update,
            settings: json!({ "Linux": resources }),
        };
        self.system().modify_async(&to_json(&request)).await
    }

    /// Sends SIGTERM to the container's first process, so that it can
    /// finish, and returns at once. Many programs, such as shells, ignore it if
    /// they are a container's first process: [`wait`](Self::wait) with a
    /// limit, and [`terminate`](Self::terminate) the container after that.
    pub fn shutdown(&self) -> Result<()> {
        self.container.shutdown()
    }

    /// Stops the container at once.
    pub fn terminate(&self) -> Result<()> {
        self.container.terminate()
    }

    /// Stops the container at once.
    pub async fn terminate_async(&self) -> Result<()> {
        self.container.terminate_async().await
    }

    /// Waits for the container to stop, forever if `timeout` is `None`. It
    /// fails with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<SystemExitStatus> {
        self.container.wait(timeout)
    }

    /// Resolves when the container stops.
    pub async fn wait_async(&self) -> Result<SystemExitStatus> {
        self.container.wait_async().await
    }

    /// Stops the container if it runs, unmounts its disks, and reports what
    /// went wrong.
    pub fn close(self) -> Result<()> {
        self.container.close()
    }

    /// Closes the container as [`close`](Self::close) does, but waits for it
    /// to stop as long as it takes.
    pub async fn close_async(self) -> Result<()> {
        self.container.close_async().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_a_container() {
        let builder = LinuxContainer::builder("one")
            .command(["sleep", "1"])
            .user(7, 8)
            .hostname("one")
            .memory_mb(64)
            .processor_count(2)
            .console(80, 25)
            .env("SECRET", "one=1")
            .env("SECRET", "two=2");
        assert!(!format!("{builder:?}").contains("two"));
        let spec = &builder.spec;
        assert_eq!(spec["process"]["args"], json!(["sleep", "1"]));
        assert_eq!(spec["process"]["user"], json!({ "uid": 7, "gid": 8 }));
        assert_eq!(
            spec["process"]["consoleSize"],
            json!({ "height": 25, "width": 80 })
        );
        assert_eq!(
            spec["linux"]["resources"],
            json!({
                "memory": { "limit": 67_108_864 },
                "cpu": { "period": 100_000, "quota": 200_000 },
            })
        );
        let env = [format!("PATH={PATH}"), "SECRET=two=2".to_owned()];
        assert_eq!(spec["process"]["env"], json!(env));
    }

    #[test]
    fn the_environment_can_be_configured() {
        let builder = LinuxContainer::builder("one")
            .configure(|spec| spec["process"]["env"] = json!(["PATH=/bin", "A=1"]))
            .env("B", "2");
        let env = environment(&builder.spec);
        let pairs = env.iter().map(|(name, value)| (&**name, &**value));
        assert!(pairs.eq([("A", "1"), ("B", "2"), ("PATH", "/bin")]));
    }
}
