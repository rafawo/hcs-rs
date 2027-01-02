// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Device emulation in a user-mode process: the
//! [Hyper-V device virtualization API](https://learn.microsoft.com/virtualization/api/hcs/reference/hdv/devicevirtualization)
//! (vmdevicehost.dll).
//!
//! A program can emulate PCI devices for a virtual machine. Each device is a
//! type that implements [`PciDevice`]: HDV calls it to read and write its PCI
//! config space and the memory its BARs map, and to tell it the VM is
//! starting or stopping. The device reaches back into the VM, to read and
//! write guest memory or raise interrupts, through the [`DeviceInstance`] it
//! is given in [`PciDevice::initialize`].
//!
//! The VM and its devices come and go in this order:
//!
//! 1. The program picks two IDs for the device, and the VM's document has
//!    both. In `Devices::flexible_iov`, the name is the instance ID. The
//!    `FlexibleIoDevice` has the class ID as its emulator, and `External` as
//!    its hosting model.
//! 2. After creating the VM, the program initializes a [`DeviceHost`] for it
//!    and adds the device.
//! 3. Then it starts the VM. That fails if the host isn't there.
//! 4. When the VM has stopped, the program closes the host.
//!
//! ```no_run
//! # #[cfg(feature = "containers")]
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//! use std::sync::OnceLock;
//!
//! use hcs_rs::Guid;
//! use hcs_rs::hypervdevicevirtualization::{
//!     DeviceHost, DeviceInstance, PciDetails, PciDevice, PciPnpId,
//! };
//! use hcs_rs::schema::virtual_machines::resources::vpci::{
//!     FlexibleIoDevice, FlexibleIoDeviceHostingModel,
//! };
//! use hcs_rs::utility_vm::UtilityVm;
//!
//! /// A device without memory, interrupts or state.
//! #[derive(Default)]
//! struct Scratch {
//!     instance: OnceLock<DeviceInstance>,
//! }
//!
//! impl PciDevice for Scratch {
//!     fn initialize(&self, device: &DeviceInstance) -> hcs_rs::Result<()> {
//!         let _ = self.instance.set(device.clone());
//!         Ok(())
//!     }
//!
//!     fn details(&self) -> hcs_rs::Result<PciDetails> {
//!         Ok(PciDetails {
//!             pnp_id: PciPnpId { vendor_id: 0x1414, device_id: 0x0001, ..PciPnpId::default() },
//!             probed_bars: [0; 6],
//!         })
//!     }
//!
//!     fn read_config_space(&self, _offset: u32) -> hcs_rs::Result<u32> {
//!         Ok(0)
//!     }
//!
//!     fn write_config_space(&self, _offset: u32, _value: u32) -> hcs_rs::Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! let (class_id, instance_id) = (Guid::new()?, Guid::new()?);
//! let device = FlexibleIoDevice {
//!     emulator_id: class_id,
//!     hosting_model: FlexibleIoDeviceHostingModel::External,
//!     ..FlexibleIoDevice::default()
//! };
//! let (kernel, initrd) = (Path::new(r"C:\linux\kernel"), Path::new(r"C:\linux\initrd.img"));
//! let builder = UtilityVm::linux("vm-with-a-device", kernel, initrd).configure(|vm| {
//!     vm.devices.flexible_iov.insert(instance_id.to_string(), device);
//!     // By default, `UtilityVm` tells the kernel not to look for PCI devices.
//!     if let Some(kernel) = &mut vm.chipset.linux_kernel_direct {
//!         kernel.kernel_cmd_line = kernel.kernel_cmd_line.replace(" pci=off ", " ");
//!     }
//! });
//!
//! // Declared before the VM, so that it is dropped after the VM, also when one
//! // of these calls fails.
//! let host;
//! let vm = builder.create()?;
//! host = DeviceHost::initialize(vm.system())?;
//! host.create_pci_device(class_id, instance_id, Scratch::default())?;
//! vm.start()?;
//! // ...
//! vm.close()?;
//! host.close()?;
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "containers"))]
//! # fn main() {}
//! ```
//!
//! vmdevicehost.dll is loaded on first use, as computecore.dll is. Most of its
//! functions date from Windows Server 2016 and Windows 10 1607, and the newer
//! ones say so. Those the running Windows doesn't export fail with
//! `ERROR_PROC_NOT_FOUND`.

mod device;
mod instance;

use core::cell::RefCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::HostComputeSystem::HCS_SYSTEM;
use windows_sys::Win32::System::Hypervisor::{
    HDV_DEVICE_HOST_FLAGS, HDV_DEVICE_TYPE, HDV_MMIO_MAPPING_FLAGS, HDV_PCI_BAR_SELECTOR,
    HdvDeviceTypePCI,
};
use windows_sys::core::{GUID, HRESULT};
use winerror_rs::{Result, codes};
use winutils_rs::guid::Guid;

