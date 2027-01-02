// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The footer that makes a raw disk image a fixed-size VHD.

use std::hash::{BuildHasher, RandomState};
#[cfg(any(test, all(windows, feature = "cimfs")))]
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const FOOTER_SIZE: u64 = 512;

/// What a footer begins with.
const COOKIE: &[u8] = b"conectix";

/// Seconds from 1970 to 2000, when a VHD's time starts.
const VHD_EPOCH: u64 = 946_684_800;

/// The footer of a disk of `size` bytes.
pub(super) fn footer(size: u64) -> [u8; FOOTER_SIZE as usize] {
    let mut footer = [0; FOOTER_SIZE as usize];
    let mut put = |at: usize, bytes: &[u8]| footer[at..at + bytes.len()].copy_from_slice(bytes);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs()).saturating_sub(VHD_EPOCH);
    let (cylinders, heads, sectors) = geometry(size);
    put(0, COOKIE);
    put(8, &2u32.to_be_bytes()); // a reserved bit that is always set
    put(12, &0x1_0000u32.to_be_bytes()); // version 1.0
    put(16, &u64::MAX.to_be_bytes()); // no dynamic disk header
    put(24, &(now as u32).to_be_bytes());
    put(28, b"hcsr");
    put(32, &0x1_0000u32.to_be_bytes());
    put(36, b"Wi2k");
    put(40, &size.to_be_bytes());
    put(48, &size.to_be_bytes());
    put(56, &cylinders.to_be_bytes());
    put(58, &[heads, sectors]);
    put(60, &2u32.to_be_bytes()); // fixed size
    put(68, &random_id());
    let sum: u32 = footer.iter().map(|&byte| u32::from(byte)).sum();
    footer[64..68].copy_from_slice(&(!sum).to_be_bytes());
    footer
}

/// Writes the footer to the end of `disk`, unless it has one.
#[cfg(any(test, all(windows, feature = "cimfs")))]
pub(crate) fn append_footer(mut disk: impl Read + Write + Seek) -> io::Result<()> {
    let size = disk.seek(SeekFrom::End(0))?;
    if let Some(start) = size.checked_sub(FOOTER_SIZE) {
        let mut last = [0; FOOTER_SIZE as usize];
        disk.seek(SeekFrom::Start(start))?;
        disk.read_exact(&mut last)?;
        if last.starts_with(COOKIE) {
            return Ok(());
        }
    }
    disk.write_all(&footer(size))
}

/// A random (version 4) UUID: two disks with the same can't both be attached.
pub(super) fn random_id() -> [u8; 16] {
    let mut id = [0; 16];
    // Every `RandomState` has different random keys.
    for half in id.chunks_mut(8) {
        half.copy_from_slice(&RandomState::new().hash_one(half.len()).to_be_bytes());
    }
    id[6] = id[6] & 0x0F | 0x40;
    id[8] = id[8] & 0x3F | 0x80;
    id
}

/// Cylinders, heads and sectors per track, as the VHD specification computes
/// them.
fn geometry(size: u64) -> (u16, u8, u8) {
    let sectors = (size / 512).min(65535 * 16 * 255);
    let (per_track, heads, tracks);
    if sectors >= 65535 * 16 * 63 {
        (per_track, heads, tracks) = (255, 16, sectors / 255);
    } else {
        let at_17 = sectors / 17;
        let heads_17 = at_17.div_ceil(1024).max(4);
        if at_17 < heads_17 * 1024 && heads_17 <= 16 {
            (per_track, heads, tracks) = (17, heads_17, at_17);
        } else if sectors / 31 < 16 * 1024 {
            (per_track, heads, tracks) = (31, 16, sectors / 31);
        } else {
            (per_track, heads, tracks) = (63, 16, sectors / 63);
        }
    }
    ((tracks / heads) as u16, heads as u8, per_track as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_of_all_other_bytes() {
        let footer = footer(8 << 20);
        let sum = |bytes: &[u8]| -> u32 { bytes.iter().map(|&byte| u32::from(byte)).sum() };
        let others = sum(&footer[..64]) + sum(&footer[68..]);
        assert_eq!(footer[64..68], (!others).to_be_bytes());
    }

    #[test]
    fn a_footer_is_appended_once() {
        for size in [0, 511, 512, 4096] {
            let mut disk = io::Cursor::new(vec![7; size]);
            for _ in 0..2 {
                append_footer(&mut disk).unwrap();
                let disk = disk.get_ref();
                assert_eq!(disk.len(), size + 512);
                assert_eq!(disk[..size], vec![7; size]);
                assert_eq!(disk[size..][48..56], (size as u64).to_be_bytes());
            }
        }
    }

    #[test]
    fn larger_disks_have_more_sectors_per_track() {
        for (mib, expected) in [
            (8, (240, 4, 17)),
            (100, (1003, 12, 17)),
            (200, (825, 16, 31)),
            (1024, (2080, 16, 63)),
            (64 << 10, (32896, 16, 255)),
            (200 << 10, (65535, 16, 255)),
        ] {
            assert_eq!(geometry(mib << 20), expected, "{mib} MiB");
        }
    }
}
