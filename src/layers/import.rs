// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Importing layers from tar archives: [`import_base_layer`] and
//! [`import_layer`].

use std::collections::HashSet;
use std::fs::File;
use std::io::Write as _;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use tar::EntryType;
use winerror_rs::{Error, Result, codes};

use super::format::{
    self, BackupReader, BasicInfo, FILE_ATTRIBUTE_DIRECTORY, FormatError, WindowsMetadata,
};
use super::layer_data;
use super::writer::{
    BackupStream, FileBackup, Open, Root, basic_info, set_basic_info, with_backup_privileges,
};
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
    /// the folder `layer`, which must not exist yet or be empty.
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
/// the options.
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
        return Err(Error::with_detail(
            codes::E_INVALIDARG,
            "a layer without parents is a base layer; use import_base_layer",
        ));
    };
    let parent_data = serde_json::to_string(&layer_data(parents)?).expect("LayerData serializes");
    std::fs::create_dir_all(layer).map_err(|error| io_error(error, layer))?;
    let staging = Staging::new(layer, "import")?;

    let imported = with_backup_privileges(|| {
        let mut target = ChildLayer {
            root: Root::open(layer)?,
            staging: Root::open(&staging.path)?,
            parents: parents
                .iter()
                .map(|parent| Root::open(parent.as_ref()))
                .collect::<Result<_>>()?,
            has_utility_vm: false,
            added: HashSet::new(),
            tombstones: Vec::new(),
            links: Vec::new(),
            link_folders: Vec::new(),
            directories: Vec::new(),
        };
        let mut imported = unpack(archive, &mut target)?;
        imported.has_utility_vm = target.has_utility_vm;
        target.add_missing_folders()?;
        // Folders that are links were left out while unpacking, so nothing
        // could be written through them.
        for folder in &target.link_folders {
            let info = FILE_ATTRIBUTE_DIRECTORY;
            target
                .staging
                .open_relative(&split(folder), Open::Create { attributes: info })?;
        }
        computestorage::import_layer(layer, &staging.path, &parent_data)
            .map_err(|error| add_context(error, "HcsImportLayer failed"))?;

        // What HcsImportLayer leaves out: deletions and hard links.
        for name in &target.tombstones {
            target.root.remove(&split(name))?;
        }
        for (name, source, link_target) in &target.links {
            target.root.remove(&split(name))?;
            let source = source.map_or(&target.root, |parent| &target.parents[parent]);
            target
                .root
                .link(&split(name), source, &split(link_target))?;
        }
        restore_directory_times(&target.root, &target.directories)?;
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
        let name = layer.file_name().ok_or_else(|| {
            Error::with_detail(
                codes::E_INVALIDARG,
                format!("{} has no folder name", layer.display()),
            )
        })?;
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

fn split(name: &str) -> Vec<&str> {
    name.split('/').collect()
}

pub(super) fn io_error(error: io::Error, path: &Path) -> Error {
    let code = error.raw_os_error().map_or(codes::E_FAIL, |code| {
        winerror_rs::HResult::from_win32(code as u32)
    });
    Error::with_detail(code, format!("{}: {error}", path.display()))
}

fn archive_error(error: io::Error) -> Error {
    let code = error.raw_os_error().map_or(codes::E_FAIL, |code| {
        winerror_rs::HResult::from_win32(code as u32)
    });
    Error::with_detail(code, format!("could not read the layer archive: {error}"))
}

pub(super) fn format_error(name: &str, error: FormatError) -> Error {
    Error::with_detail(codes::E_INVALIDARG, format!("{name}: {}", error.0))
}

/// Wraps `archive` in a gzip decoder if it starts with the gzip magic.
pub(super) fn decompressed<'a>(archive: impl Read + 'a) -> Result<Box<dyn Read + 'a>> {
    let mut reader = BufReader::with_capacity(1 << 20, archive);
    let gzip = reader
        .fill_buf()
        .map_err(archive_error)?
        .starts_with(&[0x1f, 0x8b]);
    Ok(if gzip {
        Box::new(flate2::read::MultiGzDecoder::new(reader))
    } else {
        Box::new(reader)
    })
}

