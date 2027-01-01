// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Reads the entries of a layer's tar, and writes PAX headers.
//!
//! The `tar` crate can't read every layer: it takes the first newline for the
//! end of a PAX record, but a binary value can have one, such as a file's
//! capabilities in Linux. The rest of the header would be lost. It also
//! refuses numbers that a program left empty, and misses the beginning of
//! long paths if a header doesn't say its version. Where the format leaves
//! room, this does what Go's `archive/tar` does, which Docker and containerd
//! read layers with.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};

use tar::EntryType;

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

pub(super) fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

/// The block in front of an entry.
pub(super) struct Header([u8; BLOCK as usize]);

impl Header {
    /// Whether it is in POSIX's format. Not every program writes the version
    /// that follows this.
    fn is_ustar(&self) -> bool {
        self.0[257..].starts_with(b"ustar\0")
    }

    fn is_gnu(&self) -> bool {
        self.0[257..].starts_with(b"ustar  \0")
    }

    /// The path, of which POSIX's format can have the beginning in a field of
    /// its own.
    fn path(&self) -> Vec<u8> {
        let name = until_null(&self.0[..100]);
        let prefix = until_null(&self.0[345..500]);
        // Go's library up to version 1.7, and so Docker up to 17.05, could
        // write one into GNU's format too, which has two times there.
        let times = [&self.0[345..357], &self.0[357..369]];
        let has_times = || times.iter().all(|time| number(time).is_ok());
        let is_mixed = || self.is_gnu() && prefix.is_ascii() && !has_times();
        if prefix.is_empty() || !(self.is_ustar() || is_mixed()) {
            return name.to_vec();
        }
        [prefix, name].join(&b'/')
    }

    /// Where a link leads.
    fn target(&self) -> Vec<u8> {
        until_null(&self.0[157..257]).to_vec()
    }

    /// Bytes of data in the archive.
    fn size(&self) -> io::Result<u64> {
        size(&self.0[124..136])
    }

    pub(super) fn mode(&self) -> io::Result<i64> {
        Ok(number(&self.0[100..108])?.unwrap_or(0))
    }

    pub(super) fn uid(&self) -> io::Result<i64> {
        Ok(number(&self.0[108..116])?.unwrap_or(0))
    }

    pub(super) fn gid(&self) -> io::Result<i64> {
        Ok(number(&self.0[116..124])?.unwrap_or(0))
    }

    /// The modification time, in seconds since 1970.
    pub(super) fn mtime(&self) -> io::Result<i64> {
        Ok(number(&self.0[136..148])?.unwrap_or(0))
    }

    /// The major and minor number of a device.
    pub(super) fn device(&self) -> io::Result<(i64, i64)> {
        let (major, minor) = match self.is_ustar() || self.is_gnu() {
            true => (number(&self.0[329..337])?, number(&self.0[337..345])?),
            false => (None, None),
        };
        // Not 0:0, which is how overlayfs deletes a file.
        if major.is_none() && minor.is_none() {
            return Err(invalid("a device has no numbers"));
        }
        Ok((major.unwrap_or(0), minor.unwrap_or(0)))
    }
}

fn until_null(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&byte| byte == 0);
    &field[..end.unwrap_or(field.len())]
}

/// A number in a header: octal digits, or a number in base 256 behind a bit
/// that says so. `None` if the field is empty.
fn number(field: &[u8]) -> io::Result<Option<i64>> {
    let bad = || invalid("a number in a header is not valid");
    if field[0] & 0x80 != 0 {
        // The next bit is the sign.
        let first = i128::from((field[0] << 1) as i8 >> 1);
        let bytes = field[1..].iter().map(|&byte| i128::from(byte));
        let number = bytes.fold(first, |number, byte| number << 8 | byte);
        return i64::try_from(number).map(Some).map_err(|_| bad());
    }
    let mut parts = field.split(|byte| matches!(byte, 0 | b' '));
    let Some(digits) = parts.find(|part| !part.is_empty()) else {
        return Ok(None);
    };
    let number = digits.iter().try_fold(0, |number, digit| match digit {
        b'0'..=b'7' => Some(number << 3 | i64::from(digit - b'0')),
        _ => None,
    });
    number.map(Some).ok_or_else(bad)
}

