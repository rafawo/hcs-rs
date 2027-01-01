// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The hashes that Linux's dm-verity checks a file system with when it reads
//! it. The format is documented at
//! <https://gitlab.com/cryptsetup/cryptsetup/-/wikis/DMVerity>.
//!
//! A superblock follows the file system, and a tree of hashes follows that.
//! The lowest level of the tree has the hash of each block of the file system,
//! and every other level has those of the level below it. The top level is a
//! single block. It comes first, and its hash is the root hash.

use core::iter::successors;
use std::io::{self, Read, Seek, SeekFrom, Write};

use super::super::archive::unsupported;
use super::super::hash::Sha256;
use super::ext4::{BLOCK, no_room};
use super::vhd::random_id;

const BLOCK_SIZE: usize = BLOCK as usize;
const HASH_SIZE: usize = 32;
const HASHES_PER_BLOCK: u64 = BLOCK / HASH_SIZE as u64;
/// Not random, so that the same file system always has the same root hash.
const SALT: [u8; 32] = [0; 32];

/// Writes the superblock and the tree for the file system in the first `size`
/// bytes of `disk` behind it. Returns the root hash, and the size of it all,
/// which is no more than `max_size`. The disk is at its end then.
pub(super) fn append(
    mut disk: impl Read + Write + Seek,
    size: u64,
    max_size: u64,
) -> io::Result<([u8; HASH_SIZE], u64)> {
    let blocks = size / BLOCK;
    let level_above = |level: u64| level.div_ceil(HASHES_PER_BLOCK);
    let levels = successors(Some(level_above(blocks)), |&level| {
        (level > 1).then(|| level_above(level))
    });
    let levels: Vec<u64> = levels.collect();
    let end = blocks + 1 + levels.iter().sum::<u64>();
    if end * BLOCK > max_size {
        return Err(no_room());
    }

    let (mut first, mut count) = (0, blocks);
    let mut to = end;
    for level in levels {
        to -= level;
        write_hashes(&mut disk, first, count, to)?;
        (first, count) = (to, level);
    }
    disk.seek(SeekFrom::Start(size))?;
    disk.write_all(&superblock(blocks, &random_id()))?;
    let root_hash = root_hash(&mut disk, size)?;
    disk.seek(SeekFrom::Start(end * BLOCK))?;
    Ok((root_hash, end * BLOCK))
}

/// Writes the hashes of `count` blocks, starting with the block `first`, to
/// the blocks from `to` on.
fn write_hashes(
    disk: &mut (impl Read + Write + Seek),
    first: u64,
    count: u64,
    to: u64,
) -> io::Result<()> {
    let mut buffer = vec![0; HASHES_PER_BLOCK as usize * BLOCK_SIZE];
    for index in 0..count.div_ceil(HASHES_PER_BLOCK) {
        let done = index * HASHES_PER_BLOCK;
        let length = (count - done).min(HASHES_PER_BLOCK) as usize * BLOCK_SIZE;
        disk.seek(SeekFrom::Start((first + done) * BLOCK))?;
        disk.read_exact(&mut buffer[..length])?;
        let mut hashes = Vec::with_capacity(BLOCK_SIZE);
        for block in buffer[..length].chunks(BLOCK_SIZE) {
            hashes.extend(hash(block)?);
        }
        hashes.resize(BLOCK_SIZE, 0);
        disk.seek(SeekFrom::Start((to + index) * BLOCK))?;
        disk.write_all(&hashes)?;
    }
    Ok(())
}

/// Reads the root hash of the file system in the first `size` bytes of `disk`.
pub(super) fn root_hash(mut disk: impl Read + Seek, size: u64) -> io::Result<[u8; HASH_SIZE]> {
    let mut found = Vec::new();
    disk.seek(SeekFrom::Start(size))?;
    disk.take(2 * BLOCK).read_to_end(&mut found)?;
    if found.len() < 2 * BLOCK_SIZE
        || found[..BLOCK_SIZE] != superblock(size / BLOCK, &found[16..32])
    {
        return Err(unsupported(
            "the disk has no dm-verity hashes, or has them in an unknown format",
        ));
    }
    hash(&found[BLOCK_SIZE..])
}

fn hash(block: &[u8]) -> io::Result<[u8; HASH_SIZE]> {
    let mut hash = Sha256::new()?;
    hash.update(&SALT)?;
    hash.update(block)?;
    Ok(hash.digest()?)
}

/// The superblock for a file system of `blocks` blocks. `id` is a UUID.
fn superblock(blocks: u64, id: &[u8]) -> [u8; BLOCK_SIZE] {
    let mut superblock = [0; BLOCK_SIZE];
    let mut put = |at: usize, bytes: &[u8]| superblock[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"verity\0\0");
    put(8, &1u32.to_le_bytes()); // version
    put(12, &1u32.to_le_bytes()); // the salt is hashed before the block
    put(16, id);
    put(32, b"sha256");
    put(64, &(BLOCK as u32).to_le_bytes()); // the file system's blocks
    put(68, &(BLOCK as u32).to_le_bytes()); // the tree's blocks
    put(72, &blocks.to_le_bytes());
    put(80, &(SALT.len() as u16).to_le_bytes());
    put(88, &SALT);
    superblock
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// For a number of blocks that each repeat their own number: the root hash,
    /// and the SHA-256 of everything behind them, with a UUID of zeros. All
    /// from hcsshim's `dmverity` package.
    const EXPECTED: [(u32, &str, &str); 3] = [
        (
            1,
            "7c92821bbc116b4d1970d56f17c97827de9977ac096f7fe3d68a2bb624392a96",
            "20e79a24ddfe6aea331abb3fef06f0757da5410e758a56936a4bee761276943d",
        ),
        (
            128,
            "e05acccca9a8377c08df3c55ab647d4e25197ce6d1884f9b5a4c0583a60a74a0",
            "75fa5614cf6f201aa3bb13d4eae9ef5ec199e71534f5e7048570a0e4ab0c56c6",
        ),
        // One more block needs a second level.
        (
            129,
            "666f334a35e4d664a25c98c8fa88102f2581df8860ab815413856a9381674dc0",
            "1df1614d4ccbd2adf355e59667c1b794f6c4d5f8ce650b84f826b82f4a05ef78",
        ),
    ];

    #[test]
    fn hashes_are_those_of_hcsshim() {
        for (blocks, expected_root, expected_rest) in EXPECTED {
            let numbers = (0..blocks).flat_map(|block| [block.to_le_bytes(); BLOCK_SIZE / 4]);
            let data = numbers.flatten().collect::<Vec<u8>>();
            let size = data.len() as u64;
            let mut disk = Cursor::new(data);

            let (root, end) = append(&mut disk, size, u64::MAX).unwrap();
            assert_eq!(hex::encode(root), expected_root, "{blocks} blocks");
            assert_eq!(disk.position(), end);
            assert_eq!(root_hash(&mut disk, size).unwrap(), root);

            let mut disk = disk.into_inner();
            assert_eq!(disk.len() as u64, end);
            let rest = &mut disk[size as usize..];
            assert_ne!(rest[16..32], [0; 16]);
            rest[16..32].fill(0);
            let mut hash = Sha256::new().unwrap();
            hash.update(rest).unwrap();
            assert_eq!(hex::encode(hash.digest().unwrap()), expected_rest);

            rest[0] = b'V';
            assert!(root_hash(Cursor::new(disk), size).is_err());
        }
    }
}
