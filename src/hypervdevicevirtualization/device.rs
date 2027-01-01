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
use std::sync::{Arc, OnceLock};

use windows_sys::Win32::System::Hypervisor::{
    HDV_PCI_BAR_COUNT, HDV_PCI_BAR_SELECTOR, HDV_PCI_DEVICE_INTERFACE, HDV_PCI_PNP_ID,
    HdvPciDeviceInterfaceVersion1,
};
use windows_sys::core::{HRESULT, PCWSTR};
use winerror_rs::{Error, Result, codes};
use winutils_rs::wide;

use super::DeviceInstance;
use crate::error::{invalid, unexpected};
use crate::sync::{Registration, Registry};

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
/// behind a `Mutex`, atomics or similar. An `Arc` or a `Box` of a device is a
/// device too, so a program can keep a clone of the `Arc` that it hands over,
/// or pick the type of a device at run time.
///
/// Offsets are in bytes. The guest waits for the answer when it reads.
///
/// An error a method returns goes back to HDV as its `HRESULT`. Microsoft
/// doesn't say what the guest sees then. A panic is caught, and reported as
/// `E_FAIL` where the callback returns a result.
pub trait PciDevice: Send + Sync + 'static {
    /// Called as the VM powers on (`HDV_PCI_DEVICE_INITIALIZE`). `device`
    /// is the instance this device was created as: keep a clone of it to
    /// reach guest memory and interrupts later.
    fn initialize(&self, device: &DeviceInstance) -> Result<()> {
        let _ = device;
        Ok(())
    }

    /// Called when the device is torn down (`HDV_PCI_DEVICE_TEARDOWN`), after
    /// [`stop`](Self::stop), when the VM stops. Windows removes the mappings of
    /// guest memory right after this returned, so this is the last place to use
    /// a [`GuestMemoryAperture`](super::GuestMemoryAperture). If the device is
    /// torn down because its host is, calls through the [`DeviceInstance`] fail
    /// already.
    ///
    /// If the process that runs the VM dies, Windows doesn't call this. The
    /// device is only dropped then, with its host.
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
    /// (`HDV_PCI_READ_INTERCEPTED_MEMORY`): 1, 2, 4 or 8. `data` has only
    /// zeros, and the guest gets what the device leaves in it. By default it
    /// fails with `E_NOTIMPL`, for devices that map no memory.
    fn read_intercepted_memory(&self, bar: PciBar, offset: u64, data: &mut [u8]) -> Result<()> {
        let _ = (bar, offset, data);
        Err(Error::new(codes::E_NOTIMPL))
    }

    /// Handles a guest write of `data` at `offset` in `bar`
    /// (`HDV_PCI_WRITE_INTERCEPTED_MEMORY`): 1, 2, 4 or 8 bytes. By default
    /// it fails with `E_NOTIMPL`, for devices that map no memory.
    fn write_intercepted_memory(&self, bar: PciBar, offset: u64, data: &[u8]) -> Result<()> {
        let _ = (bar, offset, data);
        Err(Error::new(codes::E_NOTIMPL))
    }
}

macro_rules! device_behind {
    ($pointer:ident) => {
        impl<D: PciDevice + ?Sized> PciDevice for $pointer<D> {
            fn initialize(&self, device: &DeviceInstance) -> Result<()> {
                (**self).initialize(device)
            }

            fn teardown(&self) {
                (**self).teardown();
            }

            fn set_configuration(&self, values: &[String]) -> Result<()> {
                (**self).set_configuration(values)
            }

            fn details(&self) -> Result<PciDetails> {
                (**self).details()
            }

            fn start(&self) -> Result<()> {
                (**self).start()
            }

            fn stop(&self) {
                (**self).stop();
            }

            fn read_config_space(&self, offset: u32) -> Result<u32> {
                (**self).read_config_space(offset)
            }

            fn write_config_space(&self, offset: u32, value: u32) -> Result<()> {
                (**self).write_config_space(offset, value)
            }

            fn read_intercepted_memory(
                &self,
                bar: PciBar,
                offset: u64,
                data: &mut [u8],
            ) -> Result<()> {
                (**self).read_intercepted_memory(bar, offset, data)
            }

            fn write_intercepted_memory(
                &self,
                bar: PciBar,
                offset: u64,
                data: &[u8],
            ) -> Result<()> {
                (**self).write_intercepted_memory(bar, offset, data)
            }
        }
    };
}

