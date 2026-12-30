// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Device instances: a device's way back into its VM.

use core::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::sync::{Arc, PoisonError, RwLock};

use windows_sys::Win32::System::Hypervisor::{
    HDV_DOORBELL_FLAG_TRIGGER_ANY_VALUE, HDV_DOORBELL_FLAG_TRIGGER_SIZE_ANY,
    HDV_DOORBELL_FLAG_TRIGGER_SIZE_BYTE, HDV_DOORBELL_FLAG_TRIGGER_SIZE_DWORD,
    HDV_DOORBELL_FLAG_TRIGGER_SIZE_QWORD, HDV_DOORBELL_FLAG_TRIGGER_SIZE_WORD,
};
use winerror_rs::{Error, Result, codes};

use super::{
    HdvCreateGuestMemoryAperture, HdvCreateSectionBackedMmioRange, HdvDeliverGuestInterrupt,
    HdvDestroyGuestMemoryAperture, HdvDestroySectionBackedMmioRange, HdvReadGuestMemory,
    HdvRegisterDoorbell, HdvUnregisterDoorbell, HdvWriteGuestMemory, MmioMappingFlags, PciBar,
};
use crate::ffi::check;
use crate::handle::RawHcsHandle;

/// Whether a host is still up, shared by the host and its instances.
#[derive(Debug, Default)]
pub(super) struct HostState {
    torn_down: RwLock<bool>,
}

impl HostState {
    /// Marks the host torn down. Waits for calls already running through an
    /// instance to return; later calls fail.
    pub(super) fn close(&self) {
        *self
            .torn_down
            .write()
            .unwrap_or_else(PoisonError::into_inner) = true;
    }
}

/// A device created by [`DeviceHost::create_pci_device`](super::DeviceHost::create_pci_device),
/// through which it reads and writes guest memory, raises interrupts, and
/// maps memory into its BARs. Clones refer to the same device, and can be
/// used from any thread.
///
/// Once the host is torn down, every call fails with `E_HANDLE`.
#[derive(Debug, Clone)]
pub struct DeviceInstance {
    handle: RawHcsHandle,
    host: Arc<HostState>,
}

// SAFETY: an HDV device handle can be used from any thread; HDV itself
// calls devices from its worker threads.
unsafe impl Send for DeviceInstance {}
// SAFETY: as above, and every method takes `&self`.
unsafe impl Sync for DeviceInstance {}

fn too_long(len: usize) -> Error {
    Error::with_detail(
        codes::E_INVALIDARG,
        format!("{len} bytes is more than one call can transfer (4 GiB - 1)"),
    )
}

impl DeviceInstance {
    pub(super) fn new(handle: RawHcsHandle, host: Arc<HostState>) -> Self {
        Self { handle, host }
    }

    /// Runs `f` with the device handle while the host is up.
    fn with_handle<R>(&self, f: impl FnOnce(*const c_void) -> Result<R>) -> Result<R> {
        let torn_down = self
            .host
            .torn_down
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        if *torn_down {
            return Err(Error::with_detail(
                codes::E_HANDLE,
                "the device host was torn down",
            ));
        }
        f(self.handle)
    }

    /// The raw `HDV_DEVICE` handle, for a call this crate doesn't wrap. It
    /// is valid until the host is torn down.
    pub fn as_raw(&self) -> RawHcsHandle {
        self.handle
    }

    /// Reads guest RAM at `guest_physical_address` into `buffer`
    /// (`HdvReadGuestMemory`).
    ///
    /// To read a structure, read its bytes and decode them, for example
    /// with `u32::from_le_bytes`, or a crate such as `zerocopy` or
    /// `bytemuck`.
    pub fn read_guest_memory(&self, guest_physical_address: u64, buffer: &mut [u8]) -> Result<()> {
        let len = u32::try_from(buffer.len()).map_err(|_| too_long(buffer.len()))?;
        self.with_handle(|handle| {
            // SAFETY: `buffer` has `len` writable bytes for the call.
            check(unsafe {
                HdvReadGuestMemory(handle, guest_physical_address, len, buffer.as_mut_ptr())
            }?)
        })
    }

