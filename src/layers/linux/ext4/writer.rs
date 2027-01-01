// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Writes a read-only ext4 file system in one pass over its files.
//!
//! File contents and extended attributes go straight to the disk as they come.
//! The rest follows once everything is known: directories, inodes and bitmaps,
//! then the group descriptors and superblock at the front, where space was left
//! for them.

use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom, Write};

use super::*;

const BLOCKS_PER_GROUP: u64 = BLOCK * 8;
const INODE_SIZE: usize = 256;
const INODES_PER_BLOCK: u64 = BLOCK / INODE_SIZE as u64;
const MAX_INODES_PER_GROUP: u64 = BLOCK * 8;
/// Blocks left free for group descriptors, 128 in each: up to 512 GiB.
const DESCRIPTOR_BLOCKS: u64 = 32;
const DESCRIPTOR_SIZE: usize = 32;
/// Blocks in one extent.
const EXTENT_BLOCKS: u64 = 32768;
/// Extents in the inode, and in a block of them.
const INODE_EXTENTS: u64 = 4;
const BLOCK_EXTENTS: u64 = (BLOCK - 12) / 12;
/// What the group descriptors have room for.
const MAX_BLOCKS: u64 = DESCRIPTOR_BLOCKS * BLOCK / DESCRIPTOR_SIZE as u64 * BLOCKS_PER_GROUP;
/// What four blocks of extents have room for.
const MAX_FILE: u64 = INODE_EXTENTS * BLOCK_EXTENTS * EXTENT_BLOCKS * BLOCK;
/// A directory with more subdirectories has a link count of 1. Other files
/// can't have more.
const MAX_LINKS: u32 = 65_000;
/// The times that an inode has room for: 1901 to 2446.
const TIMES: core::ops::RangeInclusive<i64> = i32::MIN as i64..=(3 << 32) + i32::MAX as i64;

/// A file by its place in [`Writer::nodes`].
pub(crate) type NodeId = usize;

#[derive(Debug, Default)]
struct Node {
    /// Without the extended attributes, which are in a block already.
    metadata: Metadata,
    content: Content,
    data: Data,
    /// The names it got so far, and in the end the links that it has.
    links: u32,
    inode: u32,
    /// The block with the extended attributes, or 0.
    xattr_block: u64,
    /// Where the blocks start with the extents that don't fit in the inode, and
    /// how many there are.
    extent_blocks: (u64, u64),
}

#[derive(Debug, Default)]
enum Content {
    Directory {
        entries: BTreeMap<Vec<u8>, NodeId>,
        parent: NodeId,
        /// Hides what the layers below have in it.
        opaque: bool,
    },
    #[default]
    File,
    /// A target of less than 60 bytes, which is in the inode.
    ShortSymlink(Vec<u8>),
    Symlink,
    Other(Kind),
}

/// Where a file's bytes are: all in one run of blocks.
#[derive(Debug, Default, Clone, Copy)]
struct Data {
    start: u64,
    size: u64,
}

impl Data {
    fn blocks(self) -> u64 {
        self.size.div_ceil(BLOCK)
    }
}

pub(crate) struct Writer<W> {
    disk: W,
    /// The first block that is not in use yet; the disk is at its start.
    next: u64,
    /// Names of files without contents. Each counts as a block, so that an
    /// archive with nothing but names can't take all memory.
    names: u64,
    max_blocks: u64,
    nodes: Vec<Node>,
}

/// How the file system is divided into block groups.
struct Layout {
    groups: u64,
    inodes_per_group: u64,
    /// Blocks of each group's inode table.
    table_blocks: u64,
    /// Blocks of the group descriptors.
    descriptor_blocks: u64,
    /// Blocks of the whole file system.
    total: u64,
}