fn size(field: &[u8]) -> io::Result<u64> {
    let size = number(field)?.unwrap_or(0);
    u64::try_from(size).map_err(|_| invalid("a size is not valid"))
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
            match EntryType::new(header.0[156]) {
                EntryType::GNULongName => long_path = self.long_name(&header)?,
                EntryType::GNULongLink => long_target = self.long_name(&header)?,
                EntryType::XHeader => records = pax_records(&self.extension(&header)?)?,
                // About all entries that follow. No layer needs it.
                EntryType::XGlobalHeader => drop(self.extension(&header)?),
                _ => break header,
            }
        };

        let path = long_path
            .or_else(|| record(&records, "path").cloned())
            .unwrap_or_else(|| header.path());
        if records.keys().any(|key| key.starts_with(b"GNU.sparse.")) {
            let path = String::from_utf8_lossy(&path);
            let error = format!("{path}: sparse files in PAX format are not supported");
            return Err(unsupported(error));
        }
        let target = long_target
            .or_else(|| record(&records, "linkpath").cloned())
            .unwrap_or_else(|| header.target());
        let kind = match header.0[156] {
            // How the oldest archives have folders.
            0 if path.ends_with(b"/") => EntryType::Directory,
            kind => EntryType::new(kind),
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
                None => header.size()?,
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
    /// `None` at the end, which two empty blocks mark.
    fn header(&mut self) -> io::Result<Option<Header>> {
        let left = core::mem::take(&mut self.left);
        if io::copy(&mut self.inner.by_ref().take(left), &mut io::sink())? != left {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // The last entry's may be missing.
        let padding = core::mem::take(&mut self.padding);
        io::copy(&mut self.inner.by_ref().take(padding), &mut io::sink())?;
        let is_empty = |block: &[u8]| block.iter().all(|&byte| byte == 0);
        let block = self.block()?;
        if is_empty(&block) {
            // Some programs write only one, or none.
            if !is_empty(&self.block()?) {
                return Err(invalid("the archive goes on behind an empty block"));
            }
            // What comes after the end doesn't count, but a decoder compares
            // the checksum only when it has read everything.
            io::copy(&mut self.inner, &mut io::sink())?;
            return Ok(None);
        }
        let Ok(block) = <[u8; BLOCK as usize]>::try_from(block) else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        // The field with the checksum counts as spaces.
        let sum = |value: fn(u8) -> i64| {
            let others = block[..148].iter().chain(&block[156..]);
            others.map(|&byte| value(byte)).sum::<i64>() + 8 * i64::from(b' ')
        };
        // Some old programs add up signed bytes.
        let sums = [sum(i64::from), sum(|byte| i64::from(byte as i8))];
        if !sums.map(Some).contains(&number(&block[148..156])?) {
            return Err(invalid("a header is damaged"));
        }
        Ok(Some(Header(block)))
    }

    /// The next 512 bytes, or less at the end of the archive.
    fn block(&mut self) -> io::Result<Vec<u8>> {
        let mut block = Vec::with_capacity(BLOCK as usize);
        self.inner.by_ref().take(BLOCK).read_to_end(&mut block)?;
        Ok(block)
    }

    /// The content of a header that describes the next entry.
    fn extension(&mut self, header: &Header) -> io::Result<Vec<u8>> {
        let size = header.size()?;
        if size > MAX_EXTENSION {
            return Err(invalid("a header is larger than 1 MiB"));
        }
        let mut content = vec![0; size as usize];
        self.inner.read_exact(&mut content)?;
        self.padding = size.next_multiple_of(BLOCK) - size;
        Ok(content)
    }

    /// The name that follows a header which is only there for it. `None` if
    /// it's empty, which leaves what the entry's own header says.
    fn long_name(&mut self, header: &Header) -> io::Result<Option<Vec<u8>>> {
        let name = until_null(&self.extension(header)?).to_vec();
        Ok(Some(name).filter(|name| !name.is_empty()))
    }

    /// The size and the pieces of a file that has `stored` bytes of data in
    /// the archive.
    fn sparse_map(&mut self, header: &Header, stored: u64) -> io::Result<(u64, Pieces)> {
        let bad = || invalid("the map of a sparse file is not valid");
        if !header.is_gnu() {
            return Err(bad());
        }
        let (mut pieces, mut data, mut end) = (Pieces::new(), 0u64, 0u64);
        // The header has room for 4 pieces, and each block that follows it for
        // 21. The byte behind them says whether there is another block.
        let mut map = header.0[386..483].to_vec();
        loop {
            for piece in map.chunks_exact(24).take_while(|piece| piece[0] != 0) {
                let (offset, length) = (size(&piece[..12])?, size(&piece[12..])?);
                pieces.push_back((offset.checked_sub(end).ok_or_else(bad)?, length));
                end = offset.checked_add(length).ok_or_else(bad)?;
                data += length;
            }
            if pieces.len() > MAX_PIECES {
                return Err(bad());
            }
            if map.last() == Some(&0) {
                break;
            }
            map = self.block()?;
            if map.len() < BLOCK as usize {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            map.truncate(505);
        }
        if data != stored {
            return Err(bad());
        }
        let size = size(&header.0[483..495])?;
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

/// A PAX header with `records`, which are about the entry that follows it. The
/// `tar` crate only takes keys that are text.
pub(super) fn pax_header<K: AsRef<[u8]>>(records: &[(K, Vec<u8>)]) -> Vec<u8> {
    let mut content = Vec::new();
    for (key, value) in records {
        let key = key.as_ref();
        let others = key.len() + value.len() + 3;
        // The length includes its own digits.
        let mut length = others;
        while length != others + length.to_string().len() {
            length = others + length.to_string().len();
        }
        content.extend(length.to_string().as_bytes());
        content.extend([b" ", key, b"=", value, b"\n"].concat());
    }
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(EntryType::XHeader);
    header.set_size(content.len() as u64);
    header.set_cksum();
    content.resize(content.len().next_multiple_of(BLOCK as usize), 0);
    [header.as_bytes(), &content[..]].concat()
}

/// Splits a PAX header into its records, `<length> <key>=<value>` and a
/// newline each. The last record with a key counts. Null bytes are only
/// allowed in values, and not in those that are names.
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
        let is_name = matches!(key, b"path" | b"linkpath" | b"uname" | b"gname");
        if key.is_empty() || key.contains(&0) || is_name && value.contains(&0) {
            return Err(bad());
        }
        records.insert(key.to_vec(), value[1..].to_vec());
        bytes = &bytes[length..];
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Seek, SeekFrom, Write};

    use tar::GnuExtSparseHeader;

    use super::*;

    /// Path, type, link target and content of an entry.
    type Summary = (String, EntryType, String, Vec<u8>);

    fn add(archive: &mut Vec<u8>, path: &str, kind: EntryType, size: u64, content: &[u8]) {
        let mut header = tar::Header::new_ustar();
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

    /// A header with these bytes at these places, and a checksum.
    fn header(fields: &[(usize, &[u8])]) -> Vec<u8> {
        let mut block = vec![0; 512];
        block[148..156].fill(b' ');
        for &(at, bytes) in fields {
            block[at..at + bytes.len()].copy_from_slice(bytes);
        }
        let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
        block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        block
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
    fn written_pax_headers_can_be_read() {
        // On the way, records get longer than 99 and 999 bytes.
        for length in (60..100).chain(960..1000) {
            let records = [
                (b"SCHILY.xattr.user.\xFF".to_vec(), vec![b'\n'; length]),
                (b"empty".to_vec(), Vec::new()),
            ];
            let archive = [pax_header(&records), header(&[(0, b"file")])].concat();
            let mut archive = Archive::new(archive.as_slice());
            let entry = archive.next_entry().unwrap().unwrap();
            assert_eq!((text(&entry.path), entry.size), ("file".to_owned(), 0));
            assert_eq!(entry.records, records.into());
        }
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
        // A long name that is empty doesn't count.
        add(&mut archive, "long", EntryType::GNULongName, 1, b"\0");
        // Some programs give a link the size of its file.
        add(&mut archive, "link", EntryType::Link, 700, b"");
        // The oldest archives have no types.
        archive.extend(header(&[(0, b"old/")]));
        add(&mut archive, "file", EntryType::Regular, 1, b"a");
        let found = read(&archive).unwrap();
        let found = found.iter().map(|entry| (entry.0.as_str(), entry.1));
        let expected = [
            ("link", EntryType::Link),
            ("old/", EntryType::Directory),
            ("file", EntryType::Regular),
        ];
        assert_eq!(found.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn numbers_in_every_notation() {
        for (field, expected) in [
            (&b"0000750\0"[..], Some(0o750)),
            (b" 750 \0\0\0", Some(0o750)),
            (b"\x000000750", Some(0o750)),
            (b"77777777", Some(0o7777_7777)),
            (b"\0\0\0\0\0\0\0\0", None),
            (b"       \0", None),
            (b"\x80\0\0\0\0\x2D\xC6\xC0", Some(3_000_000)),
            (b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFE", Some(-2)),
            (b"\xFF\xFF\xFF\xFF\x80\0\0\0\0\0\0\0", Some(i64::MIN)),
        ] {
            assert_eq!(number(field).unwrap(), expected, "{field:?}");
        }
        for field in [
            &b"0000758\0"[..],
            b"-000001\0",
            b"\x80\0\0\0\x80\0\0\0\0\0\0\0",
        ] {
            assert!(number(field).is_err(), "{field:?}");
        }
        assert!(size(b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFE").is_err());
    }

    #[test]
    fn headers_of_other_programs() {
        let read = |magic: &[u8], fields: &[(usize, &[u8])]| {
            let name = [(0, &b"file"[..]), (156, b"3"), (257, magic)];
            let archive = header(&[&name, fields].concat());
            let mut archive = Archive::new(archive.as_slice());
            let entry = archive.next_entry().unwrap().unwrap();
            (text(&entry.path), entry.header.device().ok())
        };
        let gnu = b"ustar  \0";
        let prefix = (345, &b"some/folder"[..]);
        let numbers = [(329, &b"0000001\0"[..]), (337, b"0000003\0")];
        let whole = ("some/folder/file".to_owned(), Some((1, 3)));
        // Not all write the version, or leave room for the times.
        for magic in [&b"ustar\x0000"[..], b"ustar\0\0\0", b"ustar\0  ", gnu] {
            assert_eq!(read(magic, &[&numbers[..], &[prefix]].concat()), whole);
        }
        let times = (345, &b"14371234567\x0014371234567\0more"[..]);
        let (path, _) = read(gnu, &[times]);
        assert_eq!(path, "file");
        // The oldest format has neither field.
        let (path, device) = read(b"", &[&numbers[..], &[prefix]].concat());
        assert_eq!((path.as_str(), device), ("file", None));
        // A number that is missing is 0, but a device has at least one.
        assert_eq!(read(gnu, &numbers[..1]).1, Some((1, 0)));
        assert_eq!(read(gnu, &[]).1, None);
    }

    #[test]
    fn sparse_files() {
        let mut header = tar::Header::new_gnu();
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
        for record in [
            ("GNU.sparse.major", &b"1"[..]),
            ("", b"value"),
            ("SCHILY.xattr.user.a\0b", b"value"),
            ("path", b"a\0b"),
            ("linkpath", b"a\0b"),
        ] {
            let mut archive = Vec::new();
            let pax = records(&[record]);
            let size = pax.len() as u64;
            add(&mut archive, "pax", EntryType::XHeader, size, &pax);
            add(&mut archive, "file", EntryType::Regular, 0, b"");
            assert!(read(&archive).is_err(), "{record:?}");
        }
    }

    #[test]
    fn two_empty_blocks_are_the_end() {
        let mut archive = Vec::new();
        add(&mut archive, "file", EntryType::Regular, 0, b"");
        let file = archive.clone();
        // Some programs write less, or more.
        for length in [0, 100, 512, 600, 1024, 10240] {
            archive.resize(file.len() + length, 0);
            assert_eq!(read(&archive).unwrap().len(), 1, "{length}");
        }
        archive.extend(b"something else");
        assert_eq!(read(&archive).unwrap().len(), 1);
        // One in the middle doesn't hide what follows.
        let archive = [&file[..], &[0; 512], &file].concat();
        assert!(read(&archive).is_err());
    }

    #[test]
    fn reads_what_gnu_tar_writes() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let folder = std::env::temp_dir().join(format!("hcs-rs-tar-{}", std::process::id()));
        let long = folder.join("long/".repeat(30));
        std::fs::create_dir_all(&long).unwrap();
        let mut sparse = File::create(folder.join("sparse")).unwrap();
        sparse.set_len(1 << 20).unwrap();
        for at in 0..30 {
            sparse.seek(SeekFrom::Start(at << 15)).unwrap();
            sparse.write_all(b"1").unwrap();
        }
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
            (format.contains("gnu"), output.stdout)
        });
        std::fs::remove_dir_all(&folder).unwrap();
        for (is_gnu, archive) in archives {
            let entries = read(&archive).unwrap();
            assert!(entries.len() > 30);
            let is_sparse = |entry: &Summary| entry.1 == EntryType::GNUSparse;
            assert_eq!(entries.iter().any(is_sparse), is_gnu);
            assert_eq!(entries, expected(&archive));
        }
    }
}