use crate::computecore::ComputeSystem;
use crate::dll::{Dll, dll_functions};
use crate::ffi::{check, raw_guid};
use crate::handle::{Borrowed, RawHcsHandle};
use crate::sync::{Registration, lock};

pub use device::{PciBar, PciDetails, PciDevice, PciPnpId};
pub use instance::{DeviceInstance, DoorbellMatch, DoorbellSize, GuestMemoryAperture};

static VMDEVICEHOST: Dll = Dll::new(
    "vmdevicehost.dll",
    "the Hyper-V feature (Windows 10 1607 / Server 2016 or later)",
);

dll_functions! {
    VMDEVICEHOST from windows_sys::Win32::System::Hypervisor;

    fn HdvCreateDeviceInstance(devicehosthandle: *const c_void, devicetype: HDV_DEVICE_TYPE, deviceclassid: *const GUID, deviceinstanceid: *const GUID, deviceinterface: *const c_void, devicecontext: *const c_void, devicehandle: *mut *mut c_void) -> HRESULT;
    fn HdvCreateGuestMemoryAperture(requestor: *const c_void, guestphysicaladdress: u64, bytecount: u32, writeprotected: i32, mappedaddress: *mut *mut c_void) -> HRESULT;
    fn HdvCreateSectionBackedMmioRange(requestor: *const c_void, barindex: HDV_PCI_BAR_SELECTOR, offsetinpages: u64, lengthinpages: u64, mappingflags: HDV_MMIO_MAPPING_FLAGS, sectionhandle: HANDLE, sectionoffsetinpages: u64) -> HRESULT;
    fn HdvDeliverGuestInterrupt(requestor: *const c_void, msiaddress: u64, msidata: u32) -> HRESULT;
    fn HdvDestroyGuestMemoryAperture(requestor: *const c_void, mappedaddress: *const c_void) -> HRESULT;
    fn HdvDestroySectionBackedMmioRange(requestor: *const c_void, barindex: HDV_PCI_BAR_SELECTOR, offsetinpages: u64) -> HRESULT;
    fn HdvInitializeDeviceHost(computesystem: HCS_SYSTEM, devicehosthandle: *mut *mut c_void) -> HRESULT;
    fn HdvInitializeDeviceHostEx(computesystem: HCS_SYSTEM, flags: HDV_DEVICE_HOST_FLAGS, devicehosthandle: *mut *mut c_void) -> HRESULT;
    fn HdvReadGuestMemory(requestor: *const c_void, guestphysicaladdress: u64, bytecount: u32, buffer: *mut u8) -> HRESULT;
    fn HdvRegisterDoorbell(requestor: *const c_void, barindex: HDV_PCI_BAR_SELECTOR, baroffset: u64, triggervalue: u64, flags: u64, doorbellevent: HANDLE) -> HRESULT;
    fn HdvTeardownDeviceHost(devicehosthandle: *const c_void) -> HRESULT;
    fn HdvUnregisterDoorbell(requestor: *const c_void, barindex: HDV_PCI_BAR_SELECTOR, baroffset: u64, triggervalue: u64, flags: u64) -> HRESULT;
    fn HdvWriteGuestMemory(requestor: *const c_void, guestphysicaladdress: u64, bytecount: u32, buffer: *const u8) -> HRESULT;
}

dll_functions! {
    undeclared from VMDEVICEHOST;

    fn HdvInitializeDeviceHostForProxy(vm_id: *const GUID, proxy: *mut c_void, device_host: *mut *mut c_void) -> HRESULT;
    fn HdvProxyDeviceHost(compute_system: HCS_SYSTEM, device_host: *mut c_void, target_process_id: u32, ipc_section_handle: *mut u64) -> HRESULT;
}

bitflags::bitflags! {
    /// Options for [`DeviceHost::initialize_with`] (`HDV_DEVICE_HOST_FLAGS`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct DeviceHostFlags: i32 {
        /// Let HDV set up COM's security for the process, as
        /// [`DeviceHost::initialize`] does. Without this, the program has to
        /// have done it, as described there.
        const INITIALIZE_COM_SECURITY = 1;
    }
}

bitflags::bitflags! {
    /// How a section is mapped into a BAR by
    /// [`DeviceInstance::create_section_backed_mmio_range`]
    /// (`HDV_MMIO_MAPPING_FLAGS`). Without flags the mapping is read-only.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct MmioMappingFlags: i32 {
        /// The guest can write the range.
        const WRITEABLE = 1;
        /// The guest can execute from the range.
        const EXECUTABLE = 2;
    }
}