impl Layout {
    /// For `inodes` files, whose contents end before the block `next`.
    fn new(inodes: u64, next: u64) -> Self {
        // How many groups it takes depends on the size, which depends on it.
        let mut groups = 1;
        loop {
            let inodes_per_group = inodes.div_ceil(groups).next_multiple_of(INODES_PER_BLOCK);
            let table_blocks = inodes_per_group / INODES_PER_BLOCK;
            let total = next + groups * (2 + table_blocks);
            // The last group must exist.
            let total = total.max((groups - 1) * BLOCKS_PER_GROUP + 1);
            if inodes_per_group <= MAX_INODES_PER_GROUP && total <= groups * BLOCKS_PER_GROUP {
                return Self {
                    groups,
                    inodes_per_group,
                    table_blocks,
                    descriptor_blocks: (groups * DESCRIPTOR_SIZE as u64).div_ceil(BLOCK),
                    total,
                };
            }
            groups += 1;
        }
    }

    fn superblock(&self, free_inodes: u32, free_blocks: u64) -> [u8; 1024] {
        let mut superblock = [0; 1024];
        let sb = &mut superblock;
        put32(sb, 0, (self.groups * self.inodes_per_group) as u32);
        put32(sb, 4, self.total as u32);
        put32(sb, 12, free_blocks as u32);
        put32(sb, 16, free_inodes);
        put32(sb, 24, 2); // 4 KiB blocks
        put32(sb, 28, 2);
        put32(sb, 32, BLOCKS_PER_GROUP as u32);
        put32(sb, 36, BLOCKS_PER_GROUP as u32);
        put32(sb, 40, self.inodes_per_group as u32);
        put16(sb, 54, u16::MAX); // no check after some number of mounts
        put16(sb, 56, MAGIC);
        put16(sb, 58, 1); // clean
        put16(sb, 60, 1); // continue on errors
        put32(sb, 76, 1); // has inode sizes and features
        put32(sb, 84, LOST_FOUND_INODE);
        put16(sb, 88, INODE_SIZE as u16);
        put32(sb, 92, 0x8 | 0x200); // xattrs, no superblock backups
        put32(
            sb,
            96,
            INCOMPAT_FILETYPE | INCOMPAT_EXTENTS | INCOMPAT_FLEX_BG,
        );
        // Large files, many links, extra inode size, and never mounted for
        // writing, whatever the mount's options say.
        put32(sb, 100, 0x2 | 0x20 | 0x40 | 0x1000);
        put16(sb, 348, 32);
        put16(sb, 350, 32);
        superblock
    }
}

impl<W: Write + Seek> Writer<W> {
    pub(crate) const ROOT: NodeId = 0;

    /// Starts a file system at the beginning of `disk`, which must be empty.
    /// It gets at most `max_size` bytes, and never more than 512 GiB.
    pub(crate) fn new(mut disk: W, max_size: u64) -> io::Result<Self> {
        let next = 1 + DESCRIPTOR_BLOCKS;
        disk.seek(SeekFrom::Start(next * BLOCK))?;
        let root = Node {
            metadata: Metadata {
                mode: 0o755,
                ..Metadata::default()
            },
            content: Content::Directory {
                entries: BTreeMap::new(),
                parent: Self::ROOT,
                opaque: false,
            },
            ..Node::default()
        };
        Ok(Self {
            disk,
            next,
            names: 0,
            max_blocks: (max_size / BLOCK).min(MAX_BLOCKS),
            nodes: vec![root],
        })
    }

    pub(crate) fn lookup(&self, directory: NodeId, name: &[u8]) -> Option<NodeId> {
        match &self.nodes[directory].content {
            Content::Directory { entries, .. } => entries.get(name).copied(),
            _ => None,
        }
    }

    pub(crate) fn is_directory(&self, node: NodeId) -> bool {
        matches!(self.nodes[node].content, Content::Directory { .. })
    }

    pub(crate) fn is_whiteout(&self, node: NodeId) -> bool {
        matches!(self.nodes[node].content, Content::Other(WHITEOUT))
    }

