// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Windows layers in [CimFS](crate::cimfs) images, which import faster than
//! folders do and need no copy of the parent's files.
//!
//! Each layer is an image in the same folder, forked from its parent's, so
//! the topmost one has everything. To run a container, mount that one and
//! put a sandbox on it:
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
//! use std::fs::File;
//! use std::path::Path;
//!
//! use hcs_rs::cimfs::MountedImage;
//! use hcs_rs::layers::cim;
//! use hcs_rs::storage::Sandbox;
//!
//! let images = Path::new(r"C:\images");
//! let archive = File::open(r"C:\downloads\nanoserver-layer.tar.gz").unwrap();
//! cim::import_layer(images, "nanoserver.cim", None, archive)?;
//!
//! let image = MountedImage::mount(images, "nanoserver.cim")?;
//! let sandbox = Sandbox::create_blank(Path::new(r"C:\containers\one.vhdx"), 20 << 30)?;
//! let mounted = sandbox.mount(&cim::layer_data(&image))?;
//! # Ok(())
//! # }
//! ```
//!
//! Needs a Windows that has CimFS, see [`cimfs`](crate::cimfs). Utility VMs
//! can't boot from these layers. What such a container changed can't become a
//! layer, as [`export_sandbox`](super::export_sandbox) only takes parents that
//! are folders.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write as _};
use std::path::Path;
use std::rc::Rc;

use windows_sys::Wdk::System::OfflineRegistry::ORHKEY;
use windows_sys::Win32::Foundation::WIN32_ERROR;
use windows_sys::Win32::Storage::FileSystem::{COPY_FILE_NO_BUFFERING, CopyFileExW};
use windows_sys::core::PCWSTR;
use winerror_rs::{Error, Result, codes};

use super::import::{ImportedLayer, Staging, io_error};
use super::unpack::{NewFile, Output, Target, unpack};
use crate::cimfs::{
    BlockImage, FileMetadata, ImageWriter, MountOptions, MountedImage, system_time,
};
use crate::dll::{Dll, dll_functions};
use crate::error::{check_win32, invalid, is_not_found};
use crate::ffi::WideArg;
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::layer_management::{FileSystemFilterType, LayerData};
use crate::storage;

static OFFREG: Dll = Dll::new("offreg.dll", "Windows");

dll_functions! {
    OFFREG from windows_sys::Wdk::System::OfflineRegistry;

    fn OROpenHive(path: PCWSTR, hive: *mut ORHKEY) -> WIN32_ERROR;
    fn ORMergeHives(hives: *const ORHKEY, count: u32, merged: *mut ORHKEY) -> WIN32_ERROR;
    fn ORSaveHive(hive: ORHKEY, path: PCWSTR, major: u32, minor: u32) -> WIN32_ERROR;
    fn ORCloseHive(hive: ORHKEY) -> WIN32_ERROR;
}

/// Registry hives: the file in `Files\Windows\System32\config`, and the
/// start of its names in `Hives`.
const HIVES: [(&str, &str); 5] = [
    ("SYSTEM", "SYSTEM"),
    ("SOFTWARE", "SOFTWARE"),
    ("SAM", "SAM"),
    ("SECURITY", "SECURITY"),
    ("DEFAULT", "DEFAULTUSER"),
];

/// Where a base layer has the registry hive `file`.
fn hive_path(file: &str) -> String {
    format!(r"Files\Windows\System32\config\{file}")
}

/// A registry hive in a file, not loaded in the registry.
struct Hive(ORHKEY);

impl Hive {
    fn open(path: &Path) -> Result<Self> {
        let path_arg = WideArg::path(path)?;
        let mut hive = core::ptr::null_mut();
        // SAFETY: the path lives across the call and `hive` is a valid output.
        let code = unsafe { OROpenHive(path_arg.as_ptr(), &mut hive) }?;
        check_win32(code, || {
            format!("could not open the hive {}", path.display())
        })?;
        Ok(Self(hive))
    }

    /// This hive with the changes in `delta`.
    fn merge(&self, delta: &Self) -> Result<Self> {
        let hives = [self.0, delta.0];
        let mut merged = core::ptr::null_mut();
        // SAFETY: both hives are open and `merged` is a valid output.
        let code = unsafe { ORMergeHives(hives.as_ptr(), 2, &mut merged) }?;
        check_win32(code, || "could not merge registry hives".to_owned())?;
        Ok(Self(merged))
    }

