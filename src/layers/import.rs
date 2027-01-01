// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Importing layers from tar archives: [`import_base_layer`] and
//! [`import_layer`].

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use winerror_rs::{Error, Result};

use super::backup_api::BackupStream;
use super::child::ChildLayer;
use super::files::{Open, Root, set_basic_info};
use super::format::BasicInfo;
use super::layer_data;
use super::privileges::with_backup_privileges;
use super::unpack::{NewFile, Output, Target, unpack};
use crate::error::invalid;
use crate::json::to_json;
use crate::{computestorage, storage};

/// What [`import_base_layer`] or [`import_layer`] imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ImportedLayer {
    /// Files, directories and links created.
    pub files: u64,
    /// Bytes of file data written, alternate data streams included.
    pub bytes: u64,
    /// Whether the layer has a utility VM image (`UtilityVM/Files`).
    pub has_utility_vm: bool,
}

/// Options for importing a base layer. [`import_base_layer`] uses the
/// defaults.
#[derive(Debug, Clone)]
pub struct BaseLayerImport {
    container_vhd_size: u64,
    utility_vm_vhd_size: u64,
    prepare: bool,
}

impl Default for BaseLayerImport {
    fn default() -> Self {
        Self {
            container_vhd_size: storage::CONTAINER_BASE_VHD_SIZE,
            utility_vm_vhd_size: storage::UTILITY_VM_BASE_VHD_SIZE,
            prepare: true,
        }
    }
}

impl BaseLayerImport {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The size of the container base VHD, which bounds how large a
    /// container's sandbox can grow. Default
    /// [`storage::CONTAINER_BASE_VHD_SIZE`].
    pub fn container_vhd_size(mut self, bytes: u64) -> Self {
        self.container_vhd_size = bytes;
        self
    }

    /// The size of the utility VM base VHD. Default
    /// [`storage::UTILITY_VM_BASE_VHD_SIZE`].
    pub fn utility_vm_vhd_size(mut self, bytes: u64) -> Self {
        self.utility_vm_vhd_size = bytes;
        self
    }

    /// Whether to set up the layer's VHDs after unpacking it, with
    /// [`storage::prepare_container_base_image`] and, if the layer has
    /// one, [`storage::prepare_utility_vm_image`]. Default `true`.
    pub fn prepare_images(mut self, prepare: bool) -> Self {
        self.prepare = prepare;
        self
    }

    /// Imports the base layer in `archive`, a tar or gzipped tar, into
    /// the folder `layer`, which must not exist yet or be empty. If the
    /// import fails, delete `layer` with [`storage::remove_image`] before
    /// trying again.
    pub fn import(&self, layer: &Path, archive: impl Read) -> Result<ImportedLayer> {
        std::fs::create_dir_all(layer).map_err(|error| io_error(error, layer))?;
        let imported = with_backup_privileges(|| {
            let mut target = BaseLayer {
                root: Root::open(layer)?,
                directories: Vec::new(),
            };
            let imported = unpack(archive, &mut target)?;
            restore_directory_times(&target.root, &target.directories)?;
            Ok(imported)
        })?;
        if self.prepare {
            storage::prepare_container_base_image(layer, self.container_vhd_size)?;
            if imported.has_utility_vm {
                storage::prepare_utility_vm_image(
                    &layer.join(storage::UTILITY_VM_FOLDER),
                    self.utility_vm_vhd_size,
                )?;
            }
        }
        Ok(imported)
    }
}

/// Imports the base layer in `archive`, a tar or gzipped tar, into the
/// folder `layer`, and sets up its VHDs. See [`BaseLayerImport`] for
/// the options, and its [`import`](BaseLayerImport::import) for what a
/// failed import leaves.
pub fn import_base_layer(layer: &Path, archive: impl Read) -> Result<ImportedLayer> {
    BaseLayerImport::new().import(layer, archive)
}