    /// Replaces the metadata of `node`. An opaque directory stays one.
    pub(crate) fn set_metadata(&mut self, node: NodeId, mut metadata: Metadata) -> io::Result<()> {
        let xattrs = xattr_block(&core::mem::take(&mut metadata.xattrs))?;
        self.nodes[node].metadata = metadata;
        self.nodes[node].xattr_block = match xattrs {
            Some(block) => self.write(&block)?.start,
            None => 0,
        };
        Ok(())
    }

    /// Makes overlayfs hide what the layers below have in a directory.
    pub(crate) fn set_opaque(&mut self, directory: NodeId) {
        if let Content::Directory { opaque, .. } = &mut self.nodes[directory].content {
            *opaque = true;
        }
    }

    /// Puts `node` in `directory`, in place of what has that name.
    pub(crate) fn link(&mut self, directory: NodeId, name: &[u8], node: NodeId) -> io::Result<()> {
        if name.is_empty() || name.len() > 255 {
            return Err(invalid("a file name must have 1 to 255 bytes"));
        }
        if matches!(name, b"." | b"..") || name.contains(&b'/') || name.contains(&0) {
            return Err(invalid("a file name is not valid"));
        }
        match &mut self.nodes[directory].content {
            Content::Directory { entries, .. } => entries.insert(name.to_vec(), node),
            _ => return Err(invalid("not a directory")),
        };
        let node = &mut self.nodes[node];
        node.links += 1;
        if node.links > MAX_LINKS {
            return Err(invalid("a file has more than 65,000 names"));
        }
        // The first name of a file is counted with its contents.
        if node.links > 1 || node.data.size == 0 {
            self.names += 1;
        }
        self.check_room(0)
    }

    /// Fails if the file system has no room for that many more blocks.
    fn check_room(&self, blocks: u64) -> io::Result<()> {
        if self.next + self.names + blocks > self.max_blocks {
            return Err(no_room());
        }
        Ok(())
    }

    fn add(&mut self, metadata: Metadata, content: Content, data: Data) -> io::Result<NodeId> {
        let node = self.nodes.len();
        let extent_blocks = self.write_extents(data)?;
        self.nodes.push(Node {
            content,
            data,
            extent_blocks,
            ..Node::default()
        });
        self.set_metadata(node, metadata)?;
        Ok(node)
    }

    /// Adds a directory to `parent`. Unlike other files, it is linked.
    pub(crate) fn directory(
        &mut self,
        parent: NodeId,
        name: &[u8],
        metadata: Metadata,
    ) -> io::Result<NodeId> {
        let content = Content::Directory {
            entries: BTreeMap::new(),
            parent,
            opaque: false,
        };
        let node = self.add(metadata, content, Data::default())?;
        self.link(parent, name, node)?;
        Ok(node)
    }

