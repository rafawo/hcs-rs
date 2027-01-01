// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The format of Win32 backup streams, independent of the OS: a file as
//! `BackupRead` gives it and `BackupWrite` takes it. It is a series of records
//! (`WIN32_STREAM_ID`), each with a header and content.

// Only the tests use this off Windows.
#![cfg_attr(not(windows), allow(dead_code))]

use std::io::{self, Read};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use super::format::{
    BasicInfo, FormatError, PAX_EA_PREFIX, PAX_MOUNT_POINT, PAX_RAW_SECURITY_DESCRIPTOR,
};

/// Record IDs (`WIN32_STREAM_ID::dwStreamId`).
pub(crate) const BACKUP_DATA: u32 = 1;
pub(crate) const BACKUP_EA_DATA: u32 = 2;
pub(crate) const BACKUP_SECURITY_DATA: u32 = 3;
pub(crate) const BACKUP_ALTERNATE_DATA: u32 = 4;
pub(crate) const BACKUP_REPARSE_DATA: u32 = 8;
pub(crate) const BACKUP_SPARSE_BLOCK: u32 = 9;

/// `STREAM_SPARSE_ATTRIBUTE`, in `WIN32_STREAM_ID::dwStreamAttributes`.
pub(crate) const STREAM_SPARSE_ATTRIBUTE: u32 = 8;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
/// A symbolic link of Linux, as WSL and MSYS2 make them.
const IO_REPARSE_TAG_LX_SYMLINK: u32 = 0xA000_001D;
const SYMLINK_FLAG_RELATIVE: u32 = 1;

/// An extended attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtendedAttribute {
    pub(crate) name: String,
    pub(crate) value: Vec<u8>,
}

