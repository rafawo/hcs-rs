// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Importing Windows container image layers from their tar archives,
//! natively: no expandlayer.exe, wclayer or other tool.
//!
//! An image layer is a tar, usually gzipped, in the format Docker and
//! containerd use for Windows. Each entry carries its Windows metadata in
//! PAX records: attributes, the security descriptor, extended attributes
//! and creation time. Alternate data streams follow their file as
//! `file:stream` entries. [`import_base_layer`] restores every entry to the
//! layer folder as a Win32 backup stream, so all of that is kept, then sets
//! up the layer's VHDs with [`storage`](crate::storage).
//!
//! Every entry is opened relative to the layer folder, one component at a
//! time, without following links. Names with `..`, absolute names, and
//! paths through a link the archive created are refused, so a malicious
//! archive can't write outside the layer.
//!
//! Importing needs administrator rights: the backup, restore, security and
//! symbolic link privileges are enabled on the importing thread for the
//! duration.
//!
//! ```no_run
//! # fn main() -> winerror_rs::Result<()> {
//! use std::fs::File;
//! use std::path::Path;
//!
//! use hcs_rs::layers;
//!
//! let archive = File::open(r"C:\downloads\nanoserver-layer.tar.gz").unwrap();
//! let imported = layers::import_base_layer(Path::new(r"C:\layers\nanoserver"), archive)?;
//! println!("{} files, {} bytes", imported.files, imported.bytes);
//! # Ok(())
//! # }
//! ```

mod format;
#[cfg(windows)]
mod writer;

#[cfg(windows)]
pub use windows::*;

#[cfg(windows)]
mod windows {
    use std::io::{self, BufRead, BufReader, Read};
    use std::path::Path;

    use tar::EntryType;
    use winerror_rs::{Error, Result, codes};

    use super::format::{self, BasicInfo, FormatError, WindowsMetadata};
    use super::writer::{BackupStream, Open, Root, set_basic_info, with_backup_privileges};
    use crate::storage;

    /// What [`import_base_layer`] imported.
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
            let imported = with_backup_privileges(|| unpack(layer, archive))?;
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

    fn io_error(error: io::Error, path: &Path) -> Error {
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

    fn format_error(name: &str, error: FormatError) -> Error {
        Error::with_detail(codes::E_INVALIDARG, format!("{name}: {}", error.0))
    }

    /// Wraps `archive` in a gzip decoder if it starts with the gzip magic.
    fn decompressed<'a>(archive: impl Read + 'a) -> Result<Box<dyn Read + 'a>> {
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

    /// The file being written, which alternate data streams that follow it
    /// are added to.
    struct Current {
        name: String,
        stream: BackupStream,
        info: BasicInfo,
    }

    impl Current {
        /// Finishes the file: its attributes and times are set last, since
        /// a read-only file can't take more streams and writing changes
        /// its times.
        fn finish(self) -> Result<()> {
            set_basic_info(self.stream.handle(), &self.info)
                .map_err(|error| error.set_detail(format!("could not finish {}", self.name)))
        }
    }

