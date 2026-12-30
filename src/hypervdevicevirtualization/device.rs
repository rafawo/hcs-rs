// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The PCI device trait and the callbacks HDV makes into it.

use core::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use windows_sys::Win32::System::Hypervisor::{
    HDV_PCI_BAR_COUNT, HDV_PCI_BAR_SELECTOR, HDV_PCI_DEVICE_INTERFACE, HDV_PCI_PNP_ID,
    HdvPciDeviceInterfaceVersion1,
};
use windows_sys::core::{HRESULT, PCWSTR};
use winerror_rs::{Error, Result, codes};
use winutils_rs::wide;

use super::DeviceInstance;

/// One of the six base address registers of a PCI device
/// (`HDV_PCI_BAR_SELECTOR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PciBar {
    /// BAR 0.
    Bar0,
    /// BAR 1.
    Bar1,
    /// BAR 2.
    Bar2,
    /// BAR 3.
    Bar3,
    /// BAR 4.
    Bar4,
    /// BAR 5.
    Bar5,
}

impl PciBar {
    /// Every BAR, in order.
    pub const ALL: [PciBar; 6] = [
        PciBar::Bar0,
        PciBar::Bar1,
        PciBar::Bar2,
        PciBar::Bar3,
        PciBar::Bar4,
        PciBar::Bar5,
    ];

    /// The BAR's index, 0 to 5.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The BAR at `index`, if `index` is 0 to 5.
    pub const fn from_index(index: usize) -> Option<Self> {
        if index < Self::ALL.len() {
            Some(Self::ALL[index])
        } else {
            None
        }
    }

    pub(super) const fn to_raw(self) -> HDV_PCI_BAR_SELECTOR {
        self as HDV_PCI_BAR_SELECTOR
    }
}

/// The PnP identity of an emulated PCI device (`HDV_PCI_PNP_ID`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PciPnpId {
    /// The vendor ID.
    pub vendor_id: u16,
    /// The device ID.
    pub device_id: u16,
    /// The revision ID.
    pub revision_id: u8,
    /// The programming interface.
    pub prog_if: u8,
    /// The subclass code.
    pub sub_class: u8,
    /// The base class code.
    pub base_class: u8,
    /// The subsystem vendor ID.
    pub sub_vendor_id: u16,
    /// The subsystem ID.
    pub sub_system_id: u16,
}

impl PciPnpId {
    fn to_raw(self) -> HDV_PCI_PNP_ID {
        HDV_PCI_PNP_ID {
            VendorID: self.vendor_id,
            DeviceID: self.device_id,
            RevisionID: self.revision_id,
            ProgIf: self.prog_if,
            SubClass: self.sub_class,
            BaseClass: self.base_class,
            SubVendorID: self.sub_vendor_id,
            SubSystemID: self.sub_system_id,
        }
    }
}

/// What a PCI device reports about itself in [`PciDevice::details`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PciDetails {
    /// The device's PnP identity.
    pub pnp_id: PciPnpId,
    /// For each BAR, the value it reads back after all ones are written to
    /// it: this gives the BAR's size and type. 0 means the BAR is unused.
    pub probed_bars: [u32; 6],
}

