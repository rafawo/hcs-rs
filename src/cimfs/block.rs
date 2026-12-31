// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Images in one file or on one disk, which can be merged and verified.

use std::path::{Path, PathBuf};

use winerror_rs::{Error, Result, codes};
use winutils_rs::guid::Guid;

use super::ffi::*;
use super::{ImageWriter, MountedImage, native};
use crate::ffi::{WideArg, check};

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

/// The hash that a verified image's contents are checked against.
pub type RootHash = [u8; 32];

/// How to mount a [`BlockImage`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MountOptions<'a> {
    /// What the image was [merged](BlockImage::merge) from, in the same
    /// order. Empty for one that wasn't merged.
    pub sources: &'a [BlockImage],
    /// The image's own [hash](BlockImage::root_hash). Reading contents that
    /// don't match it fails.
    pub hash: Option<&'a RootHash>,
    /// The ID that the volume gets, instead of a new one.
    pub volume: Option<Guid>,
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
/// # fn main() -> winerror_rs::Result<()> {
/// use hcs_rs::cimfs::{BlockImage, FileMetadata, MountOptions};
///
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
/// let mounted = merged.mount_with(&MountOptions {
///     sources: &sources,
///     ..MountOptions::default()
/// })?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockImage {
    storage: Storage,
    path: PathBuf,
    name: String,
}

fn invalid<T>(detail: impl Into<String>) -> Result<T> {
    Err(Error::with_detail(codes::E_INVALIDARG, detail.into()))
}

impl BlockImage {
    /// The image `name`, such as `layer.cim`, in the file `path`.
    pub fn file(path: impl Into<PathBuf>, name: &str) -> Self {
        Self::new(Storage::File, path.into(), name)
    }

    /// The image `name`, such as `layer.cim`, on the disk or volume `path`,
    /// which has no other file system.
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

    fn error(&self, what: &str) -> impl FnOnce(Error) -> Error {
        let detail = format!(
            "could not {what} the image {} in {}",
            self.name,
            self.path.display()
        );
        move |error| match error.detail() {
            // The function is missing.
            Some(_) => error,
            None => error.set_detail(detail),
        }
    }

    fn create_with(&self, flags: u32) -> Result<ImageWriter> {
        if self.path.as_os_str().is_empty() || self.name.is_empty() {
            return invalid("a block image needs a path and a name");
        }
        let flags = flags
            | CREATE_CONSISTENT
            | match self.storage {
                Storage::File => CREATE_IN_FILE,
                Storage::Device => CREATE_ON_DEVICE,
            };
        let (path, name) = (WideArg::path(&self.path), WideArg::new(&self.name));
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

    /// Creates the image, empty. The same contents always give the same
    /// image.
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
            return invalid("merging takes two images or more");
        }
        match sources.iter().find(|image| image.storage != self.storage) {
            Some(image) => invalid(format!(
                "{} and {} must both be files or both be disks",
                image.path.display(),
                self.path.display()
            )),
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
            let path = WideArg::path(&source.path.join(&source.name));
            // SAFETY: the image is open and the path lives across the call.
            let added = unsafe { CimAddFsToMergedImage2(writer.image, path.as_ptr(), flags) };
            added.and_then(check).map_err(source.error("merge"))?;
        }
        writer.commit()
    }

    /// Creates the image from two or more others, the topmost first: what is
    /// in one hides what the ones after it have there. Only their metadata is
    /// copied, so [mounting](MountOptions::sources) it needs them too.
    pub fn merge(&self, sources: &[Self]) -> Result<()> {
        self.merge_with(sources, 0, 0)
    }

    /// Like [`merge`](Self::merge), for images from
    /// [`create_verified`](Self::create_verified). The new one is verified
    /// too.
    pub fn merge_verified(&self, sources: &[Self]) -> Result<()> {
        self.merge_with(sources, CREATE_VERIFIED, MERGE_VERIFIED)
    }

    /// Mounts the image, which isn't a merged one, without verifying it.
    pub fn mount(&self) -> Result<MountedImage> {
        self.mount_with(&MountOptions::default())
    }

    /// Mounts the image as `options` say.
    pub fn mount_with(&self, options: &MountOptions<'_>) -> Result<MountedImage> {
        let merged = !options.sources.is_empty();
        if merged {
            self.check_sources(options.sources)?;
        }
        let volume = options.volume.map_or_else(Guid::new, Ok)?;
        // A merged image comes before those it was merged from.
        let strings: Vec<_> = std::iter::once(self)
            .chain(options.sources)
            .map(|image| (WideArg::path(&image.path), WideArg::new(&image.name)))
            .collect();
        let paths: Vec<_> = strings
            .iter()
            .map(|(folder, name)| CimfsImagePath {
                folder: folder.as_ptr(),
                name: name.as_ptr(),
            })
            .collect();
        let (first, count) = (&paths[0], paths.len() as u32);
        let flags = match self.storage {
            Storage::File => MOUNT_FILE,
            Storage::Device => MOUNT_DEVICE,
        };
        let id = &native(volume);
        const HASH_SIZE: u16 = size_of::<RootHash>() as u16;
        // SAFETY: `paths` has `count` entries, whose strings live across the
        // call, as do the ID and the hash, of the size given.
        let mounted = unsafe {
            match (merged, options.hash) {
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
        mounted.and_then(check).map_err(self.error("mount"))?;
        Ok(MountedImage::from_volume_id(volume))
    }

    /// The root hash of an image from
    /// [`create_verified`](Self::create_verified) or
    /// [`merge_verified`](Self::merge_verified).
    pub fn root_hash(&self) -> Result<RootHash> {
        let path = WideArg::path(&self.path);
        let mut hash = RootHash::default();
        let (mut sealed, mut hash_size) = (0, 0);
        let (mut signature_size, mut header_size) = (0, 0);
        // SAFETY: the path lives across the call, and the outputs are valid.
        // CimFS's hashes are SHA-256, which `hash` has room for. A null
        // signature isn't written.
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
        check_hash_size(hash_size)?;
        if sealed == 0 {
            return invalid(format!("{} isn't sealed", self.path.display()));
        }
        Ok(hash)
    }
}

fn check_hash_size(size: u64) -> Result<()> {
    if size == size_of::<RootHash>() as u64 {
        return Ok(());
    }
    Err(Error::with_detail(
        codes::E_UNEXPECTED,
        format!("the hash has {size} bytes instead of 32"),
    ))
}

/// Ends the changes to the verified images in `path`, and writes their hash.
pub(super) fn seal(path: &Path) -> Result<()> {
    let path_arg = WideArg::path(path);
    let mut hash = RootHash::default();
    let (mut hash_size, mut header_size) = (0, 0);
    // SAFETY: the path lives across the call, and the outputs are valid.
    // CimFS's hashes are SHA-256, which `hash` has room for.
    check(unsafe {
        CimSealImage(
            path_arg.as_ptr(),
            &mut hash_size,
            &mut header_size,
            hash.as_mut_ptr(),
        )
    }?)
    .map_err(|error| error.set_detail(format!("could not seal {}", path.display())))?;
    check_hash_size(hash_size)
}
