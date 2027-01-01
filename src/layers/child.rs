// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A layer on top of others: see [`import_layer`](super::import_layer).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use winerror_rs::Result;

use super::backup::BackupReader;
use super::backup_api::{BackupStream, FileBackup};
use super::files::{Open, Root, basic_info, set_basic_info};
use super::format::{self, BasicInfo, FILE_ATTRIBUTE_DIRECTORY};
use super::import::{io_error, restore_directory_times, split};
use super::unpack::{NewFile, Output, Target};
use crate::error::invalid;

/// A layer on top of `parents`. Container files go to `staging` for
/// `HcsImportLayer`; utility VM files go straight to the layer.
pub(super) struct ChildLayer {
    root: Root,
    staging: Root,
    /// From the topmost down to the base layer.
    parents: Vec<Root>,
    has_utility_vm: bool,
    /// Lowercase names of the entries added so far, and whether they are
    /// folders.
    added: HashMap<String, bool>,
    tombstones: Vec<String>,
    /// Name, the parent the target is in (`None` for this layer), target.
    links: Vec<(String, Option<usize>, String)>,
    /// Folders in `staging` that are links.
    link_folders: Vec<String>,
    directories: Vec<(String, BasicInfo)>,
}

/// Files the utility VM setup changes, so a clone needs its own copy.
fn is_boot_configuration(name: &str) -> bool {
    [
        "UtilityVM/Files/EFI/Microsoft/Boot/BCD",
        "UtilityVM/Files/EFI/Microsoft/Boot/BCD.LOG",
        "UtilityVM/Files/EFI/Microsoft/Boot/BCD.LOG1",
        "UtilityVM/Files/EFI/Microsoft/Boot/BCD.LOG2",
    ]
    .iter()
    .any(|file| file.eq_ignore_ascii_case(name))
}

impl ChildLayer {
    /// An empty layer in the folder `layer`, on `parents` from the topmost
    /// down.
    pub(super) fn open<P: AsRef<Path>>(
        layer: &Path,
        staging: &Path,
        parents: &[P],
    ) -> Result<Self> {
        let parents = parents.iter().map(|parent| Root::open(parent.as_ref()));
        Ok(Self {
            root: Root::open(layer)?,
            staging: Root::open(staging)?,
            parents: parents.collect::<Result<_>>()?,
            has_utility_vm: false,
            added: HashMap::new(),
            tombstones: Vec::new(),
            links: Vec::new(),
            link_folders: Vec::new(),
            directories: Vec::new(),
        })
    }

    pub(super) fn has_utility_vm(&self) -> bool {
        self.has_utility_vm
    }

    /// The layer's folder.
    pub(super) fn root(&self) -> &Root {
        &self.root
    }

    /// Stages what is left once the archive is unpacked, before
    /// `HcsImportLayer`.
    pub(super) fn finish_staging(&mut self) -> Result<()> {
        for name in core::mem::take(&mut self.tombstones) {
            match self.added.get(&name.to_lowercase()) {
                None => self.tombstones.push(name),
                // A new file hides the deleted one.
                Some(false) => {}
                // If that was a folder, a new one would show its files.
                Some(true) => {
                    return Err(invalid(format!(
                        "{name}: a layer can't delete something and add a folder in its place"
                    )));
                }
            }
        }
        self.add_missing_folders()?;
        // Folders that are links were left out while unpacking, so nothing
        // could be written through them.
        for folder in &self.link_folders {
            self.staging
                .open_relative(&split(folder), Open::Create { directory: true })?;
        }
        Ok(())
    }

    /// Does what `HcsImportLayer` leaves out: deletions, hard links and the
    /// times of folders.
    pub(super) fn finish_layer(&self) -> Result<()> {
        for name in &self.tombstones {
            self.root.remove(&split(name))?;
        }
        for (name, source, target) in &self.links {
            self.root.remove(&split(name))?;
            let source = source.map_or(&self.root, |parent| &self.parents[parent]);
            self.root.link(&split(name), source, &split(target))?;
        }
        restore_directory_times(&self.root, &self.directories)
    }