/// An emulated PCI device. HDV calls these methods from its own threads,
/// possibly several at the same time, so a device keeps its mutable state
/// behind a `Mutex`, atomics or similar.
///
/// An error a method returns goes back to HDV as its `HRESULT`. A panic is
/// caught, and reported as `E_FAIL` where the callback returns a result.
pub trait PciDevice: Send + Sync + 'static {
    /// Called as the VM powers on (`HDV_PCI_DEVICE_INITIALIZE`). `device`
    /// is the instance this device was created as: keep a clone of it to
    /// reach guest memory and interrupts later.
    fn initialize(&self, device: &DeviceInstance) -> Result<()> {
        let _ = device;
        Ok(())
    }

    /// Called when the device is torn down (`HDV_PCI_DEVICE_TEARDOWN`).
    fn teardown(&self) {}

    /// Called with the device's configuration strings from the VM's
    /// configuration (`HDV_PCI_DEVICE_SET_CONFIGURATION`).
    fn set_configuration(&self, values: &[String]) -> Result<()> {
        let _ = values;
        Ok(())
    }

    /// The device's PnP identity and BARs (`HDV_PCI_DEVICE_GET_DETAILS`).
    fn details(&self) -> Result<PciDetails>;

    /// Called just before the VM's virtual processors start
    /// (`HDV_PCI_DEVICE_START`).
    fn start(&self) -> Result<()> {
        Ok(())
    }

    /// Called just before the VM's virtual processors stop
    /// (`HDV_PCI_DEVICE_STOP`).
    fn stop(&self) {}

    /// Reads the 32-bit value at `offset` in the device's config space
    /// (`HDV_PCI_READ_CONFIG_SPACE`).
    fn read_config_space(&self, offset: u32) -> Result<u32>;

    /// Writes `value` at `offset` in the device's config space
    /// (`HDV_PCI_WRITE_CONFIG_SPACE`).
    fn write_config_space(&self, offset: u32, value: u32) -> Result<()>;

    /// Handles a guest read of `data.len()` bytes at `offset` in `bar`
    /// (`HDV_PCI_READ_INTERCEPTED_MEMORY`). By default it fails with
    /// `E_NOTIMPL`, for devices that map no memory.
    fn read_intercepted_memory(&self, bar: PciBar, offset: u64, data: &mut [u8]) -> Result<()> {
        let _ = (bar, offset, data);
        Err(Error::new(codes::E_NOTIMPL))
    }

    /// Handles a guest write of `data` at `offset` in `bar`
    /// (`HDV_PCI_WRITE_INTERCEPTED_MEMORY`). By default it fails with
    /// `E_NOTIMPL`, for devices that map no memory.
    fn write_intercepted_memory(&self, bar: PciBar, offset: u64, data: &[u8]) -> Result<()> {
        let _ = (bar, offset, data);
        Err(Error::new(codes::E_NOTIMPL))
    }
}

/// A device's callback table and context, boxed so their addresses stay
/// put while HDV holds them.
pub(super) struct Slot<D> {
    interface: HDV_PCI_DEVICE_INTERFACE,
    device: D,
    instance: OnceLock<DeviceInstance>,
}

impl<D: PciDevice> Slot<D> {
    pub(super) fn new(device: D) -> Box<Self> {
        Box::new(Self {
            interface: HDV_PCI_DEVICE_INTERFACE {
                Version: HdvPciDeviceInterfaceVersion1,
                Initialize: Some(initialize::<D>),
                Teardown: Some(teardown::<D>),
                SetConfiguration: Some(set_configuration::<D>),
                GetDetails: Some(get_details::<D>),
                Start: Some(start::<D>),
                Stop: Some(stop::<D>),
                ReadConfigSpace: Some(read_config_space::<D>),
                WriteConfigSpace: Some(write_config_space::<D>),
                ReadInterceptedMemory: Some(read_intercepted_memory::<D>),
                WriteInterceptedMemory: Some(write_intercepted_memory::<D>),
            },
            device,
            instance: OnceLock::new(),
        })
    }

    pub(super) fn interface(&self) -> *const c_void {
        (&self.interface as *const HDV_PCI_DEVICE_INTERFACE).cast()
    }

    pub(super) fn context(&self) -> *const c_void {
        (self as *const Self).cast()
    }
}

/// The parts of a slot the host needs without knowing `D`.
pub(super) trait AnySlot {
    fn set_instance(&self, instance: DeviceInstance);
}

impl<D: PciDevice> AnySlot for Slot<D> {
    fn set_instance(&self, instance: DeviceInstance) {
        let _ = self.instance.set(instance);
    }
}

/// Runs `f` on the slot behind `context`, turning errors and panics into
/// an HRESULT.
///
/// # Safety
///
/// `context` must be the context of a live `Slot<D>`.
unsafe fn call<D: PciDevice>(
    context: *const c_void,
    f: impl FnOnce(&Slot<D>) -> Result<()>,
) -> HRESULT {
    // SAFETY: the caller guarantees `context` points to a live `Slot<D>`.
    let slot = unsafe { &*context.cast::<Slot<D>>() };
    match catch_unwind(AssertUnwindSafe(|| f(slot))) {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => error.code().0,
        Err(_) => codes::E_FAIL.0,
    }
}

/// As [`call`], for callbacks that return nothing.
///
/// # Safety
///
/// As for [`call`].
unsafe fn notify<D: PciDevice>(context: *const c_void, f: impl FnOnce(&D)) {
    // SAFETY: the caller guarantees `context` points to a live `Slot<D>`.
    let slot = unsafe { &*context.cast::<Slot<D>>() };
    let _ = catch_unwind(AssertUnwindSafe(|| f(&slot.device)));
}

