// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Layers of Linux images, as disks a Linux utility VM mounts.
//!
//! A Linux VM can't use a layer folder on the host, so each layer becomes a
//! virtual disk with a read-only ext4 file system. [`import_layer`] writes one
//! from the layer's tar, on any operating system and without any other tool.
//! Files that the layer deletes from the layers below it become overlayfs
//! whiteouts, so the VM can stack the disks.
//!
//! [`export_layer`] goes the other way: it reads the changes that a container
//! made from its ext4 disk, and writes them as the tar of a new layer.
//!
//! Owners, modes, times, hard links, device files and extended attributes,
//! such as file capabilities and ACLs, are kept.
//!
//! ```no_run
//! # fn main() -> winerror_rs::Result<()> {
//! use std::fs::File;
//! use std::path::Path;
//!
//! use hcs_rs::layers::linux;
//!
//! let archive = File::open("alpine-layer.tar.gz")?;
//! let layer = linux::import_layer(Path::new("alpine.vhd"), archive)?;
//! println!("{} files, a disk of {} bytes", layer.files, layer.disk_size);
//! # Ok(())
//! # }
//! ```

mod ext4;
#[cfg(windows)]
mod scratch;
mod vhd;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::Path;

use tar::EntryType;
use winerror_rs::{Error, Result};

use self::ext4::{Inode, Kind, Metadata, Reader, WHITEOUT, Writer};
use super::format::{UnixTime, parse_pax_time};

const WHITEOUT_PREFIX: &[u8] = b".wh.";
/// Hides everything that the layers below have in its directory.
const OPAQUE_WHITEOUT: &[u8] = b".wh..wh..opq";
/// overlayfs's own extended attributes.
const OVERLAY_PREFIX: &[u8] = b"trusted.overlay.";
const OPAQUE_XATTR: &[u8] = b"trusted.overlay.opaque";
const PAX_XATTR_PREFIX: &str = "SCHILY.xattr.";

#[cfg(windows)]
pub use scratch::export_scratch;

/// What [`import_layer`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ImportedLinuxLayer {
    /// Entries in the archive, without deleted files.
    pub files: u64,
    /// Files deleted from the layers below.
    pub deleted: u64,
    /// Bytes of file content.
    pub bytes: u64,
    /// Size of the virtual disk file.
    pub disk_size: u64,
}

/// What [`export_layer`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ExportedLinuxLayer {
    /// Entries in the archive, without deleted files.
    pub files: u64,
    /// Files deleted from the layers below, and directories that hide what
    /// the layers below have in them.
    pub deleted: u64,
    /// Bytes of file content.
    pub bytes: u64,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Writes the layer in `archive`, a tar or gzipped tar, to the new virtual
/// disk `disk`, a fixed-size `.vhd` with one ext4 file system and no
/// partitions. If it fails, it deletes the disk.
///
/// `disk` must not exist yet.
pub fn import_layer(disk: &Path, archive: impl Read) -> Result<ImportedLinuxLayer> {
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(disk)
        .map_err(|error| Error::from(error).set_detail(disk.display().to_string()))?;
    let imported = write_disk(file, archive);
    if imported.is_err() {
        let _ = std::fs::remove_file(disk);
    }
    Ok(imported?)
}

fn write_disk(file: File, archive: impl Read) -> io::Result<ImportedLinuxLayer> {
    let archive = super::decompressed(archive)?;
    let disk = BufWriter::with_capacity(1 << 20, file);
    let (mut imported, size, mut disk) = write_ext4(disk, archive)?;
    disk.write_all(&vhd::footer(size))?;
    disk.into_inner()?.sync_all()?;
    imported.disk_size = size + vhd::FOOTER_SIZE;
    Ok(imported)
}

