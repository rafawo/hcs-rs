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
//! [`LinuxLayerImport`] has options, such as the hashes that a confidential VM
//! checks its layers with.
//!
//! Files that the layer deletes from the layers below it become overlayfs
//! whiteouts, so the VM can stack the disks. What overlayfs can't do is hide
//! everything below a layer: see [`ImportedLinuxLayer::hides_layers_below`].
//!
//! [`export_layer`] goes the other way: it reads the changes that a container
//! made from its ext4 disk, and writes them as the tar of a new layer.
//!
//! Owners, modes, times, hard links, device files and extended attributes,
//! such as file capabilities and ACLs, are kept. Three things can differ from
//! what a container engine on Linux makes of a layer:
//!
//! - A folder that has files in the archive, but no entry of its own, gets the
//!   mode 755 and belongs to root, also if a layer below says something else.
//! - Paths that lead through a symbolic link of the same layer are refused.
//! - Extended attributes outside Linux's namespaces, such as those that
//!   macOS's `tar` writes, are left out.
//!
//! ```no_run
//! # fn main() -> hcs_rs::Result<()> {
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
#[cfg(any(windows, feature = "dkreg"))]
mod verity;
pub(crate) mod vhd;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::Path;

use tar::EntryType;
use winerror_rs::Result;

use self::ext4::{Inode, Kind, Metadata, OPAQUE_XATTR, Reader, WHITEOUT, Writer};
use super::archive::{Archive, Entry, invalid, pax_header, unsupported};
use super::format::{UnixTime, parse_pax_time};
use crate::error::io_error;

const WHITEOUT_PREFIX: &[u8] = b".wh.";
/// Hides everything that the layers below have in its directory.
const OPAQUE_WHITEOUT: &[u8] = b".wh..wh..opq";
/// overlayfs's own extended attributes.
const OVERLAY_PREFIX: &[u8] = b"trusted.overlay.";
/// overlayfs only sets them if it is told to.
const UNSUPPORTED_XATTRS: [&[u8]; 2] = [b"trusted.overlay.redirect", b"trusted.overlay.metacopy"];
/// A folder that overlayfs copied from a layer below has it.
const ORIGIN_XATTR: &[u8] = b"trusted.overlay.origin";
const PAX_XATTR_PREFIX: &str = "SCHILY.xattr.";
/// How long a path can be that Linux opens.
const MAX_PATH: usize = 4095;
/// How large a folder on a disk can be together with the ones that it is in, so
/// that a damaged disk doesn't take all memory. Millions of names fit, and take
/// up to six times as much memory.
const MAX_FOLDERS: u64 = 128 << 20;
/// How much memory the paths of files with hard links can take.
const MAX_LINK_PATHS: usize = 1 << 30;
/// How much of a disk can be read for nothing in the archive: folders, and a block
/// for each file that is left out. On a damaged disk, all folders can have the same
/// blocks, so an export could go on for days, and who gets the archive wouldn't see
/// that. This is enough for the folders of a hundred million files.
const MAX_UNWRITTEN: u64 = 4 << 30;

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
    /// The root hash, if the disk has [dm-verity](LinuxLayerImport::dm_verity)
    /// hashes.
    pub root_hash: Option<[u8; 32]>,
    /// The layer hides everything in the layers below it. overlayfs can only
    /// do that for a folder in a layer, so leave out the disks below this one.
    pub hides_layers_below: bool,
}

/// What [`export_layer`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ExportedLinuxLayer {
    /// Entries in the archive, without deleted files.
    pub files: u64,
    /// Files deleted from the layers below, sockets that may have replaced
    /// one, and directories that hide what the layers below have in them.
    pub deleted: u64,
    /// Bytes of file content.
    pub bytes: u64,
}

/// Options for importing a Linux layer. [`import_layer`] uses the defaults.
#[derive(Debug, Clone)]
#[must_use = "options do nothing until they are used"]
pub struct LinuxLayerImport {
    max_disk_size: u64,
    #[cfg(any(windows, feature = "dkreg"))]
    dm_verity: bool,
}

impl Default for LinuxLayerImport {
    fn default() -> Self {
        Self {
            max_disk_size: 16 << 30,
            #[cfg(any(windows, feature = "dkreg"))]
            dm_verity: false,
        }
    }
}