/// A device emulator host for one compute system, in this process.
///
/// Dropping it tears the host down, which stops every device in it, and then
/// drops the devices. Errors are ignored; call [`close`](Self::close) to see
/// them. Microsoft's rule is that the compute system has stopped before that.
/// So declare the host before the system, as the [module's example](self)
/// does: Rust drops what was declared last first.
///
/// Dropping it waits for the calls that run through a [`DeviceInstance`], so
/// don't do it in a method of a device.
///
/// A host is used on the thread that created it: Microsoft documents that
/// the teardown must run on the thread that initialized the host, so
/// `DeviceHost` is neither `Send` nor `Sync`. Its devices, and the
/// [`DeviceInstance`]s they get, can be used from any thread.
#[must_use = "dropping it stops its devices"]
pub struct DeviceHost {
    handle: RawHcsHandle,
    /// Whether to tear the host down.
    owned: bool,
    state: Arc<instance::HostState>,
    /// What HDV can call until the host is torn down.
    devices: RefCell<Vec<Registration<device::Slot>>>,
    _same_thread: PhantomData<*const ()>,
}

impl DeviceHost {
    /// Starts a device host for `system` (`HdvInitializeDeviceHost`). Call
    /// it after creating the system and before starting it. A system takes only
    /// one host in its life, so this fails after another one was closed.
    ///
    /// The VM calls this process through COM, so HDV sets up COM's security
    /// first (`CoInitializeSecurity`). That works only once in a process. If the
    /// program has used COM before, Windows has done it already, in a way that
    /// keeps VMs out, and then this fails with `E_ACCESSDENIED`. So a program
    /// that uses COM for other things calls `CoInitializeSecurity` itself,
    /// before anything else, with an access list that lets in the group of all
    /// VMs (`S-1-5-83-0`).
    pub fn initialize(system: &ComputeSystem) -> Result<Self> {
        Self::start(|handle| {
            // SAFETY: the system handle is open while `system` lives, and
            // `handle` is a valid out pointer.
            unsafe { HdvInitializeDeviceHost(system.as_raw(), handle) }
        })
    }

    /// [`initialize`](Self::initialize) with options
    /// (`HdvInitializeDeviceHostEx`). Windows Server 2025 has this, Windows
    /// Server 2022 doesn't.
    pub fn initialize_with(system: &ComputeSystem, flags: DeviceHostFlags) -> Result<Self> {
        Self::start(|handle| {
            // SAFETY: as in `initialize`.
            unsafe { HdvInitializeDeviceHostEx(system.as_raw(), flags.bits(), handle) }
        })
    }

    /// Starts a device host for the compute system `vm_id` of another process
    /// (`HdvInitializeDeviceHostForProxy`). `proxy` is a COM object of that
    /// process. HDV asks it to register this host, and it does that with
    /// [`proxy_device_host`]. **Not tested.**
    ///
    /// # Safety
    ///
    /// `proxy` must be a valid pointer to the interface `IVmDeviceHostSupport`,
    /// which Microsoft shows in the source of WSL, not in its documentation.
    pub unsafe fn initialize_for_proxy(vm_id: Guid, proxy: *mut c_void) -> Result<Self> {
        Self::start(|handle| {
            // SAFETY: the caller guarantees `proxy`; the id and out pointer are
            // valid for the call.
            unsafe { HdvInitializeDeviceHostForProxy(raw_guid(&vm_id), proxy, handle) }
        })
    }

    /// Calls `initialize`, which gets the place for the new host's handle.
    fn start(initialize: impl FnOnce(&mut RawHcsHandle) -> Result<HRESULT>) -> Result<Self> {
        // If two of these calls run at the same time, HDV refuses one of them,
        // mostly with `E_ACCESSDENIED`.
        static STARTING: Mutex<()> = Mutex::new(());
        let _starting = lock(&STARTING);
        let mut handle = core::ptr::null_mut();
        check(initialize(&mut handle)?).map_err(|error| match error.code() {
            codes::E_ACCESSDENIED => error.context(
                "the VM can't call this process, maybe because it has used COM before this",
            ),
            _ => error,
        })?;
        Ok(Self::from_handle(handle, true))
    }

    fn from_handle(handle: RawHcsHandle, owned: bool) -> Self {
        Self {
            handle,
            owned,
            state: Arc::new(instance::HostState::default()),
            devices: RefCell::new(Vec::new()),
            _same_thread: PhantomData,
        }
    }

