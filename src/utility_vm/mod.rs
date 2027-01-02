// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Utility VMs: small virtual machines that run containers with a kernel of
//! their own, which is Hyper-V isolation.
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! # fn layers() -> hcs_rs::schema::layer_management::LayerData { todo!() }
//! use std::path::Path;
//!
//! use hcs_rs::container::Container;
//! use hcs_rs::storage::{self, Sandbox};
//! use hcs_rs::utility_vm::UtilityVm;
//!
//! // An imported base layer also has the files of a utility VM.
//! let image = Path::new(r"C:\layers\nanoserver");
//! let files = image.join(storage::UTILITY_VM_FOLDER);
//! let scratch = Path::new(r"C:\containers\vm.vhdx");
//! storage::create_utility_vm_scratch(scratch, &files)?;
//! let vm = UtilityVm::windows("vm", &files, scratch)
//!     .memory_mb(1024)
//!     .processor_count(2)
//!     .create()?;
//! vm.start()?;
//!
//! let sandbox = Sandbox::create(Path::new(r"C:\containers\one.vhdx"), image)?;
//! let container = Container::builder("one").create_in(&vm, &sandbox, &layers())?;
//! container.start()?;
//! let output = container.command("cmd").args(["/c", "ver"]).output()?;
//! println!("{}", String::from_utf8_lossy(&output.stdout));
//!
//! container.close()?;
//! vm.close()?;
//! # Ok(())
//! # }
//! ```
//!
//! [`UtilityVm::linux`] boots a Linux kernel instead, for commands in the VM
//! itself and for a [`LinuxContainer`](crate::container::LinuxContainer).
//!
//! The image's Windows build can be older than the host's. The host needs
//! the Hyper-V feature.
//!
//! Only administrators can do all of this. Members of the group Hyper-V
//! Administrators can run VMs as well, if they may change the access lists of the
//! files: in a test, one created, paused, saved and closed a Linux VM, ran commands
//! in it and attached a disk, but couldn't share a folder (`ERROR_NOT_FOUND`).
//! Everybody else gets `HCS_E_ACCESS_DENIED`.
//!
//! # If the Host Compute Service ends
//!
//! Microsoft's service can crash, or somebody stops it. VMs run on then, with
//! everything in them, while containers without a VM end. All handles from
//! before are useless: what they are used for fails, first with
//! `HCS_E_SERVICE_DISCONNECT`. [`UtilityVm::close`] and dropping a
//! [`UtilityVm`] stop the VM all the same. For anything else,
//! [open](ComputeSystem::open) the VM by its ID. No handle leads to the
//! containers in it any more, or to their processes.
//!
//! What was started through HCS has lost its host for good: nobody reads what it
//! prints any more, which can [stop it](UtilityVm#what-the-programs-in-it-lose).
//!
//! The new service doesn't connect to the agents in these VMs, so commands fail
//! with `ERROR_NOT_SUPPORTED`. A Linux VM even crashes as soon as a process ends
//! that was started through HCS, as Microsoft's agent for Linux can't report it
//! to anybody. A connection of this program's
//! [own](UtilityVmBuilder::external_guest_connection) stays open, so neither
//! happens there.

mod attach;
#[cfg(feature = "confidential")]
pub mod confidential;
mod cpu_group;
mod migration;
mod pci;
mod resources;
mod saved;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use winerror_rs::{Result, codes};

use crate::Guid;
use crate::computecore::{ComputeSystem, Held, block_on, run_blocking, to_the_end};
use crate::container::{Command, Runner, system};
use crate::error::unexpected;
#[cfg(feature = "guest")]
use crate::guest::LastConnection;
use crate::json::{host_path, to_json};
use crate::schema;
use crate::schema::hvsocket::{HvSocketServiceConfig, HvSocketSystemConfig};
use crate::schema::processors::{self, ProcessorLimits};
use crate::schema::registry::{RegistryHive, RegistryKey, RegistryValue, RegistryValueType};
use crate::schema::requests::system::PropertyType;
use crate::schema::responses::system::{MemoryInformationForVm, Statistics, SystemExitStatus};
use crate::schema::virtual_machines::resources::compute::{Memory, Processor, Topology};
use crate::schema::virtual_machines::resources::storage::{
    Attachment, Plan9, Scsi, VirtualPMemController, VirtualSmb, VirtualSmbShare,
};
use crate::schema::virtual_machines::resources::{
    Chipset, ComPort, HvSocket, LinuxKernelDirect, Uefi, UefiBootDevice, UefiBootEntry,
};
use crate::schema::virtual_machines::{Devices, GuestConnection};
use crate::sync::lock;

pub use attach::{AttachedDevice, DiskBuilder, NetworkBuilder, PmemBuilder, ShareBuilder};
pub use cpu_group::CpuGroup;
use migration::Migration;
pub use migration::MigrationInfo;
pub use pci::{AssignedDevice, InstalledDrivers};
use resources::Access;
pub use resources::DiskSlot;
pub(crate) use resources::Resources;