    /// Stages the two top folders if the archive had no entry for them:
    /// `HcsImportLayer` needs both, even for a layer without hives.
    fn add_missing_folders(&mut self) -> Result<()> {
        for name in ["Files", "Hives"] {
            if !self.added.contains_key(&name.to_lowercase()) {
                let info = BasicInfo {
                    attributes: FILE_ATTRIBUTE_DIRECTORY,
                    ..basic_info(self.staging.handle())?
                };
                self.create_file(&[name], &info, false)?;
            }
        }
        Ok(())
    }

    /// Clones the utility VM image of the topmost parent into the layer.
    fn clone_utility_vm(&mut self) -> Result<()> {
        if self.has_utility_vm {
            return Ok(());
        }
        self.root
            .open_relative(&["UtilityVM"], Open::Create { directory: true })?;
        let mut directories = Vec::new();
        self.clone_folder(&["UtilityVM", "Files"], &mut directories)
            .map_err(|error| error.context("could not clone the parent's utility VM image"))?;
        restore_directory_times(&self.root, &directories)?;
        self.has_utility_vm = true;
        Ok(())
    }

    fn clone_folder(
        &self,
        folder: &[&str],
        directories: &mut Vec<(String, BasicInfo)>,
    ) -> Result<()> {
        let parent = &self.parents[0];
        directories.push((folder.join("/"), self.clone_file(folder)?));
        for entry in parent.list(folder)? {
            let path = [folder, &[entry.name.as_str()]].concat();
            if entry.is_real_dir() {
                self.clone_folder(&path, directories)?;
            } else if entry.is_link() || is_boot_configuration(&path.join("/")) {
                self.clone_file(&path)?;
            } else {
                self.root.link(&path, parent, &path)?;
            }
        }
        Ok(())
    }

    /// Copies one file, link or folder with its metadata from the parent.
    fn clone_file(&self, path: &[&str]) -> Result<BasicInfo> {
        let name = path.join("/");
        let source = self.parents[0].open_relative(path, Open::Read)?;
        let info = basic_info(&source)?;
        let directory = info.is_dir();
        let copy = self.root.open_relative(path, Open::Create { directory })?;
        let mut copy = BackupStream::new(copy, &name, true);
        let read_error = |error| io_error(error, Path::new(&name));
        let mut records = BackupReader::new(FileBackup::new(&source, true));
        while let Some(record) = records.next_record().map_err(read_error)? {
            copy.write(&record.encode(), "backup stream")?;
            let mut buffer = vec![0u8; record.size.min(1 << 20) as usize];
            loop {
                let read = records.read(&mut buffer).map_err(read_error)?;
                if read == 0 {
                    break;
                }
                copy.write(&buffer[..read], "backup stream")?;
            }
        }
        set_basic_info(copy.handle(), &info)?;
        Ok(info)
    }

    /// Creates a utility VM entry in the cloned image, replacing what the
    /// parent had.
    fn create_in_utility_vm(&mut self, components: &[&str], info: &BasicInfo) -> Result<Output> {
        let name = components.join("/");
        let existing = self.root.attributes(components)?;
        let type_bits = FILE_ATTRIBUTE_DIRECTORY | format::FILE_ATTRIBUTE_REPARSE_POINT;
        let same_folder = info.is_dir()
            && existing.is_some_and(|existing| (existing ^ info.attributes) & type_bits == 0)
            && info.attributes & format::FILE_ATTRIBUTE_REPARSE_POINT == 0;
        let open = if same_folder {
            Open::Restore
        } else {
            if existing.is_some() {
                self.root.remove_all(components)?;
            }
            Open::Create {
                directory: info.is_dir(),
            }
        };
        let handle = self.root.open_relative(components, open)?;
        Ok(Output::Restore(BackupStream::new(handle, &name, true)))
    }

