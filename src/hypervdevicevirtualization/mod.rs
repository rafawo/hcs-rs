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
//! A program can emulate PCI devices for a virtual machine. It starts a
//! [`DeviceHost`] for the VM's compute system after creating the system and
//! before starting it, then adds devices to the host. Each device is a type
//! that implements [`PciDevice`]: HDV calls it to read and write its PCI
//! config space and the memory its BARs map, and to tell it the VM is
//! starting or stopping. The device reaches back into the VM, to read and
//! write guest memory or raise interrupts, through the [`DeviceInstance`] it
//! is given in [`PciDevice::initialize`].
//!
//! The VM's configuration has to say that an external device host will be
//! present. Otherwise the host can't be initialized, and if the host is
//! missing when the VM starts, the start fails.
//!
//! ```no_run
//! # fn main() -> winerror_rs::Result<()> {
//! use std::sync::OnceLock;
//!
//! use hcs_rs::computecore::ComputeSystem;
//! use hcs_rs::hypervdevicevirtualization::{
//!     DeviceHost, DeviceInstance, PciDetails, PciDevice, PciPnpId,
//! };
//! use winutils_rs::guid::Guid;
//!
//! #[derive(Default)]
//! struct Scratch {
//!     instance: OnceLock<DeviceInstance>,
//! }
//!
//! impl PciDevice for Scratch {
//!     fn initialize(&self, device: &DeviceInstance) -> winerror_rs::Result<()> {
//!         let _ = self.instance.set(device.clone());
//!         Ok(())
//!     }
//!
//!     fn details(&self) -> winerror_rs::Result<PciDetails> {
//!         Ok(PciDetails {
//!             pnp_id: PciPnpId { vendor_id: 0x1414, device_id: 0x0001, ..PciPnpId::default() },
//!             probed_bars: [0; 6],
//!         })
//!     }
//!
//!     fn read_config_space(&self, _offset: u32) -> winerror_rs::Result<u32> {
//!         Ok(0)
//!     }
//!
//!     fn write_config_space(&self, _offset: u32, _value: u32) -> winerror_rs::Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! let system = ComputeSystem::create("vm-with-a-device", "{ ... }")?;
//! let host = DeviceHost::initialize(&system)?;
//! // The device's class and instance IDs, as the VM's configuration names them.
//! let (class_id, instance_id) = (Guid::new()?, Guid::new()?);
//! host.create_pci_device(&class_id, &instance_id, Scratch::default())?;
//! system.start(None)?;
//! // ...
//! system.terminate(None)?;
//! drop(host); // tears the devices down
//! # Ok(())
//! # }
//! ```
//!
//! vmdevicehost.dll is loaded on first use, as computecore.dll is. Its
//! functions date from Windows Server 2016 and Windows 10 1607. Those the
//! running Windows doesn't export fail with `ERROR_PROC_NOT_FOUND`.

mod device;
mod instance;

use core::any::Any;
use core::cell::RefCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use std::sync::Arc;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::HostComputeSystem::HCS_SYSTEM;
use windows_sys::Win32::System::Hypervisor::{
    HDV_DEVICE_HOST_FLAGS, HDV_DEVICE_TYPE, HDV_MMIO_MAPPING_FLAGS, HDV_PCI_BAR_SELECTOR,
    HdvDeviceTypePCI,
};
use windows_sys::core::{GUID, HRESULT};
use winerror_rs::Result;
use winutils_rs::guid::Guid;

use crate::computecore::ComputeSystem;
use crate::dll::{Dll, dll_functions};
use crate::ffi::{check, raw_guid};
use crate::handle::{Borrowed, RawHcsHandle};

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

/// The two proxy functions are documented by Microsoft but have no
/// windows-sys declaration. These stand in for one, so the signatures in
/// `dll_functions!` below are written down twice and checked against each
/// other. They are never called. Older compilers don't count the check as a
/// use, hence `dead_code`.
#[allow(non_snake_case, dead_code)]
mod proxy_declarations {
    use super::*;

