// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Giving a VM the host's PCI devices.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use winerror_rs::{Error, Result, codes};

use super::resources::{Addition, in_guest, on_host, read_only_share};
use super::{Guest, NO_PCI, Resources, UtilityVm, UtilityVmBuilder};
use crate::Guid;
use crate::computecore::{Held, block_on};
use crate::container::Stdio;
use crate::json::to_value;
use crate::schema::requests::ModifyRequestType;
use crate::schema::requests::guest::ModifyResourceType;
use crate::schema::virtual_machines::resources::vpci::{VirtualPciDevice, VirtualPciFunction};

/// What pnputil exits with when it had nothing better to install.
const ERROR_NO_MORE_ITEMS: u32 = 259;

/// The kind of VMBus channel that PCI devices are on.
const PCI_CHANNEL: &str = "{44c4f61d-4444-4400-9d52-802e27ede19f}";

fn vpci_device(instance_path: &str, function: u16) -> VirtualPciDevice {
    VirtualPciDevice {
        functions: vec![VirtualPciFunction {
            device_instance_path: Some(instance_path.to_owned()),
            virtual_function: Some(function),
            ..VirtualPciFunction::default()
        }],
        ..VirtualPciDevice::default()
    }
}

impl UtilityVmBuilder {
    /// Prepares the VM for [`UtilityVm::assign_device`]. **Not tested**, see
    /// [`AssignedDevice`].
    ///
    /// Devices access the VM's memory directly, so the host
    /// [reserves](Self::reserve_memory) all of it, and doesn't map the files of
    /// shares into it. [`virtual_pmem`](Self::virtual_pmem) does map files, so
    /// leave it out. A Linux kernel looks for PCI devices, which it doesn't
    /// otherwise.
    ///
    /// A device with much memory of its own, such as a GPU, needs more room in
    /// the VM's address space: set
    /// `compute_topology.memory.high_mmio_gap_in_mb` with
    /// [`configure`](Self::configure).
    ///
    /// An emulated device only needs the kernel to look for PCI devices, see
    /// [`hypervdevicevirtualization`](crate::hypervdevicevirtualization).
    pub fn pci_devices(mut self) -> Self {
        self = self.reserve_memory();
        for share in self.own_shares() {
            share.options.no_directmap = true;
        }
        if let Some(kernel) = &mut self.machine.chipset.linux_kernel_direct {
            kernel.kernel_cmd_line = kernel.kernel_cmd_line.replace(NO_PCI, " ");
        }
        self
    }
}

/// A PCI device of the host that a VM uses, from
/// [`UtilityVm::assign_device`]. The VM gives it back when this is dropped,
/// or with [`remove`](Self::remove), which returns errors. The thread that drops it
/// waits for that, so async code should call
/// [`remove_async`](Self::remove_async) before. Until then, it keeps the VM running,
/// as a container in it does.
///
/// A Linux container in the VM doesn't get the device's files. Add them to
/// `linux.devices` and `linux.resources.devices` with
/// [`LinuxContainerBuilder::configure`].
///
/// **Not tested:** the machines that run this crate's tests have no device
/// to assign. This follows what
/// [hcsshim](https://github.com/microsoft/hcsshim) does.
///
/// [`LinuxContainerBuilder::configure`]: crate::container::LinuxContainerBuilder::configure
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// # fn vm() -> hcs_rs::utility_vm::UtilityVm { todo!() }
/// // A running Windows VM whose builder had `pci_devices`. A Linux VM needs the
/// // drivers before the device.
/// let vm = vm();
/// // Dismounted from the host before, with PowerShell's
/// // Dismount-VMHostAssignableDevice.
/// let device = vm.assign_device(r"PCIP\VEN_10DE&DEV_1EB8&SUBSYS_12A210DE&REV_A1\4&1&0&0008", 0)?;
/// let drivers = vm.install_drivers(std::path::Path::new(r"C:\drivers\gpu"))?;
/// println!("{}", device.guest_instance_id());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "dropping it takes the device from the VM"]
pub struct AssignedDevice {
    id: Guid,
    resources: Addition,
}

impl AssignedDevice {
    /// The ID of the device's VMBus channel, which is how a Linux guest
    /// finds it.
    pub fn id(&self) -> Guid {
        self.id
    }

