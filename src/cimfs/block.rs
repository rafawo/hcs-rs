// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Images in one file or on one disk, which can be merged and verified.

use std::fs::File;
use std::path::{Path, PathBuf};

use winerror_rs::{Error, Result};
use winutils_rs::guid::Guid;

use super::ffi::*;
use super::{ImageWriter, MountedImage};
use crate::error::{invalid, io_error, unexpected};
use crate::ffi::{WideArg, check, raw_guid};
use crate::layers::linux::vhd;

const CREATE_ON_DEVICE: u32 = 0x4;
const CREATE_IN_FILE: u32 = 0x8;
/// The same contents always give the same image.
const CREATE_CONSISTENT: u32 = 0x10;
const CREATE_VERIFIED: u32 = 0x40;

const MERGE_FILES: u32 = 0x1;
const MERGE_DEVICES: u32 = 0x2;
const MERGE_VERIFIED: u32 = 0x4;

const MOUNT_DEVICE: u32 = 0x10;
const MOUNT_FILE: u32 = 0x20;

/// The hash that a verified image's contents are checked against, a SHA-256.
pub type RootHash = [u8; 32];

/// Room for the largest hash that CimFS has, a SHA-512. It writes the hash of
/// an image without asking for how much room there is.
const LARGEST_HASH: usize = 64;

/// How to mount a [`BlockImage`]. [`BlockImage::mount`] uses the defaults.
#[derive(Debug, Clone, Default)]
#[must_use = "options do nothing until `mount` is called"]
pub struct MountOptions {
    sources: Vec<BlockImage>,
    hash: Option<RootHash>,
    volume: Option<Guid>,
}

impl MountOptions {
    /// The defaults: an image that is neither merged nor verified, as a
    /// volume with a new ID.
    pub fn new() -> Self {
        Self::default()
    }

    /// What the image was [merged](BlockImage::merge) from, in the same
    /// order.
    pub fn sources(mut self, sources: &[BlockImage]) -> Self {
        self.sources = sources.to_vec();
        self
    }

    /// The image's own [hash](BlockImage::root_hash), for one that is
    /// verified. Reading contents that don't match it fails.
    pub fn hash(mut self, hash: RootHash) -> Self {
        self.hash = Some(hash);
        self
    }

    /// The ID that the volume gets.
    pub fn volume(mut self, id: Guid) -> Self {
        self.volume = Some(id);
        self
    }

    /// Mounts `image`.
    pub fn mount(&self, image: &BlockImage) -> Result<MountedImage> {
        let merged = !self.sources.is_empty();
        if merged {
            image.check_sources(&self.sources)?;
        }
        let volume = self.volume.map_or_else(Guid::new, Ok)?;
        // A merged image comes before those it was merged from.
        let strings: Vec<_> = std::iter::once(image)
            .chain(&self.sources)
            .map(|image| Ok((WideArg::path(&image.path)?, WideArg::new(&image.name)?)))
            .collect::<Result<_>>()?;
        let paths: Vec<_> = strings
            .iter()
            .map(|(folder, name)| CimfsImagePath {
                folder: folder.as_ptr(),
                name: name.as_ptr(),
            })
            .collect();
        let (first, count) = (&paths[0], paths.len() as u32);
        let flags = match image.storage {
            Storage::File => MOUNT_FILE,
            Storage::Device => MOUNT_DEVICE,
        };
        let id = raw_guid(&volume);
        const HASH_SIZE: u16 = size_of::<RootHash>() as u16;
        // SAFETY: `paths` has `count` entries, whose strings live across the
        // call, as do the ID and the hash, of the size given.
        let mounted = unsafe {
            match (merged, &self.hash) {
                (false, None) => CimMountImage(first.folder, first.name, flags, id),
                (false, Some(hash)) => CimMountVerifiedImage(
                    first.folder,
                    first.name,
                    flags,
                    id,
                    HASH_SIZE,
                    hash.as_ptr(),
                ),
                (true, None) => CimMergeMountImage(count, paths.as_ptr(), flags, id),
                (true, Some(hash)) => CimMergeMountVerifiedImage(
                    count,
                    paths.as_ptr(),
                    flags,
                    id,
                    HASH_SIZE,
                    hash.as_ptr(),
                ),
            }
        };
        mounted.and_then(check).map_err(image.error("mount"))?;
        Ok(MountedImage::from_volume_id(volume))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    File,
    Device,
}

/// A block image: one that is in a single file or on a disk, instead of a
/// `.cim` file with others next to it. Images that were written on their own
/// can be merged, so the layers of a container don't need their parents until
/// it runs.
///
/// Needs a Windows build that is newer than Windows Server 2025 (hcsshim asks
/// for 27766, and for 27800 to verify images). Elsewhere the functions here
/// return an error.
///
/// **Not tested on such a Windows yet.** This does what
/// [hcsshim](https://github.com/microsoft/hcsshim) does.
///
/// ```no_run
/// # fn main() -> hcs_rs::Result<()> {
/// use hcs_rs::cimfs::{BlockImage, FileMetadata, MountOptions};
///
/// std::fs::create_dir_all(r"C:\images")?;
/// let base = BlockImage::file(r"C:\images\base.bcim", "base.cim");
/// let mut image = base.create()?;
/// image.add_directory("docs", &FileMetadata::default())?;
/// image.commit()?;
///
/// let top = BlockImage::file(r"C:\images\top.bcim", "top.cim");
/// let mut image = top.create()?;
/// image.add_tombstone("docs")?;
/// image.commit()?;
///
/// let merged = BlockImage::file(r"C:\images\merged.bcim", "merged.cim");
/// let sources = [top, base];
/// merged.merge(&sources)?;
/// let mounted = MountOptions::new().sources(&sources).mount(&merged)?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockImage {
    storage: Storage,
    path: PathBuf,
    name: String,
}