    /// Creates an entry where its layer files go, without metadata.
    fn create_file(
        &mut self,
        components: &[&str],
        info: &BasicInfo,
        is_link: bool,
    ) -> Result<Option<Output>> {
        let name = components.join("/");
        if components[0] == "UtilityVM" {
            self.clone_utility_vm()?;
            if components.len() == 1 {
                return Ok(None);
            }
            if components[1] != "Files" {
                return Err(invalid(format!(
                    "{name}: only UtilityVM/Files can be in a layer"
                )));
            }
        }
        self.added
            .insert(name.to_lowercase(), info.is_dir() && !is_link);
        if info.is_dir() {
            self.directories.push((name.clone(), *info));
        }
        if components[0] == "UtilityVM" {
            return self.create_in_utility_vm(components, info).map(Some);
        }

        // A folder is staged as a folder, plus a file for its metadata.
        let mut path = components.to_vec();
        let metadata_name;
        if info.is_dir() {
            if is_link {
                self.link_folders.push(name.clone());
            } else {
                self.staging
                    .open_relative(components, Open::Create { directory: true })?;
            }
            metadata_name = format!("{}.$wcidirs$", components[components.len() - 1]);
            *path.last_mut().expect("names have a component") = &metadata_name;
        }
        let handle = self
            .staging
            .open_relative(&path, Open::Create { directory: false })?;
        // Setting the times stops later writes through this handle from
        // changing them. The attributes are written into the file instead.
        let times = BasicInfo {
            attributes: 0,
            ..*info
        };
        set_basic_info(&handle, &times)?;
        if components[0] == "Hives" && components.len() > 1 {
            // Registry hives are staged as ordinary files.
            return Ok(Some(Output::Restore(BackupStream::new(
                handle, &name, false,
            ))));
        }
        let mut output = Output::Raw(File::from(handle));
        output.write(&info.attributes.to_le_bytes(), &name)?;
        Ok(Some(output))
    }
}

impl Target for ChildLayer {
    fn create(&mut self, file: &NewFile<'_>) -> Result<Option<Output>> {
        let is_link = !file.reparse_data.is_empty();
        let mut output = self.create_file(file.components, file.info, is_link)?;
        if let Some(output) = &mut output {
            output.write_metadata(file)?;
        }
        Ok(output)
    }

    fn link(&mut self, name: &[&str], target: &[&str]) -> Result<()> {
        let (name_text, target_text) = (name.join("/"), target.join("/"));
        let in_utility_vm = |path: &[&str]| path.len() > 2 && path[..2] == ["UtilityVM", "Files"];
        let in_files = |path: &[&str]| path.len() > 1 && path[0] == "Files";
        // Links also go between the two: Windows Server Core shares files of
        // the container with its utility VM.
        let valid = |path: &[&str]| in_files(path) || (in_utility_vm(path) && self.has_utility_vm);
        if !valid(name) || !valid(target) {
            return Err(invalid(format!(
                "{name_text}: invalid hard link to {target_text}"
            )));
        }
        // The utility VM is already cloned, so its targets are all here. A
        // container file that this layer doesn't add is in a parent.
        let is_added = self.added.contains_key(&target_text.to_lowercase());
        let source = if in_utility_vm(target) || is_added {
            None
        } else {
            let mut found = None;
            for (index, parent) in self.parents.iter().enumerate() {
                if parent.attributes(target)?.is_some() {
                    found = Some(index);
                    break;
                }
            }
            Some(found.ok_or_else(|| {
                invalid(format!(
                    "{name_text}: no layer has the hard link target {target_text}"
                ))
            })?)
        };
        self.added.insert(name_text.to_lowercase(), false);
        self.links.push((name_text, source, target_text));
        Ok(())
    }

    fn delete(&mut self, components: &[&str]) -> Result<()> {
        let name = components.join("/");
        if components.len() > 1 && components[0] == "Files" {
            self.tombstones.push(name);
            Ok(())
        } else if components.len() > 2 && components[..2] == ["UtilityVM", "Files"] {
            self.clone_utility_vm()?;
            if self.root.remove_all(components)? {
                return Ok(());
            }
            Err(invalid(format!(
                "{name}: deleted, but the parent's utility VM doesn't have it"
            )))
        } else {
            Err(invalid(format!("{name}: can't be deleted by a layer")))
        }
    }
}
