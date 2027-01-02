// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`LinuxContainer`].

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use winerror_rs::{Result, codes};

use super::{Child, Command, Container, Root, Stdio, oci};
use crate::Guid;
use crate::computecore::{ComputeSystem, Held, block_on};
use crate::error::invalid;
use crate::json::to_json;
use crate::schema;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::{GuestModifySettingRequest, ModifyResourceType};
use crate::schema::responses::system::{ProcessDetails, SystemExitStatus};
use crate::utility_vm::{Guest, Resources, UtilityVm};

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

/// A limit of `megabytes` MiB in bytes. 0 is no limit.
fn memory_limit(megabytes: u64) -> i64 {
    match megabytes {
        0 => -1,
        _ => i64::try_from(megabytes.saturating_mul(1 << 20)).unwrap_or(i64::MAX),
    }
}

/// Refuses the name of a user for the first process, which the guest would
/// ignore.
fn check_user(user: &Value) -> Result<()> {
    match user["username"].as_str() {
        None | Some("") => Ok(()),
        Some(name) => Err(invalid(format!(
            "a Linux container's first process needs the numbers of the user {name:?}, \
             which are in the image's /etc/passwd"
        ))),
    }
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
    json!({
        "ociVersion": "1.0.2",
        "process": oci::process(),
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
        oci::set_env(&mut self.spec["process"], name, value);
        self
    }

    /// The folder where the container's processes start. Default `/`.
    pub fn current_dir(mut self, path: &str) -> Self {
        self.spec["process"]["cwd"] = path.into();
        self
    }

    /// The user and group that the container's processes run as. Default root.
    ///
    /// The VM only looks up names for later processes, with [`Command::user`].
    /// For these numbers, see `/etc/passwd` and `/etc/group` in the image.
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

    /// Gives the first process a terminal of this size, in characters, as
    /// [`Command::console`] describes.
    pub fn console(mut self, width: u16, height: u16) -> Self {
        oci::set_console(&mut self.spec["process"], width, height);
        self
    }

    /// The most memory the container can use, in MiB. 0 is no limit.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.spec["linux"]["resources"]["memory"]["limit"] = memory_limit(size).into();
        self
    }

    /// Limits the container to the processor time of `count` processors. 0 is
    /// no limit.
    pub fn processor_count(mut self, count: u32) -> Self {
        let period = 100_000;
        let quota = match count {
            0 => -1,
            count => i64::from(count) * period,
        };
        let cpu = &mut self.spec["linux"]["resources"]["cpu"];
        cpu["period"] = period.into();
        cpu["quota"] = quota.into();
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

    /// Connects the container to the endpoints in an HCN
    /// [`Namespace`](crate::computenetwork::Namespace), which no other
    /// container can use until this one is closed. Without it, the container
    /// has no network. To choose which endpoint is `eth0`, connect the VM first,
    /// see [`NetworkBuilder::adapter`](crate::utility_vm::NetworkBuilder::adapter).
    pub fn network_namespace(mut self, id: Guid) -> Self {
        self.spec["windows"]["network"]["networkNamespace"] = id.to_string().into();
        self
    }

    /// Where the VM puts the container's root file system together, such as
    /// `/containers/one/rootfs`. It is on the scratch disk otherwise.
    ///
    /// The folder that it is in, here `/containers/one`, is for this container
    /// only. The VM deletes it with everything in it when the container is
    /// closed.
    pub fn root_path(mut self, path: &str) -> Self {
        self.root_path = Some(path.to_owned());
        self
    }

    /// The folder in the VM for the container's OCI bundle, `/run/gcs/c/<id>`
    /// otherwise. It is for this container only, so don't put anything else
    /// there, such as the [root](Self::root_path). It stays until the VM
    /// stops, with the environment of the first process in it.
    pub fn bundle_path(mut self, path: &str) -> Self {
        self.bundle_path = Some(path.to_owned());
        self
    }

    /// Changes the container's [OCI runtime specification] directly, for
    /// what the other methods don't cover.
    /// [`create_in`](Self::create_in) sets its root.
    ///
    /// Its processes start with the capabilities that Docker gives to containers,
    /// and can get more rights with programs such as `sudo`. To prevent that, set
    /// `noNewPrivileges` in its `process`. No seccomp profile limits the calls that
    /// they make.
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
    /// did, with the same path or ID. The container gets that as it is, such as
    /// a share that is read-only.
    ///
    /// `layers` are the image's layers as ext4 disks, from the topmost down to
    /// the base layer, which [`import_layer`] makes. Containers can share them. If
    /// a layer hides everything below it, as the import's result says, leave out
    /// the layers below. `scratch` is the container's own disk, from
    /// [`create_linux_scratch`], and keeps what the container changes. If the VM
    /// can't put the layers together, its agent deletes that: keep a copy of a disk
    /// that matters.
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
    /// If the future is dropped, another thread closes the container as soon as
    /// it is there, and detaches what it needed from the VM.
    pub async fn create_in_async<P: AsRef<Path>>(
        mut self,
        vm: &UtilityVm,
        scratch: &Path,
        layers: &[P],
    ) -> Result<LinuxContainer> {
        if vm.machine.guest != Guest::Linux {
            return Err(invalid("a Linux container needs a Linux VM"));
        }
        check_user(&self.spec["process"]["user"])?;
        let layers: Vec<_> = layers.iter().map(|path| path.as_ref().to_owned()).collect();
        // Removes what it added if something fails.
        let mut resources = Held::new(Resources::new(Arc::clone(&vm.machine)));
        let attached = async {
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
                let mounts = &mut self.spec["mounts"];
                if mounts.is_null() {
                    *mounts = json!([]);
                }
                if let Some(mounts) = mounts.as_array_mut() {
                    mounts.push(mount);
                }
            }
            let namespace = match self.spec.pointer("/windows/network/networkNamespace") {
                Some(Value::String(id)) => resources.network(id).await?,
                // The guest gives each namespace to one container, and takes all
                // containers without an ID to be in the same one.
                _ => Guid::new()?.to_string(),
            };
            self.spec["windows"]["network"]["networkNamespace"] = namespace.into();
            Ok(())
        };
        let attached = attached.await;
        let (resources, ()) = resources.unless_failed(attached).await?;
        let process = self.spec["process"].clone();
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
        let (document, root) = (to_json(&system), Root::Vm(resources));
        let container = Container::create(self.id, document, root, None, None)
            .await
            .map_err(|error| match error.code() {
                codes::HCS_E_SYSTEM_ALREADY_EXISTS => {
                    error.context("another system has this ID, or a container of the VM had it")
                }
                _ => error,
            })?;
        Ok(LinuxContainer {
            container,
            process,
            stdin: self.stdin,
            stdout: self.stdout,
            stderr: self.stderr,
        })
    }
}