    /// The instance ID that a Windows guest gives the device's VMBus
    /// channel. The device itself is its child.
    pub fn guest_instance_id(&self) -> String {
        format!(r"VMBUS\{PCI_CHANNEL}\{{{}}}", self.id)
    }

    /// Takes the device from the VM. If this fails, the VM keeps it, and it
    /// can be tried again.
    pub fn remove(&mut self) -> Result<()> {
        block_on(self.remove_async())
    }

    /// Takes the device from the VM as [`remove`](Self::remove) does. If the
    /// future is dropped, call it again.
    pub async fn remove_async(&mut self) -> Result<()> {
        self.resources.remove().await
    }
}

/// Drivers from [`UtilityVm::install_drivers`]. Keep it for as long as the
/// VM uses them: dropping it takes their files away, as
/// [`remove`](Self::remove) does, which returns errors. The thread waits for that,
/// so async code should call [`remove_async`](Self::remove_async) before. Until
/// then, it keeps the VM running, as a container in it does.
#[derive(Debug)]
#[must_use = "dropping it takes the drivers' files from the VM"]
pub struct InstalledDrivers {
    resources: Addition,
}

impl InstalledDrivers {
    /// Takes the drivers' files from the VM. Drivers that run already stay. If
    /// this fails, the VM keeps the files, and it can be tried again.
    pub fn remove(&mut self) -> Result<()> {
        block_on(self.remove_async())
    }

    /// Takes the files from the VM as [`remove`](Self::remove) does. If the
    /// future is dropped, call it again.
    pub async fn remove_async(&mut self) -> Result<()> {
        self.resources.remove().await
    }
}

impl Resources {
    async fn pci_device(&mut self, id: &Guid, device: &VirtualPciDevice) -> Result<()> {
        // A Linux guest answers when the device showed up. A Windows guest
        // needs no request.
        let linux = self.machine.guest == Guest::Linux;
        if linux {
            self.machine.require_agent()?;
        }
        self.begin(format!("the device {id}"));
        let path = format!("VirtualMachine/Devices/VirtualPci/{id}");
        let add = on_host(ModifyRequestType::Add, &path, to_value(device));
        let remove = on_host(ModifyRequestType::Remove, &path, Value::Null);
        self.change(&add, [remove]).await?;
        if linux {
            let wait = in_guest(
                ModifyRequestType::Add,
                ModifyResourceType::VPCIDevice,
                json!({ "VMBusGUID": id }),
            );
            self.change(&wait, []).await?;
        }
        Ok(())
    }
}

impl UtilityVm {
    /// Gives the running VM a PCI device of the host.
    ///
    /// `instance_path` is the device's instance path, and `function` the
    /// index of its virtual function, or 0. Nothing on the host can use the
    /// device meanwhile, so it has to be dismounted first. Create the VM
    /// with [`UtilityVmBuilder::pci_devices`].
    ///
    /// **Not tested**, see [`AssignedDevice`].
    pub fn assign_device(&self, instance_path: &str, function: u16) -> Result<AssignedDevice> {
        block_on(self.assign_device_async(instance_path, function))
    }

    /// Gives the VM a device as [`assign_device`](Self::assign_device) does.
    /// If the future is dropped, another thread takes it away again.
    pub async fn assign_device_async(
        &self,
        instance_path: &str,
        function: u16,
    ) -> Result<AssignedDevice> {
        self.assign_device_with_id_async(Guid::new()?, instance_path, function)
            .await
    }

    /// Gives the VM a device as [`assign_device`](Self::assign_device) does,
    /// with an [ID](AssignedDevice::id) that the caller chose.
    pub fn assign_device_with_id(
        &self,
        id: Guid,
        instance_path: &str,
        function: u16,
    ) -> Result<AssignedDevice> {
        block_on(self.assign_device_with_id_async(id, instance_path, function))
    }