device_behind!(Arc);
device_behind!(Box);

/// A device, and its way back into the VM.
pub(super) struct Slot {
    device: Box<dyn PciDevice>,
    instance: OnceLock<DeviceInstance>,
}

/// The devices that HDV can call.
static DEVICES: Registry<Slot> = Registry::new();

/// The callbacks of every device. HDV passes each one the context of the
/// device's [`Registration`].
pub(super) static INTERFACE: HDV_PCI_DEVICE_INTERFACE = HDV_PCI_DEVICE_INTERFACE {
    Version: HdvPciDeviceInterfaceVersion1,
    Initialize: Some(initialize),
    Teardown: Some(teardown),
    SetConfiguration: Some(set_configuration),
    GetDetails: Some(get_details),
    Start: Some(start),
    Stop: Some(stop),
    ReadConfigSpace: Some(read_config_space),
    WriteConfigSpace: Some(write_config_space),
    ReadInterceptedMemory: Some(read_intercepted_memory),
    WriteInterceptedMemory: Some(write_intercepted_memory),
};

/// Lets HDV call `device` until the returned value is dropped.
pub(super) fn register(device: impl PciDevice) -> Registration<Slot> {
    DEVICES.register(Slot {
        device: Box::new(device),
        instance: OnceLock::new(),
    })
}

/// Gives a device the way back into its VM, for `initialize`.
pub(super) fn set_instance(device: &Registration<Slot>, instance: DeviceInstance) {
    if let Some(slot) = DEVICES.get(device.context()) {
        let _ = slot.instance.set(instance);
    }
}

/// Runs `f` with the device for which HDV passed `context`, and turns errors
/// and panics into an HRESULT.
fn call(context: *const c_void, f: impl FnOnce(&Slot) -> Result<()>) -> HRESULT {
    // Nothing is found once the host is torn down.
    let Some(slot) = DEVICES.get(context) else {
        return codes::E_HANDLE.0;
    };
    let result = catch_unwind(AssertUnwindSafe(|| f(&slot)));
    // This frees the device if the host was torn down meanwhile. A panic in
    // its destructor must not leave the callback either.
    let _ = catch_unwind(AssertUnwindSafe(|| drop(slot)));
    match result {
        Ok(Ok(())) => 0,
        // An error can be made with a code that means success.
        Ok(Err(error)) if error.code().is_err() => error.code().0,
        Ok(Err(_)) | Err(_) => codes::E_FAIL.0,
    }
}

fn bar(raw: HDV_PCI_BAR_SELECTOR) -> Result<PciBar> {
    usize::try_from(raw)
        .ok()
        .and_then(PciBar::from_index)
        .ok_or_else(|| invalid(format!("unknown BAR {raw}")))
}

fn length(length: u64) -> Result<usize> {
    usize::try_from(length).map_err(|_| Error::new(codes::E_INVALIDARG))
}

extern "system" fn initialize(context: *const c_void) -> HRESULT {
    call(context, |slot| match slot.instance.get() {
        Some(instance) => slot.device.initialize(instance),
        None => Err(unexpected(
            "the device was initialized before it was created",
        )),
    })
}

extern "system" fn teardown(context: *const c_void) {
    call(context, |slot| {
        slot.device.teardown();
        Ok(())
    });
    // In a call of its own, so that it runs if the device panicked.
    call(context, |slot| {
        if let Some(instance) = slot.instance.get() {
            instance.end_apertures();
        }
        Ok(())
    });
}

