// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Reads ext4 file systems that Linux wrote.

use std::io::{self, Read, Seek, SeekFrom, Write};

use super::*;

/// The features that this can read, or that don't matter for it.
const KNOWN_FEATURES: u32 = INCOMPAT_FILETYPE
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BIT
    | INCOMPAT_MMP
    | INCOMPAT_FLEX_BG
    | INCOMPAT_CSUM_SEED
    | INCOMPAT_LARGEDIR;

pub(crate) struct Reader<R> {
    disk: R,
    block_size: u64,
    /// Blocks of the file system.
    blocks: u64,
    inode_size: usize,
    inodes: u32,
    inodes_per_group: u32,
    descriptor_size: u64,
}

/// An inode as it is on the disk.
#[derive(Debug, Clone)]
pub(crate) struct Inode {
    pub(crate) number: u32,
    pub(crate) kind: Kind,
    pub(crate) links: u16,
    pub(crate) size: u64,
    pub(crate) metadata: Metadata,
    flags: u32,
    block: [u8; 60],
}

/// A name in a directory, and the number of its inode.
type Name = (Vec<u8>, u32);

struct Extent {
    logical: u64,
    length: u64,
    start: u64,
    /// Allocated, but never written: reads as zeros.
    unwritten: bool,
}

fn corrupt(what: impl core::fmt::Display) -> io::Error {
    invalid(format!("the ext4 file system is damaged: {what}"))
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the file system at the beginning of `disk`.
    pub(crate) fn open(mut disk: R) -> io::Result<Self> {
        // Whole sectors, which a Windows disk needs.
        let mut start = [0; 4096];
        disk.seek(SeekFrom::Start(0))?;
        disk.read_exact(&mut start)?;
        let sb = &start[1024..2048];
        if u16_at(sb, 56) != MAGIC {
            return Err(unsupported("the disk has no ext4 file system"));
        }
        let incompat = u32_at(sb, 96);
        // While it's mounted, Linux sets the feature if there is a journal, and
        // otherwise clears the first bit of the state. The second one stands for
        // errors.
        if incompat & INCOMPAT_RECOVER != 0 || u16_at(sb, 58) & 3 != 1 {
            return Err(unsupported(
                "the ext4 file system is in use, was not unmounted cleanly, or has errors \
                 (e2fsck can repair it)",
            ));
        }
        let unknown = incompat & !KNOWN_FEATURES;
        if unknown != 0 {
            let error = format!("ext4 features {unknown:#x} are not supported");
            return Err(unsupported(error));
        }
        let is_64bit = incompat & INCOMPAT_64BIT != 0;
        let high_blocks = if is_64bit { u32_at(sb, 336) } else { 0 };
        let descriptor_size = if is_64bit { u16_at(sb, 254) } else { 32 };
        let reader = Self {
            disk,
            block_size: 1024u64 << u32_at(sb, 24).min(6),
            blocks: u64::from(u32_at(sb, 4)) | u64::from(high_blocks) << 32,
            inode_size: usize::from(u16_at(sb, 88)),
            inodes: u32_at(sb, 0),
            inodes_per_group: u32_at(sb, 40),
            descriptor_size: u64::from(descriptor_size),
        };
        // Blocks have up to 64 KiB.
        if u32_at(sb, 24) > 6
            || reader.blocks.checked_mul(reader.block_size).is_none()
            || reader.inodes_per_group == 0
            || reader.inode_size < 128
            || reader.inode_size as u64 > reader.block_size
            || !reader.inode_size.is_power_of_two()
            || !(32..=1024).contains(&reader.descriptor_size)
            || !reader.descriptor_size.is_power_of_two()
        {
            return Err(corrupt("superblock"));
        }
        Ok(reader)
    }

    /// The size of the file system, which the disk can be larger than.
    #[cfg(any(windows, feature = "dkreg"))]
    pub(crate) fn size(&self) -> u64 {
        self.blocks * self.block_size
    }

    fn block(&mut self, block: u64) -> io::Result<Vec<u8>> {
        if block >= self.blocks {
            return Err(corrupt(format!("block number {block}")));
        }
        let mut bytes = vec![0; self.block_size as usize];
        self.disk.seek(SeekFrom::Start(block * self.block_size))?;
        self.disk.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn root(&mut self) -> io::Result<Inode> {
        self.inode(ROOT_INODE)
    }

    pub(crate) fn inode(&mut self, number: u32) -> io::Result<Inode> {
        if number == 0 || number > self.inodes {
            return Err(corrupt(format!("inode number {number}")));
        }
        let group = u64::from((number - 1) / self.inodes_per_group);
        let index = u64::from((number - 1) % self.inodes_per_group);
        let at = group * self.descriptor_size;
        // They follow the block with the superblock, which is always 1 KiB from
        // the start.
        let first = 1024 / self.block_size + 1;
        let block = self.block(first + at / self.block_size)?;
        let descriptor = &block[(at % self.block_size) as usize..];
        let mut table = u64::from(u32_at(descriptor, 8));
        if self.descriptor_size >= 64 {
            table |= u64::from(u32_at(descriptor, 40)) << 32;
        }
        let at = index * self.inode_size as u64;
        let block = self.block(table.saturating_add(at / self.block_size))?;
        let at = (at % self.block_size) as usize;
        self.parse_inode(number, &block[at..at + self.inode_size])
    }

    fn parse_inode(&mut self, number: u32, bytes: &[u8]) -> io::Result<Inode> {
        let mode = u16_at(bytes, 0);
        let mut block = [0; 60];
        block.copy_from_slice(&bytes[40..100]);
        let kind = file_kind(mode, &block)
            .ok_or_else(|| corrupt(format!("mode {mode:#o} of inode {number}")))?;
        // What the inode has beyond the 128 bytes of ext2's.
        let extra_size = if bytes.len() > 130 {
            usize::from(u16_at(bytes, 128))
        } else {
            0
        };
        let inline = 128 + extra_size;
        let fields = &bytes[..inline.min(bytes.len())];
        let low_and_high = |low: usize, high: usize| {
            u32::from(u16_at(bytes, low)) | u32::from(u16_at(bytes, high)) << 16
        };
        let xattr_block = u64::from(u32_at(bytes, 104)) | u64::from(u16_at(bytes, 118)) << 32;
        let mut metadata = Metadata {
            mode: mode & !S_IFMT,
            uid: low_and_high(2, 120),
            gid: low_and_high(24, 122),
            accessed: time_at(fields, 8, 140),
            changed: time_at(fields, 12, 132),
            modified: time_at(fields, 16, 136),
            xattrs: Vec::new(),
        };
        if extra_size != 0 && inline + 4 < bytes.len() && u32_at(bytes, inline) == XATTR_MAGIC {
            // Values are found from the first entry.
            let area = &bytes[inline + 4..];
            read_xattrs(area, 0, &mut metadata.xattrs)?;
        }
        if xattr_block != 0 {
            let block = self.block(xattr_block)?;
            if u32_at(&block, 0) != XATTR_MAGIC {
                return Err(corrupt(format!("extended attributes of inode {number}")));
            }
            read_xattrs(&block, 32, &mut metadata.xattrs)?;
        }
        let size = u64::from(u32_at(bytes, 4)) | u64::from(u32_at(bytes, 108)) << 32;
        // Blocks have 32-bit numbers in a file.
        if size.div_ceil(self.block_size) > 1 << 32 {
            return Err(corrupt(format!("size of inode {number}")));
        }
        Ok(Inode {
            number,
            kind,
            links: u16_at(bytes, 26),
            size,
            metadata,
            flags: u32_at(bytes, 32),
            block,
        })
    }

    /// Calls `visit` for each extent of an inode, from its beginning to its
    /// end.
    fn extents(
        &mut self,
        inode: &Inode,
        mut visit: impl FnMut(&mut Self, Extent) -> io::Result<()>,
    ) -> io::Result<()> {
        if inode.flags & FLAG_EXTENTS == 0 {
            if inode.size == 0 {
                return Ok(());
            }
            return Err(unsupported("a file has no extents: this is not ext4"));
        }
        self.extent_node(&inode.block, None, &mut 0, &mut visit)
    }

    /// Reads a node of the extent tree. `depth` is the one its parent gives,
    /// and `end` is where the last extent ended in the file.
    fn extent_node(
        &mut self,
        bytes: &[u8],
        depth: Option<u16>,
        end: &mut u64,
        visit: &mut impl FnMut(&mut Self, Extent) -> io::Result<()>,
    ) -> io::Result<()> {
        let entries = usize::from(u16_at(bytes, 2));
        let own_depth = u16_at(bytes, 6);
        if u16_at(bytes, 0) != EXTENT_MAGIC
            || 12 + 12 * entries > bytes.len()
            || own_depth > 5
            || depth.is_some_and(|depth| depth != own_depth || entries == 0)
        {
            return Err(corrupt("extents"));
        }
        for entry in bytes[12..12 + 12 * entries].chunks(12) {
            if own_depth > 0 {
                let block = u64::from(u32_at(entry, 4)) | u64::from(u16_at(entry, 8)) << 32;
                let block = self.block(block)?;
                self.extent_node(&block, Some(own_depth - 1), end, visit)?;
                continue;
            }
            let length = u64::from(u16_at(entry, 4));
            let unwritten = length > 32768;
            let extent = Extent {
                logical: u64::from(u32_at(entry, 0)),
                length: if unwritten { length - 32768 } else { length },
                start: u64::from(u32_at(entry, 8)) | u64::from(u16_at(entry, 6)) << 32,
                unwritten,
            };
            // This also ends a damaged tree that leads to the same nodes
            // again and again.
            if extent.logical < *end || extent.length == 0 {
                return Err(corrupt("extents out of order"));
            }
            if extent.start + extent.length > self.blocks {
                return Err(corrupt(format!("block number {}", extent.start)));
            }
            *end = extent.logical + extent.length;
            visit(self, extent)?;
        }
        Ok(())
    }

    /// Writes the contents of a file, a directory or a long link to `out`.
    pub(crate) fn copy(&mut self, inode: &Inode, out: &mut impl Write) -> io::Result<()> {
        let block_size = self.block_size;
        let mut at = 0;
        // Whole blocks, and no more than a small file needs.
        let buffer = inode.size.min(1 << 20).next_multiple_of(block_size);
        let mut buffer = vec![0; buffer as usize];
        self.extents(inode, |Self { disk, .. }, extent| {
            let start = (extent.logical * block_size).min(inode.size);
            zeros(out, start - at)?;
            at = start;
            let length = (extent.length * block_size).min(inode.size - at);
            if extent.unwritten {
                zeros(out, length)?;
            } else {
                disk.seek(SeekFrom::Start(extent.start * block_size))?;
                let mut left = length;
                while left > 0 {
                    let want = left.min(buffer.len() as u64) as usize;
                    // Whole sectors, which a Windows disk needs.
                    let whole = want.next_multiple_of(block_size as usize);
                    disk.read_exact(&mut buffer[..whole])?;
                    out.write_all(&buffer[..want])?;
                    left -= want as u64;
                }
            }
            at += length;
            Ok(())
        })?;
        zeros(out, inode.size - at)
    }

    /// The target of a symbolic link.
    pub(crate) fn link_target(&mut self, inode: &Inode) -> io::Result<Vec<u8>> {
        let mut target = Vec::new();
        if inode.size < 60 && inode.flags & FLAG_EXTENTS == 0 {
            target.extend(&inode.block[..inode.size as usize]);
        } else if inode.size <= self.block_size {
            self.copy(inode, &mut target)?;
        }
        if target.is_empty() || target.contains(&0) {
            return Err(corrupt("symbolic link"));
        }
        Ok(target)
    }

    /// The names in a directory, without `.` and `..`, with their inodes. Fails
    /// if the directory has more than `max_size` bytes.
    pub(crate) fn directory(&mut self, inode: &Inode, max_size: u64) -> io::Result<Vec<Name>> {
        if inode.kind != Kind::Directory {
            return Err(corrupt("directory"));
        }
        if inode.size > max_size {
            return Err(unsupported("the folder has too many files"));
        }
        let mut names = Vec::new();
        let blocks = inode.size.div_ceil(self.block_size);
        let mut at = 0;
        self.extents(inode, |reader, extent| {
            // Linux never leaves holes in one.
            if extent.logical != at || extent.unwritten {
                return Err(corrupt("directory"));
            }
            let length = extent.length.min(blocks - at);
            for block in extent.start..extent.start + length {
                read_names(&reader.block(block)?, &mut names)?;
            }
            at += length;
            Ok(())
        })?;
        if at != blocks {
            return Err(corrupt("directory"));
        }
        names.sort_unstable();
        // In an archive, files of a folder could lead through a link that has
        // the same name.
        if names.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(corrupt("two files with one name"));
        }
        Ok(names)
    }
}