/// The header of one backup stream record (`WIN32_STREAM_ID`): 20 bytes,
/// then the stream name in UTF-16.
pub(crate) fn stream_header(id: u32, size: u64, name: &str) -> Vec<u8> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let mut out = Vec::with_capacity(20 + name.len() * 2);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // dwStreamAttributes
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&((name.len() * 2) as u32).to_le_bytes());
    for unit in name {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Encodes extended attributes as a chain of `FILE_FULL_EA_INFORMATION`.
pub(crate) fn encode_extended_attributes(
    eas: &[ExtendedAttribute],
) -> Result<Vec<u8>, FormatError> {
    let mut out = Vec::new();
    for (index, ea) in eas.iter().enumerate() {
        let name_len = u8::try_from(ea.name.len()).map_err(|_| {
            FormatError(format!("extended attribute name {:?} is too long", ea.name))
        })?;
        let value_len = u16::try_from(ea.value.len())
            .map_err(|_| FormatError(format!("extended attribute {:?} is too large", ea.name)))?;
        let size = 8 + ea.name.len() + 1 + ea.value.len();
        let padded = (size + 3) & !3;
        let next = if index + 1 == eas.len() {
            0
        } else {
            padded as u32
        };
        out.extend_from_slice(&next.to_le_bytes());
        out.push(0); // Flags
        out.push(name_len);
        out.extend_from_slice(&value_len.to_le_bytes());
        out.extend_from_slice(ea.name.as_bytes());
        out.push(0);
        out.extend_from_slice(&ea.value);
        out.resize(out.len() + padded - size, 0);
    }
    Ok(out)
}

/// Decodes a chain of `FILE_FULL_EA_INFORMATION`.
pub(crate) fn decode_extended_attributes(
    mut bytes: &[u8],
) -> Result<Vec<ExtendedAttribute>, FormatError> {
    let bad = || FormatError("malformed extended attributes".to_owned());
    let mut eas = Vec::new();
    while !bytes.is_empty() {
        let header = bytes.get(..8).ok_or_else(bad)?;
        let next = u32::from_le_bytes(header[..4].try_into().expect("4 bytes")) as usize;
        let name_end = 8 + usize::from(header[5]);
        let value_len = usize::from(u16::from_le_bytes([header[6], header[7]]));
        let name = bytes.get(8..name_end).ok_or_else(bad)?;
        let value = bytes
            .get(name_end + 1..name_end + 1 + value_len)
            .ok_or_else(bad)?;
        eas.push(ExtendedAttribute {
            name: String::from_utf8(name.to_vec()).map_err(|_| bad())?,
            value: value.to_vec(),
        });
        if next == 0 {
            break;
        }
        bytes = bytes.get(next..).ok_or_else(bad)?;
    }
    Ok(eas)
}

fn utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Encodes a symbolic link or mount point to `target` as a
/// `REPARSE_DATA_BUFFER`. `target` uses backslashes.
pub(crate) fn encode_reparse_point(
    target: &str,
    mount_point: bool,
) -> Result<Vec<u8>, FormatError> {
    let (nt_target, relative) = if let Some(rest) = target.strip_prefix(r"\\?\") {
        (format!(r"\??\{rest}"), false)
    } else if let Some(rest) = target.strip_prefix(r"\\") {
        (format!(r"\??\UNC\{rest}"), false)
    } else if target.len() >= 2
        && target.as_bytes()[0].is_ascii_alphabetic()
        && target.as_bytes()[1] == b':'
    {
        (format!(r"\??\{target}"), false)
    } else {
        (target.to_owned(), true)
    };
    let (substitute, print) = (utf16_nul(&nt_target), utf16_nul(target));
    let names = (substitute.len() + print.len()) * 2;
    let data_len = 8 + names + if mount_point { 0 } else { 4 };
    let data_len = u16::try_from(data_len)
        .map_err(|_| FormatError(format!("link target {target:?} is too long")))?;
    let mut out = Vec::with_capacity(8 + usize::from(data_len));
    let tag = if mount_point {
        IO_REPARSE_TAG_MOUNT_POINT
    } else {
        IO_REPARSE_TAG_SYMLINK
    };
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    out.extend_from_slice(&(((substitute.len() - 1) * 2) as u16).to_le_bytes());
    out.extend_from_slice(&((substitute.len() * 2) as u16).to_le_bytes()); // PrintNameOffset
    out.extend_from_slice(&(((print.len() - 1) * 2) as u16).to_le_bytes());
    if !mount_point {
        let flags = if relative { SYMLINK_FLAG_RELATIVE } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
    }
    for unit in substitute.iter().chain(&print) {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(out)
}

/// Decodes a `REPARSE_DATA_BUFFER` into its target, as the user sees it,
/// and whether it is a mount point. Only symbolic links and mount points
/// can be stored in a layer archive, where links of Linux become ordinary
/// ones.
pub(crate) fn decode_reparse_point(bytes: &[u8]) -> Result<(String, bool), FormatError> {
    let bad = || FormatError("malformed reparse point".to_owned());
    let u16_at = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(bad)
    };
    let tag = bytes.get(..4).ok_or_else(bad)?;
    let tag = u32::from_le_bytes(tag.try_into().expect("4 bytes"));
    let (mount_point, names) = match tag {
        IO_REPARSE_TAG_MOUNT_POINT => (true, 16),
        IO_REPARSE_TAG_SYMLINK => (false, 20),
        IO_REPARSE_TAG_LX_SYMLINK => {
            // Behind a version, and with or without a null at its end.
            let target = bytes.get(12..).ok_or_else(bad)?;
            let target = target.split(|&byte| byte == 0).next().unwrap_or_default();
            return match core::str::from_utf8(target) {
                Ok(target) if !target.is_empty() => Ok((target.to_owned(), false)),
                _ => Err(bad()),
            };
        }
        _ => {
            return Err(FormatError(format!(
                "reparse tag {tag:#010x} can't be stored in a layer archive"
            )));
        }
    };
    // Where the offset and the length of a name are.
    let name = |at: usize| {
        let (offset, len) = (names + u16_at(at)?, u16_at(at + 2)?);
        let name = bytes.get(offset..offset + len).ok_or_else(bad)?;
        let units = name.chunks_exact(2);
        let units = units.map(|b| u16::from_le_bytes([b[0], b[1]]));
        String::from_utf16(&units.collect::<Vec<_>>()).map_err(|_| bad())
    };
    let mut target = name(12)?;
    if target.is_empty() {
        // Not every program fills in the name for users. Junctions from
        // PowerShell have none.
        target = from_nt_path(&name(8)?);
    }
    if target.is_empty() {
        return Err(bad());
    }
    Ok((target, mount_point))
}

/// The usual form of an absolute NT path, the inverse of what
/// [`encode_reparse_point`] does. Other paths stay as they are.
fn from_nt_path(path: &str) -> String {
    let Some(rest) = path.strip_prefix(r"\??\") else {
        return path.to_owned();
    };
    match (rest.strip_prefix(r"UNC\"), rest.as_bytes()) {
        (Some(share), _) => format!(r"\\{share}"),
        (None, [drive, b':', ..]) if drive.is_ascii_alphabetic() => rest.to_owned(),
        _ => format!(r"\\?\{rest}"),
    }
}

/// One backup stream record's header, as [`BackupReader`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordHeader {
    pub(crate) id: u32,
    pub(crate) attributes: u32,
    /// Bytes of content, without a sparse block's offset.
    pub(crate) size: u64,
    /// Where a sparse block's content goes in the file.
    pub(crate) offset: u64,
    pub(crate) name: String,
}

impl RecordHeader {
    fn is_sparse_data(&self) -> bool {
        self.size == 0 && self.attributes & STREAM_SPARSE_ATTRIBUTE != 0
    }

    /// The header as it was in the stream.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let sparse = self.id == BACKUP_SPARSE_BLOCK;
        let size = self.size + if sparse { 8 } else { 0 };
        let mut out = stream_header(self.id, size, &self.name);
        out[4..8].copy_from_slice(&self.attributes.to_le_bytes());
        if sparse {
            out.extend_from_slice(&self.offset.to_le_bytes());
        }
        out
    }
}

