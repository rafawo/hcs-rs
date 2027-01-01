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
//! A WIM file has one or more images, numbered from 1. To boot a utility VM
//! from one:
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::path::Path;
//!
//! use hcs_rs::storage;
//! use hcs_rs::wim::WimFile;
//!
//! let wim = WimFile::open(Path::new(r"D:\sources\install.wim"))?;
//! println!("{} images: {}", wim.image_count()?, wim.information()?);
//!
//! let image = Path::new(r"C:\images\server");
//! wim.install(1, image)?;
//! let scratch = Path::new(r"C:\vm\scratch.vhdx");
//! storage::create_utility_vm_scratch(scratch, image)?;
//! # Ok(())
//! # }
//! ```
//!
//! Applying and capturing need administrator rights.

use core::ffi::c_void;
use std::any::Any;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, LocalFree};
use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, OPEN_EXISTING};
use windows_sys::core::{BOOL, PCWSTR};
use winerror_rs::{Error, Result};

use crate::dll::{Dll, dll_functions};
use crate::error::invalid;
use crate::ffi::{WideArg, check_bool};
use crate::storage;
use crate::sync::lock;

static WIMGAPI: Dll = Dll::new("wimgapi.dll", "Windows");

type MessageCallback = unsafe extern "system" fn(u32, usize, isize, *mut c_void) -> u32;

dll_functions! {
    undeclared from WIMGAPI;

    fn WIMCreateFile(path: PCWSTR, access: u32, disposition: u32, flags: u32, compression: u32, result: *mut u32) -> HANDLE;
    fn WIMSetTemporaryPath(wim: HANDLE, path: PCWSTR) -> BOOL;
    fn WIMGetImageCount(wim: HANDLE) -> u32;
    fn WIMGetImageInformation(image: HANDLE, information: *mut *mut c_void, size: *mut u32) -> BOOL;
    fn WIMLoadImage(wim: HANDLE, index: u32) -> HANDLE;
    fn WIMApplyImage(image: HANDLE, path: PCWSTR, flags: u32) -> BOOL;
    fn WIMCaptureImage(wim: HANDLE, path: PCWSTR, flags: u32) -> HANDLE;
    fn WIMCloseHandle(object: HANDLE) -> BOOL;
    fn WIMRegisterMessageCallback(wim: HANDLE, callback: MessageCallback, context: *mut c_void) -> u32;
    fn WIMUnregisterMessageCallback(wim: HANDLE, callback: MessageCallback) -> BOOL;
}

/// `WIM_MSG_PROGRESS`, with the percentage done.
const MESSAGE_PROGRESS: u32 = 0x9478;
const MESSAGE_SUCCESS: u32 = 0;
const MESSAGE_ABORT: u32 = u32::MAX;
const INVALID_CALLBACK: u32 = u32::MAX;

/// How a new WIM file is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compression {
    /// Not at all.
    None,
    /// XPRESS, which is fast.
    #[default]
    Xpress,
    /// LZX, which is smaller.
    Lzx,
}

/// A WIM file or an image in one. The image must close first.
#[derive(Debug)]
struct WimHandle(HANDLE);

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
}

impl Drop for WimHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and nothing uses it after this.
        let _ = unsafe { WIMCloseHandle(self.0) };
    }
}

type Progress<'a> = dyn FnMut(u32) -> ControlFlow<()> + Send + 'a;

/// What the message callback uses. Messages can come from any thread.
struct Messages<'a> {
    progress: &'a mut Progress<'a>,
    panic: Option<Box<dyn Any + Send>>,
    stopped: bool,
}