/// How long [`UtilityVm::close`] waits for the VM to stop.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(60);

/// The IDs of the SCSI controllers that a VM can have. A Linux guest's agent
/// knows them by these.
const SCSI_CONTROLLERS: [&str; 4] = [
    "df6d0690-79e5-55b6-a5ec-c1e2f77f580a",
    "0110f83b-de10-5172-a266-78bca56bf50a",
    "b5d2d8d4-3a75-51bf-945b-3444dc6b8579",
    "305891a9-b251-5dfe-91a2-c25d9212275b",
];
/// The controller that every VM has, with its own disks.
const SCSI_CONTROLLER: &str = SCSI_CONTROLLERS[0];

/// Finding that there is no serial port takes the kernel a while.
const NO_SERIAL_PORT: &str = "8250_core.nr_uarts=0";
const SERIAL_PORT: &str = "8250_core.nr_uarts=1 8250_core.skip_txen_test=1 console=ttyS0,115200";

/// A kernel that also has sockets for other hypervisors built in would use
/// those, and the agent couldn't reach the host.
const NO_OTHER_SOCKETS: &str = "initcall_blacklist=virtio_vsock_init";

/// What `/init` runs in a Linux VM: the agent, on one processor at a time. On
/// more, its news that a container has stopped can overtake the exit code of the
/// container's first process, and then HCS forgets the code.
const AGENT: &str = "-- /usr/bin/env GOMAXPROCS=1 /bin/gcs";
/// The agent for a program that talks with it itself, to which the order doesn't
/// matter.
#[cfg(feature = "guest")]
const OWN_AGENT: &str = "-- /bin/gcs";
/// Such an agent in `vsockexec`, which sends its log to the host, and connects
/// again if it has to. `/init` also gets random data from the host.
#[cfg(feature = "guest")]
const LOGGED_AGENT: &str = "-- -e 1 /bin/vsockexec -r -e 109 /bin/gcs";

/// Looking for PCI devices takes a while too.
const NO_PCI: &str = " pci=off ";

/// Administrators and the system can listen on the VM's Hyper-V sockets.
const HV_SOCKET_ACCESS: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)";

/// How to create a [`UtilityVm`]. Start with [`UtilityVm::windows`] or
/// [`UtilityVm::linux`].
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `create` is called"]
pub struct UtilityVmBuilder {
    id: String,
    owner: String,
    guest: Guest,
    /// The files the VM opens.
    files: Vec<PathBuf>,
    template: Option<Arc<Machine>>,
    version: schema::Version,
    confidential: bool,
    machine: schema::VirtualMachine,
}

impl UtilityVmBuilder {
    /// Who the VM belongs to, which [`ComputeSystem::enumerate`] can filter
    /// by. Default `hcs-rs`.
    pub fn owner(mut self, owner: &str) -> Self {
        owner.clone_into(&mut self.owner);
        self
    }