/// Reads a block of a directory. The ones with the index of a large directory
/// look like empty entries.
fn read_names(block: &[u8], names: &mut Vec<Name>) -> io::Result<()> {
    let mut at = 0;
    while at + 8 <= block.len() {
        let number = u32_at(block, at);
        // 64 KiB don't fit, and are written as a little less.
        let length = usize::from(u16_at(block, at + 4));
        let name_length = usize::from(block[at + 6]);
        if length < 8 || at + length > block.len() || 8 + name_length > length {
            return Err(corrupt("directory entry"));
        }
        let name = &block[at + 8..at + 8 + name_length];
        if number != 0 && name != b"." && name != b".." {
            if name.is_empty() || name.contains(&b'/') || name.contains(&0) {
                return Err(corrupt("file name"));
            }
            names.push((name.to_vec(), number));
        }
        at += length;
    }
    Ok(())
}

/// What the mode of an inode says it is. The numbers of a device are in its
/// block field.
fn file_kind(mode: u16, block: &[u8; 60]) -> Option<Kind> {
    let (major, minor) = match u32_at(block, 0) {
        0 => {
            let device = u32_at(block, 4);
            (device >> 8 & 0xFFF, device & 0xFF | device >> 12 & 0xF_FF00)
        }
        device => (device >> 8 & 0xFF, device & 0xFF),
    };
    Some(match mode & S_IFMT {
        S_IFDIR => Kind::Directory,
        S_IFREG => Kind::File,
        S_IFLNK => Kind::Symlink,
        S_IFCHR => Kind::CharDevice(major, minor),
        S_IFBLK => Kind::BlockDevice(major, minor),
        S_IFIFO => Kind::Fifo,
        S_IFSOCK => Kind::Socket,
        _ => return None,
    })
}

