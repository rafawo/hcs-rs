// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The composite image file system (CimFS): images of many files in a few
//! flat ones, which mount as a read-only volume at once. Windows can keep
//! container layers in them, see [`layers::cim`](crate::layers::cim).
//!
//! An image is a `.cim` file in a folder, with `region` and `objectid` files
//! next to it that hold its contents. [`ImageWriter`] writes one, from
//! nothing or on top of another image in the same folder, and
//! [`MountedImage`] mounts it. Both need administrator rights.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::io::Write;
//! use std::path::Path;
//!
//! use hcs_rs::cimfs::{FileMetadata, ImageWriter, MountedImage};
//!
//! let folder = Path::new(r"C:\images");
//! std::fs::create_dir_all(folder)?;
//! let mut image = ImageWriter::create(folder, "tools.cim")?;
//! image.add_directory("docs", &FileMetadata::default())?;
//! image.add_file(r"docs\hello.txt", 5, &FileMetadata::default())?;
//! image.write_all(b"hello")?;
//! image.commit()?;
//!
//! let mounted = MountedImage::mount(folder, "tools.cim")?;
//! println!("{}", std::fs::read_to_string(mounted.path().join(r"docs\hello.txt"))?);
//! mounted.dismount()?;
//! # Ok(())
//! # }
//! ```
//!
//! Windows 11, Windows Server 2025, and Windows Server 2022 with an update
//! since October 2023 have CimFS. Without it, the functions here return an
//! error. [`BlockImage`] is for the images in a single file or on a disk that
//! newer versions have.

mod block;
mod ffi;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, FILETIME};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
};
use winerror_rs::Result;
use winutils_rs::guid::Guid;

pub use self::block::{BlockImage, MountOptions, RootHash};
use self::ffi::*;
use crate::error::{invalid, io_error, unexpected};
use crate::ffi::{WideArg, check, raw_guid};

/// Seconds from 1601, when a `FILETIME` starts, to 1970.
const UNIX_EPOCH_SECONDS: u64 = 11_644_473_600;

/// A self-relative security descriptor without a DACL: everyone has access.
/// An image with an empty descriptor is broken.
const NO_ACCESS_CONTROL: [u8; 20] = [1, 0, 4, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// The metadata of a file or folder in an image. End a literal with
/// `..FileMetadata::default()`, as later versions can have more fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileMetadata {
    /// The `FILE_ATTRIBUTE_*` flags. Those that say whether it's a folder
    /// or a link are set for you.
    pub attributes: u32,
    /// When it was created. `None` is now, as for the other times, so that
    /// the image is a different one each time.
    pub creation_time: Option<SystemTime>,
    /// When its contents last changed.
    pub last_write_time: Option<SystemTime>,
    /// When its contents or metadata last changed.
    pub change_time: Option<SystemTime>,
    /// When it was last read.
    pub last_access_time: Option<SystemTime>,
    /// A self-relative security descriptor. Empty lets everyone do
    /// everything.
    pub security_descriptor: Vec<u8>,
    /// A chain of `FILE_FULL_EA_INFORMATION`, or empty.
    pub extended_attributes: Vec<u8>,
    /// A `REPARSE_DATA_BUFFER` for a link, or empty.
    pub reparse_data: Vec<u8>,
}

fn filetime(time: Option<SystemTime>) -> FILETIME {
    let time = time.unwrap_or_else(SystemTime::now);
    let since_1601 = time
        .duration_since(UNIX_EPOCH - Duration::from_secs(UNIX_EPOCH_SECONDS))
        .unwrap_or_default();
    let ticks = (since_1601.as_nanos() / 100) as u64;
    FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    }
}

/// The time of a `FILETIME`, given as one number.
pub(crate) fn system_time(filetime: i64) -> SystemTime {
    let ticks = filetime.max(0) as u64;
    UNIX_EPOCH - Duration::from_secs(UNIX_EPOCH_SECONDS)
        + Duration::from_secs(ticks / 10_000_000)
        + Duration::from_nanos(ticks % 10_000_000 * 100)
}

