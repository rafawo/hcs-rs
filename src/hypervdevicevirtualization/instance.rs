// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Device instances: a device's way back into its VM.

use core::ffi::c_void;
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Hypervisor::{
    HDV_DOORBELL_FLAG_TRIGGER_ANY_VALUE, HDV_DOORBELL_FLAG_TRIGGER_SIZE_ANY,
    HDV_DOORBELL_FLAG_TRIGGER_SIZE_BYTE, HDV_DOORBELL_FLAG_TRIGGER_SIZE_DWORD,
    HDV_DOORBELL_FLAG_TRIGGER_SIZE_QWORD, HDV_DOORBELL_FLAG_TRIGGER_SIZE_WORD,
};
use windows_sys::core::HRESULT;
use winerror_rs::{Error, Result, codes};

use super::{
    HdvCreateGuestMemoryAperture, HdvCreateSectionBackedMmioRange, HdvDeliverGuestInterrupt,
    HdvDestroyGuestMemoryAperture, HdvDestroySectionBackedMmioRange, HdvReadGuestMemory,
    HdvRegisterDoorbell, HdvUnregisterDoorbell, HdvWriteGuestMemory, MmioMappingFlags, PciBar,
};
use crate::error::invalid;
use crate::ffi::check;
use crate::handle::RawHcsHandle;
use crate::sync::lock;

/// What HDV has a handle of the caller for: a place in a BAR.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Purpose {
    Doorbell(PciBar, u64, DoorbellMatch),
    MmioRange(PciBar, u64),
}

/// What a host and its instances share.
#[derive(Debug, Default)]
pub(super) struct HostState {
    /// Whether the host is torn down.
    torn_down: RwLock<bool>,
    /// The copies that HDV got of the caller's handles, by the device and what
    /// they are for. Nothing says that HDV makes its own, so these stay open
    /// for as long as it may use them.
    lent: Mutex<HashMap<(usize, Purpose), OwnedHandle>>,
}

impl HostState {
    /// Marks the host torn down. Waits for calls already running through an
    /// instance to return; later calls fail. Returns the handles that HDV may
    /// use until the host is gone.
    pub(super) fn close(&self) -> Vec<OwnedHandle> {
        *self
            .torn_down
            .write()
            .unwrap_or_else(PoisonError::into_inner) = true;
        core::mem::take(&mut *lock(&self.lent))
            .into_values()
            .collect()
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
    /// How often Windows tore the device down. An aperture ends the next time
    /// after it was created.
    teardowns: Arc<RwLock<u32>>,
}

// SAFETY: an HDV device handle can be used from any thread; HDV itself
// calls devices from its worker threads.
unsafe impl Send for DeviceInstance {}
// SAFETY: as above, and every method takes `&self`.
unsafe impl Sync for DeviceInstance {}

fn too_long(len: usize) -> Error {
    invalid(format!(
        "{len} bytes is more than one call can transfer (4 GiB - 1)"
    ))
}

impl DeviceInstance {
    pub(super) fn new(handle: RawHcsHandle, host: Arc<HostState>) -> Self {
        Self {
            handle,
            host,
            teardowns: Arc::default(),
        }
    }

    /// Ends the device's apertures: Windows removes their mappings a moment
    /// after the device's teardown returned. Waits for the copies that run.
    pub(super) fn end_apertures(&self) {
        *self
            .teardowns
            .write()
            .unwrap_or_else(PoisonError::into_inner) += 1;
    }

    fn teardowns(&self) -> RwLockReadGuard<'_, u32> {
        self.teardowns
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `f` with the device handle while the host is up.
    fn with_handle<R>(&self, f: impl FnOnce(*const c_void) -> Result<R>) -> Result<R> {
        // Only `HostState::close` takes the lock for itself. Waiting for it
        // could be forever: it waits for the calls that run, and one of those
        // may wait for the callback that makes this one.
        match self.host.torn_down.try_read() {
            Ok(torn_down) if !*torn_down => f(self.handle),
            _ => Err(Error::with_detail(
                codes::E_HANDLE,
                "the device host was torn down",
            )),
        }
    }