    /// The VM's memory, in MiB, which its containers share. HCS only takes an
    /// even number. Default 1024. The host only backs what the VM uses.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.machine.compute_topology.memory.size_in_mb = size;
        self
    }

    /// Has the host reserve physical memory for all of the VM's, instead of only
    /// backing what the VM uses.
    pub fn reserve_memory(mut self) -> Self {
        let memory = &mut self.machine.compute_topology.memory;
        memory.allow_overcommit = false;
        // Such memory is always there, so there is nothing to hint at.
        memory.enable_hot_hint = false;
        self
    }

    /// The VM's virtual processors, at most as many as the host has.
    /// Default 2, or 1 if the host has one.
    pub fn processor_count(mut self, count: u32) -> Self {
        self.machine.compute_topology.processor.count = count;
        self
    }

    /// Limits the VM to the processors of `group`. Needs Windows build 19043
    /// or newer. **Not tested**, see [`CpuGroup`].
    pub fn cpu_group(mut self, group: &CpuGroup) -> Self {
        self.machine.compute_topology.processor.cpu_group = Some(processors::CpuGroup {
            id: Some(group.id()),
        });
        self
    }

    /// Lets the VM run VMs of its own (nested virtualization).
    pub fn nested_virtualization(mut self) -> Self {
        self.machine
            .compute_topology
            .processor
            .expose_virtualization_extensions = true;
        self
    }

    /// Connects the VM's serial port to the named pipe `pipe`, such as
    /// `\\.\pipe\vm-console`, for its boot messages. The VM creates the
    /// pipe when it starts; connect to it then.
    ///
    /// Use it to look for an error, not for every VM. A Linux guest writes all its
    /// boot messages there, and the port is slow: in a test, a VM that starts in
    /// less than a second took 14 then, also if nobody read them. A
    /// [migration](UtilityVm::send) ends the connection, also if it fails.
    pub fn console_pipe(mut self, pipe: &str) -> Self {
        let port = ComPort {
            named_pipe: pipe.to_owned(),
            ..ComPort::default()
        };
        self.machine.devices.com_ports.insert(0, port);
        self.replace_arguments(NO_SERIAL_PORT, SERIAL_PORT);
        self.replace_arguments(" quiet ", " ");
        self
    }

    /// Gives a Linux VM up to `count` devices of virtual persistent memory
    /// (128 at most), and attaches the layers of Linux containers to them
    /// instead of to the SCSI controller, which has room for 64 disks. The
    /// guest reads a layer from the host's memory then, and keeps no copy in
    /// its own.
    ///
    /// A layer that is larger than `max_bytes`, or that finds no free device,
    /// is a SCSI disk as before. `max_bytes` must be a multiple of 4096. hcsshim
    /// uses 64 devices of 4 GiB. The kernel needs the drivers for them
    /// (`CONFIG_ACPI_NFIT` and `CONFIG_BLK_DEV_PMEM`).
    pub fn virtual_pmem(mut self, count: u8, max_bytes: u64) -> Self {
        self.machine.devices.virtual_pmem = Some(VirtualPMemController {
            maximum_count: count,
            maximum_size_bytes: max_bytes,
            ..VirtualPMemController::default()
        });
        self
    }

    /// Gives the VM up to 4 SCSI controllers instead of one, for 64 disks
    /// each.
    ///
    /// A Linux guest numbers them in the order in which it finds them, and that
    /// can be any. In its `/sys/bus/vmbus/devices`, they have these names, from
    /// the first controller to the last:
    ///
    /// - `df6d0690-79e5-55b6-a5ec-c1e2f77f580a`
    /// - `0110f83b-de10-5172-a266-78bca56bf50a`
    /// - `b5d2d8d4-3a75-51bf-945b-3444dc6b8579`
    /// - `305891a9-b251-5dfe-91a2-c25d9212275b`
    pub fn scsi_controllers(mut self, count: u8) -> Self {
        for id in SCSI_CONTROLLERS.iter().take(count.into()) {
            self.machine
                .devices
                .scsi
                .entry((*id).to_owned())
                .or_default();
        }
        self
    }

    /// Leaves the connection to the VM's agent to this program, which must
    /// accept it with a [`GuestListener`](crate::guest::GuestListener). HCS
    /// then can't run commands or containers in the VM, but the
    /// [`GuestConnection`](crate::guest::GuestConnection) can.
    ///
    /// What [`UtilityVm::disk`] and the methods like it need from the agent
    /// also goes through the connection, the last one that was accepted.
    /// Without one, they fail before they attach anything. Only a disk that is
    /// [`unmounted`](DiskBuilder::unmounted) doesn't need it, and in a Windows
    /// VM a PCI device, or a share without a
    /// [`guest_path`](ShareBuilder::guest_path).
    #[cfg(feature = "guest")]
    pub fn external_guest_connection(mut self) -> Self {
        self.machine.guest_connection = None;
        self.replace_arguments(AGENT, OWN_AGENT);
        self
    }

    /// Has the agent of a Linux VM send its log to this program, for
    /// [`GuestListener::bind_with_log`](crate::guest::GuestListener::bind_with_log).
    /// Use it with
    /// [`external_guest_connection`](Self::external_guest_connection), because
    /// the agent stops if no listener reads the log.
    ///
    /// The guest's files need `/bin/vsockexec` from hcsshim, in a version that
    /// knows the option `-r`.
    #[cfg(feature = "guest")]
    pub fn guest_log(mut self) -> Self {
        self.replace_arguments(AGENT, LOGGED_AGENT);
        self.replace_arguments(OWN_AGENT, LOGGED_AGENT);
        self
    }

    /// Replaces a part of a Linux VM's command line.
    fn replace_arguments(&mut self, old: &str, new: &str) {
        if let Some(kernel) = &mut self.machine.chipset.linux_kernel_direct {
            kernel.kernel_cmd_line = kernel.kernel_cmd_line.replace(old, new);
        }
    }

    /// Changes the VM's document directly, for what the other methods don't
    /// cover. The VM can only open a file that this adds after
    /// [`grant_vm_access`](crate::computecore::grant_vm_access).
    ///
    /// Everything that HCS knows works, whatever schema version added it: HCS
    /// doesn't compare that with the version that the document names.
    ///
    /// To change a Linux VM's command line, call this last, because other
    /// methods replace parts of it. Arguments for the kernel go before ` -- `,
    /// and those for the guest's agent to the end:
    ///
    /// ```no_run
    /// # fn vm() -> hcs_rs::utility_vm::UtilityVmBuilder { todo!() }
    /// let vm = vm().configure(|vm| {
    ///     if let Some(kernel) = &mut vm.chipset.linux_kernel_direct {
    ///         let line = kernel.kernel_cmd_line.replace(" -- ", " loglevel=7 -- ");
    ///         kernel.kernel_cmd_line = line + " -disable-time-sync";
    ///     }
    /// });
    /// ```
    pub fn configure(mut self, change: impl FnOnce(&mut schema::VirtualMachine)) -> Self {
        change(&mut self.machine);
        self
    }

    /// The shares that a Windows VM is created with.
    fn own_shares(&mut self) -> impl Iterator<Item = &mut VirtualSmbShare> {
        let smb = self.machine.devices.virtual_smb.iter_mut();
        smb.flat_map(|smb| &mut smb.shares)
    }

    /// Creates the VM. It isn't running yet: call [`UtilityVm::start`].
    pub fn create(self) -> Result<UtilityVm> {
        block_on(self.create_async())
    }

    /// Creates the VM as [`create`](Self::create) does.
    /// If the future is dropped, HCS goes on, and the VM is closed as soon as it
    /// is there. Until then, it keeps its ID and its files.
    pub async fn create_async(self) -> Result<UtilityVm> {
        let (id, files) = (self.id.clone(), self.files);
        let grant = move || {
            let files = files.iter().map(|file| Access::grant(&id, file));
            files.collect::<Result<Vec<_>>>()
        };
        let files = run_blocking(grant).await?;
        let sends_log = match &self.machine.chipset.linux_kernel_direct {
            Some(kernel) => kernel.kernel_cmd_line.contains("vsockexec"),
            // The files of a confidential VM have a command line of their own.
            None => self.confidential && self.guest == Guest::Linux,
        };
        let devices = resources::Devices::new(&self.machine.devices);
        let hcs_has_agent = self.machine.guest_connection.is_some();
        let arriving = self.machine.migration_options.is_some();
        let system = schema::ComputeSystem {
            owner: self.owner,
            schema_version: self.version,
            virtual_machine: Some(self.machine),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = to_json(&system);
        let (id, guest, confidential) = (self.id, self.guest, self.confidential);
        // HCS goes on if nobody waits for it any more. The VM then keeps its
        // files and its template until it is there, and is closed.
        let creating = to_the_end(async move {
            let used = Held::new((files, self.template));
            let created = ComputeSystem::create_async(&id, &document).await;
            let ((files, template), system) = used.unless_failed(created).await?;
            let system = Arc::new(system);
            {
                let mut latest = lock(&LATEST);
                latest.retain(|_, system| system.strong_count() > 0);
                latest.insert(id.clone(), Arc::downgrade(&system));
            }
            Ok(UtilityVm {
                machine: Arc::new(Machine {
                    id,
                    system,
                    over: AtomicBool::new(false),
                    _files: files,
                    template,
                    migration: Arc::new(Mutex::new(Migration::new(arriving))),
                    confidential,
                    unread_log: AtomicBool::new(sends_log),
                    hcs_has_agent,
                    #[cfg(feature = "guest")]
                    agent: Arc::default(),
                    guest,
                    devices: Mutex::new(devices),
                    sharing: resources::Sharing::default(),
                }),
            })
        });
        creating.await
    }
}