/// Paths in an image have backslashes, and none at the end.
fn image_path(path: &str) -> Result<WideArg> {
    WideArg::new(path.replace('/', "\\").trim_end_matches('\\'))
}

/// Writes an image. Dropping it without [`commit`](Self::commit) gives the
/// image up, and leaves nothing of it in the folder. Only the file or disk of a
/// [`BlockImage`] keeps what was written.
///
/// After [`add_file`](Self::add_file) or
/// [`add_alternate_stream`](Self::add_alternate_stream), write exactly the
/// promised number of bytes with [`std::io::Write`] before the next call.
/// The folders of a path must be added before it.
#[derive(Debug)]
pub struct ImageWriter {
    image: ImageHandle,
    /// Null if nothing is being written.
    stream: StreamHandle,
    /// What `stream` writes, and how many bytes it still needs.
    path: String,
    left: u64,
    /// The file or disk to seal once it's committed.
    seal: Option<PathBuf>,
}

// SAFETY: CimFS doesn't tie its handles to threads, and every method that uses
// them borrows the writer mutably.
unsafe impl Send for ImageWriter {}

impl ImageWriter {
    fn open(folder: &Path, existing: Option<&str>, new: Option<&str>) -> Result<Self> {
        let folder_arg = WideArg::path(folder)?;
        let (existing_arg, new_arg) = (WideArg::optional(existing)?, WideArg::optional(new)?);
        let mut image = core::ptr::null_mut();
        // SAFETY: the strings are NUL-terminated or null and live across the
        // call, and `image` is a valid output.
        check(unsafe {
            CimCreateImage(
                folder_arg.as_ptr(),
                existing_arg.as_ptr(),
                new_arg.as_ptr(),
                &mut image,
            )
        }?)
        .map_err(|error| {
            let name = new.or(existing).unwrap_or_default();
            error.context(format_args!(
                "could not create the image {}",
                folder.join(name).display()
            ))
        })?;
        Ok(Self::from_handle(image))
    }

    /// Owns an open image.
    fn from_handle(image: ImageHandle) -> Self {
        Self {
            image,
            stream: core::ptr::null_mut(),
            path: String::new(),
            left: 0,
            seal: None,
        }
    }

    /// Creates the empty image `name`, such as `base.cim`, in `folder`. Fails
    /// with `ERROR_FILE_EXISTS` if there is an image with that name, which
    /// [`remove_image`] deletes.
    pub fn create(folder: &Path, name: &str) -> Result<Self> {
        Self::open(folder, None, Some(name))
    }

    /// Creates the image `name` in `folder` with everything that the image
    /// `parent` there has, to change from there. The new image needs the
    /// parent's files, which stay as they are. As for
    /// [`create`](Self::create), there must be no image `name` yet.
    pub fn fork(folder: &Path, parent: &str, name: &str) -> Result<Self> {
        Self::open(folder, Some(parent), Some(name))
    }

    /// Closes what was being written.
    fn close_stream(&mut self) -> Result<()> {
        if self.stream.is_null() {
            return Ok(());
        }
        let stream = std::mem::replace(&mut self.stream, core::ptr::null_mut());
        // SAFETY: the stream is open, and nothing uses it after this.
        unsafe { CimCloseStream(stream) }?;
        match std::mem::take(&mut self.left) {
            0 => Ok(()),
            left => Err(unexpected(format!(
                "{} still needs {left} bytes",
                self.path
            ))),
        }
    }

