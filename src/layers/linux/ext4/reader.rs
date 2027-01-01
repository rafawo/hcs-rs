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

pub(crate) struct Reader<R> {
    disk: R,
    block_size: u64,
    inode_size: usize,
    inodes: u32,
    inodes_per_group: u32,
    descriptor_size: u64,
    first_data_block: u64,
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
    blocks: u64,
    xattr_blocks: u64,
}

struct Extent {
    logical: u64,
    length: u64,
    start: u64,
    /// Allocated, but never written: reads as zeros.
    unwritten: bool,
}

fn corrupt(what: impl Into<String>) -> io::Error {
    let what = what.into();
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the ext4 file system is damaged: {what}"),
    )
}

fn unsupported(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, what.into())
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
        if incompat & INCOMPAT_RECOVER != 0 {
            return Err(unsupported(
                "the ext4 file system is in use, or was not unmounted cleanly",
            ));
        }
        let known = INCOMPAT_FILETYPE
            | INCOMPAT_EXTENTS
            | INCOMPAT_64BIT
            | INCOMPAT_MMP
            | INCOMPAT_FLEX_BG
            | INCOMPAT_CSUM_SEED
            | INCOMPAT_LARGEDIR;
        if incompat & !known != 0 || incompat & INCOMPAT_FILETYPE == 0 {
            return Err(unsupported(format!(
                "ext4 features {incompat:#x} are not supported"
            )));
        }
        let reader = Self {
            disk,
            block_size: 1024u64 << u32_at(sb, 24).min(6),
            inode_size: usize::from(u16_at(sb, 88)),
            inodes: u32_at(sb, 0),
            inodes_per_group: u32_at(sb, 40),
            descriptor_size: match incompat & INCOMPAT_64BIT {
                0 => 32,
                _ => u64::from(u16_at(sb, 254)),
            },
            first_data_block: u64::from(u32_at(sb, 20)),
        };
        if reader.inodes_per_group == 0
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

    fn block(&mut self, block: u64) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; self.block_size as usize];
        let at = block
            .checked_mul(self.block_size)
            .ok_or_else(|| corrupt("block number"))?;
        self.disk.seek(SeekFrom::Start(at))?;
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
        let block = self.block(self.first_data_block + 1 + at / self.block_size)?;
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
            blocks: u64::from(u32_at(bytes, 28)),
            xattr_blocks: u64::from(xattr_block != 0) * self.block_size / 512,
        })
    }

    /// Where the contents of an inode are, from its beginning to its end.
    fn extents(&mut self, inode: &Inode) -> io::Result<Vec<Extent>> {
        if inode.flags & FLAG_EXTENTS == 0 {
            if inode.size == 0 {
                return Ok(Vec::new());
            }
            return Err(unsupported("a file has no extents: this is not ext4"));
        }
        let mut extents = Vec::new();
        self.extent_node(&inode.block, None, &mut extents)?;
        Ok(extents)
    }

    /// Reads a node of the extent tree. `depth` is the one its parent gives.
    fn extent_node(
        &mut self,
        bytes: &[u8],
        depth: Option<u16>,
        extents: &mut Vec<Extent>,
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
                self.extent_node(&block, Some(own_depth - 1), extents)?;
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
            let end = extents.last().map_or(0, |last| last.logical + last.length);
            if extent.logical < end || extent.length == 0 {
                return Err(corrupt("extents out of order"));
            }
            extents.push(extent);
        }
        Ok(())
    }

    /// Writes the contents of a file, a directory or a long link to `out`.
    pub(crate) fn copy(&mut self, inode: &Inode, out: &mut impl Write) -> io::Result<()> {
        let mut at = 0;
        let mut buffer = vec![0; 1 << 20];
        for extent in self.extents(inode)? {
            let start = (extent.logical * self.block_size).min(inode.size);
            zeros(out, start - at)?;
            at = start;
            let length = (extent.length * self.block_size).min(inode.size - at);
            if extent.unwritten {
                zeros(out, length)?;
            } else {
                self.disk
                    .seek(SeekFrom::Start(extent.start * self.block_size))?;
                let mut left = length;
                while left > 0 {
                    let want = left.min(buffer.len() as u64) as usize;
                    // Whole sectors, which a Windows disk needs.
                    let whole = want.next_multiple_of(self.block_size as usize);
                    self.disk.read_exact(&mut buffer[..whole])?;
                    out.write_all(&buffer[..want])?;
                    left -= want as u64;
                }
            }
            at += length;
        }
        zeros(out, inode.size - at)
    }

    /// The target of a symbolic link.
    pub(crate) fn link_target(&mut self, inode: &Inode) -> io::Result<Vec<u8>> {
        // A short target is in the inode, which then has no blocks.
        if inode.size < 60 && inode.blocks <= inode.xattr_blocks {
            return Ok(inode.block[..inode.size as usize].to_vec());
        }
        if inode.size > self.block_size {
            return Err(corrupt("symbolic link"));
        }
        let mut target = Vec::new();
        self.copy(inode, &mut target)?;
        Ok(target)
    }

    /// The names in a directory, without `.` and `..`, with their inodes.
    pub(crate) fn directory(&mut self, inode: &Inode) -> io::Result<Vec<(Vec<u8>, u32)>> {
        if inode.kind != Kind::Directory || inode.size > 1 << 32 {
            return Err(corrupt("directory"));
        }
        let mut bytes = Vec::new();
        self.copy(inode, &mut bytes)?;
        let mut entries = Vec::new();
        // The blocks of an indexed directory's index look like empty entries.
        for block in bytes.chunks(self.block_size as usize) {
            let mut at = 0;
            while at + 8 <= block.len() {
                let number = u32_at(block, at);
                // A length of 64 KiB doesn't fit; there are no such blocks.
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
                    entries.push((name.to_vec(), number));
                }
                at += length;
            }
        }
        entries.sort();
        Ok(entries)
    }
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
        let prefix = XATTR_PREFIXES.iter().find(|prefix| prefix.0 == index);
        let mut full = prefix.ok_or_else(bad)?.1.to_vec();
        full.extend(name);
        let value = if matches!(index, 2 | 3) {
            acl_from_disk(value).ok_or_else(bad)?
        } else {
            value.to_vec()
        };
        xattrs.push((full, value));
        at += 16 + name_length.next_multiple_of(4);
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
    /// nodes are on the disk, the first one in block 0.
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
            first_data_block: 0,
        };
        let mut found = Vec::new();
        reader.extent_node(root, None, &mut found)?;
        let numbers = |extent: &Extent| (extent.logical, extent.length, extent.start);
        Ok(found.iter().map(numbers).collect())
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
