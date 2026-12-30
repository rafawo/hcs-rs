// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The Windows layer tar format, independent of the OS: how an entry's PAX
//! records describe its Windows metadata, and the Win32 backup stream
//! records (`WIN32_STREAM_ID`) they turn into.
//!
//! The format is the one Docker and containerd use for Windows image
//! layers, from go-winio's `backuptar` package.

// Only the tests use this off Windows.
#![cfg_attr(not(windows), allow(dead_code))]

use std::io::{self, Read};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// `MSWINDOWS.fileattr`: the Win32 file attributes, in decimal.
pub(crate) const PAX_FILE_ATTRIBUTES: &str = "MSWINDOWS.fileattr";
/// `MSWINDOWS.rawsd`: the self-relative security descriptor, base64.
pub(crate) const PAX_RAW_SECURITY_DESCRIPTOR: &str = "MSWINDOWS.rawsd";
/// `MSWINDOWS.mountpoint`: present when a link is a mount point (junction).
pub(crate) const PAX_MOUNT_POINT: &str = "MSWINDOWS.mountpoint";
/// `MSWINDOWS.xattr.<name>`: an extended attribute, base64.
pub(crate) const PAX_EA_PREFIX: &str = "MSWINDOWS.xattr.";
/// `LIBARCHIVE.creationtime`: the creation time, as a PAX time.
pub(crate) const PAX_CREATION_TIME: &str = "LIBARCHIVE.creationtime";

pub(crate) const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub(crate) const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub(crate) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Backup stream IDs (`WIN32_STREAM_ID::dwStreamId`).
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
const SYMLINK_FLAG_RELATIVE: u32 = 1;

/// Seconds from 1601-01-01 (the FILETIME epoch) to 1970-01-01.
const FILETIME_UNIX_EPOCH_SECONDS: i64 = 11_644_473_600;

/// An error in an entry's metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormatError(pub(crate) String);

/// A time as seconds and nanoseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct UnixTime {
    pub(crate) seconds: i64,
    pub(crate) nanoseconds: u32,
}

impl UnixTime {
    /// The time as a FILETIME: 100 ns intervals since 1601.
    pub(crate) fn to_filetime(self) -> i64 {
        (self.seconds + FILETIME_UNIX_EPOCH_SECONDS) * 10_000_000
            + i64::from(self.nanoseconds / 100)
    }

    /// The time of a FILETIME.
    pub(crate) fn from_filetime(filetime: i64) -> Self {
        Self {
            seconds: filetime.div_euclid(10_000_000) - FILETIME_UNIX_EPOCH_SECONDS,
            nanoseconds: filetime.rem_euclid(10_000_000) as u32 * 100,
        }
    }

    /// The time as a PAX record value, the inverse of [`parse_pax_time`].
    pub(crate) fn to_pax(self) -> String {
        let (sign, seconds, nanoseconds) = if self.seconds < 0 && self.nanoseconds > 0 {
            ("-", -(self.seconds + 1), 1_000_000_000 - self.nanoseconds)
        } else if self.seconds < 0 {
            ("-", -self.seconds, 0)
        } else {
            ("", self.seconds, self.nanoseconds)
        };
        if nanoseconds == 0 {
            format!("{sign}{seconds}")
        } else {
            let text = format!("{sign}{seconds}.{nanoseconds:09}");
            text.trim_end_matches('0').to_owned()
        }
    }
}

/// Parses a PAX time, such as `1546300800.5` or `-12.25`.
pub(crate) fn parse_pax_time(text: &str) -> Result<UnixTime, FormatError> {
    let bad = || FormatError(format!("invalid PAX time {text:?}"));
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let seconds: i64 = whole.parse().map_err(|_| bad())?;
    let mut nanos = 0u32;
    for (index, digit) in fraction.bytes().take(9).enumerate() {
        nanos += u32::from(digit - b'0') * 10u32.pow(8 - index as u32);
    }
    Ok(if !negative {
        UnixTime {
            seconds,
            nanoseconds: nanos,
        }
    } else if nanos == 0 {
        UnixTime {
            seconds: -seconds,
            nanoseconds: 0,
        }
    } else {
        UnixTime {
            seconds: -seconds - 1,
            nanoseconds: 1_000_000_000 - nanos,
        }
    })
}

/// An extended attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtendedAttribute {
    pub(crate) name: String,
    pub(crate) value: Vec<u8>,
}