    /// Adds a file with the `size` bytes in `content`. [`link`](Self::link) it.
    pub(crate) fn file(
        &mut self,
        metadata: Metadata,
        size: u64,
        content: impl Read,
    ) -> io::Result<NodeId> {
        if size > MAX_FILE {
            let error = "a file is larger than 170 GiB";
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, error));
        }
        self.check_room(size.div_ceil(BLOCK))?;
        let start = self.next;
        let size = io::copy(&mut content.take(size), &mut self.disk)?;
        self.pad(start, size)?;
        self.add(metadata, Content::File, Data { start, size })
    }

    pub(crate) fn symlink(&mut self, metadata: Metadata, target: &[u8]) -> io::Result<NodeId> {
        if target.is_empty() || target.len() as u64 >= BLOCK || target.contains(&0) {
            return Err(invalid(
                "a symbolic link must have 1 to 4095 bytes, without a null byte",
            ));
        }
        if target.len() < 60 {
            let content = Content::ShortSymlink(target.to_vec());
            return self.add(metadata, content, Data::default());
        }
        let data = self.write(target)?;
        self.add(metadata, Content::Symlink, data)
    }

    /// Adds a device, FIFO or socket.
    pub(crate) fn special(&mut self, metadata: Metadata, kind: Kind) -> io::Result<NodeId> {
        self.add(metadata, Content::Other(kind), Data::default())
    }

    /// Fills up the last block of the `size` bytes just written at `start`.
    fn pad(&mut self, start: u64, size: u64) -> io::Result<()> {
        let blocks = size.div_ceil(BLOCK);
        let rest = (blocks * BLOCK - size) as usize;
        self.disk.write_all(&[0; BLOCK as usize][..rest])?;
        self.next = start + blocks;
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<Data> {
        let start = self.next;
        let size = bytes.len() as u64;
        self.check_room(size.div_ceil(BLOCK))?;
        self.disk.write_all(bytes)?;
        self.pad(start, size)?;
        Ok(Data { start, size })
    }

    /// Writes everything but the files' contents. Returns the size of the
    /// file system in bytes, and the disk after its last byte.
    pub(crate) fn finish(mut self) -> io::Result<(u64, W)> {
        let live = self.number_inodes();
        // Directories get their blocks now.
        self.names = 0;
        for &node in &live {
            self.write_directory(node)?;
        }
        // All but the root are numbered from 12 on.
        let inodes = live.len() as u64 + 10;

        let layout = Layout::new(inodes, self.next);
        let metadata_start = self.next;
        let Layout {
            groups,
            inodes_per_group,
            table_blocks,
            total,
            ..
        } = layout;
        self.check_room(total - self.next)?;
        let used = self.used_blocks(&live, layout.descriptor_blocks, groups * (2 + table_blocks));
        let mut descriptors = vec![0; (layout.descriptor_blocks * BLOCK) as usize];
        let (mut free_blocks_total, mut free_inodes_total) = (0, 0);
        let mut directories = vec![0u16; groups as usize];
        for &node in &live {
            if self.is_directory(node) {
                let group = u64::from(self.nodes[node].inode - 1) / inodes_per_group;
                directories[group as usize] += 1;
            }
        }
        let by_inode: BTreeMap<u32, NodeId> = live
            .iter()
            .map(|&node| (self.nodes[node].inode, node))
            .collect();
        for group in 0..groups {
            let bitmap_block = self.next;
            let first = group * BLOCKS_PER_GROUP;
            let mut bitmap = vec![0; BLOCK as usize];
            let mut free_blocks = 0u32;
            for bit in 0..BLOCKS_PER_GROUP {
                let block = first + bit;
                if block >= total || used.contains(block) {
                    bitmap[(bit / 8) as usize] |= 1 << (bit % 8);
                } else {
                    free_blocks += 1;
                }
            }
            free_blocks_total += u64::from(free_blocks);
            self.write(&bitmap)?;

            let first = (group * inodes_per_group) as u32 + 1;
            let mut bitmap = vec![0xFF; BLOCK as usize];
            let mut free_inodes = 0u16;
            let mut table = vec![0; (table_blocks * BLOCK) as usize];
            for index in 0..inodes_per_group as u32 {
                let inode = first + index;
                let at = index as usize * INODE_SIZE;
                if let Some(&node) = by_inode.get(&inode) {
                    self.inode(node, &mut table[at..at + INODE_SIZE]);
                } else if inode >= LOST_FOUND_INODE {
                    // The ones before it are reserved, so they are in use.
                    bitmap[(index / 8) as usize] &= !(1 << (index % 8));
                    free_inodes += 1;
                }
            }
            free_inodes_total += u32::from(free_inodes);
            self.write(&bitmap)?;
            self.write(&table)?;

            let at = group as usize * DESCRIPTOR_SIZE;
            let descriptor = &mut descriptors[at..at + DESCRIPTOR_SIZE];
            put32(descriptor, 0, bitmap_block as u32);
            put32(descriptor, 4, bitmap_block as u32 + 1);
            put32(descriptor, 8, bitmap_block as u32 + 2);
            put16(descriptor, 12, free_blocks as u16);
            put16(descriptor, 14, free_inodes);
            put16(descriptor, 16, directories[group as usize]);
        }
        debug_assert_eq!(self.next, metadata_start + groups * (2 + table_blocks));
        // The last block has to be there, even if nothing uses it.
        if self.next < total {
            self.disk.seek(SeekFrom::Start((total - 1) * BLOCK))?;
            self.disk.write_all(&[0; BLOCK as usize])?;
        }

        let superblock = layout.superblock(free_inodes_total, free_blocks_total);
        self.disk.seek(SeekFrom::Start(0))?;
        self.disk.write_all(&[0; 1024])?;
        self.disk.write_all(&superblock)?;
        self.disk.write_all(&[0; 2048])?;
        self.disk.write_all(&descriptors)?;
        let size = total * BLOCK;
        self.disk.seek(SeekFrom::Start(size))?;
        Ok((size, self.disk))
    }

    /// Gives each file in the tree an inode number, and counts its links.
    /// Returns the files that are in the tree.
    fn number_inodes(&mut self) -> Vec<NodeId> {
        // Some of the names are gone again.
        self.nodes.iter_mut().for_each(|node| node.links = 0);
        self.nodes[Self::ROOT].inode = ROOT_INODE;
        self.nodes[Self::ROOT].links = 2;
        let mut live = vec![Self::ROOT];
        // That one stays free, as an export leaves it out.
        let mut next = LOST_FOUND_INODE + 1;
        let mut done = 0;
        while let Some(&directory) = live.get(done) {
            done += 1;
            let Content::Directory { entries, .. } = &self.nodes[directory].content else {
                continue;
            };
            for child in entries.values().copied().collect::<Vec<_>>() {
                if self.is_directory(child) {
                    // The child's own `.`, and its `..`.
                    self.nodes[child].links += 1;
                    self.nodes[directory].links += 1;
                }
                self.nodes[child].links += 1;
                if self.nodes[child].inode != 0 {
                    continue;
                }
                self.nodes[child].inode = next;
                next += 1;
                live.push(child);
            }
        }
        live
    }

    /// Writes the contents of a directory, if it is one.
    fn write_directory(&mut self, id: NodeId) -> io::Result<()> {
        let Content::Directory {
            entries, parent, ..
        } = &self.nodes[id].content
        else {
            return Ok(());
        };
        let data = self.write(&self.directory_blocks(id, *parent, entries))?;
        self.nodes[id].data = data;
        self.nodes[id].extent_blocks = self.write_extents(data)?;
        Ok(())
    }

    /// Writes the extents of `data`, if the inode has no room for them. Returns
    /// where their blocks start, and how many there are.
    fn write_extents(&mut self, data: Data) -> io::Result<(u64, u64)> {
        if data.blocks() <= INODE_EXTENTS * EXTENT_BLOCKS {
            return Ok((0, 0));
        }
        let mut bytes = Vec::new();
        for leaf in data_extents(data).chunks(BLOCK_EXTENTS as usize) {
            let mut block = vec![0; BLOCK as usize];
            put_extents(&mut block, leaf, BLOCK_EXTENTS as u16);
            bytes.extend(block);
        }
        let written = self.write(&bytes)?;
        Ok((written.start, written.blocks()))
    }

    fn directory_blocks(
        &self,
        id: NodeId,
        parent: NodeId,
        entries: &BTreeMap<Vec<u8>, NodeId>,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        // Where the last entry of the current block starts.
        let mut last = 0;
        let dots = [(&b"."[..], id), (&b".."[..], parent)];
        let entries = entries.iter().map(|(name, &node)| (name.as_slice(), node));
        for (name, node) in dots.into_iter().chain(entries) {
            let length = (8 + name.len()).next_multiple_of(4);
            let left = bytes.len().next_multiple_of(BLOCK as usize) - bytes.len();
            if left < length && !bytes.is_empty() && left > 0 {
                let entry = bytes.len() - last + left;
                put16(&mut bytes, last + 4, entry as u16);
                bytes.resize(bytes.len() + left, 0);
            }
            last = bytes.len();
            let node = &self.nodes[node];
            bytes.extend(node.inode.to_le_bytes());
            bytes.extend((length as u16).to_le_bytes());
            bytes.push(name.len() as u8);
            bytes.push(match node.content.mode() & S_IFMT {
                S_IFREG => 1,
                S_IFDIR => 2,
                S_IFCHR => 3,
                S_IFBLK => 4,
                S_IFIFO => 5,
                S_IFSOCK => 6,
                _ => 7,
            });
            bytes.extend(name);
            bytes.resize(last + length, 0);
        }
        let end = bytes.len().next_multiple_of(BLOCK as usize);
        put16(&mut bytes, last + 4, (end - last) as u16);
        bytes.resize(end, 0);
        bytes
    }

    fn inode(&self, id: NodeId, bytes: &mut [u8]) {
        let node = &self.nodes[id];
        let metadata = &node.metadata;
        let data = node.data;
        let mut size = data.size;
        let mut flags = 0;
        let block = &mut [0; 60];
        match &node.content {
            Content::ShortSymlink(target) => {
                block[..target.len()].copy_from_slice(target);
                size = target.len() as u64;
            }
            Content::Other(Kind::CharDevice(major, minor) | Kind::BlockDevice(major, minor)) => {
                if *major < 256 && *minor < 256 {
                    put32(block, 0, major << 8 | minor);
                } else {
                    put32(block, 4, minor & 0xFF | major << 8 | (minor & !0xFF) << 12);
                }
            }
            Content::Other(_) => {}
            _ => {
                flags = FLAG_EXTENTS;
                let (start, count) = node.extent_blocks;
                if count == 0 {
                    put_extents(block, &data_extents(data), INODE_EXTENTS as u16);
                } else {
                    put_extents(block, &[], INODE_EXTENTS as u16);
                    put16(block, 2, count as u16);
                    put16(block, 6, 1);
                    for index in 0..count {
                        let at = 12 + 12 * index as usize;
                        let logical = index * BLOCK_EXTENTS * EXTENT_BLOCKS;
                        put32(block, at, logical as u32);
                        put32(block, at + 4, (start + index) as u32);
                    }
                }
            }
        }
        let blocks = data.blocks() + node.extent_blocks.1 + u64::from(node.xattr_block != 0);
        let links = if node.links > MAX_LINKS {
            1
        } else {
            node.links
        };
        put16(bytes, 0, node.content.mode() | metadata.mode & !S_IFMT);
        put16(bytes, 2, metadata.uid as u16);
        put32(bytes, 4, size as u32);
        put16(bytes, 24, metadata.gid as u16);
        put16(bytes, 26, links as u16);
        put32(bytes, 28, (blocks * (BLOCK / 512)) as u32);
        put32(bytes, 32, flags);
        bytes[40..100].copy_from_slice(block);
        put32(bytes, 104, node.xattr_block as u32);
        put32(bytes, 108, (size >> 32) as u32);
        put16(bytes, 120, (metadata.uid >> 16) as u16);
        put16(bytes, 122, (metadata.gid >> 16) as u16);
        put16(bytes, 128, 32);
        for (time, at, extra) in [
            (metadata.accessed, 8, 140),
            (metadata.changed, 12, 132),
            (metadata.modified, 16, 136),
            (metadata.modified, 144, 148),
        ] {
            let seconds = time.seconds.clamp(*TIMES.start(), *TIMES.end());
            let low = seconds as i32;
            let epoch = (seconds - i64::from(low)) >> 32 & 3;
            put32(bytes, at, low as u32);
            put32(bytes, extra, epoch as u32 | time.nanoseconds << 2);
        }
        if let Content::Directory { opaque: true, .. } = node.content {
            // The room behind the fields, where Linux puts small attributes.
            let (index, name) = split_xattr_name(OPAQUE_XATTR).expect("it has a known prefix");
            put32(bytes, 160, XATTR_MAGIC);
            put_xattrs(&mut bytes[164..], 0, &[(index, name, b"y".to_vec())]);
        }
    }

    fn used_blocks(&self, live: &[NodeId], descriptor_blocks: u64, metadata: u64) -> Ranges {
        let mut ranges = vec![(0, 1 + descriptor_blocks), (self.next, metadata)];
        for &id in live {
            let node = &self.nodes[id];
            ranges.push((node.data.start, node.data.blocks()));
            ranges.push(node.extent_blocks);
            ranges.push((node.xattr_block, u64::from(node.xattr_block != 0)));
        }
        ranges.retain(|range| range.1 != 0);
        ranges.sort_unstable();
        Ranges(ranges)
    }
}