/// Splits a Win32 backup stream into its records. Reading gives the content
/// of the current record.
pub(crate) struct BackupReader<R> {
    inner: R,
    left: u64,
}

impl<R: Read> BackupReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self { inner, left: 0 }
    }

    /// Skips the rest of the current record and reads the next header.
    pub(crate) fn next_record(&mut self) -> io::Result<Option<RecordHeader>> {
        io::copy(self, &mut io::sink())?;
        let mut header = [0u8; 20];
        let mut filled = 0;
        while filled < header.len() {
            match self.inner.read(&mut header[filled..])? {
                0 if filled == 0 => return Ok(None),
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                read => filled += read,
            }
        }
        let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4"));
        let id = u32_at(0);
        let mut size = u64::from_le_bytes(header[8..16].try_into().expect("8 bytes"));
        let name_len = u32_at(16) as usize;
        // NTFS stream names are at most 255 units, plus ":" and ":$DATA".
        if name_len > 4096 || name_len % 2 != 0 {
            return Err(io::Error::other("malformed backup stream"));
        }
        let mut name = vec![0u8; name_len];
        self.inner.read_exact(&mut name)?;
        let units: Vec<u16> = name
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let name = String::from_utf16(&units)
            .map_err(|_| io::Error::other("a stream name is not valid UTF-16"))?;
        let mut offset = 0;
        if id == BACKUP_SPARSE_BLOCK {
            let mut bytes = [0u8; 8];
            self.inner.read_exact(&mut bytes)?;
            offset = u64::from_le_bytes(bytes);
            size = size
                .checked_sub(8)
                .ok_or_else(|| io::Error::other("malformed sparse block"))?;
        }
        self.left = size;
        Ok(Some(RecordHeader {
            id,
            attributes: u32_at(4),
            size,
            offset,
            name,
        }))
    }
}

impl<R: Read> Read for BackupReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let want = buffer
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if want == 0 {
            return Ok(0);
        }
        let read = self.inner.read(&mut buffer[..want])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read as u64;
        Ok(read)
    }
}

/// What a file's backup stream says about it, for its tar header.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct StreamMetadata {
    pub(crate) security_descriptor: Option<Vec<u8>>,
    pub(crate) extended_attributes: Vec<ExtendedAttribute>,
    /// The link target, and whether it is a mount point.
    pub(crate) link: Option<(String, bool)>,
    /// The logical size of the file's data.
    pub(crate) size: u64,
}

