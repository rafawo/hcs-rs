// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Reads the entries of a layer's tar.
//!
//! The `tar` crate can't read every layer: it takes the first newline for the
//! end of a PAX record, but a binary value can have one, such as a file's
//! capabilities in Linux. The rest of the header would be lost. Where the
//! format leaves room, this does what Go's `archive/tar` does, which Docker
//! and containerd read layers with.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};

use tar::{EntryType, GnuExtSparseHeader, GnuSparseHeader, Header};

const BLOCK: u64 = 512;
/// What headers can say about one entry, so that a damaged archive doesn't
/// take all memory.
const MAX_EXTENSION: u64 = 1 << 20;
const MAX_PIECES: usize = 1 << 20;

/// The records of a PAX header, by their keys.
pub(super) type Records = BTreeMap<Vec<u8>, Vec<u8>>;

/// The holes in a file, and how much data follows each.
type Pieces = VecDeque<(u64, u64)>;

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// A tar, without compression.
pub(super) struct Archive<R> {
    inner: R,
    /// What is left of the current entry's data, and what fills up its last
    /// block.
    left: u64,
    padding: u64,
}

/// A file, folder or link in an [`Archive`]. Reading gives its content.
pub(super) struct Entry<'a, R> {
    pub(super) header: Header,
    pub(super) kind: EntryType,
    pub(super) path: Vec<u8>,
    /// Where a link leads.
    pub(super) target: Vec<u8>,
    /// Bytes of content.
    pub(super) size: u64,
    pub(super) records: Records,
    pieces: Pieces,
    archive: &'a mut Archive<R>,
}

impl<R: Read> Archive<R> {
    pub(super) fn new(inner: R) -> Self {
        Self {
            inner,
            left: 0,
            padding: 0,
        }
    }