impl LinuxLayerImport {
    /// The default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The largest virtual disk file that the import may write, in bytes. A
    /// layer that needs more fails with `ERROR_FILE_TOO_LARGE`. Default 16 GiB.
    /// No disk gets larger than 512 GiB, and no file in it larger than 170 GiB.
    ///
    /// A small archive can have very large files, so this is what keeps a
    /// stranger's layer from filling up the host's disk. Every name in the
    /// layer counts as at least 4 KiB, which also limits how much memory the
    /// import takes: some hundred bytes for each.
    pub fn max_disk_size(mut self, bytes: u64) -> Self {
        self.max_disk_size = bytes;
        self
    }

    /// Whether to add the hashes that Linux's dm-verity checks the files with.
    /// Default `false`. They make the disk about 1% larger.
    ///
    /// Confidential VMs need them: the agent in such a VM refuses layers
    /// without, and the VM's security policy has the root hashes of the layers
    /// that it may use, in lowercase hexadecimal digits. Other VMs ignore them.
    ///
    /// The result has the root hash, and [`root_hash`] reads it from the disk.
    /// The same layer always gets the same one from this version of the crate.
    /// Other programs, and maybe other versions, put the files in other places
    /// on the disk, so theirs differ.
    ///
    /// On other systems than Windows, this needs the feature `pull` or `dkreg`,
    /// which bring SHA-256. **Not tested** in a VM. The tests compare the hashes
    /// with those of [hcsshim](https://github.com/microsoft/hcsshim).
    #[cfg(any(windows, feature = "dkreg"))]
    pub fn dm_verity(mut self, add: bool) -> Self {
        self.dm_verity = add;
        self
    }

    /// The name of the file with the disk for the layer with the digest `hex`.
    #[cfg(feature = "dkreg")]
    pub(super) fn disk_name(&self, hex: &str) -> String {
        // A disk without hashes must not be taken for one that has them.
        let extension = if self.dm_verity { "verity.vhd" } else { "vhd" };
        format!("{hex}.{extension}")
    }

    /// Writes the layer in `archive`, a tar or gzipped tar, to the new virtual
    /// disk `disk`, a fixed-size `.vhd` with one ext4 file system and no
    /// partitions. If it fails, it deletes the disk.
    ///
    /// `disk` must not exist yet. `archive` is read to its end. Nothing checks
    /// that it has the digest that an image promises for it, as `pull_linux`
    /// does.
    pub fn import(&self, disk: &Path, archive: impl Read) -> Result<ImportedLinuxLayer> {
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(disk)
            .map_err(|error| io_error(error, disk.display()))?;
        let imported = self.write_disk(file, archive);
        if imported.is_err() {
            let _ = std::fs::remove_file(disk);
        }
        Ok(imported?)
    }

    fn write_disk(&self, file: File, archive: impl Read) -> io::Result<ImportedLinuxLayer> {
        let archive = super::decompressed(archive)?;
        let disk = BufWriter::with_capacity(1 << 20, file);
        let max_size = self.max_disk_size.saturating_sub(vhd::FOOTER_SIZE);
        let (mut imported, size, disk) = write_ext4(disk, archive, max_size)?;
        let mut disk = disk.into_inner()?;
        #[cfg(any(windows, feature = "dkreg"))]
        let size = if self.dm_verity {
            let (root_hash, size) = verity::append(&mut disk, size, max_size)?;
            imported.root_hash = Some(root_hash);
            size
        } else {
            size
        };
        disk.write_all(&vhd::footer(size))?;
        disk.sync_all()?;
        imported.disk_size = size + vhd::FOOTER_SIZE;
        Ok(imported)
    }
}

/// Writes the layer in `archive`, a tar or gzipped tar, to the new virtual
/// disk `disk`. See [`LinuxLayerImport`] for the options, and its
/// [`import`](LinuxLayerImport::import) for the details.
pub fn import_layer(disk: &Path, archive: impl Read) -> Result<ImportedLinuxLayer> {
    LinuxLayerImport::new().import(disk, archive)
}

/// Reads the root hash from a disk with [dm-verity](LinuxLayerImport::dm_verity)
/// hashes, as it is in a security policy. It doesn't check that the rest of the
/// disk matches it, which the VM does.
#[cfg(any(windows, feature = "dkreg"))]
pub fn root_hash(disk: &Path) -> Result<[u8; 32]> {
    let read = || {
        let file = File::open(disk)?;
        let size = Reader::open(&file)?.size();
        verity::root_hash(&file, size)
    };
    read().map_err(|error| io_error(error, disk.display()))
}