fn bar(raw: HDV_PCI_BAR_SELECTOR) -> Result<PciBar> {
    usize::try_from(raw)
        .ok()
        .and_then(PciBar::from_index)
        .ok_or_else(|| Error::with_detail(codes::E_INVALIDARG, format!("unknown BAR {raw}")))
}

fn length(length: u64) -> Result<usize> {
    usize::try_from(length).map_err(|_| Error::new(codes::E_INVALIDARG))
}

// The callbacks below are the ones in the table `Slot::new` builds. HDV
// passes each one the slot's context, which lives until the host is torn
// down.

unsafe extern "system" fn initialize<D: PciDevice>(context: *const c_void) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| match slot.instance.get() {
            Some(instance) => slot.device.initialize(instance),
            None => Err(Error::with_detail(
                codes::E_UNEXPECTED,
                "the device was initialized before it was created",
            )),
        })
    }
}

unsafe extern "system" fn teardown<D: PciDevice>(context: *const c_void) {
    // SAFETY: see above.
    unsafe { notify::<D>(context, |device| device.teardown()) }
}

unsafe extern "system" fn set_configuration<D: PciDevice>(
    context: *const c_void,
    count: u32,
    values: *const PCWSTR,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            let values = if count == 0 || values.is_null() {
                Vec::new()
            } else {
                // SAFETY: HDV passes `count` strings, each null or
                // NUL-terminated, valid for the call.
                core::slice::from_raw_parts(values, count as usize)
                    .iter()
                    .map(|&value| {
                        if value.is_null() {
                            String::new()
                        } else {
                            wide::from_wide_ptr_lossy(value)
                        }
                    })
                    .collect()
            };
            slot.device.set_configuration(&values)
        })
    }
}

unsafe extern "system" fn get_details<D: PciDevice>(
    context: *const c_void,
    pnp_id: *mut HDV_PCI_PNP_ID,
    probed_bars_count: u32,
    probed_bars: *mut u32,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            let details = slot.device.details()?;
            if !pnp_id.is_null() {
                // SAFETY: HDV passes a writable PnP ID.
                pnp_id.write(details.pnp_id.to_raw());
            }
            if !probed_bars.is_null() {
                let count = probed_bars_count.min(HDV_PCI_BAR_COUNT) as usize;
                // SAFETY: HDV passes room for `probed_bars_count` values.
                core::slice::from_raw_parts_mut(probed_bars, count)
                    .copy_from_slice(&details.probed_bars[..count]);
            }
            Ok(())
        })
    }
}

unsafe extern "system" fn start<D: PciDevice>(context: *const c_void) -> HRESULT {
    // SAFETY: see above.
    unsafe { call::<D>(context, |slot| slot.device.start()) }
}

unsafe extern "system" fn stop<D: PciDevice>(context: *const c_void) {
    // SAFETY: see above.
    unsafe { notify::<D>(context, |device| device.stop()) }
}

unsafe extern "system" fn read_config_space<D: PciDevice>(
    context: *const c_void,
    offset: u32,
    value: *mut u32,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            let read = slot.device.read_config_space(offset)?;
            if value.is_null() {
                return Err(Error::new(codes::E_POINTER));
            }
            // SAFETY: HDV passes a writable value.
            value.write(read);
            Ok(())
        })
    }
}

unsafe extern "system" fn write_config_space<D: PciDevice>(
    context: *const c_void,
    offset: u32,
    value: u32,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            slot.device.write_config_space(offset, value)
        })
    }
}

unsafe extern "system" fn read_intercepted_memory<D: PciDevice>(
    context: *const c_void,
    bar_index: HDV_PCI_BAR_SELECTOR,
    offset: u64,
    len: u64,
    value: *mut u8,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            let (bar, len) = (bar(bar_index)?, length(len)?);
            let data = if len == 0 {
                &mut [][..]
            } else if value.is_null() {
                return Err(Error::new(codes::E_POINTER));
            } else {
                // SAFETY: HDV passes `len` writable bytes for the call.
                core::slice::from_raw_parts_mut(value, len)
            };
            slot.device.read_intercepted_memory(bar, offset, data)
        })
    }
}

