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
//! # fn main() -> winerror_rs::Result<()> {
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
//! let sandbox = Sandbox::create_blank(Path::new(r"C:\sandbox.vhdx"), 20 << 30)?;
//! let mounted = sandbox.mount(&cim::layer_data(&image))?;
//! # Ok(())
//! # }
//! ```
//!
//! Needs Windows Server 2025. Utility VMs can't boot from these layers.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write as _};
use std::path::Path;
use std::rc::Rc;

use windows_sys::Wdk::System::OfflineRegistry::ORHKEY;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows_sys::core::PCWSTR;
use winerror_rs::{Error, HResult, Result, codes};

use super::import::{self, ImportedLayer, NewFile, Output, Staging, Target, io_error};
use crate::cimfs::{FileMetadata, ImageWriter, MountedImage, system_time};
use crate::dll::{Dll, dll_functions};
use crate::ffi::WideArg;
use crate::schema::common::resources::{Layer, PathType};
use crate::schema::layer_management::{FileSystemFilterType, LayerData};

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

/// A registry hive in a file, not loaded in the registry.
struct Hive(ORHKEY);

fn win32(code: WIN32_ERROR, what: impl FnOnce() -> String) -> Result<()> {
    match code {
        0 => Ok(()),
        code => Err(Error::with_detail(HResult::from_win32(code), what())),
    }
}

impl Hive {
    fn open(path: &Path) -> Result<Self> {
        let path_arg = WideArg::path(path);
        let mut hive = core::ptr::null_mut();
        // SAFETY: the path lives across the call and `hive` is a valid output.
        let code = unsafe { OROpenHive(path_arg.as_ptr(), &mut hive) }?;
        win32(code, || {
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
        win32(code, || "could not merge registry hives".to_owned())?;
        Ok(Self(merged))
    }

    fn save(&self, path: &Path) -> Result<()> {
        let path_arg = WideArg::path(path);
        // SAFETY: the hive is open and the path lives across the call.
        let code = unsafe { ORSaveHive(self.0, path_arg.as_ptr(), 10, 0) }?;
        win32(code, || {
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

/// A layer that is written to an image.
struct CimLayer {
    image: Rc<RefCell<ImageWriter>>,
    staging: Staging,
    has_parent: bool,
    /// Lowercase names of the entries added so far.
    added: HashSet<String>,
    /// Which of `HIVES` the layer changes.
    deltas: Vec<&'static str>,
}

impl Target for CimLayer {
    fn create(&mut self, file: &NewFile<'_>) -> Result<Option<Output>> {
        let name = file.components.join("\\");
        self.added.insert(name.to_lowercase());
        let time = |time| Some(system_time(time));
        let metadata = FileMetadata {
            attributes: file.info.attributes,
            creation_time: time(file.info.creation_time),
            last_write_time: time(file.info.last_write_time),
            change_time: time(file.info.change_time),
            last_access_time: time(file.info.last_access_time),
            security_descriptor: file.security_descriptor.to_vec(),
            extended_attributes: file.extended_attributes.clone(),
            reparse_data: file.reparse_data.clone(),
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
            self.has_parent && name.eq_ignore_ascii_case(&format!(r"Hives\{hive}_DELTA"))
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
        let name = name.join("\\");
        self.added.insert(name.to_lowercase());
        let mut image = self.image.borrow_mut();
        image.add_hard_link(&target.join("\\"), &name)
    }

    fn delete(&mut self, components: &[&str]) -> Result<()> {
        let name = components.join("\\");
        if !self.has_parent {
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                format!("{name}: a base layer can't delete files from a parent"),
            ));
        }
        match self.image.borrow_mut().remove(&name) {
            Err(error)
                if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]
                    .map(HResult::from_win32)
                    .contains(&error.code()) =>
            {
                Ok(())
            }
            result => result,
        }
    }
}

impl CimLayer {
    /// What HCS expects in a base layer besides the image's files: the
    /// original registry hives, and a file that names the layout.
    fn finish_base(&mut self) -> Result<()> {
        let mut image = self.image.borrow_mut();
        if !self.added.contains("hives") {
            image.add_directory("Hives", &FileMetadata::default())?;
        }
        for (file, hive) in HIVES {
            let file = format!(r"Files\Windows\System32\config\{file}");
            if self.added.contains(&file.to_lowercase()) {
                image.add_hard_link(&file, &format!(r"Hives\{hive}_BASE"))?;
            }
        }
        let layout = b"vhd-with-hives\n";
        image.add_file("layout", layout.len() as u64, &FileMetadata::default())?;
        image
            .write_all(layout)
            .map_err(|error| io_error(error, Path::new("layout")))
    }

    /// Merges the registry's changes with the parent's hives.
    fn finish_child(&mut self, folder: &Path, parent: &str) -> Result<()> {
        if self.deltas.is_empty() {
            return Ok(());
        }
        let parent = MountedImage::mount(folder, parent)?;
        for hive in &self.deltas {
            let name = format!(r"Hives\{hive}_BASE");
            let staged = |kind: &str| self.staging.path.join(format!("{hive}_{kind}"));
            let (source, base) = (parent.path().join(&name), staged("BASE"));
            std::fs::copy(&source, &base).map_err(|error| io_error(error, &source))?;
            let merged = Hive::open(&base)?.merge(&Hive::open(&staged("DELTA"))?)?;
            let path = staged("MERGED");
            merged.save(&path)?;

            let contents = std::fs::read(&path).map_err(|error| io_error(error, &path))?;
            let mut image = self.image.borrow_mut();
            image.add_file(&name, contents.len() as u64, &FileMetadata::default())?;
            image
                .write_all(&contents)
                .map_err(|error| io_error(error, Path::new(&name)))?;
        }
        parent.dismount()
    }
}

/// Imports the layer in `archive`, a tar or gzipped tar, into the new image
/// `name`, such as `layer.cim`, in `folder`. `parent` is the name of the
/// image of the layer below it, in the same folder, or `None` for a base
/// layer.
pub fn import_layer(
    folder: &Path,
    name: &str,
    parent: Option<&str>,
    archive: impl Read,
) -> Result<ImportedLayer> {
    std::fs::create_dir_all(folder).map_err(|error| io_error(error, folder))?;
    let image = match parent {
        Some(parent) => ImageWriter::fork(folder, parent, name)?,
        None => ImageWriter::create(folder, name)?,
    };
    let mut target = CimLayer {
        image: Rc::new(RefCell::new(image)),
        staging: Staging::new(&folder.join(name), "import")?,
        has_parent: parent.is_some(),
        added: HashSet::new(),
        deltas: Vec::new(),
    };
    let imported = import::unpack(archive, &mut target)?;
    match parent {
        Some(parent) => target.finish_child(folder, parent)?,
        None => target.finish_base()?,
    }
    let image = Rc::into_inner(target.image).expect("unpacking is over");
    image.into_inner().commit()?;
    Ok(imported)
}

/// Describes the mounted image of a container's topmost layer, to mount a
/// [`Sandbox`](crate::storage::Sandbox) on it. Keep the image mounted for as
/// long as the sandbox is.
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