    /// Runs `f`, which gives HDV a copy of `handle`. The copy stays open until
    /// [`take_back`](Self::take_back) or the teardown.
    fn lend(
        &self,
        purpose: Purpose,
        handle: BorrowedHandle<'_>,
        f: impl FnOnce(*const c_void, HANDLE) -> Result<HRESULT>,
    ) -> Result<()> {
        let copy = handle.try_clone_to_owned()?;
        self.with_handle(|device| {
            f(device, copy.as_raw_handle()).and_then(check)?;
            lock(&self.host.lent).insert((device as usize, purpose), copy);
            Ok(())
        })
    }

    /// Runs `f`, after which HDV has no use for the copy that it got for
    /// `purpose`, and closes the copy.
    fn take_back(
        &self,
        purpose: Purpose,
        f: impl FnOnce(*const c_void) -> Result<HRESULT>,
    ) -> Result<()> {
        self.with_handle(|device| {
            let key = (device as usize, purpose);
            // Before the call, as another thread may lend a new copy for the
            // same purpose right after it.
            let copy = lock(&self.host.lent).remove(&key);
            let result = f(device).and_then(check);
            if let (Err(_), Some(copy)) = (&result, copy) {
                lock(&self.host.lent).entry(key).or_insert(copy);
            }
            result
        })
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
    ///
    /// While the VM starts, its memory may not be there yet, and this fails. So
    /// wait until the guest has told the device where to look.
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
    /// (`HdvWriteGuestMemory`). It may fail while the VM starts, as
    /// [`read_guest_memory`](Self::read_guest_memory) does.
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
    /// `write_protected`, the mapping is read-only. It ends with the VM, see
    /// [`GuestMemoryAperture`]. It may fail while the VM starts, as
    /// [`read_guest_memory`](Self::read_guest_memory) does.
    pub fn create_guest_memory_aperture(
        &self,
        guest_physical_address: u64,
        len: u32,
        write_protected: bool,
    ) -> Result<GuestMemoryAperture> {
        self.with_handle(|handle| {
            // Before the call, so that a teardown during it counts.
            let teardowns = *self.teardowns();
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
                teardowns,
                address: address.cast(),
                len: len as usize,
                write_protected,
            })
        })
    }

    /// Delivers a message-signaled interrupt to the guest
    /// (`HdvDeliverGuestInterrupt`). **Not tested.**
    pub fn deliver_guest_interrupt(&self, msi_address: u64, msi_data: u32) -> Result<()> {
        self.with_handle(|handle| {
            // SAFETY: plain values only.
            check(unsafe { HdvDeliverGuestInterrupt(handle, msi_address, msi_data) }?)
        })
    }

    /// Signals `event` when the guest writes a value matching `trigger` at
    /// `offset` in `bar` (`HdvRegisterDoorbell`). The write itself is
    /// discarded. The crate keeps a handle of its own to the event until the
    /// doorbell is unregistered or the host is torn down.
    ///
    /// Windows Server 2019 doesn't have this.
    pub fn register_doorbell(
        &self,
        bar: PciBar,
        offset: u64,
        trigger: DoorbellMatch,
        event: BorrowedHandle<'_>,
    ) -> Result<()> {
        let (value, flags) = trigger.to_raw();
        let purpose = Purpose::Doorbell(bar, offset, trigger);
        self.lend(purpose, event, |device, event| {
            // SAFETY: `event` is an open handle, and `lend` keeps it open.
            unsafe { HdvRegisterDoorbell(device, bar.to_raw(), offset, value, flags, event) }
        })
    }