/// Runs of blocks, as their start and length, in order.
struct Ranges(Vec<(u64, u64)>);

impl Ranges {
    fn contains(&self, block: u64) -> bool {
        let after = self.0.partition_point(|range| range.0 <= block);
        after > 0 && {
            let (start, length) = self.0[after - 1];
            block < start + length
        }
    }
}

impl Content {
    fn mode(&self) -> u16 {
        match self {
            Self::Directory { .. } => S_IFDIR,
            Self::File => S_IFREG,
            Self::ShortSymlink(_) | Self::Symlink => S_IFLNK,
            Self::Other(Kind::CharDevice(..)) => S_IFCHR,
            Self::Other(Kind::BlockDevice(..)) => S_IFBLK,
            Self::Other(Kind::Fifo) => S_IFIFO,
            Self::Other(_) => S_IFSOCK,
        }
    }
}

/// The extents of a run of blocks: logical block, length and block.
fn data_extents(data: Data) -> Vec<(u64, u64, u64)> {
    let blocks = data.blocks();
    (0..blocks)
        .step_by(EXTENT_BLOCKS as usize)
        .map(|at| (at, EXTENT_BLOCKS.min(blocks - at), data.start + at))
        .collect()
}

fn put_extents(bytes: &mut [u8], extents: &[(u64, u64, u64)], max: u16) {
    put16(bytes, 0, EXTENT_MAGIC);
    put16(bytes, 2, extents.len() as u16);
    put16(bytes, 4, max);
    for (index, &(logical, length, start)) in extents.iter().enumerate() {
        let at = 12 + 12 * index;
        put32(bytes, at, logical as u32);
        put16(bytes, at + 4, length as u16);
        put32(bytes, at + 8, start as u32);
    }
}

