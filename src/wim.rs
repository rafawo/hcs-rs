// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Windows imaging (WIM) files, such as the `install.wim` on Windows
//! installation media: reading, applying and capturing them with
//! wimgapi.dll, without Dism.exe.
//!
//! A WIM file has one or more images, numbered from 1. This puts the utility VM
//! of a base layer into one, and then makes it bootable on another host:
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//!
//! use hcs_rs::storage;
//! use hcs_rs::wim::{Compression, WimFile};
//!
//! std::fs::create_dir_all(r"C:\images")?;
//! let path = Path::new(r"C:\images\vm.wim");
//! let wim = WimFile::create(path, Compression::Lzx)?;
//! wim.capture(Path::new(r"C:\layers\nanoserver\UtilityVM\Files"))?;
//! wim.close()?;
//!
//! let wim = WimFile::open(path)?;
//! println!("{} images: {}", wim.image_count()?, wim.information()?);
//! let image = Path::new(r"C:\images\vm");
//! wim.install(1, image)?;
//! let scratch = Path::new(r"C:\vm\scratch.vhdx");
//! storage::create_utility_vm_scratch(scratch, image)?;
//! # Ok(())
//! # }
//! ```
//!
//! Applying and capturing need administrator rights.

use core::ffi::c_void;
use core::marker::PhantomData;
use std::any::Any;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, LocalFree};
use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, OPEN_EXISTING};
use windows_sys::core::{BOOL, PCWSTR};
use winerror_rs::{Error, Result};
use winutils_rs::wide::from_wide_ptr_lossy;

use crate::dll::{Dll, dll_functions};
use crate::error::{invalid, io_error};
use crate::ffi::{WideArg, check_bool};
use crate::storage;
use crate::sync::{Registration, Registry, lock};

static WIMGAPI: Dll = Dll::new("wimgapi.dll", "Windows");

type MessageCallback = unsafe extern "system" fn(u32, usize, isize, *mut c_void) -> u32;

dll_functions! {
    undeclared from WIMGAPI;

    fn WIMCreateFile(path: PCWSTR, access: u32, disposition: u32, flags: u32, compression: u32, result: *mut u32) -> HANDLE;
    fn WIMSetTemporaryPath(wim: HANDLE, path: PCWSTR) -> BOOL;
    fn WIMGetImageCount(wim: HANDLE) -> u32;
    fn WIMGetImageInformation(image: HANDLE, information: *mut *mut c_void, size: *mut u32) -> BOOL;
    fn WIMSetImageInformation(image: HANDLE, information: *const c_void, size: u32) -> BOOL;
    fn WIMLoadImage(wim: HANDLE, index: u32) -> HANDLE;
    fn WIMApplyImage(image: HANDLE, path: PCWSTR, flags: u32) -> BOOL;
    fn WIMCaptureImage(wim: HANDLE, path: PCWSTR, flags: u32) -> HANDLE;
    fn WIMCloseHandle(object: HANDLE) -> BOOL;
    fn WIMRegisterMessageCallback(wim: HANDLE, callback: MessageCallback, context: *mut c_void) -> u32;
    fn WIMUnregisterMessageCallback(wim: HANDLE, callback: MessageCallback) -> BOOL;
}

/// `WIM_MSG_PROGRESS`, with the percentage done.
const MESSAGE_PROGRESS: u32 = 0x9478;
/// `WIM_MSG_ERROR`, with the path of the file that failed.
const MESSAGE_ERROR: u32 = 0x947f;
const MESSAGE_SUCCESS: u32 = 0;
const MESSAGE_ABORT: u32 = u32::MAX;
const INVALID_CALLBACK: u32 = u32::MAX;

/// How a new WIM file is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Compression {
    /// Not at all.
    None,
    /// XPRESS, which is fast.
    #[default]
    Xpress,
    /// LZX, which is smaller.
    Lzx,
}