/// Imports the layer in `archive`, a tar or gzipped tar, into the folder
/// `layer`, on top of `parents`: the folders of the layers below it, from
/// the topmost down to the base layer.
///
/// `layer` must not exist yet or be empty. The archive is unpacked next to
/// it first, then `HcsImportLayer` builds the layer. Files the archive marks
/// as deleted are hidden from the parents' files, and hard links may point
/// at files in a parent. If the archive changes the utility VM image, the
/// layer gets its own copy of the parent's, sharing unchanged files through
/// hard links, so both must be on the same volume.
///
/// The parents are identified by their folder names (see
/// [`layer_id`](super::layer_id)), so don't rename a layer that others are
/// built on. If the import fails, delete `layer` with
/// [`storage::remove_image`] before trying again.
pub fn import_layer<P: AsRef<Path>>(
    layer: &Path,
    archive: impl Read,
    parents: &[P],
) -> Result<ImportedLayer> {
    let Some(topmost) = parents.first() else {
        return Err(invalid(
            "a layer without parents is a base layer; use import_base_layer",
        ));
    };
    let parent_data = to_json(&layer_data(parents)?);
    std::fs::create_dir_all(layer).map_err(|error| io_error(error, layer))?;
    let staging = Staging::new(layer, "import")?;

    let imported = with_backup_privileges(|| {
        let mut target = ChildLayer::open(layer, &staging.path, parents)?;
        let mut imported = unpack(archive, &mut target)?;
        imported.has_utility_vm = target.has_utility_vm();
        target.finish_staging()?;
        computestorage::import_layer(layer, &staging.path, &parent_data)
            .map_err(|error| add_context(error, "HcsImportLayer failed"))?;
        target.finish_layer()?;
        Ok(imported)
    })
    .map_err(|error| {
        if error.detail().is_some() {
            error
        } else {
            error.set_detail(format!(
                "could not import {} on top of {}",
                layer.display(),
                topmost.as_ref().display()
            ))
        }
    })?;
    if imported.has_utility_vm {
        storage::prepare_utility_vm_image(
            &layer.join(storage::UTILITY_VM_FOLDER),
            storage::UTILITY_VM_BASE_VHD_SIZE,
        )?;
    }
    Ok(imported)
}

/// Adds `context` before the error's detail.
pub(super) fn add_context(error: Error, context: &str) -> Error {
    let detail = match error.detail() {
        Some(detail) => format!("{context}: {detail}"),
        None => context.to_owned(),
    };
    error.set_detail(detail)
}

/// A temporary folder next to a layer, in the format `HcsImportLayer` and
/// `HcsExportLayer` use. Removed on drop.
pub(super) struct Staging {
    pub(super) path: PathBuf,
}

impl Staging {
    pub(super) fn new(layer: &Path, purpose: &str) -> Result<Self> {
        let name = layer
            .file_name()
            .ok_or_else(|| invalid(format!("{} has no folder name", layer.display())))?;
        let mut staging = name.to_owned();
        staging.push(format!(".{purpose}-{}", std::process::id()));
        Self::at(layer.with_file_name(staging))
    }

    pub(super) fn at(path: PathBuf) -> Result<Self> {
        std::fs::create_dir(&path).map_err(|error| io_error(error, &path))?;
        Ok(Self { path })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub(super) fn split(name: &str) -> Vec<&str> {
    name.split('/').collect()
}

pub(super) fn io_error(error: io::Error, path: &Path) -> Error {
    crate::error::io_error(error, path.display())
}

/// Sets the times of folders again, innermost first: they change as the
/// contents are created.
pub(super) fn restore_directory_times(
    root: &Root,
    directories: &[(String, BasicInfo)],
) -> Result<()> {
    for (name, info) in directories.iter().rev() {
        let handle = root.open_relative(&split(name), Open::Directory)?;
        set_basic_info(&handle, info)?;
    }
    Ok(())
}

/// A base layer, whose entries are restored in place.
struct BaseLayer {
    root: Root,
    directories: Vec<(String, BasicInfo)>,
}

impl Target for BaseLayer {
    fn create(&mut self, file: &NewFile<'_>) -> Result<Option<Output>> {
        let (components, info) = (file.components, file.info);
        let name = components.join("/");
        let attributes = info.attributes;
        let handle = self
            .root
            .open_relative(components, Open::Create { attributes })?;
        let mut output = Output::Restore(BackupStream::new(handle, &name, true));
        output.write_metadata(file)?;
        if info.is_dir() {
            self.directories.push((name, *info));
        }
        Ok(Some(output))
    }

    fn link(&mut self, name: &[&str], target: &[&str]) -> Result<()> {
        self.root.link(name, &self.root, target)
    }

    fn delete(&mut self, components: &[&str]) -> Result<()> {
        Err(invalid(format!(
            "{}: a base layer can't delete files from a parent",
            components.join("/")
        )))
    }
}