/// Writes a tar's files to an ext4 file system. Returns its size, and the
/// disk after its last byte.
fn write_ext4<W: Write + Seek>(
    disk: W,
    archive: impl Read,
) -> io::Result<(ImportedLinuxLayer, u64, W)> {
    let mut layer = Writer::new(disk)?;
    let mut imported = ImportedLinuxLayer::default();
    let mut archive = tar::Archive::new(archive);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind == EntryType::XGlobalHeader {
            continue;
        }
        let path = entry.path_bytes().into_owned();
        add_entry(&mut layer, &mut entry, kind, &path, &mut imported).map_err(|error| {
            let path = String::from_utf8_lossy(&path);
            io::Error::new(error.kind(), format!("{path}: {error}"))
        })?;
    }
    let (size, disk) = layer.finish()?;
    Ok((imported, size, disk))
}

fn add_entry<W: Write + Seek>(
    layer: &mut Writer<W>,
    entry: &mut tar::Entry<'_, impl Read>,
    kind: EntryType,
    path: &[u8],
    imported: &mut ImportedLinuxLayer,
) -> io::Result<()> {
    let metadata = tar_metadata(entry)?;
    let components = components(path)?;
    let Some((&name, parents)) = components.split_last() else {
        // The layer's root.
        *layer.metadata_mut(Writer::<W>::ROOT) = metadata;
        return Ok(());
    };
    let parent = parent_folder(layer, parents, metadata.modified)?;
    if name == OPAQUE_WHITEOUT {
        make_opaque(layer.metadata_mut(parent));
        imported.deleted += 1;
        return Ok(());
    }
    if let Some(deleted) = name.strip_prefix(WHITEOUT_PREFIX) {
        // Other records of aufs start with it twice. No layer needs them.
        if !deleted.starts_with(WHITEOUT_PREFIX) {
            delete(layer, parent, deleted)?;
            imported.deleted += 1;
        }
        return Ok(());
    }

    let node = match kind {
        EntryType::Directory => {
            match layer.lookup(parent, name) {
                Some(node) if layer.is_directory(node) => {
                    let old = layer.metadata_mut(node);
                    let opaque = old.xattrs.iter().find(|(name, _)| name == OPAQUE_XATTR);
                    let opaque = opaque.cloned();
                    *old = metadata;
                    old.xattrs.extend(opaque);
                }
                _ => {
                    new_directory(layer, parent, name, metadata)?;
                }
            }
            imported.files += 1;
            return Ok(());
        }
        EntryType::Regular | EntryType::Continuous | EntryType::GNUSparse => {
            imported.bytes += entry.size();
            layer.file(metadata, entry)?
        }
        EntryType::Symlink => {
            let target = entry.link_name_bytes();
            let target = target.ok_or_else(|| invalid("a link without a target"))?;
            layer.symlink(metadata, &target)?
        }
        EntryType::Link => {
            let target = entry.link_name_bytes();
            let target = target.ok_or_else(|| invalid("a link without a target"))?;
            let mut node = Writer::<W>::ROOT;
            for component in self::components(&target)? {
                node = layer
                    .lookup(node, component)
                    .ok_or_else(|| invalid("its link target is not in the layer"))?;
            }
            if layer.is_directory(node) {
                return Err(invalid("a hard link to a directory"));
            }
            node
        }
        EntryType::Char | EntryType::Block => {
            let header = entry.header();
            let major = header.device_major()?.unwrap_or(0);
            let minor = header.device_minor()?.unwrap_or(0);
            let kind = if kind == EntryType::Char {
                Kind::CharDevice(major, minor)
            } else {
                Kind::BlockDevice(major, minor)
            };
            layer.special(metadata, kind)
        }
        EntryType::Fifo => layer.special(metadata, Kind::Fifo),
        other => {
            return Err(invalid(format!(
                "entries of type {other:?} are not supported"
            )));
        }
    };
    layer.link(parent, name, node)?;
    imported.files += 1;
    Ok(())
}

/// Finds the folder `path`, and adds what is missing of it.
fn parent_folder<W: Write + Seek>(
    layer: &mut Writer<W>,
    path: &[&[u8]],
    modified: UnixTime,
) -> io::Result<usize> {
    let mut parent = Writer::<W>::ROOT;
    for &component in path {
        parent = match layer.lookup(parent, component) {
            Some(node) if layer.is_directory(node) => node,
            // A path never goes through a link, which could lead anywhere.
            Some(node) if !layer.is_whiteout(node) => {
                return Err(invalid("its parent is not a directory"));
            }
            _ => {
                let metadata = Metadata {
                    mode: 0o755,
                    modified,
                    accessed: modified,
                    changed: modified,
                    ..Metadata::default()
                };
                new_directory(layer, parent, component, metadata)?
            }
        };
    }
    Ok(parent)
}