/// The time at `at`. Its nanoseconds, and what a year after 2038 needs, are at
/// `extra`, if the inode has that field.
fn time_at(fields: &[u8], at: usize, extra: usize) -> UnixTime {
    let low = i64::from(u32_at(fields, at) as i32);
    let extra = match fields.len() >= extra + 4 {
        true => u32_at(fields, extra),
        false => 0,
    };
    UnixTime {
        seconds: low + (i64::from(extra & 3) << 32),
        nanoseconds: (extra >> 2).min(999_999_999),
    }
}

fn zeros(out: &mut impl Write, length: u64) -> io::Result<()> {
    io::copy(&mut io::repeat(0).take(length), out).map(drop)
}

/// Reads the extended attributes whose entries start at `at`. Their values
/// are found from the beginning of `area`.
fn read_xattrs(area: &[u8], mut at: usize, xattrs: &mut Vec<(Vec<u8>, Vec<u8>)>) -> io::Result<()> {
    let bad = || corrupt("extended attribute");
    let mut values = 0;
    while at + 16 <= area.len() && u32_at(area, at) != 0 {
        let name_length = usize::from(area[at]);
        let index = area[at + 1];
        if u32_at(area, at + 4) != 0 {
            return Err(unsupported("extended attributes in inodes of their own"));
        }
        let name = area.get(at + 16..at + 16 + name_length).ok_or_else(bad)?;
        let start = usize::from(u16_at(area, at + 2));
        let length = u32_at(area, at + 8) as usize;
        let end = start.checked_add(length).ok_or_else(bad)?;
        let value = area.get(start..end).ok_or_else(bad)?;
        // Each has its own place. Otherwise, all could be as large as the area.
        values += length;
        if values > area.len() || name.contains(&0) {
            return Err(bad());
        }
        at += 16 + name_length.next_multiple_of(4);
        // Linux doesn't list those that it has no prefix for either.
        let Some((_, prefix)) = XATTR_PREFIXES.iter().find(|prefix| prefix.0 == index) else {
            continue;
        };
        let value = match index {
            2 | 3 => acl_from_disk(value).ok_or_else(bad)?,
            _ => value.to_vec(),
        };
        xattrs.push(([prefix, name].concat(), value));
    }
    Ok(())
}