    /// The next entry, with what the headers before it say about it. `None`
    /// at the end.
    pub(super) fn next_entry(&mut self) -> io::Result<Option<Entry<'_, R>>> {
        let mut records = Records::new();
        let (mut long_path, mut long_target) = (None, None);
        let header = loop {
            let Some(header) = self.header()? else {
                if records.is_empty() && long_path.is_none() && long_target.is_none() {
                    return Ok(None);
                }
                return Err(io::ErrorKind::UnexpectedEof.into());
            };
            match header.entry_type() {
                EntryType::GNULongName => long_path = Some(self.long_name(&header)?),
                EntryType::GNULongLink => long_target = Some(self.long_name(&header)?),
                EntryType::XHeader => records = pax_records(&self.extension(&header)?)?,
                // About all entries that follow. No layer needs it.
                EntryType::XGlobalHeader => drop(self.extension(&header)?),
                _ => break header,
            }
        };
        if records.keys().any(|key| key.starts_with(b"GNU.sparse.")) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "sparse files in PAX format are not supported",
            ));
        }

        let path = long_path
            .or_else(|| record(&records, "path").cloned())
            .unwrap_or_else(|| header.path_bytes().into_owned());
        let target = long_target
            .or_else(|| record(&records, "linkpath").cloned())
            .or_else(|| Some(header.link_name_bytes()?.into_owned()))
            .unwrap_or_default();
        let kind = match header.entry_type() {
            // How the oldest archives have folders.
            _ if header.as_bytes()[156] == 0 && path.ends_with(b"/") => EntryType::Directory,
            kind => kind,
        };
        let bad_size = || invalid("a size is not valid");
        let stored = match kind {
            // Whatever their size says, nothing follows these.
            EntryType::Link
            | EntryType::Symlink
            | EntryType::Char
            | EntryType::Block
            | EntryType::Directory
            | EntryType::Fifo => 0,
            _ => match text(&records, "size")? {
                Some(size) => size.parse().map_err(|_| bad_size())?,
                None => header.entry_size()?,
            },
        };
        let (size, pieces) = match kind {
            EntryType::GNUSparse => self.sparse_map(&header, stored)?,
            _ => (stored, Pieces::from([(0, stored)])),
        };
        let blocks = stored.checked_next_multiple_of(BLOCK);
        self.padding = blocks.ok_or_else(bad_size)? - stored;
        self.left = stored;
        Ok(Some(Entry {
            header,
            kind,
            path,
            target,
            size,
            records,
            pieces,
            archive: self,
        }))
    }

    /// Skips what is left of the current entry, and reads the next header.
    /// `None` at the end, which an empty block marks, if anything does.
    fn header(&mut self) -> io::Result<Option<Header>> {
        let left = core::mem::take(&mut self.left);
        if io::copy(&mut self.inner.by_ref().take(left), &mut io::sink())? != left {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // The last entry's may be missing.
        let padding = core::mem::take(&mut self.padding);
        io::copy(&mut self.inner.by_ref().take(padding), &mut io::sink())?;
        let mut block = Vec::with_capacity(BLOCK as usize);
        self.inner.by_ref().take(BLOCK).read_to_end(&mut block)?;
        if block.iter().all(|&byte| byte == 0) {
            return Ok(None);
        }
        if block.len() < BLOCK as usize {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let header = Header::from_byte_slice(&block);
        // The field with the checksum counts as spaces.
        let sum = |value: fn(u8) -> i64| {
            let others = block[..148].iter().chain(&block[156..]);
            others.map(|&byte| value(byte)).sum::<i64>() + 8 * i64::from(b' ')
        };
        // Some old programs add up signed bytes.
        let sums = [sum(i64::from), sum(|byte| i64::from(byte as i8))];
        if !sums.contains(&i64::from(header.cksum()?)) {
            return Err(invalid("a header is damaged"));
        }
        Ok(Some(header.clone()))
    }

    /// The content of a header that describes the next entry.
    fn extension(&mut self, header: &Header) -> io::Result<Vec<u8>> {
        let size = header.entry_size()?;
        if size > MAX_EXTENSION {
            return Err(invalid("a header is larger than 1 MiB"));
        }
        let mut content = vec![0; size as usize];
        self.inner.read_exact(&mut content)?;
        self.padding = size.next_multiple_of(BLOCK) - size;
        Ok(content)
    }

    fn long_name(&mut self, header: &Header) -> io::Result<Vec<u8>> {
        let mut name = self.extension(header)?;
        if let Some(end) = name.iter().position(|&byte| byte == 0) {
            name.truncate(end);
        }
        Ok(name)
    }

    /// The size and the pieces of a file that has `stored` bytes of data in
    /// the archive.
    fn sparse_map(&mut self, header: &Header, stored: u64) -> io::Result<(u64, Pieces)> {
        let bad = || invalid("the map of a sparse file is not valid");
        let header = header.as_gnu().ok_or_else(bad)?;
        let (mut pieces, mut data, mut end) = (Pieces::new(), 0u64, 0u64);
        let mut add = |blocks: &[GnuSparseHeader]| {
            for block in blocks.iter().filter(|block| !block.is_empty()) {
                let (offset, length) = (block.offset()?, block.length()?);
                pieces.push_back((offset.checked_sub(end).ok_or_else(bad)?, length));
                end = offset.checked_add(length).ok_or_else(bad)?;
                data += length;
            }
            match pieces.len() > MAX_PIECES {
                true => Err(bad()),
                false => Ok(()),
            }
        };
        add(&header.sparse)?;
        let mut more = header.is_extended();
        while more {
            let mut block = GnuExtSparseHeader::new();
            self.inner.read_exact(block.as_mut_bytes())?;
            add(block.sparse())?;
            more = block.is_extended();
        }
        if data != stored {
            return Err(bad());
        }
        let size = header.real_size()?;
        pieces.push_back((size.checked_sub(end).ok_or_else(bad)?, 0));
        Ok((size, pieces))
    }
}

impl<R> Entry<'_, R> {
    /// The value of a PAX record. `None` if the header's own field counts.
    pub(super) fn text(&self, key: &str) -> io::Result<Option<&str>> {
        text(&self.records, key)
    }
}

fn text<'a>(records: &'a Records, key: &str) -> io::Result<Option<&'a str>> {
    let text = record(records, key).map(|value| core::str::from_utf8(value));
    let text = text.transpose();
    text.map_err(|_| invalid(format!("the PAX record {key} is not text")))
}

/// An empty record leaves what the header says.
fn record<'a>(records: &'a Records, key: &str) -> Option<&'a Vec<u8>> {
    let value = records.get(key.as_bytes());
    value.filter(|value| !value.is_empty())
}

impl<R: Read> Read for Entry<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let fitting = |left: u64| {
            buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX))
        };
        while let Some((hole, data)) = self.pieces.front_mut() {
            if *hole > 0 {
                let length = fitting(*hole);
                buffer[..length].fill(0);
                *hole -= length as u64;
                return Ok(length);
            }
            if *data > 0 {
                let length = fitting(*data);
                let read = self.archive.inner.read(&mut buffer[..length])?;
                if read == 0 && length > 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *data -= read as u64;
                self.archive.left -= read as u64;
                return Ok(read);
            }
            self.pieces.pop_front();
        }
        Ok(0)
    }
}