/// Where an entry's backup stream goes.
pub(super) enum Output {
    /// To the file itself, through `BackupWrite`.
    Restore(BackupStream),
    /// To a file of its own, as `HcsImportLayer` reads it.
    Raw(File),
    /// To a file in a CimFS image, and maybe a copy of its data. The
    /// image already has the metadata.
    #[cfg(feature = "cimfs")]
    Image {
        image: std::rc::Rc<std::cell::RefCell<crate::cimfs::ImageWriter>>,
        name: String,
        copy: Option<File>,
    },
}

impl Output {
    fn write(&mut self, bytes: &[u8], what: &str) -> Result<()> {
        match self {
            Self::Restore(stream) => stream.write(bytes, what),
            Self::Raw(file) => file
                .write_all(bytes)
                .map_err(|error| io_error(error, Path::new(what))),
            #[cfg(feature = "cimfs")]
            Self::Image { image, name, copy } => {
                let mut written = image.borrow_mut().write_all(bytes);
                if let Some(copy) = copy {
                    written = written.and_then(|()| copy.write_all(bytes));
                }
                written.map_err(|error| io_error(error, Path::new(name)))
            }
        }
    }

    /// Starts a record of `size` bytes, which `write` then writes.
    fn start_record(&mut self, id: u32, stream_name: &str, size: u64, what: &str) -> Result<()> {
        #[cfg(feature = "cimfs")]
        if let Self::Image { image, name, copy } = self {
            if id == format::BACKUP_ALTERNATE_DATA {
                *copy = None;
                let path = format!("{name}{stream_name}");
                return image.borrow_mut().add_alternate_stream(&path, size);
            }
            return Ok(());
        }
        self.write(&format::stream_header(id, size, stream_name), what)
    }

    /// Writes the metadata in `file` as the first records.
    fn write_metadata(&mut self, file: &NewFile<'_>) -> Result<()> {
        for (id, bytes, what) in [
            (
                format::BACKUP_SECURITY_DATA,
                file.security_descriptor,
                "security descriptor",
            ),
            (
                format::BACKUP_EA_DATA,
                &file.extended_attributes,
                "extended attributes",
            ),
            (format::BACKUP_REPARSE_DATA, &file.reparse_data, "link"),
        ] {
            if !bytes.is_empty() {
                self.start_record(id, "", bytes.len() as u64, what)?;
                self.write(bytes, what)?;
            }
        }
        Ok(())
    }
}

/// The file being written, which alternate data streams that follow it
/// are added to.
struct Current {
    name: String,
    output: Output,
    info: BasicInfo,
}

impl Current {
    /// Finishes the file: its attributes and times are set last, since a
    /// read-only file can't take more streams and writing changes its
    /// times.
    fn finish(self) -> Result<()> {
        match &self.output {
            Output::Restore(stream) => set_basic_info(stream.handle(), &self.info),
            // The attributes are at the start of the file.
            Output::Raw(_) => Ok(()),
            #[cfg(feature = "cimfs")]
            Output::Image { .. } => Ok(()),
        }
        .map_err(|error| error.set_detail(format!("could not finish {}", self.name)))
    }
}

/// Copies `reader` into the backup stream as one record.
fn copy_record(
    output: &mut Output,
    id: u32,
    stream_name: &str,
    size: u64,
    reader: &mut impl Read,
) -> Result<u64> {
    let what = match id {
        format::BACKUP_DATA => "data".to_owned(),
        _ => format!("stream {stream_name}"),
    };
    output.start_record(id, stream_name, size, &what)?;
    let mut buffer = vec![0u8; size.min(1 << 20) as usize];
    let mut left = size;
    while left > 0 {
        let want = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = reader.read(&mut buffer[..want]).map_err(archive_error)?;
        if read == 0 {
            return Err(archive_error(io::ErrorKind::UnexpectedEof.into()));
        }
        output.write(&buffer[..read], &what)?;
        left -= read as u64;
    }
    Ok(size)
}

/// A file, folder or link in an archive.
pub(super) struct NewFile<'a> {
    pub(super) components: &'a [&'a str],
    pub(super) info: &'a BasicInfo,
    /// Empty if the archive has none, as the other metadata.
    pub(super) security_descriptor: &'a [u8],
    pub(super) extended_attributes: Vec<u8>,
    /// Only links have it.
    pub(super) reparse_data: Vec<u8>,
    /// The size of its data.
    #[cfg_attr(not(feature = "cimfs"), allow(dead_code))]
    pub(super) size: u64,
}