unsafe extern "system" fn set_configuration(
    context: *const c_void,
    count: u32,
    values: *const PCWSTR,
) -> HRESULT {
    call(context, |slot| {
        let values = if count == 0 || values.is_null() {
            &[][..]
        } else {
            // SAFETY: HDV passes `count` strings, valid for the call.
            unsafe { core::slice::from_raw_parts(values, count as usize) }
        };
        let values: Vec<String> = values
            .iter()
            .map(|&value| {
                if value.is_null() {
                    String::new()
                } else {
                    // SAFETY: each string is null or NUL-terminated, and
                    // valid for the call.
                    unsafe { wide::from_wide_ptr_lossy(value) }
                }
            })
            .collect();
        slot.device.set_configuration(&values)
    })
}

unsafe extern "system" fn get_details(
    context: *const c_void,
    pnp_id: *mut HDV_PCI_PNP_ID,
    probed_bars_count: u32,
    probed_bars: *mut u32,
) -> HRESULT {
    call(context, |slot| {
        let details = slot.device.details()?;
        if !pnp_id.is_null() {
            // SAFETY: HDV passes a writable PnP ID.
            unsafe { pnp_id.write(details.pnp_id.to_raw()) };
        }
        if !probed_bars.is_null() {
            let count = probed_bars_count.min(HDV_PCI_BAR_COUNT) as usize;
            let bars = details.probed_bars.as_ptr();
            // SAFETY: HDV passes room for `probed_bars_count` values, and
            // the array has six.
            unsafe { probed_bars.copy_from_nonoverlapping(bars, count) };
        }
        Ok(())
    })
}

extern "system" fn start(context: *const c_void) -> HRESULT {
    call(context, |slot| slot.device.start())
}

extern "system" fn stop(context: *const c_void) {
    call(context, |slot| {
        slot.device.stop();
        Ok(())
    });
}

unsafe extern "system" fn read_config_space(
    context: *const c_void,
    offset: u32,
    value: *mut u32,
) -> HRESULT {
    call(context, |slot| {
        let read = slot.device.read_config_space(offset)?;
        if value.is_null() {
            return Err(Error::new(codes::E_POINTER));
        }
        // SAFETY: HDV passes a writable value.
        unsafe { value.write(read) };
        Ok(())
    })
}

extern "system" fn write_config_space(context: *const c_void, offset: u32, value: u32) -> HRESULT {
    call(context, |slot| {
        slot.device.write_config_space(offset, value)
    })
}

unsafe extern "system" fn read_intercepted_memory(
    context: *const c_void,
    bar_index: HDV_PCI_BAR_SELECTOR,
    offset: u64,
    len: u64,
    value: *mut u8,
) -> HRESULT {
    call(context, |slot| {
        let (bar, len) = (bar(bar_index)?, length(len)?);
        let data = if len == 0 {
            &mut [][..]
        } else if value.is_null() {
            return Err(Error::new(codes::E_POINTER));
        } else {
            // SAFETY: HDV passes `len` writable bytes for the call. Nothing
            // says that they are initialized, and the guest gets those that
            // the device leaves alone, so they are zeroed first.
            unsafe {
                value.write_bytes(0, len);
                core::slice::from_raw_parts_mut(value, len)
            }
        };
        slot.device.read_intercepted_memory(bar, offset, data)
    })
}