/// The operating system in a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Guest {
    Windows,
    Linux,
}

/// What a [`UtilityVm`] shares with the containers in it.
#[derive(Debug)]
pub(crate) struct Machine {
    pub(crate) id: String,
    pub(crate) guest: Guest,
    /// Shared with what waits for its exit without keeping the VM running.
    pub(crate) system: Arc<ComputeSystem>,
    /// Whether it has stopped, or takes so long that nobody waits any more.
    over: AtomicBool,
    /// What the VM was created with. It stopped before this is dropped.
    _files: Vec<Access>,
    /// The VM that this one was cloned from, which must outlive it.
    template: Option<Arc<Machine>>,
    /// Its live migration, which goes on if nobody waits for it any more.
    migration: Arc<Mutex<Migration>>,
    /// Whether its agent expects a security policy.
    #[cfg_attr(not(feature = "guest"), allow(dead_code))]
    pub(crate) confidential: bool,
    /// Whether its agent sends its log, and nothing reads it yet.
    #[cfg_attr(not(feature = "guest"), allow(dead_code))]
    pub(crate) unread_log: AtomicBool,
    /// Whether HCS is connected to its agent, or leaves that to this program.
    hcs_has_agent: bool,
    /// This program's connection to it.
    #[cfg(feature = "guest")]
    pub(crate) agent: Arc<LastConnection>,
    devices: Mutex<resources::Devices>,
    sharing: resources::Sharing,
}

fn default_topology() -> Topology {
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    Topology {
        memory: Memory {
            size_in_mb: 1024,
            allow_overcommit: true,
            enable_hot_hint: true,
            ..Memory::default()
        },
        processor: Processor {
            count: processors.min(2) as u32,
            ..Processor::default()
        },
        ..Topology::default()
    }
}