    /// Adds an emulated PCI device to the host (`HdvCreateDeviceInstance`).
    /// `class_id` and `instance_id` are the device's IDs in the VM's
    /// document, see the [module's documentation](self).
    ///
    /// HDV calls `device` from its own threads, possibly at the same time,
    /// until the host is torn down. Then `device` is dropped. If a call into it
    /// still runs, that happens when the call returns, on HDV's thread.
    pub fn create_pci_device(
        &self,
        class_id: Guid,
        instance_id: Guid,
        device: impl PciDevice,
    ) -> Result<DeviceInstance> {
        let device = device::register(device);
        let mut handle = core::ptr::null_mut();
        // SAFETY: the callbacks are a static, and their context is a key that
        // nothing follows. The IDs and the out pointer are valid for the call.
        check(unsafe {
            HdvCreateDeviceInstance(
                self.handle,
                HdvDeviceTypePCI,
                raw_guid(&class_id),
                raw_guid(&instance_id),
                (&raw const device::INTERFACE).cast(),
                device.context(),
                &mut handle,
            )
        }?)?;
        let instance = DeviceInstance::new(handle, self.state.clone());
        device::set_instance(&device, instance.clone());
        self.devices.borrow_mut().push(device);
        Ok(instance)
    }

    /// Tears the host down (`HdvTeardownDeviceHost`), as dropping it does.
    pub fn close(mut self) -> Result<()> {
        self.tear_down()
    }

    fn tear_down(&mut self) -> Result<()> {
        self.owned = false;
        // Calls through a `DeviceInstance` fail from here on, before the
        // instance handles stop being valid.
        let lent = self.state.close();
        // SAFETY: `self` owned the host handle until now.
        let result = unsafe { HdvTeardownDeviceHost(self.handle) }.and_then(check);
        if result.is_err() {
            // HDV may still use them.
            core::mem::forget(lent);
        }
        // If HDV calls a device after this, it finds nothing.
        drop(self.devices.take());
        result
    }

    /// Gives up ownership of the host handle. Nothing tears it down; tear it
    /// down later with `HdvTeardownDeviceHost`, on this thread.
    ///
    /// The devices created through `self` are never dropped, since HDV can
    /// call them for as long as the host exists. Don't use their
    /// [`DeviceInstance`]s and [`GuestMemoryAperture`]s once it is torn down.
    pub fn into_raw(mut self) -> RawHcsHandle {
        self.owned = false;
        self.handle
    }

    /// Takes ownership of a device host handle.
    ///
    /// # Safety
    ///
    /// `handle` must be an `HDV_HOST` that nobody else owns, initialized on
    /// this thread. It is torn down on drop. Devices created on it before
    /// are not owned by the returned value, and a [`DeviceInstance`] or a
    /// [`GuestMemoryAperture`] of one must not be used after the drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self::from_handle(handle, true)
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a device host handle the caller doesn't own. Devices
    /// created through the view are never dropped.
    ///
    /// # Safety
    ///
    /// `handle` must be an `HDV_HOST` that stays initialized for `'a`, and
    /// for as long as a [`DeviceInstance`] or a [`GuestMemoryAperture`] from
    /// the view is used.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self::from_handle(handle, false))
    }
}

impl core::fmt::Debug for DeviceHost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let devices = self.devices.borrow().len();
        f.debug_struct("DeviceHost")
            .field("handle", &self.handle)
            .field("devices", &devices)
            .finish()
    }
}

impl Drop for DeviceHost {
    fn drop(&mut self) {
        if self.owned {
            let _ = self.tear_down();
        }
        // Those of a host that someone else tears down.
        self.devices.take().into_iter().for_each(Registration::keep);
    }
}

/// Registers a device host of another process with `system`
/// (`HdvProxyDeviceHost`). The object that the other process gave to
/// [`DeviceHost::initialize_for_proxy`] calls this when HDV asks it to register
/// the host: HDV passes it `device_host` and `target_process_id`, and takes the
/// returned section handle. **Not tested.**
///
/// # Safety
///
/// `device_host` must be the interface pointer that HDV passed.
pub unsafe fn proxy_device_host(
    system: &ComputeSystem,
    device_host: *mut c_void,
    target_process_id: u32,
) -> Result<u64> {
    let mut section = 0;
    // SAFETY: the caller guarantees `device_host`; the system handle is open
    // and the out pointer is valid for the call.
    check(unsafe {
        HdvProxyDeviceHost(
            system.as_raw(),
            device_host,
            target_process_id,
            &mut section,
        )
    }?)?;
    Ok(section)
}

#[cfg(test)]
mod tests;
