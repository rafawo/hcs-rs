// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Reading a Windows layer's archive entry by entry, for whatever kind of
//! layer it goes to.

use std::fs::File;
use std::io::{self, Read, Write as _};

use tar::EntryType;
use winerror_rs::{Error, Result};
use winutils_rs::security::SecurityDescriptor;

use super::archive::{Archive, Entry};
use super::backup;
use super::backup_api::BackupStream;
use super::decompressed;
use super::files::set_basic_info;
use super::format::{self, BasicInfo, FormatError, WindowsMetadata};
use super::import::ImportedLayer;
use crate::error::{invalid, io_error};

/// Reads the archive's entries into `target`.
pub(super) fn unpack(archive: impl Read, target: &mut dyn Target) -> Result<ImportedLayer> {
    let mut archive = Archive::new(decompressed(archive).map_err(archive_error)?);
    let mut imported = ImportedLayer::default();
    // The last file, which entries with its alternate data streams follow.
    let mut current: Option<Current> = None;

    while let Some(mut entry) = archive.next_entry().map_err(archive_error)? {
        let name = utf8(&entry.path)?.to_owned();
        let kind = entry.kind;

        if let Some(file) = current.as_mut().filter(|_| has_data(kind)) {
            if let Some(stream) = format::alternate_stream_name(&file.name, &name) {
                let (id, size) = (backup::BACKUP_ALTERNATE_DATA, entry.size);
                imported.bytes += copy_record(&mut file.output, id, &stream, size, &mut entry)?;
                continue;
            }
        }
        if let Some(file) = current.take() {
            file.finish()?;
        }

        // The layer's own folder, which `tar -C layer -c .` begins with.
        if kind == EntryType::Directory && name.trim_end_matches('/') == "." {
            continue;
        }
        if let Some(deleted) = format::whiteout_target(&name) {
            target.delete(&deleted_path(&name, &deleted)?)?;
            continue;
        }
        let components = split_name(&name)?;
        match kind {
            // HCS could follow it out of the layer. A hard link could be one to a
            // symbolic link.
            EntryType::Symlink | EntryType::Link
                if components.len() == 1 || components[0] == "Hives" =>
            {
                return Err(invalid(format!("{name} is a link, which HCS could follow")));
            }
            EntryType::Link => {
                target.link(&components, &split_name(utf8(&entry.target)?)?)?;
                imported.files += 1;
            }
            EntryType::Directory
            | EntryType::Regular
            | EntryType::Continuous
            | EntryType::Symlink => {
                if components == ["UtilityVM", "Files"] {
                    imported.has_utility_vm = true;
                }
                let metadata = Metadata::read(&name, &entry)?;
                let Some(mut output) = target.create(&metadata.file(&components))? else {
                    continue;
                };
                if has_data(kind) {
                    let (id, size) = (backup::BACKUP_DATA, entry.size);
                    imported.bytes += copy_record(&mut output, id, "", size, &mut entry)?;
                }
                imported.files += 1;
                current = Some(Current {
                    name,
                    output,
                    info: metadata.info,
                });
            }
            other => {
                let kind = other.as_byte().escape_ascii();
                return Err(invalid(format!(
                    "{name}: entries of type {kind} are not supported"
                )));
            }
        }
    }
    if let Some(file) = current {
        file.finish()?;
    }
    Ok(imported)
}

fn has_data(kind: EntryType) -> bool {
    matches!(kind, EntryType::Regular | EntryType::Continuous)
}

fn utf8(name: &[u8]) -> Result<&str> {
    core::str::from_utf8(name)
        .map_err(|_| invalid(format!("{} is not UTF-8", String::from_utf8_lossy(name))))
}

fn split_name(name: &str) -> Result<Vec<&str>> {
    format::split_name(name).map_err(|error| format_error(name, error))
}

/// The path that the whiteout `name` deletes.
fn deleted_path<'a>(name: &str, deleted: &'a str) -> Result<Vec<&'a str>> {
    let base = deleted.rsplit('/').next().unwrap_or_default();
    if base.is_empty() || base.starts_with(".wh.") {
        return Err(invalid(format!(
            "{name}: Windows layers don't use this kind of deletion marker"
        )));
    }
    format::split_name(deleted).map_err(|error| format_error(name, error))
}