unsafe extern "system" fn on_message(
    message: u32,
    wparam: usize,
    _: isize,
    context: *mut c_void,
) -> u32 {
    // SAFETY: the context is the `Mutex<Messages>` that `with_progress` keeps
    // alive until the callback is unregistered.
    let messages = unsafe { &*context.cast::<Mutex<Messages<'_>>>() };
    let mut messages = lock(messages);
    if message == MESSAGE_PROGRESS && !messages.stopped {
        let progress = &mut messages.progress;
        match catch_unwind(AssertUnwindSafe(|| progress(wparam as u32))) {
            Ok(flow) => messages.stopped = flow.is_break(),
            Err(panic) => {
                messages.panic = Some(panic);
                messages.stopped = true;
            }
        }
    }
    // Not every message can stop it, so all of them try.
    if messages.stopped {
        MESSAGE_ABORT
    } else {
        MESSAGE_SUCCESS
    }
}

/// An open WIM file.
#[derive(Debug)]
pub struct WimFile {
    wim: WimHandle,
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
        let temporary = WideArg::path(&std::env::temp_dir())?;
        // SAFETY: the file is open and the path lives across the call.
        check_bool(unsafe { WIMSetTemporaryPath(wim.0, temporary.as_ptr()) }?)?;
        Ok(Self { wim })
    }

    /// Opens a WIM file to read its images.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, GENERIC_READ, OPEN_EXISTING, 0)
    }

    /// Opens a WIM file to add images to it.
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
        let messages = Mutex::new(Messages {
            progress,
            panic: None,
            stopped: false,
        });
        let context = (&raw const messages).cast_mut().cast();
        // SAFETY: the file is open, and `messages` lives until the callback
        // is unregistered below.
        let registered = unsafe { WIMRegisterMessageCallback(self.wim.0, on_message, context) }?;
        if registered == INVALID_CALLBACK {
            return Err(Error::from_last_error());
        }
        let result = work();
        // SAFETY: the callback was registered above.
        let removed = unsafe { WIMUnregisterMessageCallback(self.wim.0, on_message) };
        let messages = messages
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(panic) = messages.panic {
            resume_unwind(panic);
        }
        let result = result?;
        removed.and_then(check_bool)?;
        Ok(result)
    }

    /// Writes the files of the image `index`, from 1, to the folder `target`,
    /// which must exist.
    pub fn apply(&self, index: u32, target: &Path) -> Result<()> {
        self.apply_with(index, target, |_| ControlFlow::Continue(()))
    }

    /// Applies an image as [`apply`](Self::apply) does, and calls `progress`
    /// with the percentage done. Return [`ControlFlow::Break`] to stop, which
    /// leaves the files written so far and returns an error.
    pub fn apply_with(
        &self,
        index: u32,
        target: &Path,
        mut progress: impl FnMut(u32) -> ControlFlow<()> + Send,
    ) -> Result<()> {
        let image = self.load(index)?;
        let target_arg = WideArg::path(target)?;
        self.with_progress(&mut progress, || {
            // SAFETY: the image is open and the path lives across the call.
            check_bool(unsafe { WIMApplyImage(image.0, target_arg.as_ptr(), 0) }?)
        })
        .map_err(|error| {
            error.context(format_args!(
                "could not apply image {index} to {}",
                target.display()
            ))
        })
    }

    /// Adds an image with everything in the folder `source`.
    pub fn capture(&self, source: &Path) -> Result<()> {
        self.capture_with(source, |_| ControlFlow::Continue(()))
    }

    /// Captures an image as [`capture`](Self::capture) does, and calls
    /// `progress` with the percentage done. Return [`ControlFlow::Break`] to
    /// stop, which returns an error.
    pub fn capture_with(
        &self,
        source: &Path,
        mut progress: impl FnMut(u32) -> ControlFlow<()> + Send,
    ) -> Result<()> {
        let source_arg = WideArg::path(source)?;
        self.with_progress(&mut progress, || {
            // SAFETY: the file is open and the path lives across the call.
            let image = unsafe { WIMCaptureImage(self.wim.0, source_arg.as_ptr(), 0) }?;
            WimHandle::new(image).map(drop)
        })
        .map_err(|error| error.context(format_args!("could not capture {}", source.display())))
    }

    /// Makes the image `index`, from 1, of a Windows installation bootable as
    /// a utility VM: applies it to `Files` in the folder `target`, and sets
    /// `target` up with [`storage::prepare_utility_vm_image`].
    ///
    /// `target` is created if needed, and can't have `Files` yet. If this
    /// fails, delete it with [`storage::remove_image`].
    pub fn install(&self, index: u32, target: &Path) -> Result<()> {
        let files = target.join("Files");
        if files.exists() {
            return Err(invalid(format!("{} already exists", files.display())));
        }
        std::fs::create_dir_all(&files)?;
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
}