    /// Copies `reader` into the backup stream as one record.
    fn copy_record(
        stream: &mut BackupStream,
        id: u32,
        stream_name: &str,
        size: u64,
        reader: &mut impl Read,
    ) -> Result<u64> {
        let what = match id {
            format::BACKUP_DATA => "data".to_owned(),
            _ => format!("stream {stream_name}"),
        };
        stream.write(&format::stream_header(id, size, stream_name), &what)?;
        let mut buffer = vec![0u8; 1 << 20];
        let mut left = size;
        while left > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let read = reader.read(&mut buffer[..want]).map_err(archive_error)?;
            if read == 0 {
                return Err(archive_error(io::ErrorKind::UnexpectedEof.into()));
            }
            stream.write(&buffer[..read], &what)?;
            left -= read as u64;
        }
        Ok(size)
    }

    fn unpack(layer: &Path, archive: impl Read) -> Result<ImportedLayer> {
        let root = Root::open(layer)?;
        let mut tar = tar::Archive::new(decompressed(archive)?);
        let mut imported = ImportedLayer::default();
        let mut current: Option<Current> = None;
        // Directory times change as their contents are created, so they are
        // set again at the end, innermost first.
        let mut directories: Vec<(String, BasicInfo)> = Vec::new();

        for entry in tar.entries().map_err(archive_error)? {
            let mut entry = entry.map_err(archive_error)?;
            let name = String::from_utf8(entry.path_bytes().into_owned()).map_err(|_| {
                Error::with_detail(codes::E_INVALIDARG, "an entry name is not UTF-8")
            })?;
            let kind = entry.header().entry_type();

            if let Some(open) = current.as_mut() {
                if kind == EntryType::Regular || kind == EntryType::Continuous {
                    if let Some(stream_name) = format::alternate_stream_name(&open.name, &name) {
                        let size = entry.size();
                        imported.bytes += copy_record(
                            &mut open.stream,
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

            if format::whiteout_target(&name).is_some() {
                return Err(Error::with_detail(
                    codes::E_INVALIDARG,
                    format!("{name}: a base layer can't delete files from a parent"),
                ));
            }
            let components =
                format::split_name(&name).map_err(|error| format_error(&name, error))?;

            match kind {
                EntryType::Link => {
                    let target = entry
                        .link_name_bytes()
                        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                        .ok_or_else(|| {
                            Error::with_detail(
                                codes::E_INVALIDARG,
                                format!("{name}: hard link without a target"),
                            )
                        })?;
                    let target_components = format::split_name(&target)
                        .map_err(|error| format_error(&target, error))?;
                    root.link(&components, &target_components)?;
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

                    let handle = root.open_relative(
                        &components,
                        Open::Create {
                            attributes: info.attributes,
                        },
                    )?;
                    let mut stream = BackupStream::new(handle, &name);
                    if let Some(descriptor) = &meta.security_descriptor {
                        stream.write(
                            &format::stream_header(
                                format::BACKUP_SECURITY_DATA,
                                descriptor.len() as u64,
                                "",
                            ),
                            "security descriptor",
                        )?;
                        stream.write(descriptor, "security descriptor")?;
                    }
                    if !meta.extended_attributes.is_empty() {
                        let eas = format::encode_extended_attributes(&meta.extended_attributes)
                            .map_err(|error| format_error(&name, error))?;
                        stream.write(
                            &format::stream_header(format::BACKUP_EA_DATA, eas.len() as u64, ""),
                            "extended attributes",
                        )?;
                        stream.write(&eas, "extended attributes")?;
                    }
                    if kind == EntryType::Symlink {
                        let target = entry
                            .link_name_bytes()
                            .map(|bytes| String::from_utf8_lossy(&bytes).replace('/', "\\"))
                            .unwrap_or_default();
                        let reparse = format::encode_reparse_point(&target, meta.mount_point)
                            .map_err(|error| format_error(&name, error))?;
                        stream.set_reparse_point(&reparse).map_err(|error| {
                            error.set_detail(format!("could not create the link {name}"))
                        })?;
                    }
                    if kind == EntryType::Regular || kind == EntryType::Continuous {
                        let size = entry.size();
                        imported.bytes +=
                            copy_record(&mut stream, format::BACKUP_DATA, "", size, &mut entry)?;
                    }
                    if info.is_dir() {
                        directories.push((components.join("/"), info));
                    }
                    imported.files += 1;
                    current = Some(Current { name, stream, info });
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

        for (name, info) in directories.iter().rev() {
            let components: Vec<&str> = name.split('/').collect();
            let handle = root.open_relative(&components, Open::Directory)?;
            set_basic_info(&handle, info)?;
        }
        Ok(imported)
    }
}