    pub(super) unsafe extern "system" fn HdvInitializeDeviceHostForProxy(
        _vm_id: *const GUID,
        _proxy: *mut c_void,
        _device_host: *mut *mut c_void,
    ) -> HRESULT {
        unreachable!()
    }

    pub(super) unsafe extern "system" fn HdvProxyDeviceHost(
        _compute_system: HCS_SYSTEM,
        _device_host: *mut c_void,
        _target_process_id: u32,
        _ipc_section_handle: *mut u64,
    ) -> HRESULT {
        unreachable!()
    }
}

mod proxy {
    use super::*;

    dll_functions! {
        VMDEVICEHOST from super::proxy_declarations;

        fn HdvInitializeDeviceHostForProxy(vmid: *const GUID, proxy: *mut c_void, devicehost: *mut *mut c_void) -> HRESULT;
        fn HdvProxyDeviceHost(computesystem: HCS_SYSTEM, devicehost: *mut c_void, targetprocessid: u32, ipcsectionhandle: *mut u64) -> HRESULT;
    }
}

bitflags::bitflags! {
    /// Options for [`DeviceHost::initialize_with`] (`HDV_DEVICE_HOST_FLAGS`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct DeviceHostFlags: i32 {
        /// Let HDV call `CoInitializeSecurity` for the process.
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
/// Dropping it tears the host down (`HdvTeardownDeviceHost`), which stops
/// every device in it, and then frees the devices. Tear it down after the
/// compute system has stopped.
///
/// A host is used on the thread that created it: Microsoft documents that
/// the teardown must run on the thread that initialized the host, so
/// `DeviceHost` is neither `Send` nor `Sync`. Its devices, and the
/// [`DeviceInstance`]s they get, can be used from any thread.
pub struct DeviceHost {
    handle: RawHcsHandle,
    /// Whether to tear the host down.
    owned: bool,
    state: Arc<instance::HostState>,
    /// The devices' contexts. HDV calls into them until the host is torn
    /// down, so they are freed only after that.
    devices: RefCell<Vec<Arc<dyn Any>>>,
    _same_thread: PhantomData<*const ()>,
}

impl DeviceHost {
    /// Starts a device host for `system` (`HdvInitializeDeviceHost`). Call
    /// it after creating the system and before starting it.
    pub fn initialize(system: &ComputeSystem) -> Result<Self> {
        let mut handle = core::ptr::null_mut();
        // SAFETY: the system handle is open while `system` lives, and
        // `handle` is a valid out pointer.
        check(unsafe { HdvInitializeDeviceHost(system.as_raw(), &mut handle) }?)?;
        Ok(Self::from_handle(handle, true))
    }

    /// [`initialize`](Self::initialize) with options
    /// (`HdvInitializeDeviceHostEx`). Fails with `ERROR_PROC_NOT_FOUND` on
    /// Windows versions without it.
    pub fn initialize_with(system: &ComputeSystem, flags: DeviceHostFlags) -> Result<Self> {
        let mut handle = core::ptr::null_mut();
        // SAFETY: as in `initialize`.
        check(unsafe { HdvInitializeDeviceHostEx(system.as_raw(), flags.bits(), &mut handle) }?)?;
        Ok(Self::from_handle(handle, true))
    }

    /// Starts a device host that a proxy in another process associates with
    /// the compute system `vm_id` (`HdvInitializeDeviceHostForProxy`). The
    /// proxy is the other half of [`proxy_device_host`].
    ///
    /// # Safety
    ///
    /// `proxy` must be a valid `IUnknown` pointer for the proxy interface.
    pub unsafe fn initialize_for_proxy(vm_id: &Guid, proxy: *mut c_void) -> Result<Self> {
        let mut handle = core::ptr::null_mut();
        // SAFETY: the caller guarantees `proxy`; the id and out pointer are
        // valid for the call.
        check(unsafe {
            proxy::HdvInitializeDeviceHostForProxy(raw_guid(vm_id), proxy, &mut handle)
        }?)?;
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
    /// configuration. HDV calls `device` from its own threads, possibly at
    /// the same time, until the host is torn down; `device` is dropped
    /// after that.
    pub fn create_pci_device<D: PciDevice>(
        &self,
        class_id: &Guid,
        instance_id: &Guid,
        device: D,
    ) -> Result<DeviceInstance> {
        let slot = device::Slot::new(device);
        let mut handle = core::ptr::null_mut();
        // SAFETY: the interface table and the context live in `slot`, which
        // stays in place and is kept until after the host is torn down. The
        // IDs and the out pointer are valid for the call.
        check(unsafe {
            HdvCreateDeviceInstance(
                self.handle,
                HdvDeviceTypePCI,
                raw_guid(class_id),
                raw_guid(instance_id),
                slot.interface(),
                slot.context(),
                &mut handle,
            )
        }?)?;
        let instance = DeviceInstance::new(handle, self.state.clone());
        slot.set_instance(instance.clone());
        self.devices.borrow_mut().push(slot);
        Ok(instance)
    }

    /// Gives up ownership of the host handle. Nothing tears it down; tear it
    /// down later with `HdvTeardownDeviceHost`, on this thread.
    ///
    /// The devices created through `self` are never freed, since HDV can
    /// call them for as long as the host exists. Don't use their
    /// [`DeviceInstance`]s once it is torn down.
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
    /// are not owned by the returned value, and a [`DeviceInstance`] of one
    /// must not be used after the drop.
    pub unsafe fn from_raw(handle: RawHcsHandle) -> Self {
        Self::from_handle(handle, true)
    }

    /// The raw handle, for a call this crate doesn't wrap. `self` keeps
    /// owning it.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// A view of a device host handle the caller doesn't own. Devices
    /// created through the view are never freed.
    ///
    /// # Safety
    ///
    /// `handle` must be an `HDV_HOST` that stays initialized for `'a`, and
    /// for as long as a [`DeviceInstance`] from the view is used.
    pub unsafe fn borrow_raw<'a>(handle: RawHcsHandle) -> Borrowed<'a, Self> {
        Borrowed::new(Self::from_handle(handle, false))
    }
}

impl core::fmt::Debug for DeviceHost {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceHost")
            .field("handle", &self.handle)
            .field("devices", &self.devices.borrow().len())
            .finish()
    }
}

impl Drop for DeviceHost {
    fn drop(&mut self) {
        let mut torn_down = false;
        if self.owned {
            // Calls through a `DeviceInstance` fail from here on, before the
            // instance handles stop being valid.
            self.state.close();
            // SAFETY: the host handle is owned by `self`.
            torn_down = unsafe { HdvTeardownDeviceHost(self.handle) }.is_ok_and(|hr| hr >= 0);
        }
        if !torn_down {
            // HDV may still call the devices: keep them alive.
            self.devices.take().into_iter().for_each(core::mem::forget);
        }
    }
}

/// Registers a device host that runs in another process with `system`
/// (`HdvProxyDeviceHost`). Returns the IPC section handle to give to the
/// process `target_process_id`, which initializes its host with
/// [`DeviceHost::initialize_for_proxy`].
///
/// # Safety
///
/// `device_host` must be a valid `IUnknown` pointer for the device host's
/// interface.
pub unsafe fn proxy_device_host(
    system: &ComputeSystem,
    device_host: *mut c_void,
    target_process_id: u32,
) -> Result<u64> {
    let mut section = 0;
    // SAFETY: the caller guarantees `device_host`; the system handle is open
    // and the out pointer is valid for the call.
    check(unsafe {
        proxy::HdvProxyDeviceHost(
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