/// Hides `name`, which a layer below has.
fn delete<W: Write + Seek>(layer: &mut Writer<W>, parent: usize, name: &[u8]) -> io::Result<()> {
    match layer.lookup(parent, name) {
        // The same archive has a new directory with that name, which must
        // not show what the layers below have in theirs.
        Some(node) if layer.is_directory(node) => make_opaque(layer.metadata_mut(node)),
        Some(_) => {}
        None => {
            let whiteout = layer.special(Metadata::default(), WHITEOUT);
            layer.link(parent, name, whiteout)?;
        }
    }
    Ok(())
}

/// Adds a directory in place of what has that name.
fn new_directory<W: Write + Seek>(
    layer: &mut Writer<W>,
    parent: usize,
    name: &[u8],
    mut metadata: Metadata,
) -> io::Result<usize> {
    let old = layer.lookup(parent, name);
    if old.is_some_and(|node| layer.is_whiteout(node)) {
        make_opaque(&mut metadata);
    }
    layer.directory(parent, name, metadata)
}

/// Makes a directory hide what the layers below have in it.
fn make_opaque(metadata: &mut Metadata) {
    metadata.xattrs.retain(|(name, _)| name != OPAQUE_XATTR);
    let opaque = (OPAQUE_XATTR.to_vec(), b"y".to_vec());
    metadata.xattrs.push(opaque);
}

/// The components of an entry's path, which is always from the layer's root.
fn components(path: &[u8]) -> io::Result<Vec<&[u8]>> {
    let components: Vec<_> = path
        .split(|&byte| byte == b'/')
        .filter(|component| !matches!(*component, b"" | b"."))
        .collect();
    if components.contains(&&b".."[..]) || path.contains(&0) {
        return Err(invalid("a path can't have .. or a null byte"));
    }
    Ok(components)
}

fn tar_metadata(entry: &mut tar::Entry<'_, impl Read>) -> io::Result<Metadata> {
    let header = entry.header();
    let modified = UnixTime {
        seconds: header.mtime()? as i64,
        nanoseconds: 0,
    };
    let mut metadata = Metadata {
        mode: (header.mode()? & 0o7777) as u16,
        uid: u32::try_from(header.uid()?).map_err(|_| invalid("its owner is not valid"))?,
        gid: u32::try_from(header.gid()?).map_err(|_| invalid("its group is not valid"))?,
        modified,
        accessed: modified,
        changed: modified,
        xattrs: Vec::new(),
    };
    let (mut accessed, mut changed) = (None, None);
    let Some(extensions) = entry.pax_extensions()? else {
        return Ok(metadata);
    };
    for extension in extensions {
        let extension = extension?;
        let Ok(key) = extension.key() else { continue };
        let value = extension.value_bytes();
        if let Some(name) = key.strip_prefix(PAX_XATTR_PREFIX) {
            // Not overlayfs's: the archive has whiteouts for those.
            if !name.as_bytes().starts_with(OVERLAY_PREFIX) {
                let xattr = (name.as_bytes().to_vec(), value.to_vec());
                metadata.xattrs.push(xattr);
            }
            continue;
        }
        let text = || {
            extension
                .value()
                .map_err(|_| invalid(format!("{key} is not text")))
        };
        let time = || parse_pax_time(text()?).map_err(|error| invalid(error.0));
        let id = || {
            text()?
                .parse()
                .map_err(|_| invalid(format!("{key} is not valid")))
        };
        match key {
            "mtime" => metadata.modified = time()?,
            "atime" => accessed = Some(time()?),
            "ctime" => changed = Some(time()?),
            "uid" => metadata.uid = id()?,
            "gid" => metadata.gid = id()?,
            _ => {}
        }
    }
    metadata.accessed = accessed.unwrap_or(metadata.modified);
    metadata.changed = changed.unwrap_or(metadata.modified);
    Ok(metadata)
}