impl BlockImage {
    /// The image `name`, such as `layer.cim`, in the file `path`.
    pub fn file(path: impl Into<PathBuf>, name: &str) -> Self {
        Self::new(Storage::File, path.into(), name)
    }

    /// The image `name`, such as `layer.cim`, on the disk or volume `path`,
    /// such as `\\.\PhysicalDrive3`, which has no other file system.
    pub fn device(path: impl Into<PathBuf>, name: &str) -> Self {
        Self::new(Storage::Device, path.into(), name)
    }

    fn new(storage: Storage, path: PathBuf, name: &str) -> Self {
        // CimFS doesn't take a backslash at the end.
        let path = match path.to_str().map(|text| text.trim_end_matches('\\')) {
            Some(text) => PathBuf::from(text),
            None => path,
        };
        Self {
            storage,
            path,
            name: name.to_owned(),
        }
    }

    /// The file or disk.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The image's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the image is in a file, and not on a disk.
    pub(crate) fn is_in_file(&self) -> bool {
        self.storage == Storage::File
    }

    fn error(&self, what: &str) -> impl FnOnce(Error) -> Error {
        let what = format!(
            "could not {what} the image {} in {}",
            self.name,
            self.path.display()
        );
        move |error| error.context(what)
    }

    fn create_with(&self, flags: u32) -> Result<ImageWriter> {
        if self.path.as_os_str().is_empty() || self.name.is_empty() {
            return Err(invalid("a block image needs a path and a name"));
        }
        let flags = flags
            | CREATE_CONSISTENT
            | match self.storage {
                Storage::File => CREATE_IN_FILE,
                Storage::Device => CREATE_ON_DEVICE,
            };
        let (path, name) = (WideArg::path(&self.path)?, WideArg::new(&self.name)?);
        let mut image = core::ptr::null_mut();
        // SAFETY: the strings live across the call, the image forks none,
        // and `image` is a valid output.
        let created = unsafe {
            CimCreateImage2(
                path.as_ptr(),
                flags,
                core::ptr::null(),
                name.as_ptr(),
                &mut image,
            )
        };
        created.and_then(check).map_err(self.error("create"))?;
        let mut writer = ImageWriter::from_handle(image);
        if flags & CREATE_VERIFIED != 0 {
            writer.seal = Some(self.path.clone());
        }
        Ok(writer)
    }

    /// Creates the image, empty. The same contents with the same
    /// [metadata](super::FileMetadata) always give the same image.
    pub fn create(&self) -> Result<ImageWriter> {
        self.create_with(0)
    }

    /// Creates the image, empty, as one whose contents are verified when they
    /// are read. [`ImageWriter::commit`] seals it, and
    /// [`root_hash`](Self::root_hash) then says what to verify it with.
    pub fn create_verified(&self) -> Result<ImageWriter> {
        self.create_with(CREATE_VERIFIED)
    }

    /// Checks that `sources` can be merged into this image.
    fn check_sources(&self, sources: &[Self]) -> Result<()> {
        if sources.len() < 2 {
            return Err(invalid("merging takes two images or more"));
        }
        self.check_storage(sources)
    }