/// The Windows metadata of a tar entry, from its PAX records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WindowsMetadata {
    /// The Win32 attributes, if the entry had `MSWINDOWS.fileattr`.
    pub(crate) attributes: Option<u32>,
    pub(crate) security_descriptor: Option<Vec<u8>>,
    pub(crate) extended_attributes: Vec<ExtendedAttribute>,
    pub(crate) mount_point: bool,
    pub(crate) creation_time: Option<UnixTime>,
    pub(crate) access_time: Option<UnixTime>,
    pub(crate) change_time: Option<UnixTime>,
    pub(crate) modification_time: Option<UnixTime>,
}

impl WindowsMetadata {
    /// Reads the PAX records of one entry.
    pub(crate) fn from_pax<'a>(
        records: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> Result<Self, FormatError> {
        let mut meta = Self::default();
        for (key, value) in records {
            let text = || {
                core::str::from_utf8(value).map_err(|_| FormatError(format!("{key} is not UTF-8")))
            };
            match key {
                PAX_FILE_ATTRIBUTES => {
                    let attributes = text()?
                        .parse()
                        .map_err(|_| FormatError(format!("invalid {key} {value:?}")))?;
                    meta.attributes = Some(attributes);
                }
                PAX_RAW_SECURITY_DESCRIPTOR => {
                    let bytes = BASE64
                        .decode(value)
                        .map_err(|_| FormatError(format!("{key} is not base64")))?;
                    meta.security_descriptor = Some(bytes);
                }
                PAX_MOUNT_POINT => meta.mount_point = true,
                PAX_CREATION_TIME => meta.creation_time = Some(parse_pax_time(text()?)?),
                "atime" => meta.access_time = Some(parse_pax_time(text()?)?),
                "ctime" => meta.change_time = Some(parse_pax_time(text()?)?),
                "mtime" => meta.modification_time = Some(parse_pax_time(text()?)?),
                _ => {
                    if let Some(name) = key.strip_prefix(PAX_EA_PREFIX) {
                        let value = BASE64
                            .decode(value)
                            .map_err(|_| FormatError(format!("{key} is not base64")))?;
                        meta.extended_attributes.push(ExtendedAttribute {
                            name: name.to_owned(),
                            value,
                        });
                    }
                }
            }
        }
        // PAX records come from a map; sort for a stable EA order.
        meta.extended_attributes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(meta)
    }
}

/// The `FILE_BASIC_INFO` an entry is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BasicInfo {
    pub(crate) creation_time: i64,
    pub(crate) last_access_time: i64,
    pub(crate) last_write_time: i64,
    pub(crate) change_time: i64,
    pub(crate) attributes: u32,
}

impl BasicInfo {
    /// The basic info of an entry whose header says it was last modified at
    /// `header_mtime`. Missing times default to the modification time, and
    /// missing attributes to those of a plain file or directory.
    pub(crate) fn new(meta: &WindowsMetadata, header_mtime: u64, is_dir: bool) -> Self {
        let modified = meta.modification_time.unwrap_or(UnixTime {
            seconds: header_mtime.min(i64::MAX as u64) as i64,
            nanoseconds: 0,
        });
        let attributes = match meta.attributes {
            Some(attributes) => attributes,
            None if is_dir => FILE_ATTRIBUTE_DIRECTORY,
            None => FILE_ATTRIBUTE_NORMAL,
        };
        Self {
            creation_time: meta.creation_time.unwrap_or(modified).to_filetime(),
            last_access_time: meta.access_time.unwrap_or(modified).to_filetime(),
            last_write_time: modified.to_filetime(),
            change_time: meta.change_time.unwrap_or(modified).to_filetime(),
            attributes,
        }
    }

    /// The PAX records of these times and attributes.
    pub(crate) fn to_pax(self) -> Vec<(String, Vec<u8>)> {
        let time = |filetime| UnixTime::from_filetime(filetime).to_pax().into_bytes();
        vec![
            ("mtime".to_owned(), time(self.last_write_time)),
            ("atime".to_owned(), time(self.last_access_time)),
            ("ctime".to_owned(), time(self.change_time)),
            (PAX_CREATION_TIME.to_owned(), time(self.creation_time)),
            (
                PAX_FILE_ATTRIBUTES.to_owned(),
                self.attributes.to_string().into_bytes(),
            ),
        ]
    }