/// The layer that an archive's entries are written to.
pub(super) trait Target {
    /// Creates a file, folder or link with its metadata. `None` if its
    /// content is not needed.
    fn create(&mut self, file: &NewFile<'_>) -> Result<Option<Output>>;
    fn link(&mut self, name: &[&str], target: &[&str]) -> Result<()>;
    /// Handles a deleted path.
    fn delete(&mut self, components: &[&str]) -> Result<()>;
}

/// Sets the times of folders again, innermost first: they change as the
/// contents are created.
fn restore_directory_times(root: &Root, directories: &[(String, BasicInfo)]) -> Result<()> {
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
        Err(Error::with_detail(
            codes::E_INVALIDARG,
            format!(
                "{}: a base layer can't delete files from a parent",
                components.join("/")
            ),
        ))
    }
}

/// A layer on top of `parents`. Container files go to `staging` for
/// `HcsImportLayer`; utility VM files go straight to the layer.
struct ChildLayer {
    root: Root,
    staging: Root,
    /// From the topmost down to the base layer.
    parents: Vec<Root>,
    has_utility_vm: bool,
    /// Lowercase names of the entries added so far.
    added: HashSet<String>,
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
    /// Stages the two top folders if the archive had no entry for them:
    /// `HcsImportLayer` needs both, even for a layer without hives.
    fn add_missing_folders(&mut self) -> Result<()> {
        for name in ["Files", "Hives"] {
            if !self.added.contains(&name.to_lowercase()) {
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
        self.root.open_relative(
            &["UtilityVM"],
            Open::Create {
                attributes: FILE_ATTRIBUTE_DIRECTORY,
            },
        )?;
        let mut directories = Vec::new();
        self.clone_folder(&["UtilityVM", "Files"], &mut directories)
            .map_err(|error| add_context(error, "could not clone the parent's utility VM image"))?;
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
        let attributes = info.attributes;
        let copy = self.root.open_relative(path, Open::Create { attributes })?;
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
                attributes: info.attributes,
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
                return Err(Error::with_detail(
                    codes::E_INVALIDARG,
                    format!("{name}: only UtilityVM/Files can be in a layer"),
                ));
            }
        }
        self.added.insert(name.to_lowercase());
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
                self.staging.open_relative(
                    components,
                    Open::Create {
                        attributes: FILE_ATTRIBUTE_DIRECTORY,
                    },
                )?;
            }
            metadata_name = format!("{}.$wcidirs$", components[components.len() - 1]);
            *path.last_mut().expect("names have a component") = &metadata_name;
        }
        let handle = self.staging.open_relative(
            &path,
            Open::Create {
                attributes: format::FILE_ATTRIBUTE_NORMAL,
            },
        )?;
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
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                format!("{name_text}: invalid hard link to {target_text}"),
            ));
        }
        // The utility VM is already cloned, so its targets are all here. A
        // container file that this layer doesn't add is in a parent.
        let source = if in_utility_vm(target) || self.added.contains(&target_text.to_lowercase()) {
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
                Error::with_detail(
                    codes::E_INVALIDARG,
                    format!("{name_text}: no layer has the hard link target {target_text}"),
                )
            })?)
        };
        self.added.insert(name_text.to_lowercase());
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
            Err(Error::with_detail(
                codes::E_INVALIDARG,
                format!("{name}: deleted, but the parent's utility VM doesn't have it"),
            ))
        } else {
            Err(Error::with_detail(
                codes::E_INVALIDARG,
                format!("{name}: can't be deleted by a layer"),
            ))
        }
    }
}