/// Whether the layer on a disk has
/// [`hides_layers_below`](ImportedLinuxLayer::hides_layers_below).
#[cfg(feature = "dkreg")]
pub(super) fn hides_layers_below(disk: &Path) -> Result<bool> {
    let read = || Ok(is_opaque(&Reader::open(File::open(disk)?)?.root()?));
    read().map_err(|error| io_error(error, disk.display()))
}

/// Writes a tar's files to an ext4 file system of at most `max_size` bytes.
/// Returns its size, and the disk after its last byte.
fn write_ext4<W: Write + Seek>(
    disk: W,
    archive: impl Read,
    max_size: u64,
) -> io::Result<(ImportedLinuxLayer, u64, W)> {
    let mut layer = Writer::new(disk, max_size)?;
    let mut imported = ImportedLinuxLayer::default();
    let mut archive = Archive::new(archive);
    while let Some(mut entry) = archive.next_entry()? {
        add_entry(&mut layer, &mut entry, &mut imported)
            .map_err(|error| with_path(&entry.path, error))?;
    }
    let (size, disk) = layer.finish()?;
    Ok((imported, size, disk))
}

/// Says which file `error` is about.
fn with_path(path: &[u8], error: io::Error) -> io::Error {
    let path = String::from_utf8_lossy(&path[..path.len().min(MAX_PATH)]);
    io::Error::new(error.kind(), format!("{path}: {error}"))
}

