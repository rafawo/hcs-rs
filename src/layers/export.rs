// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Exporting layers to tar archives.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::io::OwnedHandle;
use std::path::Path;

use tar::{EntryType, Header};
use winerror_rs::{Error, Result, codes};

use super::archive::pax_header;
use super::backup::{self, BackupReader, FileData, StreamMetadata};
use super::backup_api::FileBackup;
use super::files::{Open, Root, basic_info, hard_link_id};
use super::format::{self, BasicInfo};
use super::import::{Staging, io_error};
use super::layer_data;
use super::privileges::with_backup_privileges;
use super::unpack::format_error;
use crate::computestorage;
use crate::error::{invalid, is_not_found, unexpected};
use crate::json::to_json;
use crate::schema::layer_management::LayerData;
use crate::schema::options::ExportLayerOptions;
use crate::storage::Sandbox;

/// What [`export_base_layer`], [`export_layer`] or [`export_sandbox`] exported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ExportedLayer {
    /// Files, directories and links written.
    pub files: u64,
    /// Bytes of file data written, alternate data streams included.
    pub bytes: u64,
    /// Files and folders marked as deleted from the parent layers.
    pub deleted: u64,
}

/// Writes the base layer in the folder `layer` to `archive` as an
/// uncompressed tar, in the format that
/// [`import_base_layer`](super::import_base_layer) reads.
///
/// To compress it, pass `&mut` of an encoder, and finish the encoder
/// afterwards. After an error, `archive` has only a part of the layer.
pub fn export_base_layer(layer: &Path, archive: impl Write) -> Result<ExportedLayer> {
    with_backup_privileges(|| {
        let mut export = Export::new(Root::open(layer)?, false, archive);
        export.add_tree(&["Files"])?;
        if has_utility_vm(&export.root)? {
            export.add(&["UtilityVM"])?;
            export.add_tree(&["UtilityVM", "Files"])?;
        }
        export.finish()
    })
}

/// Writes the layer in the folder `layer` to `archive` as an uncompressed tar,
/// in the format that [`import_layer`](super::import_layer) reads. `parents`
/// are the folders of the layers below it, from the topmost down to the base
/// layer.
///
/// Fails with `ERROR_NOT_SUPPORTED` for what HCS doesn't export: a layer that
/// has no changes to the registry, because its archive had no `Hives/*_Delta`
/// files, and one with a utility VM image of its own. See
/// [`export_base_layer`] for how to compress the archive.
///
/// HCS exports to a temporary folder next to `layer` first. If the program is
/// killed meanwhile, this folder stays, such as `<layer>.export-1234-0`, and can
/// be deleted.
pub fn export_layer<P: AsRef<Path>>(
    layer: &Path,
    parents: &[P],
    archive: impl Write,
) -> Result<ExportedLayer> {
    if parents.is_empty() {
        return Err(invalid(
            "a layer without parents is a base layer; use export_base_layer",
        ));
    }
    let staging = Staging::new(layer, "export")?;
    let staged = stage(layer, &staging, &layer_data(parents)?, false);
    with_backup_privileges(|| {
        let layer = Root::open(layer)?;
        let unsupported = |why| Err(Error::with_detail(codes::ERROR_NOT_SUPPORTED, why));
        if staged.is_err() && layer.attributes(&["Hives", "System_Delta"])?.is_none() {
            return unsupported("HcsExportLayer needs registry hives, and the layer has none");
        }
        staged?;
        if has_utility_vm(&layer)? && !has_utility_vm(&Root::open(&staging.path)?)? {
            return unsupported("HcsExportLayer left out the layer's utility VM image");
        }
        export_staged(&staging, archive)
    })
}

/// Writes the changes in a container's `sandbox` to `archive`, as
/// [`export_layer`] does, so they can become a new layer. `parents` are the
/// folders of the layers the sandbox was mounted on, from the topmost down
/// to the base layer.
///
/// The sandbox must not be mounted: stop the container and unmount it first.
/// One that was never mounted is mounted on `parents` for a moment. Symbolic
/// links that WSL or MSYS2 made become ordinary ones.
///
/// HCS can't export a folder that took the place of a file of `parents`, and
/// fails with `ERROR_DIRECTORY`.
pub fn export_sandbox<P: AsRef<Path>>(
    sandbox: &Sandbox,
    parents: &[P],
    archive: impl Write,
) -> Result<ExportedLayer> {
    if parents.is_empty() {
        return Err(invalid("a sandbox is always mounted on a layer"));
    }
    let layers = layer_data(parents)?;
    let export = || -> Result<Staging> {
        let staging = Staging::new(sandbox.vhd(), "export")?;
        // With the storage filter attached, the parents' files look like the
        // sandbox's own and would all be exported.
        sandbox.with_volume(|volume| stage(volume, &staging, &layers, true))?;
        Ok(staging)
    };
    let staging = match export() {
        // It was never mounted, which also sets up what HCS looks for.
        Err(error) if is_not_found(&error) => {
            sandbox.mount(&layers)?.unmount()?;
            export()?
        }
        staging => staging?,
    };
    with_backup_privileges(|| export_staged(&staging, archive))
}