    /// Removes a doorbell registered with the same `bar`, `offset` and
    /// `trigger` (`HdvUnregisterDoorbell`).
    ///
    /// Windows Server 2019 doesn't have this.
    pub fn unregister_doorbell(
        &self,
        bar: PciBar,
        offset: u64,
        trigger: DoorbellMatch,
    ) -> Result<()> {
        let (value, flags) = trigger.to_raw();
        self.take_back(Purpose::Doorbell(bar, offset, trigger), |device| {
            // SAFETY: plain values only.
            unsafe { HdvUnregisterDoorbell(device, bar.to_raw(), offset, value, flags) }
        })
    }

    /// Backs `length_in_pages` pages of `bar`, from page `offset_in_pages`,
    /// with the section `section` from its page `section_offset_in_pages`
    /// (`HdvCreateSectionBackedMmioRange`). Guest accesses to those pages
    /// go to the section instead of [`PciDevice`](super::PciDevice). Pause
    /// the VM around the call if the change has to look atomic to the
    /// guest. The crate keeps a handle of its own to the section until the
    /// mapping is removed or the host is torn down.
    ///
    /// Windows Server 2019 doesn't have this. **Not tested.**
    pub fn create_section_backed_mmio_range(
        &self,
        bar: PciBar,
        offset_in_pages: u64,
        length_in_pages: u64,
        flags: MmioMappingFlags,
        section: BorrowedHandle<'_>,
        section_offset_in_pages: u64,
    ) -> Result<()> {
        let purpose = Purpose::MmioRange(bar, offset_in_pages);
        self.lend(purpose, section, |device, section| {
            // SAFETY: `section` is an open handle, and `lend` keeps it open.
            unsafe {
                HdvCreateSectionBackedMmioRange(
                    device,
                    bar.to_raw(),
                    offset_in_pages,
                    length_in_pages,
                    flags.bits(),
                    section,
                    section_offset_in_pages,
                )
            }
        })
    }