    /// Gives the VM a device as
    /// [`assign_device_with_id`](Self::assign_device_with_id) does. If the
    /// future is dropped, another thread takes it away again.
    pub async fn assign_device_with_id_async(
        &self,
        id: Guid,
        instance_path: &str,
        function: u16,
    ) -> Result<AssignedDevice> {
        let mut resources = Held::new(Resources::new(Arc::clone(&self.machine)));
        let assigned = resources
            .pci_device(&id, &vpci_device(instance_path, function))
            .await;
        let (resources, _) = resources.unless_failed(assigned).await?;
        Ok(AssignedDevice {
            id,
            resources: resources.into(),
        })
    }

    /// Installs drivers of the host in the running VM, such as those of a
    /// device: after it was [assigned](Self::assign_device) to a Windows VM, but
    /// before it is assigned to a Linux VM, which looks for its driver when it
    /// shows up.
    ///
    /// For a Windows VM, `drivers` is a folder with the .inf files and what
    /// belongs to them, in subfolders too. For a Linux VM it is a VHD with
    /// an ext4 file system that has the modules in `/lib/modules/<release>`,
    /// for the VM's own kernel.
    ///
    /// **Not tested**, see [`AssignedDevice`].
    pub fn install_drivers(&self, drivers: &Path) -> Result<InstalledDrivers> {
        block_on(self.install_drivers_async(drivers))
    }

    /// Installs drivers as [`install_drivers`](Self::install_drivers) does. If
    /// the future is dropped, another thread takes their files away again.
    pub async fn install_drivers_async(&self, drivers: &Path) -> Result<InstalledDrivers> {
        #[cfg(feature = "guest")]
        let guest = self.machine.guest_connection()?;
        let command = |program| {
            #[cfg(feature = "guest")]
            if let Some(guest) = &guest {
                return guest.command(program);
            }
            self.command(program)
        };
        let mut resources = Held::new(Resources::new(Arc::clone(&self.machine)));
        let installed = async {
            let command = match self.machine.guest {
                Guest::Windows => {
                    let folder = resources.windows_folder(drivers, read_only_share()).await?;
                    command(r"C:\Windows\System32\pnputil.exe").args([
                        "/add-driver",
                        &format!(r"{folder}\*.inf"),
                        "/subdirs",
                        "/install",
                    ])
                }
                Guest::Linux => {
                    let disk = resources.linux_drivers(drivers).await?;
                    // The agent's tool writes next to the read-only disk.
                    let writable = format!("/run/drivers/{}", Guid::new()?);
                    command("/bin/install-drivers").args([writable, disk])
                }
            };
            let command = command.stdout(Stdio::Piped).stderr(Stdio::Piped);
            let child = command.spawn_async().await?;
            // Who controls the VM can let this print without an end.
            let output = child.wait_with_last_output(1 << 16).await?;
            let code = output.status.code();
            let nothing_newer = self.machine.guest == Guest::Windows && code == ERROR_NO_MORE_ITEMS;
            if code != 0 && !nothing_newer {
                let text = [output.stdout, output.stderr].concat();
                let text = String::from_utf8_lossy(&text);
                return Err(Error::with_detail(
                    codes::E_FAIL,
                    format!("installing drivers exited with {code}: {}", text.trim()),
                ));
            }
            Ok(())
        };
        let installed = installed.await;
        let (resources, ()) = resources.unless_failed(installed).await?;
        Ok(InstalledDrivers {
            resources: resources.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_a_device() {
        let device = vpci_device(r"PCIP\VEN_1&DEV_2\3", 1);
        assert_eq!(
            serde_json::to_value(&device).unwrap(),
            json!({
                "Functions": [{
                    "DeviceInstancePath": r"PCIP\VEN_1&DEV_2\3",
                    "VirtualFunction": 1,
                }],
            })
        );
    }

    #[test]
    fn prepares_a_vm() {
        let builder = UtilityVm::linux("vm", Path::new("kernel"), Path::new("initrd"));
        let before = builder.machine.clone();
        let after = builder.pci_devices().machine;
        assert!(after.compute_topology.memory != before.compute_topology.memory);
        assert!(!after.compute_topology.memory.allow_overcommit);
        let line = |machine: &crate::schema::VirtualMachine| {
            let kernel = machine.chipset.linux_kernel_direct.clone().unwrap();
            kernel.kernel_cmd_line
        };
        assert!(line(&before).contains(" pci=off "));
        assert_eq!(line(&after), line(&before).replace("pci=off ", ""));
    }
}