/// Containers in a Windows VM get network compartments of their own.
fn enable_compartments(machine: &mut schema::VirtualMachine) {
    machine.registry_changes.add_values.push(RegistryValue {
        key: RegistryKey {
            hive: RegistryHive::System,
            name: r"CurrentControlSet\Services\gns".to_owned(),
            volatile: false,
        },
        name: "EnableCompartmentNamespace".to_owned(),
        value_type: RegistryValueType::DWord,
        dword_value: Some(1),
        ..RegistryValue::default()
    });
}

/// Where a VM's document has the settings of a Hyper-V socket service.
fn socket_service_path(service: Guid) -> String {
    format!("VirtualMachine/Devices/HvSocket/HvSocketConfig/ServiceTable/{service}")
}

fn default_sockets() -> HvSocket {
    HvSocket {
        hvsocket_config: HvSocketSystemConfig {
            default_bind_security_descriptor: Some(HV_SOCKET_ACCESS.to_owned()),
            ..HvSocketSystemConfig::default()
        },
    }
}

/// The compute system that got an ID last, for each ID of this program's VMs. A
/// new VM can have the ID of one that has stopped, but wasn't dropped yet.
static LATEST: Mutex<BTreeMap<String, Weak<ComputeSystem>>> = Mutex::new(BTreeMap::new());

impl Machine {
    /// Whether no later VM of this program has its ID.
    fn is_latest(&self) -> bool {
        let latest = lock(&LATEST).get(&self.id).map(Weak::as_ptr);
        latest == Some(Arc::as_ptr(&self.system))
    }

    /// Stops the VM at once, and resolves when it has stopped.
    async fn stop(&self) -> Result<()> {
        if self.over.load(Ordering::Relaxed) {
            return Ok(());
        }
        match system::stop(&self.system).await {
            // A VM runs on if the service of HCS ends, and nothing but its ID
            // leads to it then.
            Err(error) if self.is_latest() => {
                if let Some(system) = system::reopen(&self.id, error).await? {
                    system::stop(&system).await?;
                }
            }
            stopped => stopped?,
        }
        self.over.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Stops the VM, and waits for it for a minute at most. Does nothing if it
    /// was given up before.
    fn close(&self) -> Result<()> {
        let stopped = system::within(Some(CLOSE_TIMEOUT), self.stop());
        if let Err(error) = &stopped {
            if error.code() == codes::HCS_E_OPERATION_TIMEOUT {
                self.over.store(true, Ordering::Relaxed);
            }
        }
        stopped
    }
}

impl Drop for Machine {
    /// Closing the handle would stop the VM too, but in the background, with
    /// its files still in use.
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// A virtual machine that runs containers.
///
/// Run Windows containers in it with
/// [`ContainerBuilder::create_in`](crate::container::ContainerBuilder::create_in),
/// and Linux ones with
/// [`LinuxContainerBuilder::create_in`](crate::container::LinuxContainerBuilder::create_in).
/// It stops when it and every container in it is dropped, which waits until
/// its files are free, or at once with [`close`](Self::close).
///
/// It also stops when this program ends, or is killed. For a VM that runs on,
/// use [`ComputeSystem::create`] with a [document] of your own. A program that is
/// killed can't take the VM out of the access lists of its files. A list has
/// room for about 1,600 VMs, and no other VM can use the file then. So give new
/// VMs the IDs of old ones, or call [`revoke_vm_access`] for those that are gone.
///
/// [document]: ComputeSystem#closing-the-last-handle
/// [`revoke_vm_access`]: crate::computecore::revoke_vm_access
#[derive(Debug)]
#[must_use = "dropping it stops the VM"]
pub struct UtilityVm {
    pub(crate) machine: Arc<Machine>,
}

impl UtilityVm {
    /// Describes a Windows VM. No other compute system can have the same
    /// `id` at the same time.
    ///
    /// `utility_vm` is the [`UTILITY_VM_FOLDER`] of an imported base layer. For one
    /// in a `LayerStore`, [`StoredLayer::utility_vm`] finds it. Any number of VMs
    /// can use it. `scratch` is the VM's own disk, from
    /// [`create_utility_vm_scratch`].
    ///
    /// [`UTILITY_VM_FOLDER`]: crate::storage::UTILITY_VM_FOLDER
    /// [`StoredLayer::utility_vm`]: crate::layers::StoredLayer::utility_vm
    /// [`create_utility_vm_scratch`]: crate::storage::create_utility_vm_scratch
    pub fn windows(id: &str, utility_vm: &Path, scratch: &Path) -> UtilityVmBuilder {
        let mut machine = schema::VirtualMachine {
            stop_on_reset: true,
            chipset: Chipset {
                uefi: Some(Uefi {
                    boot_this: Some(UefiBootEntry {
                        device_type: UefiBootDevice::VmbFs,
                        device_path: r"\EFI\Microsoft\Boot\bootmgfw.efi".to_owned(),
                        ..UefiBootEntry::default()
                    }),
                    ..Uefi::default()
                }),
                ..Chipset::default()
            },
            compute_topology: default_topology(),
            devices: Devices {
                scsi: BTreeMap::from([(
                    SCSI_CONTROLLER.to_owned(),
                    Scsi {
                        attachments: BTreeMap::from([(
                            0,
                            Attachment {
                                path: host_path(scratch),
                                ..Attachment::default()
                            },
                        )]),
                        ..Scsi::default()
                    },
                )]),
                hvsocket: Some(default_sockets()),
                virtual_smb: Some(VirtualSmb {
                    // The name the boot loader looks for.
                    shares: vec![VirtualSmbShare {
                        name: "os".to_owned(),
                        path: host_path(&utility_vm.join("Files")),
                        options: resources::image_share(),
                        ..VirtualSmbShare::default()
                    }],
                    direct_file_mapping_in_mb: 1024,
                }),
                ..Devices::default()
            },
            guest_connection: Some(GuestConnection::default()),
            ..schema::VirtualMachine::default()
        };
        enable_compartments(&mut machine);
        UtilityVmBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
            guest: Guest::Windows,
            files: vec![scratch.to_owned()],
            template: None,
            version: schema::Version::default(),
            confidential: false,
            machine,
        }
    }

