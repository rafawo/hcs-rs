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
//! // The image has the utility VM's files, which `prepare_utility_vm_image`
//! // set up.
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
//! the Hyper-V feature, and everything here needs administrator rights.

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
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use winerror_rs::Result;

use crate::Guid;
use crate::computecore::{ComputeSystem, block_on, grant_vm_access};
use crate::container::{Command, system};
use crate::json::{host_path, to_json};
use crate::schema;
use crate::schema::hvsocket::{HvSocketServiceConfig, HvSocketSystemConfig};
use crate::schema::processors::{self, ProcessorLimits};
use crate::schema::registry::{RegistryHive, RegistryKey, RegistryValue, RegistryValueType};
use crate::schema::responses::system::{Statistics, SystemExitStatus};
use crate::schema::virtual_machines::resources::compute::{Memory, Processor, Topology};
use crate::schema::virtual_machines::resources::storage::{
    Attachment, Plan9, Scsi, VirtualPMemController, VirtualSmb, VirtualSmbShare,
};
use crate::schema::virtual_machines::resources::{
    Chipset, ComPort, HvSocket, LinuxKernelDirect, Uefi, UefiBootDevice, UefiBootEntry,
};
use crate::schema::virtual_machines::{Devices, GuestConnection};

pub use attach::{AttachedDevice, DiskBuilder, NetworkBuilder, PmemBuilder, ShareBuilder};
pub use cpu_group::CpuGroup;
pub(crate) use pci::oci_device;
pub use pci::{AssignedDevice, InstalledDrivers};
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