    /// Checks that `others` are in files if this image is, or on disks if it
    /// is on one, without which they can't be merged.
    pub(crate) fn check_storage(&self, others: &[Self]) -> Result<()> {
        match others.iter().find(|image| image.storage != self.storage) {
            Some(image) => Err(invalid(format!(
                "{} and {} must both be files or both be disks",
                image.path.display(),
                self.path.display()
            ))),
            None => Ok(()),
        }
    }

    fn merge_with(&self, sources: &[Self], create: u32, merge: u32) -> Result<()> {
        self.check_sources(sources)?;
        let flags = merge
            | match self.storage {
                Storage::File => MERGE_FILES,
                Storage::Device => MERGE_DEVICES,
            };
        let writer = self.create_with(create)?;
        for source in sources {
            let path = WideArg::path(&source.path.join(&source.name))?;
            // SAFETY: the image is open and the path lives across the call.
            let added = unsafe { CimAddFsToMergedImage2(writer.image, path.as_ptr(), flags) };
            added.and_then(check).map_err(source.error("merge"))?;
        }
        writer.commit()
    }

    /// Creates the image from two or more others, the topmost first: what is
    /// in one hides what the ones after it have there. Only their metadata is
    /// copied, so [mounting](MountOptions::sources) it needs them too. If this
    /// fails, delete the image's file.
    pub fn merge(&self, sources: &[Self]) -> Result<()> {
        self.merge_with(sources, 0, 0)
    }

    /// Like [`merge`](Self::merge), for images from
    /// [`create_verified`](Self::create_verified). The new one is verified
    /// too.
    pub fn merge_verified(&self, sources: &[Self]) -> Result<()> {
        self.merge_with(sources, CREATE_VERIFIED, MERGE_VERIFIED)
    }

    /// Makes the file of the complete image a virtual disk as well, a VHD of a
    /// fixed size, for a VM that mounts it itself. [A confidential Windows
    /// VM](crate::utility_vm::confidential#containers-in-a-windows-vm) does.
    ///
    /// It gets a footer of 512 bytes, unless it has one. As hcsshim says, that
    /// changes neither the image nor its root hash.
    pub fn append_vhd_footer(&self) -> Result<()> {
        if !self.is_in_file() {
            return Err(invalid(format!("{} is a disk", self.path.display())));
        }
        let file = File::options().read(true).write(true).open(&self.path);
        file.and_then(vhd::append_footer)
            .map_err(|error| io_error(error, self.path.display()))
    }

    /// Mounts the image. One that is merged or verified needs
    /// [`MountOptions`].
    pub fn mount(&self) -> Result<MountedImage> {
        MountOptions::new().mount(self)
    }

    /// The root hash of an image from
    /// [`create_verified`](Self::create_verified) or
    /// [`merge_verified`](Self::merge_verified).
    pub fn root_hash(&self) -> Result<RootHash> {
        let path = WideArg::path(&self.path)?;
        let mut hash = [0; LARGEST_HASH];
        let (mut sealed, mut hash_size) = (0, 0);
        let (mut signature_size, mut header_size) = (0, 0);
        // SAFETY: the path lives across the call, and the outputs are valid,
        // with room for any hash. A null signature isn't written.
        let read = unsafe {
            CimGetVerificationInformation(
                path.as_ptr(),
                &mut sealed,
                &mut hash_size,
                &mut signature_size,
                &mut header_size,
                hash.as_mut_ptr(),
                core::ptr::null_mut(),
            )
        };
        read.and_then(check)
            .map_err(self.error("get the hash of"))?;
        if sealed == 0 {
            return Err(invalid(format!("{} isn't sealed", self.path.display())));
        }
        if hash_size != size_of::<RootHash>() as u64 {
            return Err(unexpected(format!(
                "the hash of {} has {hash_size} bytes instead of 32",
                self.path.display()
            )));
        }
        Ok(*hash.first_chunk().expect("32 of 64 bytes"))
    }
}

/// Ends the changes to the verified images in `path`, and writes their hash.
pub(super) fn seal(path: &Path) -> Result<()> {
    let path_arg = WideArg::path(path)?;
    let mut hash = [0; LARGEST_HASH];
    let (mut hash_size, mut header_size) = (0, 0);
    // SAFETY: the path lives across the call, and the outputs are valid, with
    // room for any hash.
    check(unsafe {
        CimSealImage(
            path_arg.as_ptr(),
            &mut hash_size,
            &mut header_size,
            hash.as_mut_ptr(),
        )
    }?)
    .map_err(|error| error.context(format_args!("could not seal {}", path.display())))
}