impl StreamMetadata {
    /// Reads a whole backup stream, skipping file data.
    pub(crate) fn read(stream: impl Read) -> io::Result<Self> {
        let invalid = |error: FormatError| io::Error::other(error.0);
        let mut meta = Self::default();
        let mut stream = BackupReader::new(stream);
        let mut sparse = false;
        while let Some(record) = stream.next_record()? {
            let mut content = Vec::new();
            match record.id {
                BACKUP_SECURITY_DATA => {
                    stream.read_to_end(&mut content)?;
                    meta.security_descriptor = Some(content);
                }
                BACKUP_EA_DATA => {
                    stream.read_to_end(&mut content)?;
                    meta.extended_attributes =
                        decode_extended_attributes(&content).map_err(invalid)?;
                }
                BACKUP_REPARSE_DATA => {
                    stream.read_to_end(&mut content)?;
                    meta.link = Some(decode_reparse_point(&content).map_err(invalid)?);
                }
                BACKUP_DATA => {
                    sparse = record.is_sparse_data();
                    meta.size = record.size;
                }
                // A sparse file's last block is empty and marks its end.
                BACKUP_SPARSE_BLOCK if sparse => {
                    meta.size = meta.size.max(record.offset.saturating_add(record.size));
                }
                _ => {}
            }
        }
        Ok(meta)
    }

    /// The link's target, as a tar entry has it.
    pub(crate) fn link_target(&self) -> Option<String> {
        let (target, _) = self.link.as_ref()?;
        Some(target.replace('\\', "/"))
    }

    /// The PAX records of the file's tar entry, but for its names.
    pub(crate) fn to_pax(&self, info: &BasicInfo) -> Vec<(String, Vec<u8>)> {
        let mut records = info.to_pax();
        if let Some(descriptor) = &self.security_descriptor {
            records.push((
                PAX_RAW_SECURITY_DESCRIPTOR.to_owned(),
                BASE64.encode(descriptor).into_bytes(),
            ));
        }
        for ea in &self.extended_attributes {
            records.push((
                format!("{PAX_EA_PREFIX}{}", ea.name),
                BASE64.encode(&ea.value).into_bytes(),
            ));
        }
        if matches!(self.link, Some((_, true))) {
            records.push((PAX_MOUNT_POINT.to_owned(), b"1".to_vec()));
        }
        records
    }
}

/// The logical content of a file's data record, with the gaps between
/// sparse blocks read as zeros. The backup reader must have just returned
/// `record`.
pub(crate) struct FileData<'a, R> {
    stream: &'a mut BackupReader<R>,
    sparse: bool,
    size: u64,
    position: u64,
    gap: u64,
}

impl<'a, R: Read> FileData<'a, R> {
    pub(crate) fn new(stream: &'a mut BackupReader<R>, record: &RecordHeader, size: u64) -> Self {
        Self {
            stream,
            sparse: record.is_sparse_data(),
            size,
            position: 0,
            gap: 0,
        }
    }
}