unsafe extern "system" fn write_intercepted_memory(
    context: *const c_void,
    bar_index: HDV_PCI_BAR_SELECTOR,
    offset: u64,
    len: u64,
    value: *const u8,
) -> HRESULT {
    call(context, |slot| {
        let (bar, len) = (bar(bar_index)?, length(len)?);
        let data = if len == 0 {
            &[][..]
        } else if value.is_null() {
            return Err(Error::new(codes::E_POINTER));
        } else {
            // SAFETY: HDV passes `len` readable bytes for the call.
            unsafe { core::slice::from_raw_parts(value, len) }
        };
        slot.device.write_intercepted_memory(bar, offset, data)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use winerror_rs::HResult;

    use super::super::GuestMemoryAperture;
    use super::*;

    /// Records what HDV asked of it. Config space is 32 dwords; BAR 0 is
    /// 16 bytes of memory.
    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<&'static str>>,
        aperture: OnceLock<GuestMemoryAperture>,
        initialized: Mutex<Option<DeviceInstance>>,
        configuration: Mutex<Vec<String>>,
        config_space: Mutex<[u32; 32]>,
        bar0: Mutex<[u8; 16]>,
    }

    impl PciDevice for Recorder {
        fn initialize(&self, device: &DeviceInstance) -> Result<()> {
            *self.initialized.lock().unwrap() = Some(device.clone());
            Ok(())
        }

        fn teardown(&self) {
            // Its memory is still there.
            self.aperture.get().unwrap().read(0, &mut [0]).unwrap();
            self.calls.lock().unwrap().push("teardown");
            panic!("a panicking teardown must not unwind into HDV");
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

        fn start(&self) -> Result<()> {
            self.calls.lock().unwrap().push("start");
            // An error that looks like a success must not become one.
            Err(Error::new(HResult::S_OK))
        }

        fn stop(&self) {
            self.calls.lock().unwrap().push("stop");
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
            // Only what there is, as a device does that knows some registers.
            let memory = &memory[offset as usize..];
            let len = data.len().min(memory.len());
            data[..len].copy_from_slice(&memory[..len]);
            Ok(())
        }

        fn write_intercepted_memory(&self, bar: PciBar, offset: u64, data: &[u8]) -> Result<()> {
            assert_eq!(bar, PciBar::Bar0);
            let offset = offset as usize;
            self.bar0.lock().unwrap()[offset..offset + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    /// A device as HDV has it, and the test's own view of it.
    fn recorder() -> (Registration<Slot>, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        let registration = register(Arc::clone(&recorder));
        let instance = DeviceInstance::new(core::ptr::dangling_mut(), Arc::default());
        set_instance(&registration, instance);
        (registration, recorder)
    }

    #[test]
    fn initialize_passes_the_instance() {
        let (device, recorder) = recorder();
        // SAFETY: the callback follows no pointer.
        let hr = unsafe { INTERFACE.Initialize.unwrap()(device.context()) };
        assert_eq!(hr, 0);
        let initialized = recorder.initialized.lock().unwrap();
        assert_eq!(
            initialized.as_ref().unwrap().as_raw(),
            core::ptr::dangling_mut()
        );
    }

    #[test]
    fn initialize_before_creation_is_unexpected() {
        let device = register(Recorder::default());
        // SAFETY: the callback follows no pointer.
        let hr = unsafe { INTERFACE.Initialize.unwrap()(device.context()) };
        assert_eq!(hr, codes::E_UNEXPECTED.0);
    }

    #[test]
    fn configuration_strings() {
        let (device, recorder) = recorder();
        let (first, second) = (wide::to_wide("first"), wide::to_wide("second"));
        let values = [first.as_ptr(), core::ptr::null(), second.as_ptr()];
        // SAFETY: three strings, null or NUL-terminated, live across the call.
        let hr =
            unsafe { INTERFACE.SetConfiguration.unwrap()(device.context(), 3, values.as_ptr()) };
        assert_eq!(hr, 0);
        assert_eq!(
            *recorder.configuration.lock().unwrap(),
            ["first", "", "second"]
        );
    }

    #[test]
    fn details_fill_the_pnp_id_and_bars() {
        let (device, _) = recorder();
        let mut pnp_id = HDV_PCI_PNP_ID::default();
        let mut bars = [1u32; 6];
        // SAFETY: both out pointers are valid.
        let hr = unsafe {
            INTERFACE.GetDetails.unwrap()(device.context(), &mut pnp_id, 6, bars.as_mut_ptr())
        };
        assert_eq!(hr, 0);
        assert_eq!((pnp_id.VendorID, pnp_id.DeviceID), (0x1414, 0xabcd));
        assert_eq!(bars, [0xffff_fff0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn config_space_round_trip_and_errors() {
        let (device, _) = recorder();
        let context = device.context();
        let (read, write) = (
            INTERFACE.ReadConfigSpace.unwrap(),
            INTERFACE.WriteConfigSpace.unwrap(),
        );
        let mut value = 0;
        // SAFETY: `value` is writable.
        unsafe {
            assert_eq!(write(context, 8, 0x1234), 0);
            assert_eq!(read(context, 8, &mut value), 0);
            assert_eq!(value, 0x1234);
            assert_eq!(read(context, 4096, &mut value), codes::E_INVALIDARG.0);
            assert_eq!(write(context, 0xdead, 0), codes::E_FAIL.0);
        }
    }

    #[test]
    fn intercepted_memory_round_trip() {
        let (device, _) = recorder();
        let context = device.context();
        let (read, write) = (
            INTERFACE.ReadInterceptedMemory.unwrap(),
            INTERFACE.WriteInterceptedMemory.unwrap(),
        );
        let written = [1u8, 2, 3, 4];
        // As HDV may pass it: nothing says that the buffer is empty.
        let mut value = [0xee; 8];
        // SAFETY: the buffers have the lengths passed.
        unsafe {
            assert_eq!(write(context, 0, 12, 4, written.as_ptr()), 0);
            assert_eq!(read(context, 0, 12, 8, value.as_mut_ptr()), 0);
            assert_eq!(
                read(context, 6, 0, 8, value.as_mut_ptr()),
                codes::E_INVALIDARG.0
            );
        }
        assert_eq!(value, [1, 2, 3, 4, 0, 0, 0, 0]);
    }

    #[test]
    fn start_stop_and_teardown() {
        let (device, recorder) = recorder();
        let slot = DEVICES.get(device.context()).unwrap();
        let mut memory = [0];
        let aperture = GuestMemoryAperture::of(slot.instance.get().unwrap(), &mut memory);
        let aperture = recorder.aperture.get_or_init(|| aperture);
        // SAFETY: the callbacks follow no pointer.
        unsafe {
            assert_eq!(INTERFACE.Start.unwrap()(device.context()), codes::E_FAIL.0);
            INTERFACE.Stop.unwrap()(device.context());
            INTERFACE.Teardown.unwrap()(device.context());
        }
        assert_eq!(
            *recorder.calls.lock().unwrap(),
            ["start", "stop", "teardown"]
        );
        let error = aperture.read(0, &mut [0]).unwrap_err();
        assert_eq!(error.code(), codes::E_HANDLE);
    }

    /// A device with no more than it needs.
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

    #[test]
    fn default_intercepted_memory_is_not_implemented() {
        let device: Box<dyn PciDevice> = Box::new(ConfigOnly);
        let device = register(device);
        let mut byte = 0u8;
        // SAFETY: one writable byte.
        let hr = unsafe {
            INTERFACE.ReadInterceptedMemory.unwrap()(device.context(), 0, 0, 1, &mut byte)
        };
        assert_eq!(hr, codes::E_NOTIMPL.0);
    }

    /// Removes itself while a call runs, as a host does whose teardown doesn't
    /// wait for the call.
    struct Leaving {
        registration: Mutex<Option<Registration<Slot>>>,
        alive: Arc<()>,
    }

    impl PciDevice for Leaving {
        fn details(&self) -> Result<PciDetails> {
            Ok(PciDetails::default())
        }

        fn read_config_space(&self, _: u32) -> Result<u32> {
            drop(self.registration.lock().unwrap().take());
            Ok(Arc::strong_count(&self.alive) as u32)
        }

        fn write_config_space(&self, _: u32, _: u32) -> Result<()> {
            Ok(())
        }
    }

    impl Drop for Leaving {
        fn drop(&mut self) {
            panic!("a panicking destructor must not unwind into HDV");
        }
    }

    #[test]
    fn a_call_that_runs_keeps_the_device() {
        let alive = Arc::new(());
        let device = Arc::new(Leaving {
            registration: Mutex::new(None),
            alive: Arc::clone(&alive),
        });
        let registration = register(Arc::clone(&device));
        let context = registration.context();
        *device.registration.lock().unwrap() = Some(registration);
        drop(device);
        let read = INTERFACE.ReadConfigSpace.unwrap();
        let mut value = 0;
        // SAFETY: `value` is writable.
        unsafe {
            assert_eq!(read(context, 0, &mut value), 0);
            assert_eq!((value, Arc::strong_count(&alive)), (2, 1));
            assert_eq!(read(context, 0, &mut value), codes::E_HANDLE.0);
        }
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