    /// Describes a Linux VM, which needs Windows Server 2022 or newer on
    /// x86_64. Hyper-V can't boot a Linux kernel directly on Arm64. No other
    /// compute system can have the same `id` at the same time.
    ///
    /// `kernel` is a Linux kernel with the Hyper-V drivers built in, such as
    /// WSL 2's. `initrd` is the VM's file system, loaded into memory: any
    /// Linux distribution's, plus Microsoft's guest agent for Linux
    /// (`/init` and `/bin/gcs`), which hcsshim's repository builds.
    ///
    /// The agent runs other programs of the distribution:
    ///
    /// - `runc` for containers, and `mkfs.ext4` for their scratch disks.
    /// - `chronyd`, which keeps the clock right.
    /// - `udhcpc` for endpoints without an address.
    /// - `depmod` and `modprobe` for [`install_drivers`](Self::install_drivers).
    ///
    /// `/usr/bin/env` starts the agent itself, with `GOMAXPROCS=1`, so that it uses
    /// one processor at a time. On more, it may tell HCS that a container has stopped
    /// before it sends the exit code of the container's first process, and then HCS
    /// forgets the code. That happened to 1 of 50 containers, and nothing was faster.
    /// To change it, edit the command line with
    /// [`configure`](UtilityVmBuilder::configure).
    ///
    /// The VM stops at the start if the kernel has no PTP clock of Hyper-V, or
    /// no memory limits for control groups: it needs `CONFIG_CGROUP_BPF` for
    /// version 2 of them, or `CONFIG_MEMCG_V1` for version 1.
    /// [`console_pipe`](UtilityVmBuilder::console_pipe) shows what went wrong.
    pub fn linux(id: &str, kernel: &Path, initrd: &Path) -> UtilityVmBuilder {
        let kernel_direct = LinuxKernelDirect {
            kernel_file_path: host_path(kernel),
            init_rd_path: host_path(initrd),
            // What comes after `--` is for `/init`: the agent to run.
            kernel_cmd_line: format!(
                "{NO_SERIAL_PORT} {NO_OTHER_SOCKETS} panic=-1 quiet{NO_PCI}brd.rd_nr=0 pmtmr=0 \
                 {AGENT} -v4 -log-format text -loglevel info"
            ),
        };
        let machine = schema::VirtualMachine {
            stop_on_reset: true,
            chipset: Chipset {
                linux_kernel_direct: Some(kernel_direct),
                ..Chipset::default()
            },
            compute_topology: default_topology(),
            devices: Devices {
                scsi: BTreeMap::from([(SCSI_CONTROLLER.to_owned(), Scsi::default())]),
                hvsocket: Some(default_sockets()),
                plan9: Some(Plan9::default()),
                ..Devices::default()
            },
            guest_connection: Some(GuestConnection {
                use_vsock: true,
                use_connected_suspend: true,
                ..GuestConnection::default()
            }),
            ..schema::VirtualMachine::default()
        };
        UtilityVmBuilder {
            id: id.to_owned(),
            owner: "hcs-rs".to_owned(),
            guest: Guest::Linux,
            files: vec![kernel.to_owned(), initrd.to_owned()],
            template: None,
            version: schema::Version::default(),
            confidential: false,
            machine,
        }
    }

    /// The VM's ID.
    pub fn id(&self) -> &str {
        &self.machine.id
    }