    fn save(&self, path: &Path) -> Result<()> {
        let path_arg = WideArg::path(path)?;
        // SAFETY: the hive is open and the path lives across the call.
        let code = unsafe { ORSaveHive(self.0, path_arg.as_ptr(), 10, 0) }?;
        check_win32(code, || {
            format!("could not save the hive {}", path.display())
        })
    }
}

impl Drop for Hive {
    fn drop(&mut self) {
        // SAFETY: the hive is open, and nothing uses it after this.
        let _ = unsafe { ORCloseHive(self.0) };
    }
}

/// What a layer is on top of.
enum Parent<'a> {
    None,
    /// The image `name` in `folder`, which this one is forked from.
    Forked {
        folder: &'a Path,
        name: &'a str,
    },
    /// Images to merge with this one later, the topmost first, and how each
    /// of them is mounted.
    Merged(Vec<(&'a BlockImage, MountOptions)>),
}

/// A layer that is written to an image.
struct CimLayer<'a> {
    image: Rc<RefCell<ImageWriter>>,
    staging: Staging,
    parent: Parent<'a>,
    /// Lowercase names of the entries added so far.
    added: HashSet<String>,
    /// Which of `HIVES` the layer changes.
    deltas: Vec<&'static str>,
    /// Links to add once it's known which files the layer has itself, as
    /// target and new name.
    links: Vec<(String, String)>,
}

impl Target for CimLayer<'_> {
    fn create(&mut self, file: &NewFile<'_>) -> Result<Option<Output>> {
        let name = file.components.join("\\");
        if !file.reparse_data.is_empty() {
            self.refuse_hive(&name)?;
        }
        self.added.insert(name.to_lowercase());
        let time = |time| Some(system_time(time));
        let metadata = FileMetadata {
            attributes: file.info.attributes,
            creation_time: time(file.info.creation_time),
            last_write_time: time(file.info.last_write_time),
            change_time: time(file.info.change_time),
            last_access_time: time(file.info.last_access_time),
            security_descriptor: file.security_descriptor.to_vec(),
            extended_attributes: file.extended_attributes.to_vec(),
            reparse_data: file.reparse_data.to_vec(),
        };
        let mut image = self.image.borrow_mut();
        if file.info.is_dir() {
            image.add_directory(&name, &metadata)?;
        } else {
            image.add_file(&name, file.size, &metadata)?;
        }
        drop(image);

        // A copy of the registry's changes, to merge with the parent's.
        let delta = HIVES.iter().find(|(_, hive)| {
            self.has_parent() && name.eq_ignore_ascii_case(&format!(r"Hives\{hive}_DELTA"))
        });
        let copy = match delta {
            Some((_, hive)) => {
                self.deltas.push(hive);
                let path = self.staging.path.join(format!("{hive}_DELTA"));
                Some(File::create(&path).map_err(|error| io_error(error, &path))?)
            }
            None => None,
        };
        Ok(Some(Output::Image {
            image: self.image.clone(),
            name,
            copy,
        }))
    }

    fn link(&mut self, name: &[&str], target: &[&str]) -> Result<()> {
        let (name, target) = (name.join("\\"), target.join("\\"));
        self.refuse_hive(&name)?;
        if let Parent::Merged(_) = self.parent {
            self.links.push((target, name));
            return Ok(());
        }
        self.added.insert(name.to_lowercase());
        self.image.borrow_mut().add_hard_link(&target, &name)
    }

    fn delete(&mut self, components: &[&str]) -> Result<()> {
        let name = components.join("\\");
        match self.parent {
            Parent::None => {
                return Err(invalid(format!(
                    "{name}: a base layer can't delete files from a parent"
                )));
            }
            Parent::Merged(_) => return self.image.borrow_mut().add_tombstone(&name),
            Parent::Forked { .. } => {}
        }
        match self.image.borrow_mut().remove(&name) {
            Err(error) if is_not_found(&error) => Ok(()),
            result => result,
        }
    }
}

/// The metadata of what the import adds itself. Its times are always the
/// same, so that the same layer gives the same image. On Windows Server 2022,
/// the merged registry files still have the time of the import in them.
fn added_metadata() -> FileMetadata {
    let time = Some(system_time(0));
    FileMetadata {
        creation_time: time,
        last_write_time: time,
        change_time: time,
        last_access_time: time,
        ..FileMetadata::default()
    }
}