    /// Writes `buffer` to guest RAM at `guest_physical_address`
    /// (`HdvWriteGuestMemory`).
    pub fn write_guest_memory(&self, guest_physical_address: u64, buffer: &[u8]) -> Result<()> {
        let len = u32::try_from(buffer.len()).map_err(|_| too_long(buffer.len()))?;
        self.with_handle(|handle| {
            // SAFETY: `buffer` has `len` readable bytes for the call.
            check(unsafe {
                HdvWriteGuestMemory(handle, guest_physical_address, len, buffer.as_ptr())
            }?)
        })
    }

    /// Maps `len` bytes of guest RAM, from `guest_physical_address`, into
    /// this process (`HdvCreateGuestMemoryAperture`). With
    /// `write_protected`, the mapping is read-only. The mapping is removed
    /// when the aperture is dropped.
    pub fn create_guest_memory_aperture(
        &self,
        guest_physical_address: u64,
        len: u32,
        write_protected: bool,
    ) -> Result<GuestMemoryAperture> {
        self.with_handle(|handle| {
            let mut address = core::ptr::null_mut();
            // SAFETY: `address` is a valid out pointer.
            check(unsafe {
                HdvCreateGuestMemoryAperture(
                    handle,
                    guest_physical_address,
                    len,
                    i32::from(write_protected),
                    &mut address,
                )
            }?)?;
            Ok(GuestMemoryAperture {
                device: self.clone(),
                address: address.cast(),
                len: len as usize,
            })
        })
    }

    /// Delivers a message-signaled interrupt to the guest
    /// (`HdvDeliverGuestInterrupt`).
    pub fn deliver_guest_interrupt(&self, msi_address: u64, msi_data: u32) -> Result<()> {
        self.with_handle(|handle| {
            // SAFETY: plain values only.
            check(unsafe { HdvDeliverGuestInterrupt(handle, msi_address, msi_data) }?)
        })
    }

    /// Signals `event` when the guest writes a value matching `trigger` at
    /// `offset` in `bar` (`HdvRegisterDoorbell`). The write itself is
    /// discarded. `event` must stay open until the doorbell is
    /// unregistered or the host is torn down.
    pub fn register_doorbell(
        &self,
        bar: PciBar,
        offset: u64,
        trigger: DoorbellMatch,
        event: BorrowedHandle<'_>,
    ) -> Result<()> {
        let (value, flags) = trigger.to_raw();
        self.with_handle(|handle| {
            // SAFETY: `event` is an open handle for the call.
            check(unsafe {
                HdvRegisterDoorbell(
                    handle,
                    bar.to_raw(),
                    offset,
                    value,
                    flags,
                    event.as_raw_handle(),
                )
            }?)
        })
    }

    /// Removes a doorbell registered with the same `bar`, `offset` and
    /// `trigger` (`HdvUnregisterDoorbell`).
    pub fn unregister_doorbell(
        &self,
        bar: PciBar,
        offset: u64,
        trigger: DoorbellMatch,
    ) -> Result<()> {
        let (value, flags) = trigger.to_raw();
        self.with_handle(|handle| {
            // SAFETY: plain values only.
            check(unsafe { HdvUnregisterDoorbell(handle, bar.to_raw(), offset, value, flags) }?)
        })
    }