    /// The compute system, for calls this type doesn't have. To be told what
    /// happens to the VM, such as a crash of its Windows, [open] it once more by its
    /// ID, [set a callback] there, and keep that handle.
    ///
    /// Don't pause or resume the VM with it while a [migration](Self::send) isn't
    /// over. Windows gets stuck then, and can't even end the VM any more.
    ///
    /// [open]: ComputeSystem::open
    /// [set a callback]: ComputeSystem::set_callback
    pub fn system(&self) -> &ComputeSystem {
        &self.machine.system
    }

    /// Starts the VM, and waits until the guest's agent answers, unless that is
    /// left to [this program](UtilityVmBuilder::external_guest_connection).
    pub fn start(&self) -> Result<()> {
        self.system().start(None)
    }

    /// Starts the VM as [`start`](Self::start) does.
    pub async fn start_async(&self) -> Result<()> {
        self.system().start_async(None).await
    }

    /// Prepares to run `program` in the VM itself, outside its containers. In
    /// a Windows VM it runs as `NT AUTHORITY\SYSTEM`, because the VM has no
    /// accounts of its own to log on. In a Linux VM it runs as root, and
    /// starts in `/`.
    pub fn command(&self, program: &str) -> Command<'_> {
        let runner = Runner::Hcs(self.system(), Some(&self.machine.system));
        match self.machine.guest {
            Guest::Windows => Command::windows_on(runner, program).user(r"NT AUTHORITY\SYSTEM"),
            Guest::Linux => Command::linux_on(runner, program),
        }
    }

    /// The processor time the VM used so far, in
    /// [`total_runtime100ns`](crate::schema::responses::system::ProcessorStats::total_runtime100ns).
    /// Windows doesn't know more about a VM: the rest, such as the memory, is
    /// missing or means nothing. See [`memory`](Self::memory) for that.
    pub fn statistics(&self) -> Result<Statistics> {
        block_on(self.statistics_async())
    }

    /// What the VM used, as [`statistics`](Self::statistics) returns.
    pub async fn statistics_async(&self) -> Result<Statistics> {
        system::statistics(self.system()).await
    }

    /// The memory that the VM has now, which
    /// [`set_memory_mb`](Self::set_memory_mb) changes.
    ///
    /// HCS doesn't say how much of it the host backs. That is the working set of
    /// the host's process `vmmem` that runs as the VM's user.
    pub fn memory(&self) -> Result<MemoryInformationForVm> {
        block_on(self.memory_async())
    }

    /// The memory, as [`memory`](Self::memory) returns.
    pub async fn memory_async(&self) -> Result<MemoryInformationForVm> {
        let properties = system::properties(self.system(), Some(PropertyType::Memory)).await?;
        properties
            .memory
            .ok_or_else(|| unexpected("Windows returned nothing about the VM's memory"))
    }

    /// Changes the memory of the running VM, in MiB. HCS only takes an even
    /// number.
    ///
    /// The containers in a Linux VM share a limit, which the guest's agent
    /// changes within a minute.
    pub fn set_memory_mb(&self, size: u64) -> Result<()> {
        block_on(self.set_memory_mb_async(size))
    }

    /// Changes the memory as [`set_memory_mb`](Self::set_memory_mb) does.
    pub async fn set_memory_mb_async(&self, size: u64) -> Result<()> {
        let path = "VirtualMachine/ComputeTopology/Memory/SizeInMB";
        system::update(self.system(), path, &size).await
    }

    /// Changes the processor limits of the running VM. Needs Windows build
    /// 19042 or newer.
    ///
    /// **Not tested:** the hypervisor on the machines that run this crate's
    /// tests refuses it. The request is the one that
    /// [hcsshim](https://github.com/microsoft/hcsshim) makes.
    pub fn set_processor_limits(&self, limits: &ProcessorLimits) -> Result<()> {
        block_on(self.set_processor_limits_async(limits))
    }

    /// Changes the limits as
    /// [`set_processor_limits`](Self::set_processor_limits) does.
    pub async fn set_processor_limits_async(&self, limits: &ProcessorLimits) -> Result<()> {
        let path = "VirtualMachine/ComputeTopology/Processor/Limits";
        system::update(self.system(), path, limits).await
    }

    /// Moves the running VM to the processors of `group`, or to no group.
    ///
    /// A VM leaves its group before it joins another one, so for a moment
    /// nothing limits it. If joining fails, it is in no group.
    /// **Not tested**, see [`CpuGroup`].
    pub fn set_cpu_group(&self, group: Option<&CpuGroup>) -> Result<()> {
        block_on(self.set_cpu_group_async(group))
    }