impl<R: Read> Read for FileData<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.position == self.size {
            return Ok(0);
        }
        let read = loop {
            if self.gap > 0 {
                let zeros = buffer
                    .len()
                    .min(usize::try_from(self.gap).unwrap_or(usize::MAX));
                buffer[..zeros].fill(0);
                self.gap -= zeros as u64;
                break zeros;
            }
            if self.stream.left > 0 {
                break self.stream.read(buffer)?;
            }
            if !self.sparse {
                return Ok(0);
            }
            let block = match self.stream.next_record()? {
                Some(block) if block.id == BACKUP_SPARSE_BLOCK => block,
                _ => return Err(io::Error::other("a sparse file's stream ended early")),
            };
            self.gap = block
                .offset
                .checked_sub(self.position)
                .ok_or_else(|| io::Error::other("sparse blocks are out of order"))?;
            if self.gap == 0 && block.size == 0 {
                return Ok(0);
            }
        };
        self.position += read as u64;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::WindowsMetadata;
    use super::*;

    #[test]
    fn extended_attribute_encoding() {
        let eas = [
            ExtendedAttribute {
                name: "ab".into(),
                value: vec![1, 2, 3],
            },
            ExtendedAttribute {
                name: "c".into(),
                value: vec![],
            },
        ];
        let bytes = encode_extended_attributes(&eas).unwrap();
        // First entry: 8 + 2 + 1 + 3 = 14, padded to 16.
        assert_eq!(&bytes[..4], &16u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &[0, 2, 3, 0]);
        assert_eq!(&bytes[8..14], b"ab\0\x01\x02\x03");
        // Second entry: 8 + 1 + 1 = 10, padded to 12, last, so offset 0.
        assert_eq!(&bytes[16..20], &0u32.to_le_bytes());
        assert_eq!(bytes.len(), 28);
    }

    #[test]
    fn symlink_reparse_buffers() {
        let relative = encode_reparse_point(r"..\target", false).unwrap();
        assert_eq!(&relative[..4], &IO_REPARSE_TAG_SYMLINK.to_le_bytes());
        // Names: "..\target" is 9 units + NUL, twice: 40 bytes; + 8 + flags.
        assert_eq!(u16::from_le_bytes([relative[4], relative[5]]), 52);
        assert_eq!(&relative[16..20], &SYMLINK_FLAG_RELATIVE.to_le_bytes());
        assert_eq!(relative.len(), 8 + 52);

        let absolute = encode_reparse_point(r"C:\Windows", false).unwrap();
        assert_eq!(&absolute[16..20], &0u32.to_le_bytes());
        let substitute_len = u16::from_le_bytes([absolute[10], absolute[11]]) as usize;
        let substitute: Vec<u16> = absolute[20..20 + substitute_len]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16(&substitute).unwrap(), r"\??\C:\Windows");

        let junction = encode_reparse_point(r"C:\Data", true).unwrap();
        assert_eq!(&junction[..4], &IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        assert_eq!(
            junction.len(),
            8 + usize::from(u16::from_le_bytes([junction[4], junction[5]]))
        );
    }

    #[test]
    fn stream_headers() {
        let data = stream_header(BACKUP_DATA, 5, "");
        assert_eq!(data.len(), 20);
        assert_eq!(&data[8..16], &5u64.to_le_bytes());
        let ads = stream_header(BACKUP_ALTERNATE_DATA, 1, ":s:$DATA");
        assert_eq!(ads.len(), 20 + 16);
        assert_eq!(&ads[16..20], &16u32.to_le_bytes());
    }

    #[test]
    fn extended_attributes_round_trip() {
        let eas = vec![
            ExtendedAttribute {
                name: "ONE".into(),
                value: vec![1, 2, 3],
            },
            ExtendedAttribute {
                name: "B".into(),
                value: vec![],
            },
        ];
        let bytes = encode_extended_attributes(&eas).unwrap();
        assert_eq!(decode_extended_attributes(&bytes).unwrap(), eas);
        assert!(decode_extended_attributes(&bytes[..10]).is_err());
    }

    #[test]
    fn reparse_points_round_trip() {
        for (target, mount_point) in [(r"C:\a\b", true), (r"..\c", false), (r"\\server\x", false)] {
            let bytes = encode_reparse_point(target, mount_point).unwrap();
            assert_eq!(
                decode_reparse_point(&bytes).unwrap(),
                (target.to_owned(), mount_point)
            );
        }
        assert!(decode_reparse_point(&0x8000_0018u32.to_le_bytes()).is_err());
    }

    #[test]
    fn links_without_a_name_for_users_keep_their_target() {
        for target in [
            r"C:\a\b",
            r"\\server\x",
            r"\\?\Volume{0}\",
            r"..\c",
            r"\rooted",
        ] {
            let mut bytes = encode_reparse_point(target, true).unwrap();
            // The length of the name for users, then of the other one.
            bytes[14..16].fill(0);
            assert_eq!(decode_reparse_point(&bytes).unwrap().0, target);
            bytes[10..12].fill(0);
            assert!(decode_reparse_point(&bytes).is_err());
        }
    }

    #[test]
    fn links_of_linux_have_their_target_in_utf_8() {
        let link = |target: &[u8]| {
            let length = (4 + target.len() as u16).to_le_bytes();
            let header = [
                &IO_REPARSE_TAG_LX_SYMLINK.to_le_bytes()[..],
                &length,
                &[0; 2],
            ];
            let bytes = [&header.concat()[..], &2u32.to_le_bytes(), target].concat();
            decode_reparse_point(&bytes)
        };
        for target in [&b"../caf\xC3\xA9"[..], b"../caf\xC3\xA9\0\0"] {
            assert_eq!(link(target).unwrap(), ("../caf\u{e9}".to_owned(), false));
        }
        for bad in [&b""[..], b"\xFF"] {
            assert!(link(bad).is_err());
        }
        assert!(decode_reparse_point(&IO_REPARSE_TAG_LX_SYMLINK.to_le_bytes()).is_err());
    }

    fn record(id: u32, attributes: u32, offset: u64, name: &str, content: &[u8]) -> Vec<u8> {
        let header = RecordHeader {
            id,
            attributes,
            size: content.len() as u64,
            offset,
            name: name.to_owned(),
        };
        [header.encode(), content.to_vec()].concat()
    }

    #[test]
    fn backup_streams_are_split_into_records() {
        let stream = [
            record(BACKUP_SECURITY_DATA, 0, 0, "", b"sd"),
            record(BACKUP_DATA, 0, 0, "", b"hello"),
            record(BACKUP_ALTERNATE_DATA, 0, 0, ":s:$DATA", b"alt"),
        ]
        .concat();
        let meta = StreamMetadata::read(stream.as_slice()).unwrap();
        assert_eq!(meta.security_descriptor.as_deref(), Some(&b"sd"[..]));
        assert_eq!(meta.size, 5);

        let mut reader = BackupReader::new(stream.as_slice());
        reader.next_record().unwrap();
        let data = reader.next_record().unwrap().unwrap();
        let mut content = String::new();
        FileData::new(&mut reader, &data, 5)
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "hello");
        assert_eq!(reader.next_record().unwrap().unwrap().name, ":s:$DATA");
        assert!(reader.next_record().unwrap().is_none());
        assert!(StreamMetadata::read(&stream[..stream.len() - 1]).is_err());
    }

    #[test]
    fn sparse_files_read_with_their_gaps() {
        let stream = [
            record(BACKUP_DATA, STREAM_SPARSE_ATTRIBUTE, 0, "", b""),
            record(BACKUP_SPARSE_BLOCK, 0, 2, "", b"ab"),
            record(BACKUP_SPARSE_BLOCK, 0, 6, "", b"c"),
            record(BACKUP_SPARSE_BLOCK, 0, 9, "", b""),
        ]
        .concat();
        let meta = StreamMetadata::read(stream.as_slice()).unwrap();
        assert_eq!(meta.size, 9);
        let mut reader = BackupReader::new(stream.as_slice());
        let data = reader.next_record().unwrap().unwrap();
        let mut content = Vec::new();
        FileData::new(&mut reader, &data, meta.size)
            .read_to_end(&mut content)
            .unwrap();
        assert_eq!(content, b"\0\0ab\0\0c\0\0");
        // The end marker is left, and skipping it ends the stream.
        while reader.next_record().unwrap().is_some() {}
    }

    #[test]
    fn exported_metadata_reads_back() {
        let info = BasicInfo {
            creation_time: 132_000_000_000_000_001,
            last_access_time: 132_000_000_000_000_002,
            last_write_time: 132_000_000_000_000_003,
            change_time: 132_000_000_000_000_004,
            attributes: 0x21,
        };
        let meta = StreamMetadata {
            security_descriptor: Some(vec![1, 2]),
            extended_attributes: vec![ExtendedAttribute {
                name: "X".into(),
                value: vec![9],
            }],
            link: Some((r"C:\a".into(), true)),
            size: 0,
        };
        let records = meta.to_pax(&info);
        let read = WindowsMetadata::from_pax(
            records
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_slice())),
        )
        .unwrap();
        assert_eq!(read.security_descriptor, meta.security_descriptor);
        assert_eq!(read.extended_attributes, meta.extended_attributes);
        assert!(read.mount_point);
        assert_eq!(BasicInfo::new(&read, 0, false), info);
    }
}