    fn create_entry(
        &mut self,
        path: &str,
        size: u64,
        info: &FileMetadata,
        kind: u32,
    ) -> Result<()> {
        self.close_stream()?;
        let mut attributes = info.attributes & !FILE_ATTRIBUTE_REPARSE_POINT;
        if !info.reparse_data.is_empty() {
            attributes |= FILE_ATTRIBUTE_REPARSE_POINT;
        }
        attributes = attributes & !FILE_ATTRIBUTE_DIRECTORY | kind;
        if attributes == 0 {
            attributes = FILE_ATTRIBUTE_NORMAL;
        }
        let descriptor = match info.security_descriptor.as_slice() {
            [] => &NO_ACCESS_CONTROL,
            descriptor => descriptor,
        };
        let pointer = |bytes: &[u8]| match bytes {
            [] => core::ptr::null(),
            bytes => bytes.as_ptr().cast(),
        };
        let metadata = CimfsFileMetadata {
            attributes,
            file_size: size as i64,
            creation_time: filetime(info.creation_time),
            last_write_time: filetime(info.last_write_time),
            change_time: filetime(info.change_time),
            last_access_time: filetime(info.last_access_time),
            security_descriptor: pointer(descriptor),
            security_descriptor_size: descriptor.len() as u32,
            reparse_data: pointer(&info.reparse_data),
            reparse_data_size: info.reparse_data.len() as u32,
            extended_attributes: pointer(&info.extended_attributes),
            extended_attributes_size: info.extended_attributes.len() as u32,
        };
        let path_arg = image_path(path)?;
        // SAFETY: the image is open; the path, the metadata and the buffers
        // it points to live across the call; `stream` is a valid output.
        check(unsafe {
            CimCreateFile(self.image, path_arg.as_ptr(), &metadata, &mut self.stream)
        }?)
        .map_err(|error| error.context(format_args!("could not add {path}")))?;
        path.clone_into(&mut self.path);
        self.left = size;
        Ok(())
    }

    /// Adds the file `path` of `size` bytes, to write after this call.
    /// Replaces a file that the parent image has there.
    pub fn add_file(&mut self, path: &str, size: u64, metadata: &FileMetadata) -> Result<()> {
        self.create_entry(path, size, metadata, 0)
    }

    /// Adds the folder `path`, or changes the metadata of one that is there.
    pub fn add_directory(&mut self, path: &str, metadata: &FileMetadata) -> Result<()> {
        self.create_entry(path, 0, metadata, FILE_ATTRIBUTE_DIRECTORY)
    }

    /// Adds an alternate data stream of `size` bytes, to write after this
    /// call. `path` is the file's and the stream's, such as
    /// `file.txt:name`.
    ///
    /// Windows Server 2025 mixes up the streams of a mounted file: after a
    /// program reads the file's contents, the alternate stream reads as the
    /// contents too, and the other way around.
    pub fn add_alternate_stream(&mut self, path: &str, size: u64) -> Result<()> {
        self.close_stream()?;
        // CimFS doesn't take the stream's type, which backup streams have.
        let path = path.strip_suffix(":$DATA").unwrap_or(path);
        let path_arg = image_path(path)?;
        // SAFETY: the image is open, the path lives across the call, and
        // `stream` is a valid output.
        check(unsafe {
            CimCreateAlternateStream(self.image, path_arg.as_ptr(), size, &mut self.stream)
        }?)
        .map_err(|error| error.context(format_args!("could not add {path}")))?;
        path.clone_into(&mut self.path);
        self.left = size;
        Ok(())
    }

    /// Adds `new`, another name of the file `existing`, which can be in the
    /// parent image.
    pub fn add_hard_link(&mut self, existing: &str, new: &str) -> Result<()> {
        self.close_stream()?;
        let (existing_arg, new_arg) = (image_path(existing)?, image_path(new)?);
        // SAFETY: the image is open and the paths live across the call.
        check(unsafe { CimCreateHardLink(self.image, new_arg.as_ptr(), existing_arg.as_ptr()) }?)
            .map_err(|error| error.context(format_args!("could not link {new} to {existing}")))
    }