/// A Linux container, in a Linux [`UtilityVm`].
///
/// It runs until its first process exits. Dropping it does what
/// [`close`](Self::close) does, and ignores errors. The thread waits for that,
/// so async code should call [`close_async`](Self::close_async) before. What
/// the container changed stays on its scratch disk, which [`export_scratch`]
/// makes into a layer.
///
/// It also stops when this program ends, or is killed.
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
#[must_use = "dropping it stops the container"]
pub struct LinuxContainer {
    container: Container,
    /// How the first process is described.
    process: Value,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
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
    /// `id` at the same time, and no later container in the same VM either: its
    /// agent takes each ID once.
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

    /// The compute system, for calls this type doesn't have. For a
    /// [callback](ComputeSystem::set_callback) of your own,
    /// [open](ComputeSystem::open) it once more by its ID, and keep that handle.
    pub fn system(&self) -> &ComputeSystem {
        self.container.system()
    }

    /// Starts the container and its first process, which it returns. The
    /// process goes on if that is dropped, unless it waits for its input.
    ///
    /// The container stops with this process. If HCS hears that before the exit code,
    /// it forgets the code, and waiting for the process fails with `E_ABORT`. In a
    /// test, this happened to 1 of 47,000 containers. Those of a `GuestConnection`,
    /// which the `guest` feature has, don't go through HCS and always report it.
    ///
    /// Once the process is known to have ended, this type makes no request until the
    /// container has stopped. If HCS works on one at that moment, it may never hear
    /// from the VM's agent again, and nothing in the VM can be reached any more. So
    /// don't ask for something all the time, such as the [`processes`](Self::processes),
    /// while the process may end. In a test, that lost the VM with 1 of 200 containers.
    pub fn start(&self) -> Result<Child> {
        block_on(self.start_async())
    }