/// Lets HCS export what `layer` has on top of `parents` to `staging`.
fn stage(
    layer: &Path,
    staging: &Staging,
    parents: &LayerData,
    is_writable_layer: bool,
) -> Result<()> {
    let parents = to_json(parents);
    let options = to_json(&ExportLayerOptions { is_writable_layer });
    with_backup_privileges(|| {
        computestorage::export_layer(layer, &staging.path, &parents, Some(&options))
            .map_err(|error| error.context("HcsExportLayer failed"))
    })
}

/// Writes what HCS exported to `staging` to `archive`.
fn export_staged(staging: &Staging, archive: impl Write) -> Result<ExportedLayer> {
    let path = staging.path.join(TOMBSTONES);
    let tombstones = std::fs::read_to_string(&path).map_err(|error| io_error(error, &path))?;
    let tombstones =
        format::parse_tombstones(&tombstones).map_err(|error| format_error(TOMBSTONES, error))?;

    let mut export = Export::new(Root::open(&staging.path)?, true, archive);
    // What the archive has no entries for.
    let mut gone = HashSet::from(["files/$recycle.bin".to_owned()]);
    for deleted in tombstones {
        let path = format!("Files/{deleted}");
        gone.insert(path.to_lowercase());
        let (folder, name) = path.rsplit_once('/').expect("starts with Files/");
        export
            .tombstones
            .entry(folder.to_lowercase())
            .or_default()
            .push(name.to_owned());
    }
    for entry in export.root.list(&[])? {
        if entry.name == TOMBSTONES || entry.name.ends_with(METADATA_SUFFIX) {
            continue;
        }
        if entry.is_real_dir() {
            export.add_tree(&[&entry.name])?;
        } else {
            export.add(&[&entry.name])?;
        }
    }
    // A deleted folder takes everything in it along.
    let mut left_out = export.tombstones.keys();
    if let Some(folder) = left_out.find(|folder| !format::is_gone(folder, &gone)) {
        return Err(unexpected(format!(
            "files were deleted from {folder}, which HcsExportLayer left out"
        )));
    }
    export.finish()
}

fn has_utility_vm(layer: &Root) -> Result<bool> {
    Ok(layer.attributes(&["UtilityVM", "Files"])?.is_some())
}

/// The file in which `HcsExportLayer` lists deleted paths.
const TOMBSTONES: &str = "tombstones.txt";
/// What `HcsExportLayer` adds to a folder's name for its metadata.
const METADATA_SUFFIX: &str = ".$wcidirs$";

/// How a file on disk holds its entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    /// It is the file, with its metadata.
    Restored,
    /// It is a temporary copy of the file, so only its data, attributes and
    /// modification time count.
    Plain,
    /// It holds the file's attributes and then its backup stream.
    Staged,
}

struct Export<W: Write> {
    root: Root,
    /// Whether `root` is what `HcsExportLayer` wrote, not a base layer.
    staged: bool,
    archive: W,
    exported: ExportedLayer,
    /// Deleted names by lowercase folder.
    tombstones: HashMap<String, Vec<String>>,
    /// The first name of each file that has several.
    links: HashMap<u128, String>,
}

/// The parts of a tar entry other than its data.
struct Entry<'a> {
    name: &'a str,
    kind: EntryType,
    link: Option<&'a str>,
    size: u64,
    mtime: u64,
    records: &'a [(String, Vec<u8>)],
}

impl<W: Write> Export<W> {
    fn new(root: Root, staged: bool, archive: W) -> Self {
        Self {
            root,
            staged,
            archive,
            exported: ExportedLayer::default(),
            tombstones: HashMap::new(),
            links: HashMap::new(),
        }
    }