/// Copies a file of a mounted image, past the cache: Windows Server 2022 would
/// keep the image in use for a while after it's dismounted.
fn copy_uncached(from: &Path, to: &Path) -> Result<()> {
    let (from_arg, to_arg) = (WideArg::path(from)?, WideArg::path(to)?);
    // SAFETY: the paths live across the call, and there is no callback.
    let copied = unsafe {
        CopyFileExW(
            from_arg.as_ptr(),
            to_arg.as_ptr(),
            None,
            core::ptr::null(),
            core::ptr::null_mut(),
            COPY_FILE_NO_BUFFERING,
        )
    };
    match copied {
        0 => Err(Error::from_last_error().context(from.display())),
        _ => Ok(()),
    }
}

/// The registry hive `name` of the layers in `images`, the topmost first.
/// Only the layers that change a hive have one.
fn copy_hive(images: &[MountedImage], name: &str, to: &Path) -> Result<()> {
    for image in images {
        // Anybody can have made the image, and copying follows links.
        storage::refuse_link(&image.path().join("Hives"))?;
        let hive = image.path().join("Hives").join(name);
        storage::refuse_link(&hive)?;
        match copy_uncached(&hive, to) {
            Err(error) if is_not_found(&error) => {}
            result => return result,
        }
    }
    Err(Error::with_detail(
        codes::ERROR_FILE_NOT_FOUND,
        format!(r"no parent layer has Hives\{name}"),
    ))
}

impl<'a> CimLayer<'a> {
    fn new(image: ImageWriter, staging: Staging, parent: Parent<'a>) -> Self {
        Self {
            image: Rc::new(RefCell::new(image)),
            staging,
            parent,
            added: HashSet::new(),
            deltas: Vec::new(),
            links: Vec::new(),
        }
    }

    fn has_parent(&self) -> bool {
        !matches!(self.parent, Parent::None)
    }

    /// Refuses a link `name` that takes the place of a registry hive in a base
    /// layer. `finish_base` would put it into `Hives` too, where HCS and the
    /// import of other layers open it.
    fn refuse_hive(&self, name: &str) -> Result<()> {
        let is = |(file, _): &(&str, &str)| name.eq_ignore_ascii_case(&hive_path(file));
        if !self.has_parent() && HIVES.iter().any(is) {
            return Err(invalid(format!("{name} is a link, which HCS could follow")));
        }
        Ok(())
    }

    /// Unpacks `archive` and finishes the image.
    fn import(mut self, archive: impl Read) -> Result<ImportedLayer> {
        let imported = unpack(archive, &mut self)?;
        self.add_links()?;
        match &self.parent {
            Parent::None => self.finish_base()?,
            Parent::Forked { folder, name } => {
                self.finish_child(|| Ok(vec![MountedImage::mount(folder, name)?]))?;
            }
            Parent::Merged(parents) => self.finish_child(|| {
                let mounts = parents.iter().map(|(image, options)| options.mount(image));
                mounts.collect()
            })?,
        }
        let image = Rc::into_inner(self.image).expect("unpacking is over");
        image.into_inner().commit()?;
        Ok(imported)
    }

    /// Adds the links that waited, to files of this layer or of its parents.
    fn add_links(&mut self) -> Result<()> {
        let mut image = self.image.borrow_mut();
        for (target, name) in &self.links {
            if self.added.contains(&target.to_lowercase()) {
                image.add_hard_link(target, name)?;
                self.added.insert(name.to_lowercase());
            } else {
                image.add_merge_link(target, name)?;
            }
        }
        Ok(())
    }

    /// What HCS expects in a base layer besides the image's files: the
    /// original registry hives, and a file that names the layout.
    fn finish_base(&mut self) -> Result<()> {
        let mut image = self.image.borrow_mut();
        if !self.added.contains("hives") {
            image.add_directory("Hives", &added_metadata())?;
        }
        for (file, hive) in HIVES {
            let file = hive_path(file);
            if self.added.contains(&file.to_lowercase()) {
                image.add_hard_link(&file, &format!(r"Hives\{hive}_BASE"))?;
            }
        }
        let layout = b"vhd-with-hives\n";
        image.add_file("layout", layout.len() as u64, &added_metadata())?;
        image
            .write_all(layout)
            .map_err(|error| io_error(error, Path::new("layout")))
    }

    /// Merges the registry's changes with the hives of the parents, which
    /// `mount` mounts, the topmost first.
    fn finish_child(&self, mount: impl FnOnce() -> Result<Vec<MountedImage>>) -> Result<()> {
        if self.deltas.is_empty() {
            return Ok(());
        }
        let parents = mount()?;
        for hive in &self.deltas {
            let name = format!("{hive}_BASE");
            let staged = |kind: &str| self.staging.path.join(format!("{hive}_{kind}"));
            let base = staged("BASE");
            copy_hive(&parents, &name, &base)?;
            let name = format!(r"Hives\{name}");
            let merged = Hive::open(&base)?.merge(&Hive::open(&staged("DELTA"))?)?;
            let path = staged("MERGED");
            merged.save(&path)?;

            let contents = std::fs::read(&path).map_err(|error| io_error(error, &path))?;
            let mut image = self.image.borrow_mut();
            image.add_file(&name, contents.len() as u64, &added_metadata())?;
            image
                .write_all(&contents)
                .map_err(|error| io_error(error, Path::new(&name)))?;
        }
        parents.into_iter().try_for_each(MountedImage::dismount)
    }
}