    /// The modification time in whole seconds, for the tar header.
    pub(crate) fn header_mtime(&self) -> u64 {
        UnixTime::from_filetime(self.last_write_time).seconds.max(0) as u64
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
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
/// can be stored in a layer archive.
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
        _ => {
            return Err(FormatError(format!(
                "reparse tag {tag:#010x} can't be stored in a layer archive"
            )));
        }
    };
    let (offset, len) = (u16_at(12)?, u16_at(14)?);
    let print = bytes
        .get(names + offset..names + offset + len)
        .ok_or_else(bad)?;
    let units: Vec<u16> = print
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let target = String::from_utf16(&units).map_err(|_| bad())?;
    Ok((target, mount_point))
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
                    meta.size = meta.size.max(record.offset + record.size);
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

/// The PAX records for a name and a link target that don't fit in a tar
/// header, which has room for 100 bytes of ASCII.
pub(crate) fn long_name_records(name: &str, target: Option<&str>) -> Vec<(String, Vec<u8>)> {
    [("path", Some(name)), ("linkpath", target)]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        .filter(|(_, value)| value.len() > 100 || !value.is_ascii())
        .map(|(key, value)| (key.to_owned(), value.as_bytes().to_vec()))
        .collect()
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

/// The deleted paths in the `tombstones.txt` that `HcsExportLayer` writes,
/// relative to the `Files` folder and with forward slashes.
pub(crate) fn parse_tombstones(text: &str) -> Result<Vec<String>, FormatError> {
    let mut lines = text.lines();
    if lines.next() != Some("\u{feff}Version 1.0") {
        return Err(FormatError("unknown tombstones.txt version".to_owned()));
    }
    Ok(lines
        .filter_map(|line| line.strip_prefix('\\'))
        .map(|line| line.replace('\\', "/"))
        .collect())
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

/// A tar entry name, checked and split into components. Leading `./` and
/// trailing `/` are dropped. Names that are empty, absolute, or contain
/// `.`, `..`, `\` or `:` in a component are rejected, so no entry can reach
/// outside the layer.
pub(crate) fn split_name(name: &str) -> Result<Vec<&str>, FormatError> {
    let trimmed = name.trim_start_matches("./").trim_end_matches('/');
    let bad = || FormatError(format!("unsafe entry name {name:?}"));
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(bad());
    }
    let components: Vec<&str> = trimmed.split('/').collect();
    for component in &components {
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || component.contains(['\\', ':', '\0'])
        {
            return Err(bad());
        }
    }
    Ok(components)
}

/// If `name` is an alternate data stream of `file` (`file:stream`), the
/// stream's name for its backup record (`:stream:$DATA`).
pub(crate) fn alternate_stream_name(file: &str, name: &str) -> Option<String> {
    let stream = name
        .strip_prefix(file.trim_end_matches('/'))?
        .strip_prefix(':')?;
    if stream.is_empty() || stream.contains(['/', '\\', ':', '\0']) {
        return None;
    }
    Some(format!(":{stream}:$DATA"))
}

/// If `name` is a whiteout (`.wh.<name>`), the path it deletes.
pub(crate) fn whiteout_target(name: &str) -> Option<String> {
    let trimmed = name.trim_end_matches('/');
    let (dir, base) = match trimmed.rsplit_once('/') {
        Some((dir, base)) => (Some(dir), base),
        None => (None, trimmed),
    };
    let target = base.strip_prefix(".wh.")?;
    Some(match dir {
        Some(dir) => format!("{dir}/{target}"),
        None => target.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pax_times() {
        assert_eq!(
            parse_pax_time("10").unwrap(),
            UnixTime {
                seconds: 10,
                nanoseconds: 0
            }
        );
        assert_eq!(
            parse_pax_time("1.5").unwrap(),
            UnixTime {
                seconds: 1,
                nanoseconds: 500_000_000
            }
        );
        assert_eq!(
            parse_pax_time("-1.25").unwrap(),
            UnixTime {
                seconds: -2,
                nanoseconds: 750_000_000
            }
        );
        assert_eq!(
            parse_pax_time("0.1234567891").unwrap(),
            UnixTime {
                seconds: 0,
                nanoseconds: 123_456_789
            }
        );
        for bad in ["", ".5", "1.x", "a", "--1"] {
            assert!(parse_pax_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn filetime_epoch() {
        assert_eq!(UnixTime::default().to_filetime(), 116_444_736_000_000_000);
        assert_eq!(
            UnixTime {
                seconds: 1,
                nanoseconds: 100
            }
            .to_filetime(),
            116_444_736_010_000_001
        );
    }

    #[test]
    fn metadata_from_pax() {
        let sd = BASE64.encode([1u8, 0, 4, 0x80]);
        let ea = BASE64.encode(b"value");
        let records = [
            ("MSWINDOWS.fileattr", b"32".as_slice()),
            ("MSWINDOWS.rawsd", sd.as_bytes()),
            ("MSWINDOWS.xattr.b", ea.as_bytes()),
            ("MSWINDOWS.xattr.a", ea.as_bytes()),
            ("MSWINDOWS.mountpoint", b"1".as_slice()),
            ("LIBARCHIVE.creationtime", b"5".as_slice()),
            ("mtime", b"7.5".as_slice()),
            ("path", b"ignored".as_slice()),
        ];
        let meta = WindowsMetadata::from_pax(records).unwrap();
        assert_eq!(meta.attributes, Some(32));
        assert_eq!(
            meta.security_descriptor.as_deref(),
            Some(&[1u8, 0, 4, 0x80][..])
        );
        let names: Vec<_> = meta
            .extended_attributes
            .iter()
            .map(|ea| ea.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b"]);
        assert!(meta.mount_point);

        let info = BasicInfo::new(&meta, 99, false);
        assert_eq!(
            info.creation_time,
            UnixTime {
                seconds: 5,
                nanoseconds: 0
            }
            .to_filetime()
        );
        assert_eq!(
            info.last_write_time,
            UnixTime {
                seconds: 7,
                nanoseconds: 500_000_000
            }
            .to_filetime()
        );
        assert_eq!(info.last_access_time, info.last_write_time);
        assert_eq!(info.attributes, 32);
    }

    #[test]
    fn default_attributes() {
        let meta = WindowsMetadata::default();
        assert_eq!(
            BasicInfo::new(&meta, 0, true).attributes,
            FILE_ATTRIBUTE_DIRECTORY
        );
        assert_eq!(
            BasicInfo::new(&meta, 0, false).attributes,
            FILE_ATTRIBUTE_NORMAL
        );
        assert!(WindowsMetadata::from_pax([("MSWINDOWS.fileattr", b"x".as_slice())]).is_err());
    }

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
    fn entry_names() {
        assert_eq!(split_name("Files/Windows/").unwrap(), ["Files", "Windows"]);
        assert_eq!(split_name("./Files/a.txt").unwrap(), ["Files", "a.txt"]);
        for bad in [
            "",
            "/etc",
            "Files/../x",
            "Files/./x",
            r"Files\x",
            "Files//x",
            "a:b",
        ] {
            assert!(split_name(bad).is_err(), "{bad}");
        }
        assert_eq!(
            alternate_stream_name("Files/a", "Files/a:s").as_deref(),
            Some(":s:$DATA")
        );
        assert_eq!(alternate_stream_name("Files/a", "Files/ab"), None);
        assert_eq!(alternate_stream_name("Files/a", "Files/a:"), None);
        assert_eq!(
            whiteout_target("Files/.wh.gone").as_deref(),
            Some("Files/gone")
        );
        assert_eq!(whiteout_target(".wh.top").as_deref(), Some("top"));
        assert_eq!(whiteout_target("Files/kept"), None);
    }

    #[test]
    fn filetimes_and_pax_times_round_trip() {
        for text in ["0", "1546300800.5", "-12.25", "-3", "1.0000001"] {
            let time = parse_pax_time(text).unwrap();
            assert_eq!(time.to_pax(), text);
            assert_eq!(UnixTime::from_filetime(time.to_filetime()), time);
        }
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

    #[test]
    fn names_that_need_a_pax_record() {
        assert!(long_name_records("a", Some("b")).is_empty());
        let long = "a".repeat(101);
        let records = long_name_records("caf\u{e9}", Some(&long));
        assert_eq!(records[0], ("path".into(), "caf\u{e9}".into()));
        assert_eq!(records[1], ("linkpath".into(), long.into()));
    }

    #[test]
    fn tombstones() {
        assert_eq!(
            parse_tombstones("\u{feff}Version 1.0\r\n\\a\\b.txt\r\n\\c\r\n").unwrap(),
            ["a/b.txt", "c"]
        );
        assert!(parse_tombstones("Version 2.0\n").is_err());
    }
}