/// What an entry says about its file, folder or symbolic link.
struct Metadata {
    info: BasicInfo,
    security_descriptor: Vec<u8>,
    extended_attributes: Vec<u8>,
    reparse_data: Vec<u8>,
    size: u64,
}

impl Metadata {
    fn read<R>(name: &str, entry: &Entry<'_, R>) -> Result<Self> {
        let kind = entry.kind;
        let records = entry.records.iter();
        let records = records
            .filter_map(|(key, value)| Some((core::str::from_utf8(key).ok()?, value.as_slice())));
        let error = |error| format_error(name, error);
        let windows = WindowsMetadata::from_pax(records).map_err(error)?;
        let mtime = entry.header.mtime().unwrap_or(0);
        let reparse_data = if kind == EntryType::Symlink {
            let target = utf8(&entry.target)?.replace('/', "\\");
            backup::encode_reparse_point(&target, windows.mount_point).map_err(error)?
        } else {
            Vec::new()
        };
        let security_descriptor = match (&windows.security_descriptor, &windows.sddl) {
            (Some(descriptor), _) => descriptor.clone(),
            (None, Some(sddl)) => SecurityDescriptor::from_sddl(sddl)
                .map_err(|error| error.context(format_args!("{name}: {sddl:?} is not SDDL")))?
                .as_bytes()
                .to_vec(),
            (None, None) => Vec::new(),
        };
        Ok(Self {
            info: BasicInfo::new(&windows, mtime, kind == EntryType::Directory),
            extended_attributes: backup::encode_extended_attributes(&windows.extended_attributes)
                .map_err(error)?,
            security_descriptor,
            reparse_data,
            size: if has_data(kind) { entry.size } else { 0 },
        })
    }

    fn file<'a>(&'a self, components: &'a [&'a str]) -> NewFile<'a> {
        NewFile {
            components,
            info: &self.info,
            security_descriptor: &self.security_descriptor,
            extended_attributes: &self.extended_attributes,
            reparse_data: &self.reparse_data,
            size: self.size,
        }
    }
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
    pub(super) fn write(&mut self, bytes: &[u8], what: &str) -> Result<()> {
        match self {
            Self::Restore(stream) => stream.write(bytes, what),
            Self::Raw(file) => file.write_all(bytes).map_err(|error| io_error(error, what)),
            #[cfg(feature = "cimfs")]
            Self::Image { image, name, copy } => {
                let mut written = image.borrow_mut().write_all(bytes);
                if let Some(copy) = copy {
                    written = written.and_then(|()| copy.write_all(bytes));
                }
                written.map_err(|error| io_error(error, name))
            }
        }
    }

    /// Starts a record of `size` bytes, which `write` then writes.
    fn start_record(&mut self, id: u32, stream_name: &str, size: u64, what: &str) -> Result<()> {
        #[cfg(feature = "cimfs")]
        if let Self::Image { image, name, copy } = self {
            if id == backup::BACKUP_ALTERNATE_DATA {
                *copy = None;
                let path = format!("{name}{stream_name}");
                return image.borrow_mut().add_alternate_stream(&path, size);
            }
            return Ok(());
        }
        self.write(&backup::stream_header(id, size, stream_name), what)
    }

    /// Writes the metadata in `file` as the first records.
    pub(super) fn write_metadata(&mut self, file: &NewFile<'_>) -> Result<()> {
        for (id, bytes, what) in [
            (
                backup::BACKUP_SECURITY_DATA,
                file.security_descriptor,
                "security descriptor",
            ),
            (
                backup::BACKUP_EA_DATA,
                file.extended_attributes,
                "extended attributes",
            ),
            (backup::BACKUP_REPARSE_DATA, file.reparse_data, "link"),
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
        .map_err(|error| error.context(format_args!("could not finish {}", self.name)))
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
        backup::BACKUP_DATA => "data".to_owned(),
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
    pub(super) extended_attributes: &'a [u8],
    /// Only links have it.
    pub(super) reparse_data: &'a [u8],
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

pub(super) fn archive_error(error: io::Error) -> Error {
    io_error(error, "could not read the layer archive")
}

pub(super) fn format_error(name: &str, error: FormatError) -> Error {
    invalid(format!("{name}: {}", error.0))
}