/// Writes the files in the folder `folder` of an ext4 disk to `archive`, as
/// the tar of a layer. `disk` is the raw contents of the disk, which nothing
/// may have mounted.
///
/// For a container's changes, `folder` is the upper folder of its overlayfs.
/// Files that the container deleted become the `.wh.` entries that image
/// layers have for them.
pub fn export_layer(
    disk: impl Read + Seek,
    folder: &str,
    archive: impl Write,
) -> Result<ExportedLinuxLayer> {
    Ok(read_ext4(disk, folder, archive)?)
}

fn read_ext4(
    disk: impl Read + Seek,
    folder: &str,
    archive: impl Write,
) -> io::Result<ExportedLinuxLayer> {
    let mut disk = Reader::open(disk)?;
    let mut root = disk.root()?;
    for component in components(folder.as_bytes())? {
        let entries = disk.directory(&root)?;
        let entry = entries.iter().find(|(name, _)| name == component);
        let (_, inode) = entry.ok_or_else(|| {
            let error = format!("the disk has no folder {folder}");
            io::Error::new(io::ErrorKind::NotFound, error)
        })?;
        root = disk.inode(*inode)?;
    }
    let mut export = Export {
        disk,
        archive: tar::Builder::new(archive),
        links: HashMap::new(),
        exported: ExportedLinuxLayer::default(),
    };
    export.directory(&root)?;
    export.archive.into_inner()?.flush()?;
    Ok(export.exported)
}

struct Export<R, W: Write> {
    disk: Reader<R>,
    archive: tar::Builder<W>,
    /// Where the archive has the files with several names, by their inode.
    links: HashMap<u32, Vec<u8>>,
    exported: ExportedLinuxLayer,
}

impl<R: Read + Seek, W: Write> Export<R, W> {
    /// Exports what is in a directory, and in the ones below it.
    fn directory(&mut self, directory: &Inode) -> io::Result<()> {
        let mut path = Vec::new();
        let mut seen = HashSet::from([directory.number]);
        // What is left of each open directory, and the length of its path.
        let mut open = vec![(self.disk.directory(directory)?.into_iter(), 0)];
        while let Some((entries, length)) = open.last_mut() {
            path.truncate(*length);
            let Some((name, inode)) = entries.next() else {
                open.pop();
                continue;
            };
            let inode = self.disk.inode(inode)?;
            if inode.kind == WHITEOUT {
                path.extend(WHITEOUT_PREFIX);
                path.extend(&name);
                self.whiteout(&path)?;
                continue;
            }
            // Every ext4 file system has one, which is not the layer's.
            let empty =
                |disk: &mut Reader<R>| Ok::<_, io::Error>(disk.directory(&inode)?.is_empty());
            if inode.number == ext4::LOST_FOUND_INODE
                && name == b"lost+found"
                && empty(&mut self.disk)?
            {
                continue;
            }
            path.extend(&name);
            self.entry(&inode, &mut path).map_err(|error| {
                let path = String::from_utf8_lossy(&path);
                io::Error::new(error.kind(), format!("{path}: {error}"))
            })?;
            if inode.kind == Kind::Directory {
                if !seen.insert(inode.number) {
                    return Err(invalid("a directory is in two places"));
                }
                open.push((self.disk.directory(&inode)?.into_iter(), path.len()));
            }
        }
        Ok(())
    }