    /// Moves the VM as [`set_cpu_group`](Self::set_cpu_group) does.
    pub async fn set_cpu_group_async(&self, group: Option<&CpuGroup>) -> Result<()> {
        let path = "VirtualMachine/ComputeTopology/Processor/CpuGroup";
        // The ID with only zeros is no group.
        let ids = [Some(Guid::default()), group.map(CpuGroup::id)];
        for id in ids.into_iter().flatten() {
            let group = processors::CpuGroup { id: Some(id) };
            system::update(self.system(), path, &group).await?;
        }
        Ok(())
    }

    /// The ID that the host's Hyper-V sockets have for the VM, for
    /// [`HvSocketAddr::vm_id`](crate::sockets::HvSocketAddr::vm_id). A program
    /// on the host connects to one in the VM with it, or listens for those
    /// that connect from there.
    #[cfg(feature = "sockets")]
    pub fn socket_id(&self) -> Result<Guid> {
        block_on(self.socket_id_async())
    }

    /// The ID, as [`socket_id`](Self::socket_id) returns.
    #[cfg(feature = "sockets")]
    pub async fn socket_id_async(&self) -> Result<Guid> {
        system::runtime_id(self.system()).await
    }

    /// Changes who can use a Hyper-V socket service between the host and the
    /// running VM. For a service that this wasn't called for, the settings
    /// that the VM was created with count.
    pub fn set_socket_service(&self, service: Guid, config: &HvSocketServiceConfig) -> Result<()> {
        block_on(self.set_socket_service_async(service, config))
    }

    /// Changes a service as [`set_socket_service`](Self::set_socket_service)
    /// does.
    pub async fn set_socket_service_async(
        &self,
        service: Guid,
        config: &HvSocketServiceConfig,
    ) -> Result<()> {
        system::update(self.system(), &socket_service_path(service), config).await
    }

    /// Removes the settings that a Hyper-V socket service has of its own, so
    /// that the VM's defaults count for it.
    pub fn remove_socket_service(&self, service: Guid) -> Result<()> {
        block_on(self.remove_socket_service_async(service))
    }

    /// Removes the settings as
    /// [`remove_socket_service`](Self::remove_socket_service) does.
    pub async fn remove_socket_service_async(&self, service: Guid) -> Result<()> {
        system::remove(self.system(), &socket_service_path(service)).await
    }

    /// Stops the VM at once, with everything in it, as a power failure would.
    pub fn terminate(&self) -> Result<()> {
        system::stopping(self.system().terminate(None))
    }

    /// Stops the VM as [`terminate`](Self::terminate) does.
    pub async fn terminate_async(&self) -> Result<()> {
        system::stopping(self.system().terminate_async(None).await)
    }

    /// Waits for the VM to stop, forever if `timeout` is `None`. It fails
    /// with `HCS_E_OPERATION_TIMEOUT` if the timeout passes first.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<SystemExitStatus> {
        system::wait(self.system(), timeout)
    }

    /// Resolves when the VM stops.
    pub async fn wait_async(&self) -> Result<SystemExitStatus> {
        system::stopped(self.system()).await
    }

    /// Stops the VM, with everything in it, and waits until it stopped, so
    /// that its files are free.
    ///
    /// For the guest this is a power failure. What it didn't write to its disks
    /// yet is lost, so close containers and detach disks before.
    ///
    /// If the VM takes longer than a minute to stop, this fails with
    /// `HCS_E_OPERATION_TIMEOUT`, and the VM keeps its files for as long as it
    /// takes.
    pub fn close(self) -> Result<()> {
        self.machine.close()
    }

    /// Stops the VM as [`close`](Self::close) does, but waits for it as long
    /// as it takes. If the future is dropped, another thread does the rest as
    /// `close` does.
    pub async fn close_async(self) -> Result<()> {
        let machine = Held::new(self.machine);
        let stopped = machine.stop().await;
        Machine::let_go(machine).await;
        stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux() -> UtilityVmBuilder {
        UtilityVm::linux("vm", Path::new("kernel"), Path::new("initrd"))
    }

    fn command_line(builder: UtilityVmBuilder) -> String {
        let kernel = builder.machine.chipset.linux_kernel_direct;
        kernel.unwrap().kernel_cmd_line
    }

    #[test]
    fn limits_the_agent() {
        let line = command_line(linux());
        assert!(
            line.contains(" -- /usr/bin/env GOMAXPROCS=1 /bin/gcs -v4 "),
            "{line}"
        );
    }

    #[test]
    #[cfg(feature = "guest")]
    fn leaves_the_agent_to_the_program() {
        let line = command_line(linux().external_guest_connection());
        assert!(line.contains(" -- /bin/gcs -v4 "), "{line}");

        let logged = command_line(linux().external_guest_connection().guest_log());
        let agent = " -- -e 1 /bin/vsockexec -r -e 109 /bin/gcs -v4 ";
        assert!(logged.contains(agent), "{logged}");
        let builder = linux().guest_log().external_guest_connection();
        assert_eq!(command_line(builder), logged);
    }
}