/// Reads the archive's entries into `target`.
pub(super) fn unpack(archive: impl Read, target: &mut dyn Target) -> Result<ImportedLayer> {
    let mut tar = tar::Archive::new(decompressed(archive)?);
    let mut imported = ImportedLayer::default();
    let mut current: Option<Current> = None;

    for entry in tar.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?;
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| Error::with_detail(codes::E_INVALIDARG, "an entry name is not UTF-8"))?;
        let kind = entry.header().entry_type();

        if let Some(open) = current.as_mut() {
            if kind == EntryType::Regular || kind == EntryType::Continuous {
                if let Some(stream_name) = format::alternate_stream_name(&open.name, &name) {
                    let size = entry.size();
                    imported.bytes += copy_record(
                        &mut open.output,
                        format::BACKUP_ALTERNATE_DATA,
                        &stream_name,
                        size,
                        &mut entry,
                    )?;
                    continue;
                }
            }
        }
        if let Some(open) = current.take() {
            open.finish()?;
        }

        if let Some(deleted) = format::whiteout_target(&name) {
            if deleted
                .rsplit('/')
                .next()
                .is_some_and(|base| base.starts_with(".wh."))
            {
                return Err(Error::with_detail(
                    codes::E_INVALIDARG,
                    format!("{name}: Windows layers don't use this kind of deletion marker"),
                ));
            }
            let components =
                format::split_name(&deleted).map_err(|error| format_error(&name, error))?;
            target.delete(&components)?;
            continue;
        }
        let components = format::split_name(&name).map_err(|error| format_error(&name, error))?;

        match kind {
            EntryType::Link => {
                let link_target = entry
                    .link_name_bytes()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .ok_or_else(|| {
                        Error::with_detail(
                            codes::E_INVALIDARG,
                            format!("{name}: hard link without a target"),
                        )
                    })?;
                let target_components = format::split_name(&link_target)
                    .map_err(|error| format_error(&link_target, error))?;
                target.link(&components, &target_components)?;
                imported.files += 1;
            }
            EntryType::Directory
            | EntryType::Regular
            | EntryType::Continuous
            | EntryType::Symlink => {
                let pax: Vec<(String, Vec<u8>)> =
                    match entry.pax_extensions().map_err(archive_error)? {
                        Some(extensions) => extensions
                            .filter_map(|extension| extension.ok())
                            .filter_map(|extension| {
                                Some((
                                    extension.key().ok()?.to_owned(),
                                    extension.value_bytes().to_vec(),
                                ))
                            })
                            .collect(),
                        None => Vec::new(),
                    };
                let meta = WindowsMetadata::from_pax(
                    pax.iter()
                        .map(|(key, value)| (key.as_str(), value.as_slice())),
                )
                .map_err(|error| format_error(&name, error))?;
                let mtime = entry.header().mtime().unwrap_or(0);
                let info = BasicInfo::new(&meta, mtime, kind == EntryType::Directory);
                if components == ["UtilityVM", "Files"] {
                    imported.has_utility_vm = true;
                }

                let metadata_error = |error| format_error(&name, error);
                let reparse_data = if kind == EntryType::Symlink {
                    let target = entry
                        .link_name_bytes()
                        .map(|bytes| String::from_utf8_lossy(&bytes).replace('/', "\\"))
                        .unwrap_or_default();
                    format::encode_reparse_point(&target, meta.mount_point)
                        .map_err(metadata_error)?
                } else {
                    Vec::new()
                };
                let has_data = kind == EntryType::Regular || kind == EntryType::Continuous;
                let file = NewFile {
                    components: &components,
                    info: &info,
                    security_descriptor: meta.security_descriptor.as_deref().unwrap_or_default(),
                    extended_attributes: format::encode_extended_attributes(
                        &meta.extended_attributes,
                    )
                    .map_err(metadata_error)?,
                    reparse_data,
                    size: if has_data { entry.size() } else { 0 },
                };
                let Some(mut stream) = target.create(&file)? else {
                    continue;
                };
                if has_data {
                    let size = entry.size();
                    imported.bytes +=
                        copy_record(&mut stream, format::BACKUP_DATA, "", size, &mut entry)?;
                }
                imported.files += 1;
                current = Some(Current {
                    name,
                    output: stream,
                    info,
                });
            }
            other => {
                return Err(Error::with_detail(
                    codes::E_INVALIDARG,
                    format!("{name}: unsupported entry type {other:?}"),
                ));
            }
        }
    }
    if let Some(open) = current.take() {
        open.finish()?;
    }

    Ok(imported)
}