    /// Writes the end of the archive. After an error, it isn't there.
    fn finish(mut self) -> Result<ExportedLayer> {
        self.archive
            .write_all(&[0; 1024])
            .and_then(|()| self.archive.flush())
            .map_err(|error| crate::error::io_error(error, "could not write the layer archive"))?;
        Ok(self.exported)
    }

    /// Adds a folder and everything in it.
    fn add_tree(&mut self, path: &[&str]) -> Result<()> {
        self.add(path)?;
        let folder = path.join("/");
        let deleted = self.tombstones.remove(&folder.to_lowercase());
        for name in deleted.unwrap_or_default() {
            let name = format!("{folder}/.wh.{name}");
            self.append(
                Entry {
                    name: &name,
                    kind: EntryType::Regular,
                    link: None,
                    size: 0,
                    mtime: 0,
                    records: &[],
                },
                io::empty(),
            )?;
            self.exported.deleted += 1;
        }
        for entry in self.root.list(path)? {
            let skipped = (self.staged && entry.name.ends_with(METADATA_SUFFIX))
                || (folder == "Files" && entry.name.eq_ignore_ascii_case("$Recycle.Bin"));
            if skipped {
                continue;
            }
            let child = [path, &[entry.name.as_str()]].concat();
            if entry.is_real_dir() {
                self.add_tree(&child)?;
            } else {
                self.add(&child)?;
            }
        }
        Ok(())
    }

    /// Adds one file, folder or link.
    fn add(&mut self, path: &[&str]) -> Result<()> {
        let name = path.join("/");
        let read_error = |error| io_error(error, Path::new(&name));
        let content = match self.staged {
            false => Content::Restored,
            true if path.len() > 1 && path[0] == "Files" => Content::Staged,
            true => Content::Plain,
        };
        let metadata_name = format!("{}{METADATA_SUFFIX}", path[path.len() - 1]);
        let mut on_disk = path.to_vec();
        if content == Content::Staged && self.is_dir(path)? {
            *on_disk.last_mut().expect("paths have a component") = &metadata_name;
        }

        let handle = self.root.open_relative(&on_disk, Open::Read)?;
        let info = self.info(path, &handle, content)?;
        self.exported.files += 1;
        if let Some(id) = hard_link_id(&handle)? {
            if let Some(first) = self.links.get(&id).cloned() {
                let entry = Entry {
                    name: &name,
                    kind: EntryType::Link,
                    link: Some(&first),
                    size: 0,
                    mtime: info.header_mtime(),
                    records: &info.to_pax(),
                };
                return self.append(entry, io::empty());
            }
            self.links.insert(id, name.clone());
        }

        // An entry's header comes before its data, so the stream is read
        // twice: first for the metadata.
        let metadata = open_stream(&handle, content)
            .and_then(StreamMetadata::read)
            .map_err(read_error)?;
        drop(handle);
        let link = metadata.link_target();
        let kind = if link.is_some() {
            EntryType::Symlink
        } else if info.is_dir() {
            EntryType::Directory
        } else {
            EntryType::Regular
        };
        let entry = Entry {
            name: &name,
            kind,
            link: link.as_deref(),
            size: 0,
            mtime: info.header_mtime(),
            records: &metadata.to_pax(&info),
        };
        let handle = self.root.open_relative(&on_disk, Open::Read)?;
        let stream = BackupReader::new(open_stream(&handle, content).map_err(read_error)?);
        self.add_data(entry, metadata.size, stream)
    }

    fn is_dir(&self, path: &[&str]) -> Result<bool> {
        let attributes = self.root.attributes(path)?;
        Ok(attributes.is_some_and(|it| it & format::FILE_ATTRIBUTE_DIRECTORY != 0))
    }

    /// The attributes and times to export for the open file `path`.
    fn info(&self, path: &[&str], handle: &OwnedHandle, content: Content) -> Result<BasicInfo> {
        let mut info = basic_info(handle)?;
        match content {
            Content::Restored => {}
            Content::Staged => {
                let mut attributes = [0u8; 4];
                file_of(handle)
                    .and_then(|mut file| file.read_exact(&mut attributes))
                    .map_err(|error| io_error(error, Path::new(&path.join("/"))))?;
                info.attributes = u32::from_le_bytes(attributes);
            }
            Content::Plain => {
                if path == ["Files"] || path == ["Hives"] {
                    // These two folders have the time of the export itself,
                    // so take that of a hive, which stays the same.
                    let hive = ["Hives", "System_Delta"];
                    let hive = self.root.open_relative(&hive, Open::Read)?;
                    info.last_write_time = basic_info(&hive)?.last_write_time;
                    info.change_time = info.last_write_time;
                }
                info.creation_time = info.last_write_time;
                info.last_access_time = info.last_write_time;
            }
        }
        Ok(info)
    }