fn add_entry<W: Write + Seek>(
    layer: &mut Writer<W>,
    entry: &mut Entry<'_, impl Read>,
    imported: &mut ImportedLinuxLayer,
) -> io::Result<()> {
    let metadata = tar_metadata(entry)?;
    let path = entry.path.clone();
    let components = components(&path)?;
    let Some((&name, parents)) = components.split_last() else {
        if entry.kind != EntryType::Directory {
            return Err(invalid("the layer's root is not a directory"));
        }
        return layer.set_metadata(Writer::<W>::ROOT, metadata);
    };
    let parent = parent_folder(layer, parents, metadata.modified)?;
    if name == OPAQUE_WHITEOUT {
        layer.set_opaque(parent);
        imported.deleted += 1;
        imported.hides_layers_below |= parent == Writer::<W>::ROOT;
        return Ok(());
    }
    if let Some(deleted) = name.strip_prefix(WHITEOUT_PREFIX) {
        if matches!(deleted, b"" | b"." | b"..") {
            return Err(invalid("no file with that name can be deleted"));
        }
        // Other records of aufs start with it twice. No layer needs them.
        if !deleted.starts_with(WHITEOUT_PREFIX) {
            delete(layer, parent, deleted)?;
            imported.deleted += 1;
        }
        return Ok(());
    }

    let node = match entry.kind {
        EntryType::Directory => {
            match layer.lookup(parent, name) {
                // Its entry can come after what is in it.
                Some(node) if layer.is_directory(node) => layer.set_metadata(node, metadata)?,
                _ => {
                    new_directory(layer, parent, name, metadata)?;
                }
            }
            imported.files += 1;
            return Ok(());
        }
        EntryType::Regular | EntryType::Continuous | EntryType::GNUSparse => {
            let file = layer.file(metadata, entry.size, &mut *entry)?;
            // Only now is it known to be a size that a file can have.
            imported.bytes += entry.size;
            file
        }
        EntryType::Symlink => layer.symlink(metadata, &entry.target)?,
        EntryType::Link => {
            let mut node = Writer::<W>::ROOT;
            for component in self::components(&entry.target)? {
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
            let (major, minor) = entry.header.device()?;
            // The numbers have 12 and 20 bits in Linux.
            if !(0..1 << 12).contains(&major) || !(0..1 << 20).contains(&minor) {
                return Err(invalid(format!("no device has the number {major}:{minor}")));
            }
            let (major, minor) = (major as u32, minor as u32);
            let kind = if entry.kind == EntryType::Char {
                Kind::CharDevice(major, minor)
            } else {
                Kind::BlockDevice(major, minor)
            };
            layer.special(metadata, kind)?
        }
        EntryType::Fifo => layer.special(metadata, Kind::Fifo)?,
        other => {
            let kind = other.as_byte().escape_ascii();
            return Err(unsupported(format!(
                "entries of type {kind} are not supported"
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
        Some(node) if layer.is_directory(node) => layer.set_opaque(node),
        Some(_) => {}
        None => {
            let whiteout = layer.special(Metadata::default(), WHITEOUT)?;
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
    metadata: Metadata,
) -> io::Result<usize> {
    // A file or whiteout would hide what is below, so what replaces it does.
    let hides = layer.lookup(parent, name).is_some();
    let directory = layer.directory(parent, name, metadata)?;
    if hides {
        layer.set_opaque(directory);
    }
    Ok(directory)
}

/// The components of an entry's path, which is always from the layer's root.
/// No component leads back up.
fn components(path: &[u8]) -> io::Result<Vec<&[u8]>> {
    if path.len() > MAX_PATH || path.contains(&0) {
        return Err(invalid(
            "a path can't have more than 4,095 bytes, or a null byte",
        ));
    }
    let mut components = Vec::new();
    for component in path.split(|&byte| byte == b'/') {
        match component {
            b"" | b"." => {}
            b".." => {
                let last = components.pop();
                last.ok_or_else(|| invalid("a path leads out of the layer with .."))?;
            }
            _ => components.push(component),
        }
    }
    Ok(components)
}

fn tar_metadata<R>(entry: &Entry<'_, R>) -> io::Result<Metadata> {
    let header = &entry.header;
    let id = |key: &str, from_header: io::Result<i64>| {
        let id = match entry.text(key)? {
            Some(text) => text.parse().ok(),
            None => Some(from_header?),
        };
        // A negative one is another way to write a large one, as for `chown`.
        let range = i64::from(i32::MIN)..=i64::from(u32::MAX);
        let id = id.filter(|id| range.contains(id));
        id.map(|id| id as u32)
            .ok_or_else(|| invalid(format!("its {key} is not valid")))
    };
    let time = |key: &str| {
        let time = entry.text(key)?.map(parse_pax_time).transpose();
        time.map_err(|error| invalid(error.0))
    };
    let modified = match time("mtime")? {
        Some(time) => time,
        None => UnixTime {
            seconds: header.mtime()?,
            nanoseconds: 0,
        },
    };
    let xattrs = entry.records.iter().filter_map(|(key, value)| {
        let name = key.strip_prefix(PAX_XATTR_PREFIX.as_bytes())?;
        // Not overlayfs's: the archive has whiteouts for those.
        let own = !name.starts_with(OVERLAY_PREFIX);
        own.then(|| (name.to_vec(), value.clone()))
    });
    Ok(Metadata {
        mode: (header.mode()? & 0o7777) as u16,
        uid: id("uid", header.uid())?,
        gid: id("gid", header.gid())?,
        modified,
        accessed: time("atime")?.unwrap_or(modified),
        changed: time("ctime")?.unwrap_or(modified),
        xattrs: xattrs.collect(),
    })
}

/// Writes the files in the folder `folder` of an ext4 disk to `archive`, as
/// the tar of a layer. `disk` is the raw contents of the disk, which nothing
/// may have mounted.
///
/// For a container's changes, `folder` is the upper folder of its overlayfs.
/// Files that the container deleted become the `.wh.` entries that image
/// layers have for them.
///
/// It fails for what would make a wrong layer, or can't be read:
///
/// - A file system that wasn't unmounted cleanly, or has errors.
/// - The ext4 features `inline_data`, `ea_inode`, `meta_bg`, `encrypt` and
///   `casefold`, and files without extents, as ext2 and ext3 have them. A disk
///   that `mkfs.ext4` makes without such options is fine.
/// - Changes that overlayfs made with its options `redirect_dir` or `metacopy`.
/// - Files whose names start with `.wh.`, paths of more than 4,095 bytes, and
///   some million files that are in one folder or have hard links.
///
/// Left out are extended attributes with `=` in their name, sockets, and the
/// mode, owner and attributes of `folder` itself. If a layer below may have a
/// file where a socket is now, the archive deletes that file. The checksums
/// that ext4 has for its own data aren't compared.
///
/// Holes in files are written as zeros, so the archive can be much larger than
/// the disk. For a container that isn't trusted, `archive` can limit that by
/// failing after some size.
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
        let names = disk.directory(&root, MAX_FOLDERS)?;
        let found = names.iter().find(|(name, _)| name == component);
        let (_, inode) = found.ok_or_else(|| {
            let error = format!("the disk has no folder {folder}");
            io::Error::new(io::ErrorKind::NotFound, error)
        })?;
        root = disk.inode(*inode)?;
        if root.kind != Kind::Directory {
            let error = format!("{folder} on the disk is not a folder");
            return Err(io::Error::new(io::ErrorKind::NotADirectory, error));
        }
    }
    let mut export = Export::new(disk, archive);
    if is_opaque(&root) {
        export.whiteout(OPAQUE_WHITEOUT)?;
    }
    export.open(&root, 0)?;
    export.walk()?;
    // The end of an archive. After an error, it isn't there.
    export.archive.write_all(&[0; 1024])?;
    export.archive.flush()?;
    Ok(export.exported)
}

/// Whether a directory hides what the layers below have in it.
fn is_opaque(directory: &Inode) -> bool {
    let mut xattrs = directory.metadata.xattrs.iter();
    xattrs.any(|(name, value)| name == OPAQUE_XATTR && value == b"y")
}

struct Export<R, W> {
    disk: Reader<R>,
    archive: W,
    /// The folder whose files come next, behind the ones that it is in.
    open: Vec<OpenFolder>,
    /// The inodes of all folders so far.
    seen: HashSet<u32>,
    /// Where the archive has the files with several names, by their inode.
    links: HashMap<u32, Vec<u8>>,
    /// The memory that these take.
    link_paths: usize,
    /// The bytes so far that count for [`MAX_UNWRITTEN`].
    unwritten: u64,
    exported: ExportedLinuxLayer,
}

/// A folder that an export is not done with.
struct OpenFolder {
    /// What is left of it, as the names and inodes of its files.
    files: std::vec::IntoIter<(Vec<u8>, u32)>,
    size: u64,
    /// The length of its path.
    path: usize,
    /// Whether it also shows what the layers below have in it.
    merged: bool,
}

impl<R: Read + Seek, W: Write> Export<R, W> {
    fn new(disk: Reader<R>, archive: W) -> Self {
        Self {
            disk,
            archive,
            open: Vec::new(),
            seen: HashSet::new(),
            links: HashMap::new(),
            link_paths: 0,
            unwritten: 0,
            exported: ExportedLinuxLayer::default(),
        }
    }

    /// Exports what is in the open folder, and in the ones below it.
    fn walk(&mut self) -> io::Result<()> {
        let mut path = Vec::new();
        while let Some(folder) = self.open.last_mut() {
            path.truncate(folder.path);
            let Some((name, inode)) = folder.files.next() else {
                self.open.pop();
                continue;
            };
            let added = self.add(&mut path, &name, inode);
            added.map_err(|error| with_path(&path, error))?;
        }
        Ok(())
    }

    /// Makes `folder` the next one to export. Its path has `path` bytes.
    fn open(&mut self, folder: &Inode, path: usize) -> io::Result<()> {
        if !self.seen.insert(folder.number) {
            return Err(invalid("the folder is in two places"));
        }
        // The first one is the top of the container's changes.
        let mut xattrs = folder.metadata.xattrs.iter();
        let copied = self.open.is_empty() || xattrs.any(|(name, _)| name == ORIGIN_XATTR);
        let files = self.files(folder)?.into_iter();
        self.open.push(OpenFolder {
            files,
            size: folder.size,
            path,
            merged: copied && !is_opaque(folder),
        });
        Ok(())
    }

    /// The names and inodes of the files in `folder`.
    fn files(&mut self, folder: &Inode) -> io::Result<Vec<(Vec<u8>, u32)>> {
        self.count_unwritten(folder.size)?;
        let open: u64 = self.open.iter().map(|folder| folder.size).sum();
        self.disk.directory(folder, MAX_FOLDERS - open)
    }

    fn count_unwritten(&mut self, bytes: u64) -> io::Result<()> {
        self.unwritten = self.unwritten.saturating_add(bytes);
        if self.unwritten > MAX_UNWRITTEN {
            return Err(unsupported("the disk has too many files"));
        }
        Ok(())
    }

    /// Exports the file `name` in the open folder. `path` is the folder's, and
    /// becomes the file's own.
    fn add(&mut self, path: &mut Vec<u8>, name: &[u8], inode: u32) -> io::Result<()> {
        let folder = path.len();
        path.extend(name);
        if name.starts_with(WHITEOUT_PREFIX) {
            return Err(unsupported(
                "a layer can't have it, as names with .wh. stand for deleted files",
            ));
        }
        let inode = self.disk.inode(inode)?;
        // An archive can't have sockets, but one may be there instead of a file
        // that the layers below have.
        let is_socket = inode.kind == Kind::Socket;
        let merged = self.open.last().is_some_and(|folder| folder.merged);
        if inode.kind == WHITEOUT || is_socket && merged {
            path.splice(folder..folder, WHITEOUT_PREFIX.iter().copied());
            return self.whiteout(path);
        }
        if is_socket {
            return self.count_unwritten(4096);
        }
        // mkfs.ext4 made it, so it's not the layer's.
        if inode.number == ext4::LOST_FOUND_INODE
            && name == b"lost+found"
            && inode.kind == Kind::Directory
            && self.files(&inode)?.is_empty()
        {
            return self.count_unwritten(4096);
        }
        self.entry(&inode, path)?;
        match inode.kind {
            Kind::Directory => self.open(&inode, path.len()),
            _ => Ok(()),
        }
    }

    /// Exports one file. The path of a directory gets its slash.
    fn entry(&mut self, inode: &Inode, path: &mut Vec<u8>) -> io::Result<()> {
        let mut xattrs = inode.metadata.xattrs.iter();
        if xattrs.any(|(name, _)| UNSUPPORTED_XATTRS.contains(&name.as_slice())) {
            return Err(unsupported(
                "overlayfs with redirected directories or metadata copies can't be exported",
            ));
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
                // Each takes some memory besides its bytes.
                self.link_paths += path.len() + 100;
                if self.link_paths > MAX_LINK_PATHS {
                    return Err(unsupported("there are too many files with hard links"));
                }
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
        self.header(header, path, &target, &inode.metadata)?;
        if inode.kind == Kind::File && !is_link {
            self.disk.copy(inode, &mut self.archive)?;
            let padding = inode.size.next_multiple_of(512) - inode.size;
            self.archive.write_all(&[0; 512][..padding as usize])?;
            self.exported.bytes += inode.size;
        }
        self.exported.files += 1;

        if inode.kind == Kind::Directory && is_opaque(inode) {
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
        self.header(header, path, b"", &Metadata::default())?;
        self.exported.deleted += 1;
        Ok(())
    }

    /// Writes `header` with these fields, behind a PAX header with what it has
    /// no room for.
    fn header(
        &mut self,
        mut header: tar::Header,
        path: &[u8],
        target: &[u8],
        metadata: &Metadata,
    ) -> io::Result<()> {
        if path.len() > MAX_PATH {
            return Err(unsupported("its path is longer than 4,095 bytes"));
        }
        let mut records: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for (key, value, at, length) in [("path", path, 0, 100), ("linkpath", target, 157, 100)] {
            let short = &value[..value.len().min(length)];
            header.as_mut_bytes()[at..at + short.len()].copy_from_slice(short);
            if value.len() > length || !value.is_ascii() {
                records.push((key.into(), value.to_vec()));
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
                records.push((key.into(), id.to_string().into()));
            }
        }
        header.set_mode(metadata.mode.into());
        let time = metadata.modified;
        let fits = (0..1 << 33).contains(&time.seconds);
        header.set_mtime(if fits { time.seconds as u64 } else { 0 });
        if !fits || time.nanoseconds != 0 {
            records.push((b"mtime".into(), time.to_pax().into()));
        }
        for (name, value) in &metadata.xattrs {
            // What follows an equals sign would be a part of the value.
            if name.starts_with(OVERLAY_PREFIX) || name.contains(&b'=') {
                continue;
            }
            let key = [PAX_XATTR_PREFIX.as_bytes(), name].concat();
            records.push((key, value.clone()));
        }
        if !records.is_empty() {
            self.archive.write_all(&pax_header(&records))?;
        }
        header.set_cksum();
        self.archive.write_all(header.as_bytes())
    }
}

#[cfg(test)]
mod tests;
