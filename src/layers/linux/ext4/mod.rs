// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Writing and reading ext4 file systems, as far as Linux layers need it. The
//! format is documented at <https://docs.kernel.org/filesystems/ext4/>.

mod reader;
mod writer;

pub(super) use reader::{Inode, Reader};
pub(super) use writer::Writer;

use std::io;

use super::super::archive::{invalid, unsupported};
use super::super::format::UnixTime;

pub(super) const BLOCK: u64 = 4096;
const MAGIC: u16 = 0xEF53;
const EXTENT_MAGIC: u16 = 0xF30A;
const XATTR_MAGIC: u32 = 0xEA02_0000;
const ROOT_INODE: u32 = 2;
/// mkfs.ext4 makes a folder `lost+found` with the first inode that isn't
/// reserved.
pub(super) const LOST_FOUND_INODE: u32 = 11;

const INCOMPAT_FILETYPE: u32 = 0x2;
const INCOMPAT_RECOVER: u32 = 0x4;
const INCOMPAT_EXTENTS: u32 = 0x40;
const INCOMPAT_64BIT: u32 = 0x80;
const INCOMPAT_MMP: u32 = 0x100;
const INCOMPAT_FLEX_BG: u32 = 0x200;
const INCOMPAT_CSUM_SEED: u32 = 0x2000;
const INCOMPAT_LARGEDIR: u32 = 0x4000;

/// The inode's data is mapped by extents.
const FLAG_EXTENTS: u32 = 0x8_0000;

const S_IFMT: u16 = 0xF000;
const S_IFSOCK: u16 = 0xC000;
const S_IFLNK: u16 = 0xA000;
const S_IFREG: u16 = 0x8000;
const S_IFBLK: u16 = 0x6000;
const S_IFDIR: u16 = 0x4000;
const S_IFCHR: u16 = 0x2000;
const S_IFIFO: u16 = 0x1000;

/// What kind of file an inode is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Directory,
    File,
    Symlink,
    CharDevice(u32, u32),
    BlockDevice(u32, u32),
    Fifo,
    Socket,
}

/// The major and minor number that overlayfs marks a deleted file with.
pub(super) const WHITEOUT: Kind = Kind::CharDevice(0, 0);
/// overlayfs's mark of a directory that hides what the layers below have in
/// it: this extended attribute is `y`.
pub(super) const OPAQUE_XATTR: &[u8] = b"trusted.overlay.opaque";

/// What an inode says about its file, apart from its size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Metadata {
    /// The permission bits, set-user-ID, set-group-ID and sticky.
    pub(super) mode: u16,
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) modified: UnixTime,
    pub(super) accessed: UnixTime,
    pub(super) changed: UnixTime,
    /// Extended attributes, by their full names.
    pub(super) xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

const ACL_ACCESS: &[u8] = b"system.posix_acl_access";
const ACL_DEFAULT: &[u8] = b"system.posix_acl_default";

/// The prefixes that are stored as a number. The full names come first.
const XATTR_PREFIXES: &[(u8, &[u8])] = &[
    (2, ACL_ACCESS),
    (3, ACL_DEFAULT),
    (1, b"user."),
    (4, b"trusted."),
    (6, b"security."),
    (7, b"system."),
];

/// The number of an extended attribute's prefix, and the rest of its name.
/// `None` if Linux has no such prefix.
fn split_xattr_name(name: &[u8]) -> Option<(u8, &[u8])> {
    let mut prefixes = XATTR_PREFIXES.iter();
    prefixes.find_map(|&(index, prefix)| {
        let rest = name.strip_prefix(prefix)?;
        // Nothing follows a full name.
        (prefix.ends_with(b".") != rest.is_empty()).then_some((index, rest))
    })
}

pub(super) fn no_room() -> io::Error {
    let error = "the disk would be larger than its maximum size";
    io::Error::new(io::ErrorKind::FileTooLarge, error)
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