    /// Exports one file. The path of a directory gets its slash.
    fn entry(&mut self, inode: &Inode, path: &mut Vec<u8>) -> io::Result<()> {
        let overlay = |name: &[u8]| inode.metadata.xattrs.iter().find(|xattr| xattr.0 == name);
        if overlay(b"trusted.overlay.redirect").is_some()
            || overlay(b"trusted.overlay.metacopy").is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "overlayfs with redirected directories or metadata copies can't be exported",
            ));
        }
        // The archive format has no sockets, and they mean nothing in one.
        if inode.kind == Kind::Socket {
            return Ok(());
        }
        let mut header = tar::Header::new_ustar();
        header.set_size(0);
        let mut target = Vec::new();
        if inode.kind == Kind::Directory {
            path.push(b'/');
            header.set_entry_type(EntryType::Directory);
        } else if let Some(first) = self.links.get(&inode.number) {
            header.set_entry_type(EntryType::Link);
            target.clone_from(first);
        } else {
            if inode.links > 1 {
                self.links.insert(inode.number, path.clone());
            }
            match inode.kind {
                Kind::File => {
                    header.set_entry_type(EntryType::Regular);
                    header.set_size(inode.size);
                }
                Kind::Symlink => {
                    header.set_entry_type(EntryType::Symlink);
                    target = self.disk.link_target(inode)?;
                }
                Kind::CharDevice(major, minor) => {
                    header.set_entry_type(EntryType::Char);
                    header.set_device_major(major)?;
                    header.set_device_minor(minor)?;
                }
                Kind::BlockDevice(major, minor) => {
                    header.set_entry_type(EntryType::Block);
                    header.set_device_major(major)?;
                    header.set_device_minor(minor)?;
                }
                _ => header.set_entry_type(EntryType::Fifo),
            }
        }
        let is_link = header.entry_type() == EntryType::Link;
        self.header(&mut header, path, &target, &inode.metadata)?;
        self.archive.get_mut().write_all(header.as_bytes())?;
        if inode.kind == Kind::File && !is_link {
            self.disk.copy(inode, self.archive.get_mut())?;
            let padding = inode.size.next_multiple_of(512) - inode.size;
            let padding = &[0; 512][..padding as usize];
            self.archive.get_mut().write_all(padding)?;
            self.exported.bytes += inode.size;
        }
        self.exported.files += 1;

        if inode.kind == Kind::Directory
            && overlay(OPAQUE_XATTR).is_some_and(|(_, value)| value == b"y")
        {
            let length = path.len();
            path.extend(OPAQUE_WHITEOUT);
            self.whiteout(path)?;
            path.truncate(length);
        }
        Ok(())
    }

    fn whiteout(&mut self, path: &[u8]) -> io::Result<()> {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(EntryType::Regular);
        header.set_size(0);
        self.header(&mut header, path, b"", &Metadata::default())?;
        self.archive.get_mut().write_all(header.as_bytes())?;
        self.exported.deleted += 1;
        Ok(())
    }

    /// Fills in `header`, and writes a PAX header before it with what it has
    /// no room for.
    fn header(
        &mut self,
        header: &mut tar::Header,
        path: &[u8],
        target: &[u8],
        metadata: &Metadata,
    ) -> io::Result<()> {
        let mut records: Vec<(String, Vec<u8>)> = Vec::new();
        for (key, value, at, length) in [("path", path, 0, 100), ("linkpath", target, 157, 100)] {
            let short = &value[..value.len().min(length)];
            header.as_mut_bytes()[at..at + short.len()].copy_from_slice(short);
            if value.len() > length || !value.is_ascii() {
                records.push((key.to_owned(), value.to_vec()));
            }
        }
        // What the octal fields hold.
        for (key, id) in [("uid", metadata.uid), ("gid", metadata.gid)] {
            let short = if id < 1 << 21 { id } else { 0 };
            if key == "uid" {
                header.set_uid(short.into());
            } else {
                header.set_gid(short.into());
            }
            if short != id {
                records.push((key.to_owned(), id.to_string().into_bytes()));
            }
        }
        header.set_mode(metadata.mode.into());
        let time = metadata.modified;
        let fits = (0..1 << 33).contains(&time.seconds);
        header.set_mtime(if fits { time.seconds as u64 } else { 0 });
        if !fits || time.nanoseconds != 0 {
            records.push(("mtime".to_owned(), time.to_pax().into_bytes()));
        }
        for (name, value) in &metadata.xattrs {
            if name.starts_with(OVERLAY_PREFIX) {
                continue;
            }
            let name = std::str::from_utf8(name)
                .map_err(|_| invalid("the name of an extended attribute is not UTF-8"))?;
            records.push((format!("{PAX_XATTR_PREFIX}{name}"), value.clone()));
        }
        header.set_cksum();
        if !records.is_empty() {
            let records = records
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_slice()));
            self.archive.append_pax_extensions(records)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