/// What `/init` runs in a Linux VM: the agent.
const AGENT: &str = "-- /bin/gcs";
/// The agent in `vsockexec`, which sends its log to the host, and connects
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

    /// The VM's memory, in MiB, which its containers share. Default 1024.
    /// The host only backs what the VM uses.
    pub fn memory_mb(mut self, size: u64) -> Self {
        self.machine.compute_topology.memory.size_in_mb = size;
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
    pub fn console_pipe(mut self, pipe: &str) -> Self {
        let port = ComPort {
            named_pipe: pipe.to_owned(),
            ..ComPort::default()
        };
        self.machine.devices.com_ports.insert(0, port);
        if let Some(kernel) = &mut self.machine.chipset.linux_kernel_direct {
            let line = &mut kernel.kernel_cmd_line;
            *line = line
                .replace(NO_SERIAL_PORT, SERIAL_PORT)
                .replace(" quiet ", " ");
        }
        self
    }

    /// Gives a Linux VM up to `count` devices of virtual persistent memory
    /// (128 at most), and attaches the layers of Linux containers to them
    /// instead of to the SCSI controller, which has room for 64 disks. The
    /// guest reads a layer from the host's memory then, and keeps no copy in
    /// its own.
    ///
    /// A layer that is larger than `max_bytes`, or that finds no free device,
    /// is a SCSI disk as before. hcsshim uses 64 devices of 4 GiB. The kernel
    /// needs the drivers for them (`CONFIG_ACPI_NFIT` and
    /// `CONFIG_BLK_DEV_PMEM`).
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
    /// make it with a [`GuestListener`](crate::guest::GuestListener). HCS
    /// then can't run commands or containers in the VM.
    #[cfg(feature = "guest")]
    pub fn external_guest_connection(mut self) -> Self {
        self.machine.guest_connection = None;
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
        if let Some(kernel) = &mut self.machine.chipset.linux_kernel_direct {
            kernel.kernel_cmd_line = kernel.kernel_cmd_line.replace(AGENT, LOGGED_AGENT);
        }
        self
    }

    /// Changes the VM's document directly, for what the other methods don't
    /// cover.
    pub fn configure(mut self, change: impl FnOnce(&mut schema::VirtualMachine)) -> Self {
        change(&mut self.machine);
        self
    }

    /// Creates the VM. It isn't running yet: call [`UtilityVm::start`].
    pub fn create(self) -> Result<UtilityVm> {
        block_on(self.create_async())
    }

    /// Creates the VM as [`create`](Self::create) does.
    pub async fn create_async(self) -> Result<UtilityVm> {
        for file in &self.files {
            grant_vm_access(&self.id, file)?;
        }
        let sends_log = match &self.machine.chipset.linux_kernel_direct {
            Some(kernel) => kernel.kernel_cmd_line.contains("vsockexec"),
            // The files of a confidential VM have a command line of their own.
            None => self.confidential && self.guest == Guest::Linux,
        };
        let devices = resources::Devices::new(&self.machine.devices);
        let destination = self.machine.migration_options.is_some();
        let system = schema::ComputeSystem {
            owner: self.owner,
            schema_version: self.version,
            virtual_machine: Some(self.machine),
            should_terminate_on_last_handle_closed: true,
            ..schema::ComputeSystem::default()
        };
        let document = to_json(&system);
        let system = ComputeSystem::create_async(&self.id, &document).await?;
        Ok(UtilityVm {
            machine: Arc::new(Machine {
                id: self.id,
                system: Arc::new(system),
                _template: self.template,
                destination,
                confidential: self.confidential,
                unread_log: AtomicBool::new(sends_log),
                guest: self.guest,
                devices: Mutex::new(devices),
                sharing: resources::Sharing::default(),
            }),
        })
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
    /// The VM that this one was cloned from, which must outlive it.
    _template: Option<Arc<Machine>>,
    /// Whether it started as the destination of a live migration.
    destination: bool,
    /// Whether its agent expects a security policy.
    #[cfg_attr(not(feature = "guest"), allow(dead_code))]
    pub(crate) confidential: bool,
    /// Whether its agent sends its log, and nothing reads it yet.
    #[cfg_attr(not(feature = "guest"), allow(dead_code))]
    pub(crate) unread_log: AtomicBool,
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

impl Drop for Machine {
    /// Closing the handle would stop the VM too, but in the background, with
    /// its files still in use.
    fn drop(&mut self) {
        let _ = system::within(Some(CLOSE_TIMEOUT), system::stop(&self.system));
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
#[derive(Debug)]
pub struct UtilityVm {
    pub(crate) machine: Arc<Machine>,
}

impl UtilityVm {
    /// Describes a Windows VM. No other compute system can have the same
    /// `id` at the same time.
    ///
    /// `utility_vm` is the [`UTILITY_VM_FOLDER`] of an image, which
    /// [`prepare_utility_vm_image`] set up. Any number of VMs can use it.
    /// `scratch` is the VM's own disk, from [`create_utility_vm_scratch`].
    ///
    /// [`UTILITY_VM_FOLDER`]: crate::storage::UTILITY_VM_FOLDER
    /// [`prepare_utility_vm_image`]: crate::storage::prepare_utility_vm_image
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

    /// Describes a Linux VM, which needs Windows Server 2022 or newer. No
    /// other compute system can have the same `id` at the same time.
    ///
    /// `kernel` is a Linux kernel with the Hyper-V drivers built in, such as
    /// WSL 2's. `initrd` is the VM's file system, loaded into memory: any
    /// Linux distribution's, plus Microsoft's guest agent for Linux
    /// (`/init` and `/bin/gcs`), which hcsshim's repository builds.
    pub fn linux(id: &str, kernel: &Path, initrd: &Path) -> UtilityVmBuilder {
        let kernel_direct = LinuxKernelDirect {
            kernel_file_path: host_path(kernel),
            init_rd_path: host_path(initrd),
            // What comes after `--` is for `/init`: the agent to run.
            kernel_cmd_line: format!(
                "{NO_SERIAL_PORT} panic=-1 quiet{NO_PCI}brd.rd_nr=0 pmtmr=0 {AGENT} \
                 -v4 -log-format text -loglevel info"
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

    /// The compute system, for calls this type doesn't have.
    pub fn system(&self) -> &ComputeSystem {
        &self.machine.system
    }

    /// Starts the VM and waits until its guest services answer.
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
        match self.machine.guest {
            Guest::Windows => Command::new(self.system(), program).user(r"NT AUTHORITY\SYSTEM"),
            Guest::Linux => Command::linux(self.system(), program),
        }
    }

    /// The processor time the VM used so far, in
    /// [`total_runtime100ns`](crate::schema::responses::system::ProcessorStats::total_runtime100ns).
    /// Windows doesn't know more about a VM: the rest, such as the memory, is
    /// missing or means nothing.
    pub fn statistics(&self) -> Result<Statistics> {
        block_on(self.statistics_async())
    }

    /// What the VM used, as [`statistics`](Self::statistics) returns.
    pub async fn statistics_async(&self) -> Result<Statistics> {
        system::statistics(self.system()).await
    }

    /// Changes the memory of the running VM, in MiB.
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

    /// Stops the VM at once, with everything in it.
    pub fn terminate(&self) -> Result<()> {
        system::stopping(self.system().terminate(None))
    }

    /// Stops the VM at once, with everything in it.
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
    pub fn close(self) -> Result<()> {
        system::within(Some(CLOSE_TIMEOUT), system::stop(self.system()))
    }

    /// Stops the VM as [`close`](Self::close) does, but waits for it as long
    /// as it takes.
    pub async fn close_async(self) -> Result<()> {
        system::stop(self.system()).await
    }
}