    /// Backs `length_in_pages` pages of `bar`, from page `offset_in_pages`,
    /// with the section `section` from its page `section_offset_in_pages`
    /// (`HdvCreateSectionBackedMmioRange`). Guest accesses to those pages
    /// go to the section instead of [`PciDevice`](super::PciDevice). Pause
    /// the VM around the call if the change has to look atomic to the
    /// guest.
    pub fn create_section_backed_mmio_range(
        &self,
        bar: PciBar,
        offset_in_pages: u64,
        length_in_pages: u64,
        flags: MmioMappingFlags,
        section: BorrowedHandle<'_>,
        section_offset_in_pages: u64,
    ) -> Result<()> {
        self.with_handle(|handle| {
            // SAFETY: `section` is an open handle for the call.
            check(unsafe {
                HdvCreateSectionBackedMmioRange(
                    handle,
                    bar.to_raw(),
                    offset_in_pages,
                    length_in_pages,
                    flags.bits(),
                    section.as_raw_handle(),
                    section_offset_in_pages,
                )
            }?)
        })
    }

    /// Removes the section mapping that starts at page `offset_in_pages` of
    /// `bar` (`HdvDestroySectionBackedMmioRange`).
    pub fn destroy_section_backed_mmio_range(
        &self,
        bar: PciBar,
        offset_in_pages: u64,
    ) -> Result<()> {
        self.with_handle(|handle| {
            // SAFETY: plain values only.
            check(unsafe {
                HdvDestroySectionBackedMmioRange(handle, bar.to_raw(), offset_in_pages)
            }?)
        })
    }
}

/// The size of the write that rings a doorbell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DoorbellSize {
    /// A write of any size.
    #[default]
    Any,
    /// A 1-byte write.
    Byte,
    /// A 2-byte write.
    Word,
    /// A 4-byte write.
    Dword,
    /// An 8-byte write.
    Qword,
}

/// Which guest writes ring a doorbell: their size, and the value written,
/// or any value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DoorbellMatch {
    /// The size of the write.
    pub size: DoorbellSize,
    /// The value that rings the doorbell, or `None` for any value.
    pub value: Option<u64>,
}

impl DoorbellMatch {
    /// The trigger value and `HDV_DOORBELL_FLAGS`.
    pub(super) fn to_raw(self) -> (u64, u64) {
        let size = match self.size {
            DoorbellSize::Any => HDV_DOORBELL_FLAG_TRIGGER_SIZE_ANY,
            DoorbellSize::Byte => HDV_DOORBELL_FLAG_TRIGGER_SIZE_BYTE,
            DoorbellSize::Word => HDV_DOORBELL_FLAG_TRIGGER_SIZE_WORD,
            DoorbellSize::Dword => HDV_DOORBELL_FLAG_TRIGGER_SIZE_DWORD,
            DoorbellSize::Qword => HDV_DOORBELL_FLAG_TRIGGER_SIZE_QWORD,
        } as u32 as u64;
        match self.value {
            Some(value) => (value, size),
            None => (0, size | HDV_DOORBELL_FLAG_TRIGGER_ANY_VALUE as u32 as u64),
        }
    }
}

/// Guest RAM mapped into this process by
/// [`DeviceInstance::create_guest_memory_aperture`]. Dropping it removes the
/// mapping (`HdvDestroyGuestMemoryAperture`).
///
/// The guest can change this memory at any time, so the crate hands out a
/// pointer rather than a slice. Access it with volatile or atomic
/// operations, and only while the aperture lives.
#[derive(Debug)]
pub struct GuestMemoryAperture {
    device: DeviceInstance,
    address: *mut u8,
    len: usize,
}

// SAFETY: the aperture is a mapping of guest RAM; it can be used and
// removed from any thread.
unsafe impl Send for GuestMemoryAperture {}
// SAFETY: as above; `&self` only hands out the pointer.
unsafe impl Sync for GuestMemoryAperture {}

impl GuestMemoryAperture {
    /// The start of the mapping in this process.
    pub fn as_ptr(&self) -> *mut u8 {
        self.address
    }

    /// The mapping's size in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the mapping is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for GuestMemoryAperture {
    fn drop(&mut self) {
        // A torn-down host has removed its mappings already.
        let _ = self.device.with_handle(|handle| {
            // SAFETY: the address was mapped for this device and not yet
            // removed.
            check(unsafe { HdvDestroyGuestMemoryAperture(handle, self.address.cast()) }?)
        });
    }
}
