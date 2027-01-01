// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The Windows layer tar format, independent of the OS: how an entry's PAX
//! records describe its Windows metadata, and what its name means.
//!
//! The format is the one Docker and containerd use for Windows image
//! layers, from go-winio's `backuptar` package.

// Only the tests use this off Windows.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use super::backup::ExtendedAttribute;

/// `MSWINDOWS.fileattr`: the Win32 file attributes, in decimal.
pub(crate) const PAX_FILE_ATTRIBUTES: &str = "MSWINDOWS.fileattr";
/// `MSWINDOWS.rawsd`: the self-relative security descriptor, base64.
pub(crate) const PAX_RAW_SECURITY_DESCRIPTOR: &str = "MSWINDOWS.rawsd";
/// `MSWINDOWS.sd`: the security descriptor as text, in older archives.
pub(crate) const PAX_SDDL: &str = "MSWINDOWS.sd";
/// `MSWINDOWS.mountpoint`: present when a link is a mount point (junction).
pub(crate) const PAX_MOUNT_POINT: &str = "MSWINDOWS.mountpoint";
/// `MSWINDOWS.xattr.<name>`: an extended attribute, base64.
pub(crate) const PAX_EA_PREFIX: &str = "MSWINDOWS.xattr.";
/// `LIBARCHIVE.creationtime`: the creation time, as a PAX time.
pub(crate) const PAX_CREATION_TIME: &str = "LIBARCHIVE.creationtime";

pub(crate) const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub(crate) const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub(crate) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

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
        // An archive can have times that no FILETIME has.
        self.seconds
            .saturating_add(FILETIME_UNIX_EPOCH_SECONDS)
            .saturating_mul(10_000_000)
            .saturating_add(i64::from(self.nanoseconds / 100))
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

/// The Windows metadata of a tar entry, from its PAX records.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WindowsMetadata {
    /// The Win32 attributes, if the entry had `MSWINDOWS.fileattr`.
    pub(crate) attributes: Option<u32>,
    pub(crate) security_descriptor: Option<Vec<u8>>,
    /// The security descriptor in SDDL. Only counts without the other one.
    pub(crate) sddl: Option<String>,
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
                // Leaves what the header says.
                PAX_CREATION_TIME | "atime" | "ctime" | "mtime" if value.is_empty() => {}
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
                PAX_SDDL => meta.sddl = Some(text()?.to_owned()),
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
    pub(crate) fn new(meta: &WindowsMetadata, header_mtime: i64, is_dir: bool) -> Self {
        let modified = meta.modification_time.unwrap_or(UnixTime {
            seconds: header_mtime,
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

/// Whether `gone` has `path` or a folder that it is in. All are lowercase.
pub(crate) fn is_gone(path: &str, gone: &HashSet<String>) -> bool {
    let folders = path.match_indices('/').map(|(end, _)| &path[..end]);
    folders.chain([path]).any(|path| gone.contains(path))
}

/// A tar entry name, checked and split into components. Leading `./` and
/// trailing `/` are dropped. Names that are empty, absolute, or contain
/// `.`, `..`, `\` or `:` in a component are rejected, so no entry can reach
/// outside the layer. So are names outside of a Windows layer's folders, as no
/// container would see these files.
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
    if !["Files", "Hives", "UtilityVM"].contains(&components[0]) {
        return Err(FormatError(
            "not in Files, Hives or UtilityVM, so this is not a Windows layer".to_owned(),
        ));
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
        let time = parse_pax_time("9223372036854775807").unwrap();
        assert_eq!(time.to_filetime(), i64::MAX);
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
            ("atime", b"".as_slice()),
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
        let older = WindowsMetadata::from_pax([("MSWINDOWS.sd", b"O:SY".as_slice())]);
        assert_eq!(older.unwrap().sddl.as_deref(), Some("O:SY"));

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
            "Files/a:b",
            "etc/passwd",
            "tombstones.txt",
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

        let gone = ["files/a/b", "files/c"].map(str::to_owned).into();
        for path in ["files/a/b", "files/a/b/c/d", "files/c/d"] {
            assert!(is_gone(path, &gone), "{path}");
        }
        for path in ["files", "files/a", "files/a/bc", "files/b"] {
            assert!(!is_gone(path, &gone), "{path}");
        }
    }
}