bitflags::bitflags! {
    /// How an image is applied or captured: the `WIM_FLAG_*` constants of
    /// wimgapi.h. [`from_bits_retain`](Self::from_bits_retain) takes its others.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct WimFlags: u32 {
        /// Compare the applied files with the image, or captured ones that
        /// look the same with each other.
        const VERIFY = 0x2;
        /// Leave out the access lists and owners of directories.
        const NO_DIRACL = 0x10;
        /// Leave out the access lists and owners of files.
        const NO_FILEACL = 0x20;
        /// Leave the targets of links and junctions as they are. Without this,
        /// Windows changes those that point into the captured folder with a
        /// full path: they then point into the folder that the image is applied
        /// to.
        const NO_RP_FIX = 0x100;
        /// Don't leave out extended attributes. **Not tested.**
        const SUPPORT_EA = 0x8000;
    }
}

/// A WIM file or an image in one. The image must close first.
#[derive(Debug)]
struct WimHandle(HANDLE);

// SAFETY: Windows doesn't tie these handles to threads. It isn't known whether
// two threads can use one at the same time, so they aren't `Sync`.
unsafe impl Send for WimHandle {}

impl WimHandle {
    fn new(handle: HANDLE) -> Result<Self> {
        if handle.is_null() {
            return Err(Error::from_last_error());
        }
        Ok(Self(handle))
    }

    fn information(&self) -> Result<String> {
        let mut text = core::ptr::null_mut();
        let mut size = 0;
        // SAFETY: the handle is open and both outputs are valid.
        check_bool(unsafe { WIMGetImageInformation(self.0, &mut text, &mut size) }?)?;
        // SAFETY: the call returned a buffer of `size` bytes of UTF-16.
        let units = unsafe { core::slice::from_raw_parts(text.cast::<u16>(), size as usize / 2) };
        let information = String::from_utf16_lossy(units);
        // SAFETY: the caller frees the buffer with LocalFree, as the
        // reference says, and it isn't used after this.
        unsafe { LocalFree(text) };
        // It starts with a byte order mark.
        Ok(information
            .trim_start_matches('\u{feff}')
            .trim_end_matches('\0')
            .to_owned())
    }

    fn close(&mut self) -> Result<()> {
        let handle = core::mem::replace(&mut self.0, core::ptr::null_mut());
        if handle.is_null() {
            return Ok(());
        }
        // SAFETY: the handle is open, and nothing uses it after this.
        check_bool(unsafe { WIMCloseHandle(handle) }?)
    }
}

impl Drop for WimHandle {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

type Progress<'a> = dyn FnMut(u32) -> ControlFlow<()> + Send + 'a;

static CALLS: Registry<Mutex<Messages>> = Registry::new();

/// What the message callback uses. Messages can come from any thread.
struct Messages {
    /// `None` after the call, as the closure doesn't live longer.
    progress: Option<&'static mut Progress<'static>>,
    panic: Option<Box<dyn Any + Send>>,
    stopped: bool,
    /// The first file that failed.
    failed: Option<String>,
}

/// A call whose messages go to a closure.
struct Call<'a> {
    messages: Registration<Mutex<Messages>>,
    progress: PhantomData<&'a mut Progress<'a>>,
}

impl<'a> Call<'a> {
    fn new(progress: &'a mut Progress<'a>) -> Self {
        // SAFETY: `end` takes it out of the registry before `'a` is over, at
        // the latest when `self` is dropped.
        let progress: &'static mut Progress<'static> = unsafe { core::mem::transmute(progress) };
        let messages = CALLS.register(Mutex::new(Messages {
            progress: Some(progress),
            panic: None,
            stopped: false,
            failed: None,
        }));
        Self {
            messages,
            progress: PhantomData,
        }
    }

    /// Takes the closure away from the callback, once it isn't running. If it
    /// panicked, this panics in the same way. Returns the file that failed.
    fn end(self) -> Option<String> {
        let (panic, failed) = self.take();
        if let Some(panic) = panic {
            resume_unwind(panic);
        }
        failed
    }