/// Imports the layer in `archive`, a tar or gzipped tar, into the new image
/// `name`, such as `layer.cim`, in `folder`. `parent` is the name of the
/// image of the layer below it, in the same folder, or `None` for a base
/// layer. Fails with `ERROR_FILE_EXISTS` if there is an image `name` already. If
/// `folder` isn't there, it is created, for
/// [administrators only](crate::storage#who-has-access).
///
/// If the import fails, there is no image `name`. The folder can have `region`
/// and `objectid` files left that no image uses. If the program is killed, the
/// parent's image can stay mounted until the machine restarts.
pub fn import_layer(
    folder: &Path,
    name: &str,
    parent: Option<&str>,
    archive: impl Read,
) -> Result<ImportedLayer> {
    storage::create_private_folders(folder)?;
    let image = match parent {
        Some(parent) => ImageWriter::fork(folder, parent, name)?,
        None => ImageWriter::create(folder, name)?,
    };
    let staging = Staging::new(&folder.join(name), "import")?;
    let parent = match parent {
        Some(name) => Parent::Forked { folder, name },
        None => Parent::None,
    };
    CimLayer::new(image, staging, parent).import(archive)
}

/// Imports the layer in `archive`, a tar or gzipped tar, into the new block
/// image `image`, which must be in a file. `parents` are the images of the
/// layers below it, the topmost first, or empty for a base layer. If the file's
/// folder isn't there, it is created, for
/// [administrators only](crate::storage#who-has-access).
///
/// To run a container, merge the image of its topmost layer and all of
/// `parents` with [`BlockImage::merge`], mount that, and give it to
/// [`layer_data`]. An image with a single layer mounts as it is.
///
/// If the import fails, delete the image's file.
///
/// Not tested yet, see [`BlockImage`].
pub fn import_block_layer(
    image: &BlockImage,
    parents: &[BlockImage],
    archive: impl Read,
) -> Result<ImportedLayer> {
    import_block(image, parents, false, archive)
}

/// Like [`import_block_layer`], into an image whose contents are verified,
/// see [`BlockImage::create_verified`]. The parents must be such images too,
/// and the import fails if their registry doesn't match their hash.
pub fn import_verified_block_layer(
    image: &BlockImage,
    parents: &[BlockImage],
    archive: impl Read,
) -> Result<ImportedLayer> {
    import_block(image, parents, true, archive)
}

fn import_block(
    image: &BlockImage,
    parents: &[BlockImage],
    verified: bool,
    archive: impl Read,
) -> Result<ImportedLayer> {
    let path = image.path();
    if !image.is_in_file() {
        return Err(invalid(format!(
            "{} is a disk, and layers can only be imported into files",
            path.display()
        )));
    }
    image.check_storage(parents)?;
    let mut merged = Vec::new();
    for parent in parents {
        let options = match verified {
            true => MountOptions::new().hash(parent.root_hash()?),
            false => MountOptions::new(),
        };
        merged.push((parent, options));
    }
    let parent = match parents {
        [] => Parent::None,
        _ => Parent::Merged(merged),
    };
    storage::create_folder_of(path)?;
    let staging = Staging::new(path, "import")?;
    let writer = match verified {
        true => image.create_verified()?,
        false => image.create()?,
    };
    CimLayer::new(writer, staging, parent).import(archive)
}

/// Describes the mounted image of a container's topmost layer, to mount a
/// [`Sandbox`](crate::storage::Sandbox) on it. Keep the image mounted for as
/// long as the sandbox is. When the sandbox is mounted again, the image can have
/// another ID.
pub fn layer_data(image: &MountedImage) -> LayerData {
    LayerData {
        layers: vec![Layer {
            id: image.volume_id(),
            path: image.path().display().to_string(),
            path_type: PathType::AbsolutePath,
            cache: None,
        }],
        filter_type: Some(FileSystemFilterType::UnionFS),
        ..LayerData::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_as_documented() {
        OFFREG.check_versions(&[DECLARED], &[]);
    }
}