/// A POSIX ACL as tar has it, in the format on the disk.
fn acl_to_disk(value: &[u8]) -> io::Result<Vec<u8>> {
    let bad = || invalid("an ACL is not valid");
    if value.len() < 4 || value.len() % 8 != 4 || u32_at(value, 0) != 2 {
        return Err(bad());
    }
    let mut disk = 1u32.to_le_bytes().to_vec();
    for entry in value[4..].chunks(8) {
        // Only named users and groups have an ID.
        let length = if matches!(u16_at(entry, 0), 2 | 8) {
            8
        } else {
            4
        };
        disk.extend(&entry[..length]);
    }
    Ok(disk)
}

/// A block with extended attributes, or `None` if there are none to write.
fn xattr_block(xattrs: &[(Vec<u8>, Vec<u8>)]) -> io::Result<Option<Vec<u8>>> {
    let mut entries = Vec::new();
    for (name, value) in xattrs {
        // Linux wouldn't show the others, such as those of macOS.
        let Some((index, name)) = split_xattr_name(name) else {
            continue;
        };
        let value = if matches!(index, 2 | 3) {
            acl_to_disk(value)?
        } else {
            value.clone()
        };
        entries.push((index, name, value));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    entries.sort_by(|a, b| (a.0, a.1.len(), a.1).cmp(&(b.0, b.1.len(), b.1)));

    let size: usize = entries
        .iter()
        .map(|(_, name, value)| {
            16 + name.len().next_multiple_of(4) + value.len().next_multiple_of(4)
        })
        .sum();
    if size + 36 > BLOCK as usize || entries.iter().any(|entry| entry.1.len() > 255) {
        return Err(invalid("a file has more than 4 KiB of extended attributes"));
    }
    let mut block = vec![0; BLOCK as usize];
    let hash = put_xattrs(&mut block, 32, &entries);
    put32(&mut block, 0, XATTR_MAGIC);
    put32(&mut block, 4, 1);
    put32(&mut block, 8, 1);
    put32(&mut block, 12, hash);
    Ok(Some(block))
}

/// Writes extended attributes, whose entries start at `at`, and whose values
/// end with `area`. Returns the hash of all.
fn put_xattrs(area: &mut [u8], mut at: usize, entries: &[(u8, &[u8], Vec<u8>)]) -> u32 {
    let mut end = area.len();
    let mut hash_of_all = 0u32;
    for (index, name, value) in entries {
        end -= value.len().next_multiple_of(4);
        area[end..end + value.len()].copy_from_slice(value);
        let mut hash = 0u32;
        for &byte in *name {
            hash = hash.rotate_left(5) ^ u32::from(byte);
        }
        for word in area[end..end + value.len().next_multiple_of(4)].chunks(4) {
            hash = hash.rotate_left(16) ^ u32_at(word, 0);
        }
        hash_of_all = hash_of_all.rotate_left(16) ^ hash;
        area[at] = name.len() as u8;
        area[at + 1] = *index;
        // An empty value has no place in the area.
        put16(area, at + 2, if value.is_empty() { 0 } else { end as u16 });
        put32(area, at + 8, value.len() as u32);
        put32(area, at + 12, hash);
        area[at + 16..at + 16 + name.len()].copy_from_slice(name);
        at += 16 + name.len().next_multiple_of(4);
    }
    hash_of_all
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const ROOT: NodeId = Writer::<Cursor<Vec<u8>>>::ROOT;

    fn new() -> Writer<Cursor<Vec<u8>>> {
        Writer::new(Cursor::new(Vec::new()), u64::MAX).unwrap()
    }

    /// The inode points to the blocks, and each has room for 340 extents.
    #[test]
    fn extents_of_a_file_can_take_several_blocks() {
        const SECOND: u32 = 340 * 32768;
        let mut layer = new();
        // Nothing writes the 43 GiB here.
        let data = Data {
            start: 100,
            size: u64::from(SECOND) * BLOCK + 1,
        };
        let file = layer.add(Metadata::default(), Content::File, data).unwrap();
        let mut inode = [0; INODE_SIZE];
        layer.inode(file, &mut inode);

        let (blocks, 2) = layer.nodes[file].extent_blocks else {
            panic!("{:?}", layer.nodes[file]);
        };
        let disk = layer.disk.into_inner();
        let second = (blocks + 1) as usize * BLOCK as usize;
        let blocks = blocks as u32;
        let numbers = |bytes: &[u8]| -> Vec<u32> {
            let numbers = bytes.chunks(4).map(|bytes| u32_at(bytes, 0));
            numbers.collect()
        };
        // The magic number and how many entries there are, how many there can
        // be and the depth, and a generation. Then the entries.
        let index = [0x2_F30A, 0x1_0004, 0, 0, blocks, 0, SECOND, blocks + 1, 0];
        assert_eq!(numbers(&inode[40..76]), index);
        let extents = [0x1_F30A, 340, 0, SECOND, 1, 100 + SECOND];
        assert_eq!(numbers(&disk[second..second + 24]), extents);
    }

    /// A link count has no room for them, so it's 1 then.
    #[test]
    fn a_folder_can_have_any_number_of_folders() {
        let mut layer = new();
        // The same two again and again, as each takes some time.
        let folders = [b"a", b"b"].map(|name| {
            let folder = layer.directory(ROOT, name, Metadata::default());
            folder.unwrap()
        });
        for index in 0..65_000 {
            let name = index.to_string();
            layer
                .link(ROOT, name.as_bytes(), folders[index % 2])
                .unwrap();
        }
        let (_, disk) = layer.finish().unwrap();
        assert_eq!(Reader::open(disk).unwrap().root().unwrap().links, 1);
    }
}