    /// Removes a file, or a folder with everything in it.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        self.close_stream()?;
        let path_arg = image_path(path)?;
        // SAFETY: the image is open and the path lives across the call.
        check(unsafe { CimDeletePath(self.image, path_arg.as_ptr()) }?)
            .map_err(|error| error.context(format_args!("could not remove {path}")))
    }

    /// Adds `new`, another name of the file `existing`, which is in one of
    /// the images below this one once a [`BlockImage`] is merged. Whether
    /// it's there is only checked then.
    pub fn add_merge_link(&mut self, existing: &str, new: &str) -> Result<()> {
        self.close_stream()?;
        let (existing_arg, new_arg) = (image_path(existing)?, image_path(new)?);
        // SAFETY: the image is open and the paths live across the call.
        check(unsafe { CimCreateMergeLink(self.image, new_arg.as_ptr(), existing_arg.as_ptr()) }?)
            .map_err(|error| error.context(format_args!("could not link {new} to {existing}")))
    }

    /// Hides the file or folder `path` of the images below this one once a
    /// [`BlockImage`] is merged. [`remove`](Self::remove) is for what this
    /// image or its parent has.
    pub fn add_tombstone(&mut self, path: &str) -> Result<()> {
        self.close_stream()?;
        let path_arg = image_path(path)?;
        // SAFETY: the image is open and the path lives across the call.
        check(unsafe { CimTombstoneFile(self.image, path_arg.as_ptr()) }?)
            .map_err(|error| error.context(format_args!("could not hide {path}")))
    }

    /// Finishes the image, which exists from then on.
    pub fn commit(mut self) -> Result<()> {
        self.close_stream()?;
        // SAFETY: the image is open.
        check(unsafe { CimCommitImage(self.image) }?)?;
        let seal = self.seal.take();
        drop(self);
        seal.map_or(Ok(()), |path| block::seal(&path))
    }
}