    /// Adds `entry` with the `size` bytes of its data in `stream`, and its
    /// alternate data streams as entries of their own.
    fn add_data(
        &mut self,
        mut entry: Entry<'_>,
        size: u64,
        mut stream: BackupReader<impl Read>,
    ) -> Result<()> {
        let (name, mtime) = (entry.name, entry.mtime);
        let read_error = |error| io_error(error, Path::new(name));
        let is_data = |id: u32| [backup::BACKUP_DATA, backup::BACKUP_ALTERNATE_DATA].contains(&id);
        let mut record = stream.next_record().map_err(read_error)?;
        while record.as_ref().is_some_and(|record| !is_data(record.id)) {
            record = stream.next_record().map_err(read_error)?;
        }
        // An empty file may have no data record.
        match &record {
            Some(data) if data.id == backup::BACKUP_DATA && entry.kind == EntryType::Regular => {
                entry.size = size;
                self.exported.bytes += size;
                self.append(entry, FileData::new(&mut stream, data, size))?;
                record = stream.next_record().map_err(read_error)?;
            }
            _ => self.append(entry, io::empty())?,
        }

        while let Some(alternate) = record {
            if alternate.id == backup::BACKUP_ALTERNATE_DATA {
                if alternate.attributes & backup::STREAM_SPARSE_ATTRIBUTE != 0 {
                    return Err(Error::with_detail(
                        codes::E_NOTIMPL,
                        format!("{name}: a sparse alternate data stream can't be exported"),
                    ));
                }
                let full = &alternate.name;
                let stream_name = full.strip_suffix(":$DATA").unwrap_or(full);
                self.exported.bytes += alternate.size;
                let entry = Entry {
                    name: &format!("{name}{stream_name}"),
                    kind: EntryType::Regular,
                    link: None,
                    size: alternate.size,
                    mtime,
                    records: &[],
                };
                self.append(entry, &mut stream)?;
            }
            record = stream.next_record().map_err(read_error)?;
        }
        Ok(())
    }

    fn append(&mut self, entry: Entry, mut data: impl Read) -> Result<()> {
        let long_names = format::long_name_records(entry.name, entry.link);
        let records = [entry.records, &long_names].concat();
        let mut header = Header::new_ustar();
        header.set_entry_type(entry.kind);
        copy_name(&mut header.as_old_mut().name, entry.name);
        copy_name(
            &mut header.as_old_mut().linkname,
            entry.link.unwrap_or_default(),
        );
        header.set_size(entry.size);
        header.set_mode(if entry.kind == EntryType::Directory {
            0o755
        } else {
            0o644
        });
        header.set_mtime(entry.mtime);
        header.set_cksum();

        let mut write = || {
            if !records.is_empty() {
                self.archive.write_all(&pax_header(&records))?;
            }
            self.archive.write_all(header.as_bytes())?;
            if io::copy(&mut data, &mut self.archive)? != entry.size {
                return Err(io::Error::other("the file changed while it was read"));
            }
            let padding = entry.size.next_multiple_of(512) - entry.size;
            self.archive.write_all(&[0; 512][..padding as usize])
        };
        write().map_err(|error| io_error(error, Path::new(entry.name)))
    }
}

/// Copies as much of `name` as fits. A PAX record has the whole name when
/// it doesn't.
fn copy_name(field: &mut [u8; 100], name: &str) {
    let len = name.len().min(field.len());
    field[..len].copy_from_slice(&name.as_bytes()[..len]);
}

/// A second handle to the same open file, sharing its position.
fn file_of(handle: &OwnedHandle) -> io::Result<std::fs::File> {
    handle.try_clone().map(std::fs::File::from)
}

/// The backup stream of a file opened for it.
fn open_stream(handle: &OwnedHandle, content: Content) -> io::Result<Box<dyn Read + '_>> {
    Ok(match content {
        Content::Restored => Box::new(FileBackup::new(handle, true)),
        Content::Plain => Box::new(FileBackup::new(handle, false)),
        Content::Staged => {
            let mut file = file_of(handle)?;
            // The file's attributes come first.
            file.seek(SeekFrom::Start(4))?;
            Box::new(io::BufReader::with_capacity(1 << 16, file))
        }
    })
}