    fn take(&self) -> (Option<Box<dyn Any + Send>>, Option<String>) {
        let Some(messages) = CALLS.get(self.messages.context()) else {
            return (None, None);
        };
        let mut messages = lock(&messages);
        messages.progress = None;
        (messages.panic.take(), messages.failed.take())
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

/// # Safety
///
/// The `wparam` of [`MESSAGE_ERROR`] is a NUL-terminated string.
unsafe extern "system" fn on_message(
    message: u32,
    wparam: usize,
    _: isize,
    context: *mut c_void,
) -> u32 {
    let Some(messages) = CALLS.get(context) else {
        return MESSAGE_SUCCESS;
    };
    let messages = &mut *lock(&messages);
    if message == MESSAGE_PROGRESS && !messages.stopped {
        if let Some(progress) = &mut messages.progress {
            match catch_unwind(AssertUnwindSafe(|| progress(wparam as u32))) {
                Ok(flow) => messages.stopped = flow.is_break(),
                Err(panic) => {
                    messages.panic = Some(panic);
                    messages.stopped = true;
                }
            }
        }
    }
    if message == MESSAGE_ERROR && messages.failed.is_none() {
        // SAFETY: as the caller promises.
        messages.failed = Some(unsafe { from_wide_ptr_lossy(wparam as *const u16) });
    }
    // Not every message can stop it, so all of them try.
    if messages.stopped {
        MESSAGE_ABORT
    } else {
        MESSAGE_SUCCESS
    }
}

/// An open WIM file. Dropping it closes the file and ignores errors: call
/// [`close`](Self::close) to see them.
#[derive(Debug)]
pub struct WimFile {
    wim: WimHandle,
    writable: bool,
}

impl WimFile {
    fn open_with(path: &Path, access: u32, disposition: u32, compression: u32) -> Result<Self> {
        let path_arg = WideArg::path(path)?;
        // SAFETY: the path lives across the call, and the result is optional.
        let handle = unsafe {
            WIMCreateFile(
                path_arg.as_ptr(),
                access,
                disposition,
                0,
                compression,
                core::ptr::null_mut(),
            )
        }?;
        let wim = WimHandle::new(handle).map_err(|error| {
            error.context(format_args!(
                "could not open the WIM file {}",
                path.display()
            ))
        })?;
        let writable = access & GENERIC_WRITE != 0;
        let wim = Self { wim, writable };
        wim.set_temporary_folder(&std::env::temp_dir())?;
        Ok(wim)
    }

    /// Opens a WIM file to read its images.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, GENERIC_READ, OPEN_EXISTING, 0)
    }

    /// Opens a WIM file to add images to it, or to describe those in it.
    pub fn append(path: &Path) -> Result<Self> {
        Self::open_with(path, GENERIC_READ | GENERIC_WRITE, OPEN_EXISTING, 0)
    }

    /// Creates a WIM file without images. The file must not exist.
    pub fn create(path: &Path, compression: Compression) -> Result<Self> {
        let compression = match compression {
            Compression::None => 0,
            Compression::Xpress => 1,
            Compression::Lzx => 2,
        };
        Self::open_with(path, GENERIC_READ | GENERIC_WRITE, CREATE_NEW, compression)
    }

    /// Has Windows write the temporary files for applying and capturing to
    /// `folder`. The default is [`std::env::temp_dir`].
    pub fn set_temporary_folder(&self, folder: &Path) -> Result<()> {
        let path = WideArg::path(folder)?;
        // SAFETY: the file is open and the path lives across the call.
        let set = unsafe { WIMSetTemporaryPath(self.wim.0, path.as_ptr()) }.and_then(check_bool);
        set.map_err(|error| {
            let folder = folder.display();
            error.context(format_args!("could not use {folder} for temporary files"))
        })
    }

    /// Closes the file. An image that was added may only be complete then.
    pub fn close(mut self) -> Result<()> {
        self.wim.close()
    }

    /// How many images the file has.
    pub fn image_count(&self) -> Result<u32> {
        // SAFETY: the file is open.
        unsafe { WIMGetImageCount(self.wim.0) }
    }

    /// The XML document that describes the file and all of its images: their
    /// names, editions, versions and sizes.
    pub fn information(&self) -> Result<String> {
        self.wim.information()
    }

    /// The XML document that describes the image `index`, from 1.
    pub fn image_information(&self, index: u32) -> Result<String> {
        self.load(index)?.information()
    }

    /// Changes the XML document that describes the image `index`, from 1. That
    /// gives it a name, for example:
    ///
    /// ```no_run
    /// # fn main() -> hcs_rs::Result<()> {
    /// use std::path::Path;
    ///
    /// use hcs_rs::wim::WimFile;
    ///
    /// let wim = WimFile::append(Path::new(r"C:\images\vm.wim"))?;
    /// let name = "<NAME>Nano Server</NAME><DESCRIPTION>For tests</DESCRIPTION>";
    /// wim.set_image_information(1, &format!("<IMAGE>{name}</IMAGE>"))?;
    /// wim.close()?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The document replaces everything but what Windows adds itself, such as
    /// sizes and times. To keep the rest, change what
    /// [`image_information`](Self::image_information) returns. Its outermost element
    /// has to be `IMAGE`, which Windows doesn't check.
    pub fn set_image_information(&self, index: u32, information: &str) -> Result<()> {
        // Windows would report success, and leave the file as it is.
        if !self.writable {
            return Err(invalid("the WIM file is only open for reading"));
        }
        let image = self.load(index)?;
        // Windows expects the byte order mark that it writes itself.
        let text: Vec<u16> = "\u{feff}"
            .encode_utf16()
            .chain(information.encode_utf16())
            .collect();
        let size = u32::try_from(size_of_val(&*text))
            .map_err(|_| invalid("the description is too long"))?;
        // SAFETY: the image is open, and the text has the size passed.
        check_bool(unsafe { WIMSetImageInformation(image.0, text.as_ptr().cast(), size) }?)
            .map_err(|error| error.context(format_args!("could not describe image {index}")))
    }

    fn load(&self, index: u32) -> Result<WimHandle> {
        // SAFETY: the file is open.
        let handle = unsafe { WIMLoadImage(self.wim.0, index) }?;
        WimHandle::new(handle)
            .map_err(|error| error.context(format_args!("could not load image {index}")))
    }

    /// Runs `work`, which reports to `progress`.
    fn with_progress<T>(
        &self,
        progress: &mut Progress<'_>,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let call = Call::new(progress);
        let context = call.messages.context().cast_mut();
        // SAFETY: the file is open, and the context is only a key.
        let registered = unsafe { WIMRegisterMessageCallback(self.wim.0, on_message, context) }?;
        if registered == INVALID_CALLBACK {
            return Err(Error::from_last_error());
        }
        let result = work();
        // SAFETY: the callback was registered above. If this fails, its later
        // messages find nothing.
        let _ = unsafe { WIMUnregisterMessageCallback(self.wim.0, on_message) };
        let failed = call.end();
        result.map_err(|error| match failed {
            Some(file) => error.context(file),
            None => error,
        })
    }

    /// Writes the files of the image `index`, from 1, to the folder `target`,
    /// which is created if needed. Links keep their targets
    /// ([`WimFlags::NO_RP_FIX`]).
    pub fn apply(&self, index: u32, target: &Path) -> Result<()> {
        let go_on = |_| ControlFlow::Continue(());
        self.apply_with(index, target, WimFlags::NO_RP_FIX, go_on)
    }

    /// Applies an image as [`apply`](Self::apply) does, but with `flags`, and
    /// calls `progress` with the percentage done. Return
    /// [`ControlFlow::Break`] to stop, which leaves the files written so far and
    /// returns an error.
    pub fn apply_with(
        &self,
        index: u32,
        target: &Path,
        flags: WimFlags,
        mut progress: impl FnMut(u32) -> ControlFlow<()> + Send,
    ) -> Result<()> {
        let image = self.load(index)?;
        std::fs::create_dir_all(target)
            .map_err(|error| io_error(error, format!("could not create {}", target.display())))?;
        let target_arg = WideArg::path(target)?;
        self.with_progress(&mut progress, || {
            // SAFETY: the image is open and the path lives across the call.
            check_bool(unsafe { WIMApplyImage(image.0, target_arg.as_ptr(), flags.bits()) }?)
        })
        .map_err(|error| {
            error.context(format_args!(
                "could not apply image {index} to {}",
                target.display()
            ))
        })
    }

    /// Adds an image with everything in the folder `source`, except for extended
    /// attributes. Links keep their targets ([`WimFlags::NO_RP_FIX`]).
    pub fn capture(&self, source: &Path) -> Result<()> {
        self.capture_with(source, WimFlags::NO_RP_FIX, |_| ControlFlow::Continue(()))
    }

    /// Captures an image as [`capture`](Self::capture) does, but with `flags`,
    /// and calls `progress` with the percentage done. Return
    /// [`ControlFlow::Break`] to stop, which returns an error.
    pub fn capture_with(
        &self,
        source: &Path,
        flags: WimFlags,
        mut progress: impl FnMut(u32) -> ControlFlow<()> + Send,
    ) -> Result<()> {
        let source_arg = WideArg::path(source)?;
        self.with_progress(&mut progress, || {
            // SAFETY: the file is open and the path lives across the call.
            let image = unsafe { WIMCaptureImage(self.wim.0, source_arg.as_ptr(), flags.bits()) }?;
            WimHandle::new(image)?.close()
        })
        .map_err(|error| error.context(format_args!("could not capture {}", source.display())))
    }

    /// Makes the image `index`, from 1, bootable as a utility VM: applies it to
    /// `Files` in the folder `target`, and sets `target` up with
    /// [`storage::prepare_utility_vm_image`]. For another size of the VMs' disks,
    /// or to see the progress, do both yourself.
    ///
    /// The image must be one of a utility VM, such as `UtilityVM\Files` of a base
    /// layer. Those on installation media aren't: they have no boot files, which
    /// this only finds out after applying the image.
    ///
    /// `target` can't have `Files` yet. If it isn't there, it is created, for
    /// [administrators only](storage#who-has-access). If this fails, delete it with
    /// [`storage::remove_image`].
    pub fn install(&self, index: u32, target: &Path) -> Result<()> {
        let files = target.join("Files");
        if files.exists() {
            return Err(invalid(format!("{} already exists", files.display())));
        }
        storage::create_private_folders(target)?;
        self.apply(index, &files)?;
        storage::prepare_utility_vm_image(target, storage::UTILITY_VM_BASE_VHD_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        WIMGAPI.check_versions(&[UNDECLARED], &[]);
    }

    #[test]
    fn messages_after_the_call_are_ignored() {
        let mut reports = Vec::new();
        let mut progress = |percent| {
            reports.push(percent);
            ControlFlow::Break(())
        };
        let call = Call::new(&mut progress);
        let context = call.messages.context().cast_mut();
        // SAFETY: this message has no string.
        let send = |percent| unsafe { on_message(MESSAGE_PROGRESS, percent, 0, context) };
        assert_eq!(send(1), MESSAGE_ABORT);
        assert_eq!(send(2), MESSAGE_ABORT);
        call.take();
        assert_eq!(send(3), MESSAGE_ABORT);
        drop(call);
        assert_eq!(send(4), MESSAGE_SUCCESS);
        assert_eq!(reports, [1]);
    }
}