    /// Removes the section mapping that starts at page `offset_in_pages` of
    /// `bar` (`HdvDestroySectionBackedMmioRange`).
    ///
    /// Windows Server 2019 doesn't have this. **Not tested.**
    pub fn destroy_section_backed_mmio_range(
        &self,
        bar: PciBar,
        offset_in_pages: u64,
    ) -> Result<()> {
        self.take_back(Purpose::MmioRange(bar, offset_in_pages), |device| {
            // SAFETY: plain values only.
            unsafe { HdvDestroySectionBackedMmioRange(device, bar.to_raw(), offset_in_pages) }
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
/// mapping, ignoring errors; call [`close`](Self::close) to see them.
///
/// The guest can change this memory at any time. [`read`](Self::read) and
/// [`write`](Self::write) copy it, and [`as_ptr`](Self::as_ptr) is for
/// everything else.
///
/// When the VM stops, Windows removes the mapping itself, right after the
/// device's [`teardown`](super::PciDevice::teardown) returned. `read` and
/// `write` fail with `E_HANDLE` from then on, as they do once the host is torn
/// down.
#[derive(Debug)]
#[must_use = "dropping it removes the mapping"]
pub struct GuestMemoryAperture {
    device: DeviceInstance,
    /// The device's teardowns before this aperture was created.
    teardowns: u32,
    /// Null once the mapping is removed.
    address: *mut u8,
    len: usize,
    write_protected: bool,
}

// SAFETY: the aperture is a mapping of guest RAM; it can be used and
// removed from any thread.
unsafe impl Send for GuestMemoryAperture {}
// SAFETY: as above, and copies through `&self` are made of atomic operations.
unsafe impl Sync for GuestMemoryAperture {}

impl GuestMemoryAperture {
    /// Copies guest memory, from `offset` in the mapping, into `buffer`. The
    /// guest can change the memory meanwhile. So check the values in `buffer`,
    /// and don't read them again after that.
    pub fn read(&self, offset: usize, buffer: &mut [u8]) -> Result<()> {
        self.with_memory(offset, buffer.len(), |memory| {
            for (byte, source) in buffer.iter_mut().zip(memory) {
                *byte = source.load(Ordering::Relaxed);
            }
        })
    }

    /// Copies `bytes` to guest memory, from `offset` in the mapping. It fails
    /// with `E_ACCESSDENIED` if the aperture is write-protected.
    pub fn write(&self, offset: usize, bytes: &[u8]) -> Result<()> {
        if self.write_protected {
            return Err(Error::with_detail(
                codes::E_ACCESSDENIED,
                "the aperture is write-protected",
            ));
        }
        self.with_memory(offset, bytes.len(), |memory| {
            for (target, byte) in memory.iter().zip(bytes) {
                target.store(*byte, Ordering::Relaxed);
            }
        })
    }

    /// Runs `f` with `len` bytes of the mapping, from `offset`.
    fn with_memory(&self, offset: usize, len: usize, f: impl FnOnce(&[AtomicU8])) -> Result<()> {
        self.device.with_handle(|_| {
            // Held during the copy, for which a teardown waits then.
            let teardowns = self.device.teardowns();
            if *teardowns != self.teardowns {
                return Err(Error::with_detail(
                    codes::E_HANDLE,
                    "the device was torn down, and its mappings with it",
                ));
            }
            // SAFETY: the mapping has this size, and stays while `self` lives
            // and neither the device nor its host is torn down. The bytes are
            // atomic, as the guest and other threads may change them at the
            // same time.
            let memory =
                unsafe { core::slice::from_raw_parts(self.address.cast::<AtomicU8>(), self.len) };
            let range = offset..offset.saturating_add(len);
            let bytes = memory.get(range).ok_or_else(|| {
                let size = self.len;
                invalid(format!(
                    "{len} bytes at {offset} are not in an aperture of {size} bytes"
                ))
            })?;
            f(bytes);
            Ok(())
        })
    }

    /// The start of the mapping in this process. Use volatile or atomic
    /// operations there, since the guest can change the memory at any time.
    ///
    /// The pointer is valid until the aperture is dropped, the device's
    /// [`teardown`](super::PciDevice::teardown) returned, or the device host is
    /// torn down, whichever comes first. So a device stops the threads that use
    /// it in its `teardown`. Its destructor is too late for that.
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

    /// Removes the mapping (`HdvDestroyGuestMemoryAperture`), unless Windows
    /// did that already.
    pub fn close(mut self) -> Result<()> {
        self.unmap()
    }

    fn unmap(&mut self) -> Result<()> {
        let address = core::mem::replace(&mut self.address, core::ptr::null_mut());
        if address.is_null() || self.ended() {
            return Ok(());
        }
        let result = self.device.with_handle(|handle| {
            // SAFETY: the address was mapped for this device, and nothing
            // uses it any more.
            check(unsafe { HdvDestroyGuestMemoryAperture(handle, address.cast()) }?)
        });
        // The device may have been torn down meanwhile.
        if self.ended() { Ok(()) } else { result }
    }

    /// Whether the device or its host was torn down.
    fn ended(&self) -> bool {
        let same = |_| Ok(*self.device.teardowns() == self.teardowns);
        !self.device.with_handle(same).unwrap_or(false)
    }
}

impl Drop for GuestMemoryAperture {
    fn drop(&mut self) {
        let _ = self.unmap();
    }
}

#[cfg(test)]
impl GuestMemoryAperture {
    /// An aperture that HDV doesn't know, so its device or host has to be torn
    /// down before it is dropped.
    pub(super) fn of(device: &DeviceInstance, memory: &mut [u8]) -> Self {
        Self {
            device: device.clone(),
            teardowns: *device.teardowns(),
            address: memory.as_mut_ptr(),
            len: memory.len(),
            write_protected: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsHandle;
    use std::sync::mpsc;
    use std::time::Duration;

    use winutils_rs::sync::Event;

    use super::*;

    /// An instance that HDV doesn't know.
    fn device(host: &Arc<HostState>) -> DeviceInstance {
        DeviceInstance::new(core::ptr::dangling_mut(), Arc::clone(host))
    }

    #[test]
    fn calls_dont_wait_for_the_teardown() {
        let host = Arc::new(HostState::default());
        let device = device(&host);
        let (sender, receiver) = mpsc::channel();
        std::thread::scope(|scope| {
            let call = device.with_handle(|_| {
                scope.spawn(|| host.close());
                // Such as the callback for which the first call waits.
                scope.spawn(|| {
                    while device.with_handle(|_| Ok(())).is_ok() {
                        std::thread::yield_now();
                    }
                    sender.send(()).unwrap();
                });
                Ok(receiver.recv_timeout(Duration::from_secs(10)))
            });
            call.unwrap().expect("the second call waited for the first");
        });
    }

    #[test]
    fn copies_stay_open_while_hdv_may_use_them() {
        let host = Arc::new(HostState::default());
        let device = device(&host);
        let event = Event::new(false, false).unwrap();
        let event = event.as_handle();
        let lent = || lock(&host.lent).len();
        let range = || Purpose::MmioRange(PciBar::Bar0, 1);
        let (succeeds, fails) = (0, codes::E_FAIL.0);

        device.lend(range(), event, |_, _| Ok(fails)).unwrap_err();
        assert_eq!(lent(), 0);
        let give = |_: *const c_void, copy: HANDLE| {
            assert_ne!(copy, event.as_raw_handle());
            Ok(succeeds)
        };
        device.lend(range(), event, give).unwrap();
        device.take_back(range(), |_| Ok(fails)).unwrap_err();
        assert_eq!(lent(), 1);
        device.take_back(range(), |_| Ok(succeeds)).unwrap();
        assert_eq!(lent(), 0);

        device.lend(range(), event, give).unwrap();
        assert_eq!(host.close().len(), 1);
    }

    #[test]
    fn an_aperture_copies_until_the_host_is_torn_down() {
        let host = Arc::new(HostState::default());
        let mut memory = [0; 8];
        let mut aperture = GuestMemoryAperture::of(&device(&host), &mut memory);
        aperture.write(5, &[1, 2, 3]).unwrap();
        let mut copy = [0; 4];
        aperture.read(4, &mut copy).unwrap();
        assert_eq!(copy, [0, 1, 2, 3]);
        aperture.read(8, &mut []).unwrap();
        for offset in [5, 9, usize::MAX] {
            let error = aperture.read(offset, &mut copy).unwrap_err();
            assert_eq!(error.code(), codes::E_INVALIDARG);
            let error = aperture.write(offset, &copy).unwrap_err();
            assert_eq!(error.code(), codes::E_INVALIDARG);
        }
        aperture.write_protected = true;
        let error = aperture.write(0, &copy).unwrap_err();
        assert_eq!(error.code(), codes::E_ACCESSDENIED);
        aperture.write_protected = false;

        host.close();
        let error = aperture.read(0, &mut copy).unwrap_err();
        assert_eq!(error.code(), codes::E_HANDLE);
        let error = aperture.write(0, &copy).unwrap_err();
        assert_eq!(error.code(), codes::E_HANDLE);
        // HDV never mapped this, and isn't asked to remove it.
        aperture.close().unwrap();
    }

    #[test]
    fn a_teardown_waits_for_copies_and_ends_apertures() {
        let device = device(&Arc::default());
        let mut memory = [0; 8];
        let aperture = GuestMemoryAperture::of(&device, &mut memory);
        let (sender, receiver) = mpsc::channel();
        std::thread::scope(|scope| {
            let copy = aperture.with_memory(0, 8, |_| {
                scope.spawn(|| {
                    device.end_apertures();
                    sender.send(()).unwrap();
                });
                receiver
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap_err();
            });
            copy.unwrap();
            receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        });
        let error = aperture.read(0, &mut [0]).unwrap_err();
        assert_eq!(error.code(), codes::E_HANDLE);
        aperture.close().unwrap();

        // A later one works until the next teardown.
        let aperture = GuestMemoryAperture::of(&device, &mut memory);
        aperture.read(0, &mut [0]).unwrap();
        device.end_apertures();
        aperture.read(0, &mut [0]).unwrap_err();
    }
}