    /// Starts the container as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<Child> {
        self.container.start_async().await?;
        let first = Command::init_on(self.container.runner(), &self.process)
            .stdin(self.stdin.clone())
            .stdout(self.stdout.clone())
            .stderr(self.stderr.clone())
            .spawn_async()
            .await?;
        self.container.stops_with(&first, None);
        Ok(first)
    }

    /// Prepares to run `program` in the container, besides its first
    /// process. It starts as that one does: with its user, capabilities and
    /// environment, and in its folder. [`Command`] can change that.
    pub fn command(&self, program: &str) -> Command<'_> {
        Command::exec_on(self.container.runner(), program, self.process.clone())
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

    /// The most memory the container can use from now on, in MiB. 0 is no
    /// limit.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        block_on(self.set_memory_mb_async(size))
    }

    /// Changes the memory as [`set_memory_mb`](Self::set_memory_mb) does.
    pub async fn set_memory_mb_async(&self, size: u64) -> Result<()> {
        let limits = json!({ "memory": { "limit": memory_limit(size) } });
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
        let system = self.container.settled().await?;
        system.modify_async(&to_json(&request)).await
    }

    /// Sends SIGTERM to the container's first process, so that it can
    /// finish, and returns at once. Many programs, such as shells, ignore it if
    /// they are a container's first process: [`wait`](Self::wait) with a
    /// limit, and [`terminate`](Self::terminate) the container after that.
    pub fn shutdown(&self) -> Result<()> {
        block_on(self.shutdown_async())
    }

    /// Sends the signal as [`shutdown`](Self::shutdown) does.
    pub async fn shutdown_async(&self) -> Result<()> {
        self.container.ask_to_shut_down().await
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
    ///
    /// It is stopped at once, as [`terminate`](Self::terminate) does. To let
    /// its programs finish what they do, call [`shutdown`](Self::shutdown) and
    /// [`wait`](Self::wait) first.
    ///
    /// If it takes longer than a minute to stop, this fails with
    /// `HCS_E_OPERATION_TIMEOUT`. That happens if a program has written more than
    /// its pipe holds and nobody reads it: read its output or drop the [`Child`]
    /// before. What the container uses in the VM then stays there.
    pub fn close(self) -> Result<()> {
        self.container.close()
    }

    /// Closes the container as [`close`](Self::close) does, but waits for it
    /// to stop as long as it takes. If the future is dropped, another thread does
    /// the rest as `close` does. To limit the wait and still see the end, spawn
    /// the future as a task, and wait for the task with a timeout.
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
        let path = format!("PATH={}", oci::PATH);
        let env = json!([path, "TERM=xterm", "SECRET=two=2"]);
        assert_eq!(spec["process"]["env"], env);
        let unlimited = builder.memory_mb(0).processor_count(0);
        let resources = &unlimited.spec["linux"]["resources"];
        assert_eq!(resources["memory"]["limit"], -1);
        assert_eq!(resources["cpu"]["quota"], -1);
    }

    #[test]
    fn the_first_process_needs_the_numbers_of_its_user() {
        let builder = LinuxContainer::builder("one");
        check_user(&builder.spec["process"]["user"]).unwrap();
        let named = builder.configure(|spec| spec["process"]["user"]["username"] = "app".into());
        let error = check_user(&named.spec["process"]["user"]).unwrap_err();
        assert!(error.detail().unwrap().contains("app"), "{error:?}");
    }
}