/// Splits a PAX header into its records, `<length> <key>=<value>` and a
/// newline each. The last record with a key counts.
fn pax_records(mut bytes: &[u8]) -> io::Result<Records> {
    let mut records = Records::new();
    while !bytes.is_empty() {
        let bad = || invalid("a PAX header is damaged");
        let space = bytes.iter().position(|&byte| byte == b' ');
        let space = space.ok_or_else(bad)?;
        let length = core::str::from_utf8(&bytes[..space]).ok();
        let length = length.and_then(|length| length.parse::<usize>().ok());
        let length = length.ok_or_else(bad)?;
        let record = bytes.get(space + 1..length).ok_or_else(bad)?;
        let record = record.strip_suffix(b"\n").ok_or_else(bad)?;
        let equals = record.iter().position(|&byte| byte == b'=');
        let (key, value) = record.split_at(equals.ok_or_else(bad)?);
        records.insert(key.to_vec(), value[1..].to_vec());
        bytes = &bytes[length..];
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Path, type, link target and content of an entry.
    type Summary = (String, EntryType, String, Vec<u8>);

    fn add(archive: &mut Vec<u8>, path: &str, kind: EntryType, size: u64, content: &[u8]) {
        let mut header = Header::new_ustar();
        header.set_path(path).unwrap();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_cksum();
        append(archive, header.as_bytes(), content);
    }

    fn append(archive: &mut Vec<u8>, header: &[u8], content: &[u8]) {
        archive.extend(header);
        archive.extend(content);
        archive.resize(archive.len().next_multiple_of(512), 0);
    }

    fn records(records: &[(&str, &[u8])]) -> Vec<u8> {
        let mut content = Vec::new();
        for (key, value) in records {
            let length = key.len() + value.len() + 3;
            // The length counts its own digits.
            let length = (length..)
                .find(|total| total - total.to_string().len() == length)
                .unwrap();
            content.extend(format!("{length} {key}=").bytes());
            content.extend(*value);
            content.push(b'\n');
        }
        content
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn read(archive: &[u8]) -> io::Result<Vec<Summary>> {
        let mut archive = Archive::new(archive);
        let mut entries = Vec::new();
        while let Some(mut entry) = archive.next_entry()? {
            let mut content = Vec::new();
            entry.read_to_end(&mut content)?;
            assert_eq!(content.len() as u64, entry.size);
            let (path, target) = (text(&entry.path), text(&entry.target));
            entries.push((path, entry.kind, target, content));
        }
        Ok(entries)
    }

    /// What the `tar` crate makes of the archive.
    fn expected(archive: &[u8]) -> Vec<Summary> {
        let mut archive = tar::Archive::new(archive);
        let entries = archive.entries().unwrap().map(|entry| {
            let mut entry = entry.unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            let target = entry.link_name_bytes().unwrap_or_default();
            let (path, target) = (text(&entry.path_bytes()), text(&target));
            (path, entry.header().entry_type(), target, content)
        });
        entries.collect()
    }

    #[test]
    fn records_with_binary_values() {
        let long = "folder/".repeat(20) + "file";
        let capability = b"\x01\0\n\n=\x02 5\n";
        let pax = records(&[
            ("SCHILY.xattr.security.capability", capability),
            ("SCHILY.xattr.user.empty", b""),
            ("linkpath", b""),
            ("path", long.as_bytes()),
            ("size", b"3"),
            ("uid", b"3000000"),
        ]);
        let mut archive = Vec::new();
        add(
            &mut archive,
            "pax",
            EntryType::XHeader,
            pax.len() as u64,
            &pax,
        );
        add(&mut archive, "short", EntryType::Regular, 0, b"abc");
        add(&mut archive, "next", EntryType::Regular, 4, b"next");

        let mut archive = Archive::new(archive.as_slice());
        let mut entry = archive.next_entry().unwrap().unwrap();
        assert_eq!((text(&entry.path), entry.size), (long, 3));
        assert_eq!(entry.text("uid").unwrap(), Some("3000000"));
        assert_eq!(entry.text("linkpath").unwrap(), None);
        assert!(entry.text("SCHILY.xattr.security.capability").is_ok());
        let xattr = |name: &str| &entry.records[format!("SCHILY.xattr.{name}").as_bytes()];
        assert_eq!(xattr("security.capability"), capability);
        assert_eq!(xattr("user.empty"), b"");
        let mut content = String::new();
        entry.read_to_string(&mut content).unwrap();
        assert_eq!(content, "abc");
        // It has nothing of the entry before.
        let entry = archive.next_entry().unwrap().unwrap();
        assert_eq!((text(&entry.path), entry.size), ("next".into(), 4));
        assert!(entry.records.is_empty());
        assert!(archive.next_entry().unwrap().is_none());
    }

    #[test]
    fn what_has_no_content() {
        let mut archive = Vec::new();
        // Some programs give a link the size of its file.
        add(&mut archive, "link", EntryType::Link, 700, b"");
        let old = archive.len();
        add(&mut archive, "old/", EntryType::Regular, 0, b"");
        // The oldest archives have no other type.
        archive[old + 156] = 0;
        let sum = Header::from_byte_slice(&archive[old..]).cksum().unwrap() - u32::from(b'0');
        archive[old + 148..old + 155].copy_from_slice(format!("{sum:07o}").as_bytes());
        add(&mut archive, "file", EntryType::Regular, 1, b"a");
        let kinds = read(&archive).unwrap().into_iter().map(|entry| entry.1);
        let expected = [EntryType::Link, EntryType::Directory, EntryType::Regular];
        assert_eq!(kinds.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn sparse_files() {
        let mut header = Header::new_gnu();
        header.set_path("sparse").unwrap();
        header.set_entry_type(EntryType::GNUSparse);
        header.set_size(515);
        let gnu = header.as_gnu_mut().unwrap();
        gnu.set_real_size(5000);
        gnu.set_is_extended(true);
        for (block, (offset, length)) in gnu.sparse.iter_mut().zip([(0, 512), (1024, 1)]) {
            block.set_offset(offset);
            block.set_length(length);
        }
        header.set_cksum();
        let mut more = GnuExtSparseHeader::new();
        more.sparse_mut()[0].set_offset(4000);
        more.sparse_mut()[0].set_length(2);
        let mut archive = header.as_bytes().to_vec();
        append(
            &mut archive,
            more.as_bytes(),
            &[&[1; 512][..], &[2, 3, 3]].concat(),
        );
        add(&mut archive, "next", EntryType::Regular, 1, b"a");

        let entries = read(&archive).unwrap();
        let mut content = vec![0; 5000];
        content[..512].fill(1);
        content[1024] = 2;
        content[4000..4002].fill(3);
        assert_eq!(entries[0].3, content);
        assert_eq!(entries[1].0, "next");
        // The data that the map doesn't have.
        header.set_size(516);
        header.set_cksum();
        archive[..512].copy_from_slice(header.as_bytes());
        assert!(read(&archive).is_err());
    }

    #[test]
    fn damaged_archives_are_errors() {
        let pax = records(&[("path", b"renamed")]);
        let mut archive = Vec::new();
        add(
            &mut archive,
            "pax",
            EntryType::XHeader,
            pax.len() as u64,
            &pax,
        );
        add(&mut archive, "file", EntryType::Regular, 5, b"abcde");
        assert_eq!(read(&archive).unwrap()[0].0, "renamed");
        // It may end without the padding of the last file, but not before.
        let end = archive.len() - 512 + 5;
        assert_eq!(read(&archive[..end]).unwrap().len(), 1);
        for length in (1..end).step_by(16).chain([512, 1024, 1536, end - 1]) {
            assert!(read(&archive[..length]).is_err(), "{length}");
        }
        for (at, byte) in [(0, b'x'), (1024, b'x'), (512, b'9'), (513, b' ')] {
            let mut archive = archive.clone();
            archive[at] = byte;
            assert!(read(&archive).is_err(), "{at}");
        }
        let mut huge = Vec::new();
        add(&mut huge, "pax", EntryType::XHeader, 1 << 32, b"");
        assert!(read(&huge).is_err());
        let mut sparse = Vec::new();
        let pax = records(&[("GNU.sparse.major", b"1")]);
        add(
            &mut sparse,
            "pax",
            EntryType::XHeader,
            pax.len() as u64,
            &pax,
        );
        add(&mut sparse, "file", EntryType::Regular, 0, b"");
        assert!(read(&sparse).is_err());
    }

    #[test]
    fn reads_what_gnu_tar_writes() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let folder = std::env::temp_dir().join(format!("hcs-rs-tar-{}", std::process::id()));
        let long = folder.join("long/".repeat(30));
        std::fs::create_dir_all(&long).unwrap();
        let mut sparse = vec![0; 1 << 20];
        (0..30).for_each(|at| sparse[at << 15] = 1);
        std::fs::write(folder.join("sparse"), sparse).unwrap();
        std::fs::write(long.join("file"), "text").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("target".repeat(30), folder.join("link")).unwrap();
        let archives = ["gnu", "oldgnu", "pax", "ustar"].map(|format| {
            let mut tar = std::process::Command::new("tar");
            tar.args(["-c", "--format", format]);
            // The other formats have no sparse files that both can read.
            if format.contains("gnu") {
                tar.args(["--sparse", "--hole-detection=raw"]);
            }
            // It has no room for the target of the link.
            if format == "ustar" {
                tar.arg("--exclude=link");
            }
            let output = tar.arg("-C").arg(&folder).arg(".").output().unwrap();
            assert!(output.status.success(), "{}", text(&output.stderr));
            output.stdout
        });
        std::fs::remove_dir_all(&folder).unwrap();
        for archive in archives {
            let entries = read(&archive).unwrap();
            assert!(entries.len() > 30);
            assert_eq!(entries, expected(&archive));
        }
    }
}