/// A POSIX ACL as it is on the disk, in the format tar has.
fn acl_from_disk(value: &[u8]) -> Option<Vec<u8>> {
    let mut acl = 2u32.to_le_bytes().to_vec();
    let mut rest = value.get(4..)?;
    while !rest.is_empty() {
        let tag = u16_at(rest.get(..4)?, 0);
        acl.extend(&rest[..4]);
        if matches!(tag, 2 | 8) {
            acl.extend(rest.get(4..8)?);
            rest = &rest[8..];
        } else {
            acl.extend(u32::MAX.to_le_bytes());
            rest = &rest[4..];
        }
    }
    Some(acl)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const BLOCK: usize = 1024;

    /// A node of an extent tree. In a leaf, an entry is where an extent is in
    /// the file, its length, and where it is on the disk; in other nodes, it
    /// has the block of another node as its second number.
    fn node(depth: u16, entries: &[[u32; 3]]) -> Vec<u8> {
        let mut node = EXTENT_MAGIC.to_le_bytes().to_vec();
        node.extend((entries.len() as u16).to_le_bytes());
        node.extend(4u16.to_le_bytes());
        node.extend(depth.to_le_bytes());
        node.extend([0; 4]);
        for entry in entries {
            node.extend(entry.iter().flat_map(|number| number.to_le_bytes()));
        }
        node
    }

    /// The extents that a file has whose tree starts with `root`. The other
    /// nodes are on the disk, the first one in block 0. The file system has a
    /// bit more than one extent can have.
    fn extents(root: &[u8], nodes: &[Vec<u8>]) -> io::Result<Vec<(u64, u64, u64)>> {
        let mut disk = Vec::new();
        for node in nodes {
            disk.extend(node);
            disk.resize(disk.len().next_multiple_of(BLOCK), 0);
        }
        let mut reader = Reader {
            disk: Cursor::new(disk),
            block_size: BLOCK as u64,
            inode_size: 128,
            inodes: 1,
            inodes_per_group: 1,
            descriptor_size: 32,
            blocks: 32800,
        };
        let mut found = Vec::new();
        reader.extent_node(root, None, &mut 0, &mut |_, extent| {
            found.push((extent.logical, extent.length, extent.start));
            Ok(())
        })?;
        Ok(found)
    }

    #[test]
    fn extent_trees_go_through_a_file_once() {
        let leaves = [
            node(0, &[[0, 2, 10], [2, 1, 20]]),
            node(0, &[[5, 32768, 30]]),
        ];
        let root = node(1, &[[0, 0, 0], [5, 1, 0]]);
        let expected = [(0, 2, 10), (2, 1, 20), (5, 32768, 30)];
        assert_eq!(extents(&root, &leaves).unwrap(), expected);
        assert!(extents(&node(0, &[]), &[]).unwrap().is_empty());

        for (what, root, node) in [
            ("a node twice", node(1, &[[0, 0, 0], [5, 0, 0]]), &leaves[0]),
            ("another depth", node(2, &[[0, 0, 0]]), &leaves[0]),
            ("an empty node", node(1, &[[0, 0, 0]]), &node(0, &[])),
            ("overlapping", node(0, &[[0, 2, 1], [1, 1, 9]]), &leaves[0]),
            ("no length", node(0, &[[0, 0, 1]]), &leaves[0]),
            ("behind the end", node(0, &[[0, 2, 32799]]), &leaves[0]),
            ("no such node", node(1, &[[0, 32800, 0]]), &leaves[0]),
            // Block numbers have 16 more bits.
            ("far away", node(0, &[[0, 1 | 1 << 16, 1]]), &leaves[0]),
            ("a node far away", node(1, &[[0, 0, 1]]), &leaves[0]),
        ] {
            assert!(
                extents(&root, std::slice::from_ref(node)).is_err(),
                "{what}"
            );
        }
    }

    #[test]
    fn times_have_less_than_a_second_of_nanoseconds() {
        let fields = [0xFF; 8];
        let time = UnixTime {
            seconds: (3 << 32) - 1,
            nanoseconds: 999_999_999,
        };
        assert_eq!(time_at(&fields, 0, 4), time);
    }
}