impl io::Write for ImageWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let invalid = |what| Err(io::Error::new(io::ErrorKind::InvalidInput, what));
        if self.stream.is_null() {
            return invalid("there is no file to write to".to_owned());
        }
        if bytes.len() as u64 > self.left {
            return invalid(format!("more bytes than {} was added with", self.path));
        }
        let size = u32::try_from(bytes.len()).unwrap_or(1 << 30);
        // SAFETY: the stream is open, and `size` bytes of the buffer are
        // readable.
        let written = unsafe { CimWriteStream(self.stream, bytes.as_ptr().cast(), size) };
        written.and_then(check).map_err(io::Error::from)?;
        self.left -= u64::from(size);
        Ok(size as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ImageWriter {
    fn drop(&mut self) {
        let _ = self.close_stream();
        // SAFETY: the image is open, and nothing uses it after this.
        let _ = unsafe { CimCloseImage(self.image) };
    }
}

/// An image mounted as a volume. Dropping it dismounts the volume, ignoring
/// errors; call [`dismount`](Self::dismount) to see them.
///
/// The image stays mounted if the program is killed. To find it again, mount
/// it with [`mount_with_id`](Self::mount_with_id) and an ID that is the same
/// in the next run, and take it over there with
/// [`from_volume_id`](Self::from_volume_id).
#[derive(Debug)]
#[must_use = "dropping it dismounts the image"]
pub struct MountedImage {
    /// `None` once dismounted.
    volume: Option<Guid>,
    path: PathBuf,
}

impl MountedImage {
    /// Mounts the image `name` in `folder`.
    pub fn mount(folder: &Path, name: &str) -> Result<Self> {
        Self::mount_with_id(folder, name, Guid::new()?)
    }

    /// Mounts the image `name` in `folder`, as a volume with the ID
    /// `volume`.
    pub fn mount_with_id(folder: &Path, name: &str, volume: Guid) -> Result<Self> {
        let (folder_arg, name_arg) = (WideArg::path(folder)?, WideArg::new(name)?);
        // SAFETY: the strings and the ID live across the call.
        check(unsafe {
            CimMountImage(folder_arg.as_ptr(), name_arg.as_ptr(), 0, raw_guid(&volume))
        }?)
        .map_err(|error| {
            error.context(format_args!(
                "could not mount {}",
                folder.join(name).display()
            ))
        })?;
        Ok(Self::from_volume_id(volume))
    }

    /// Takes over the volume `volume`, which an image is mounted as, such as
    /// one from [`into_volume_id`](Self::into_volume_id).
    pub fn from_volume_id(volume: Guid) -> Self {
        Self {
            volume: Some(volume),
            path: PathBuf::from(format!(r"\\?\Volume{{{volume}}}\")),
        }
    }

    /// Leaves the image mounted, and returns its volume's ID.
    pub fn into_volume_id(mut self) -> Guid {
        self.volume.take().expect("only dismounting takes it")
    }

    /// The volume's ID.
    pub fn volume_id(&self) -> Guid {
        self.volume.expect("only dismounting takes it")
    }

    /// The volume, `\\?\Volume{...}\`.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Dismounts the volume.
    ///
    /// On Windows Server 2022, the image's files stay in use for about a
    /// second if this program just read from the volume, and sometimes for
    /// good if it mounts and reads the image again meanwhile. Then only
    /// [`remove_image`] fails. What containers read doesn't matter.
    pub fn dismount(mut self) -> Result<()> {
        self.dismount_inner()
    }

    fn dismount_inner(&mut self) -> Result<()> {
        let Some(volume) = self.volume.take() else {
            return Ok(());
        };
        // SAFETY: the ID lives across the call.
        check(unsafe { CimDismountImage(raw_guid(&volume)) }?)
    }
}

impl Drop for MountedImage {
    fn drop(&mut self) {
        let _ = self.dismount_inner();
    }
}

/// The files next to a `.cim` file that hold its contents, from its header:
/// the ID of its set of regions, and how many there are.
fn content_files(header: &[u8]) -> Option<Vec<String>> {
    let header = header.get(..52)?;
    if &header[..8] != b"cimfile0" {
        return None;
    }
    let number = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
    let id = Guid::from_fields(
        u32::from_le_bytes(header[32..36].try_into().expect("4 bytes")),
        number(36),
        number(38),
        header[40..48].try_into().expect("8 bytes"),
    );
    let files = (0..number(48))
        .flat_map(|region| ["region", "objectid"].map(|kind| format!("{kind}_{id}_{region}")));
    Some(files.collect())
}

/// Deletes the image `name` in `folder`. Images forked from it stop working.
///
/// Windows Server 2022 can use an image for a moment after it was dismounted,
/// see [`MountedImage::dismount`]. This waits for that, but not for an image
/// that is mounted.
pub fn remove_image(folder: &Path, name: &str) -> Result<()> {
    let path = folder.join(name);
    let error = |error| io_error(error, format!("could not remove {}", path.display()));
    let header = std::fs::read(&path).map_err(error)?;
    let files = content_files(&header)
        .ok_or_else(|| invalid(format!("{} is not an image", path.display())))?;
    let deadline = Instant::now() + DISMOUNTED_WITHIN;
    for file in files {
        match remove_file(&folder.join(file), deadline) {
            Err(failed) if failed.kind() != io::ErrorKind::NotFound => return Err(error(failed)),
            _ => {}
        }
    }
    remove_file(&path, deadline).map_err(error)
}

/// How long [`remove_image`] waits for a dismounted image. It took up to 1.3
/// seconds.
const DISMOUNTED_WITHIN: Duration = Duration::from_secs(3);

/// Deletes the file `path`. While it is in use, this tries again until
/// `deadline`.
fn remove_file(path: &Path, deadline: Instant) -> io::Result<()> {
    loop {
        match std::fs::remove_file(path) {
            Err(error)
                if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_files_of_an_image() {
        let mut header = b"cimfile0".to_vec();
        header.resize(32, 0);
        header.extend([0x78, 0x56, 0x34, 0x12, 0x02, 0x01, 0x04, 0x03]);
        header.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        header.extend([2, 0, 0, 0]);
        let files = content_files(&header).unwrap();
        assert_eq!(files.len(), 4);
        let expected = "region_12345678-0102-0304-0102-030405060708_0";
        assert!(files[0].eq_ignore_ascii_case(expected), "{files:?}");
        assert!(content_files(b"cimfile0").is_none());
    }

    #[test]
    fn converts_times() {
        let time = filetime(Some(UNIX_EPOCH));
        let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        assert_eq!(ticks, UNIX_EPOCH_SECONDS * 10_000_000);
        assert_eq!(system_time(ticks as i64), UNIX_EPOCH);
    }
}