unsafe extern "system" fn write_intercepted_memory<D: PciDevice>(
    context: *const c_void,
    bar_index: HDV_PCI_BAR_SELECTOR,
    offset: u64,
    len: u64,
    value: *const u8,
) -> HRESULT {
    // SAFETY: see above.
    unsafe {
        call::<D>(context, |slot| {
            let (bar, len) = (bar(bar_index)?, length(len)?);
            let data = if len == 0 {
                &[][..]
            } else if value.is_null() {
                return Err(Error::new(codes::E_POINTER));
            } else {
                // SAFETY: HDV passes `len` readable bytes for the call.
                core::slice::from_raw_parts(value, len)
            };
            slot.device.write_intercepted_memory(bar, offset, data)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex;

    use crate::hypervdevicevirtualization::instance::HostState;

    /// Records what HDV asked of it. Config space is 32 dwords; BAR 0 is
    /// 16 bytes of memory.
    #[derive(Default)]
    struct Recorder {
        initialized: Mutex<Option<DeviceInstance>>,
        configuration: Mutex<Vec<String>>,
        config_space: Mutex<[u32; 32]>,
        bar0: Mutex<[u8; 16]>,
        stopped: Mutex<bool>,
    }

    impl PciDevice for Recorder {
        fn initialize(&self, device: &DeviceInstance) -> Result<()> {
            *self.initialized.lock().unwrap() = Some(device.clone());
            Ok(())
        }

        fn set_configuration(&self, values: &[String]) -> Result<()> {
            *self.configuration.lock().unwrap() = values.to_vec();
            Ok(())
        }

        fn details(&self) -> Result<PciDetails> {
            Ok(PciDetails {
                pnp_id: PciPnpId {
                    vendor_id: 0x1414,
                    device_id: 0xabcd,
                    ..Default::default()
                },
                probed_bars: [0xffff_fff0, 0, 0, 0, 0, 0],
            })
        }

        fn stop(&self) {
            *self.stopped.lock().unwrap() = true;
            panic!("a panicking stop must not unwind into HDV");
        }

        fn read_config_space(&self, offset: u32) -> Result<u32> {
            let space = self.config_space.lock().unwrap();
            space
                .get(offset as usize / 4)
                .copied()
                .ok_or_else(|| Error::new(codes::E_INVALIDARG))
        }

        fn write_config_space(&self, offset: u32, value: u32) -> Result<()> {
            if offset == 0xdead {
                panic!("a panicking callback must not unwind into HDV");
            }
            self.config_space.lock().unwrap()[offset as usize / 4] = value;
            Ok(())
        }

        fn read_intercepted_memory(&self, bar: PciBar, offset: u64, data: &mut [u8]) -> Result<()> {
            assert_eq!(bar, PciBar::Bar0);
            let memory = self.bar0.lock().unwrap();
            let offset = offset as usize;
            data.copy_from_slice(&memory[offset..offset + data.len()]);
            Ok(())
        }

        fn write_intercepted_memory(&self, bar: PciBar, offset: u64, data: &[u8]) -> Result<()> {
            assert_eq!(bar, PciBar::Bar0);
            let offset = offset as usize;
            self.bar0.lock().unwrap()[offset..offset + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    fn slot() -> Box<Slot<Recorder>> {
        let slot = Slot::new(Recorder::default());
        let instance =
            DeviceInstance::new(core::ptr::dangling_mut(), Arc::new(HostState::default()));
        AnySlot::set_instance(&*slot, instance);
        slot
    }

    #[test]
    fn interface_table_is_version_1() {
        let slot = slot();
        assert_eq!(slot.interface.Version, HdvPciDeviceInterfaceVersion1);
        assert_eq!(
            slot.interface() as usize,
            &slot.interface as *const _ as usize
        );
    }

    #[test]
    fn initialize_passes_the_instance() {
        let slot = slot();
        // SAFETY: the context is the slot's own.
        let hr = unsafe { slot.interface.Initialize.unwrap()(slot.context()) };
        assert_eq!(hr, 0);
        let initialized = slot.device.initialized.lock().unwrap();
        assert_eq!(
            initialized.as_ref().unwrap().as_raw(),
            slot.instance.get().unwrap().as_raw()
        );
    }

    #[test]
    fn initialize_before_creation_is_unexpected() {
        let slot = Slot::new(Recorder::default());
        // SAFETY: the context is the slot's own.
        let hr = unsafe { slot.interface.Initialize.unwrap()(slot.context()) };
        assert_eq!(hr, codes::E_UNEXPECTED.0);
    }

    #[test]
    fn configuration_strings() {
        let slot = slot();
        let (first, second) = (wide::to_wide("first"), wide::to_wide("second"));
        let values = [first.as_ptr(), core::ptr::null(), second.as_ptr()];
        // SAFETY: three strings, null or NUL-terminated, live across the call.
        let hr =
            unsafe { slot.interface.SetConfiguration.unwrap()(slot.context(), 3, values.as_ptr()) };
        assert_eq!(hr, 0);
        assert_eq!(
            *slot.device.configuration.lock().unwrap(),
            ["first", "", "second"]
        );
    }

    #[test]
    fn details_fill_the_pnp_id_and_bars() {
        let slot = slot();
        let mut pnp_id = HDV_PCI_PNP_ID::default();
        let mut bars = [1u32; 6];
        // SAFETY: both out pointers are valid.
        let hr = unsafe {
            slot.interface.GetDetails.unwrap()(slot.context(), &mut pnp_id, 6, bars.as_mut_ptr())
        };
        assert_eq!(hr, 0);
        assert_eq!((pnp_id.VendorID, pnp_id.DeviceID), (0x1414, 0xabcd));
        assert_eq!(bars, [0xffff_fff0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn config_space_round_trip_and_errors() {
        let slot = slot();
        let context = slot.context();
        // SAFETY: the context is the slot's own, and `value` is writable.
        unsafe {
            assert_eq!(
                slot.interface.WriteConfigSpace.unwrap()(context, 8, 0x1234),
                0
            );
            let mut value = 0;
            assert_eq!(
                slot.interface.ReadConfigSpace.unwrap()(context, 8, &mut value),
                0
            );
            assert_eq!(value, 0x1234);
            assert_eq!(
                slot.interface.ReadConfigSpace.unwrap()(context, 4096, &mut value),
                codes::E_INVALIDARG.0
            );
            assert_eq!(
                slot.interface.WriteConfigSpace.unwrap()(context, 0xdead, 0),
                codes::E_FAIL.0
            );
        }
    }

    #[test]
    fn intercepted_memory_round_trip() {
        let slot = slot();
        let context = slot.context();
        let written = [1u8, 2, 3, 4];
        let mut read = [0u8; 4];
        // SAFETY: the buffers have the lengths passed.
        unsafe {
            assert_eq!(
                slot.interface.WriteInterceptedMemory.unwrap()(context, 0, 4, 4, written.as_ptr()),
                0
            );
            assert_eq!(
                slot.interface.ReadInterceptedMemory.unwrap()(context, 0, 4, 4, read.as_mut_ptr()),
                0
            );
            assert_eq!(
                slot.interface.ReadInterceptedMemory.unwrap()(context, 6, 0, 4, read.as_mut_ptr()),
                codes::E_INVALIDARG.0
            );
        }
        assert_eq!(read, written);
    }

    #[test]
    fn panicking_stop_is_contained() {
        let slot = slot();
        // SAFETY: the context is the slot's own.
        unsafe { slot.interface.Stop.unwrap()(slot.context()) };
        assert!(*slot.device.stopped.lock().unwrap());
    }

    #[test]
    fn default_intercepted_memory_is_not_implemented() {
        struct ConfigOnly;
        impl PciDevice for ConfigOnly {
            fn details(&self) -> Result<PciDetails> {
                Ok(PciDetails::default())
            }
            fn read_config_space(&self, _: u32) -> Result<u32> {
                Ok(0)
            }
            fn write_config_space(&self, _: u32, _: u32) -> Result<()> {
                Ok(())
            }
        }
        let slot = Slot::new(ConfigOnly);
        let mut byte = 0u8;
        // SAFETY: one writable byte.
        let hr = unsafe {
            slot.interface.ReadInterceptedMemory.unwrap()(slot.context(), 0, 0, 1, &mut byte)
        };
        assert_eq!(hr, codes::E_NOTIMPL.0);
    }

    #[test]
    fn bar_indexes() {
        for (index, bar) in PciBar::ALL.into_iter().enumerate() {
            assert_eq!(bar.index(), index);
            assert_eq!(PciBar::from_index(index), Some(bar));
        }
        assert_eq!(PciBar::from_index(6), None);
    }
}
