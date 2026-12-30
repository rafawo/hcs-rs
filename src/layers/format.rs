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
pub(crate) const BACKUP_REPARSE_DATA: u32 = 7;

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
}
