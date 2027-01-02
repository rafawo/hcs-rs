// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::process::Command;

use winerror_rs::codes;

use super::*;

/// A tar entry: its path, type, link target, contents and PAX records.
type Entry<'a> = (
    &'a str,
    EntryType,
    &'a str,
    &'a [u8],
    &'a [(&'a str, &'a [u8])],
);

/// The root of a layer, whatever its disk is.
const ROOT: usize = Writer::<Cursor<Vec<u8>>>::ROOT;

fn tar(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for &(path, kind, target, content, records) in entries {
        if !records.is_empty() {
            builder
                .append_pax_extensions(records.iter().copied())
                .unwrap();
        }
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(kind);
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_link_name_literal(target).unwrap();
        header.set_size(content.len() as u64);
        header.set_mode(if kind == EntryType::Directory {
            0o755
        } else {
            0o4640
        });
        header.set_uid(1000);
        header.set_gid(100);
        header.set_mtime(1_600_000_000);
        // Linux writes numbers below 256 in another way.
        let device = match kind {
            EntryType::Block => Some((259, 700)),
            EntryType::Char => Some((1, 3)),
            _ => None,
        };
        if let Some((major, minor)) = device {
            header.set_device_major(major).unwrap();
            header.set_device_minor(minor).unwrap();
        }
        header.set_cksum();
        builder.append(&header, content).unwrap();
    }
    builder.into_inner().unwrap()
}

/// An archive's entries: path, type, link target, contents, and the PAX
/// records and numbers of its header.
fn entries(archive: &[u8]) -> Vec<(String, EntryType, String, Vec<u8>, String)> {
    let mut archive = Archive::new(archive);
    let mut entries = Vec::new();
    while let Some(mut entry) = archive.next_entry().unwrap() {
        let mut content = Vec::new();
        entry.read_to_end(&mut content).unwrap();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        let header = &entry.header;
        let mut numbers = format!(
            "{:o} {} {} {}",
            header.mode().unwrap(),
            header.uid().unwrap(),
            header.gid().unwrap(),
            header.mtime().unwrap()
        );
        if matches!(entry.kind, EntryType::Char | EntryType::Block) {
            let (major, minor) = header.device().unwrap();
            numbers += &format!(" {major}:{minor}");
        }
        for (key, value) in &entry.records {
            if !matches!(key.as_slice(), b"path" | b"linkpath") {
                numbers += &format!(" {}={}", text(key), hex::encode(value));
            }
        }
        let (path, target) = (text(&entry.path), text(&entry.target));
        entries.push((path, entry.kind, target, content, numbers));
    }
    entries
}

/// The names in `archive`, as GNU tar lists them.
#[cfg(target_os = "linux")]
fn listed_by_tar(archive: &[u8]) -> Vec<String> {
    let path = temp_file("listed");
    std::fs::write(&path, archive).unwrap();
    let output = Command::new("tar")
        .args(["--list", "--quoting-style=literal", "--file"])
        .arg(&path)
        .output()
        .expect("the tests need tar");
    std::fs::remove_file(&path).unwrap();
    assert!(output.status.success(), "{output:?}");
    let names = String::from_utf8(output.stdout).unwrap();
    names.lines().map(str::to_owned).collect()
}

/// Imports `archive`, and returns the disk.
fn write(archive: impl Read) -> io::Result<(ImportedLinuxLayer, Vec<u8>)> {
    let (imported, size, disk) = write_ext4(Cursor::new(Vec::new()), archive, 1 << 30)?;
    let disk = disk.into_inner();
    assert_eq!(disk.len() as u64, size);
    Ok((imported, disk))
}

/// Imports `archive`, has e2fsck check the disk, and returns the disk.
fn import(archive: &[u8]) -> (ImportedLinuxLayer, Vec<u8>) {
    let (imported, disk) = write(archive).unwrap();
    check(&disk);
    (imported, disk)
}

fn temp_file(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("hcs-rs-ext4-{name}-{}", std::process::id()))
}

/// Runs e2fsck, which finds any damage. Only Linux has it.
fn check(disk: &[u8]) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);

    if !cfg!(target_os = "linux") {
        return;
    }
    let path = temp_file(&format!("check-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&path, disk).unwrap();
    check_file(&path);
}

/// Runs e2fsck for the disk in a file, and deletes the file.
fn check_file(path: &Path) {
    let output = Command::new("e2fsck").args(["-f", "-n"]).arg(path).output();
    std::fs::remove_file(path).unwrap();
    let output = output.expect("the tests need e2fsprogs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

fn export(disk: &[u8], folder: &str) -> Vec<u8> {
    let mut archive = Vec::new();
    export_layer(Cursor::new(disk), folder, &mut archive).unwrap();
    archive
}

/// An ACL as tar has it: owner, user 1000, group, mask and others.
fn acl() -> Vec<u8> {
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, permissions, id) in [
        (1u16, 6u16, u32::MAX),
        (2, 4, 1000),
        (4, 4, u32::MAX),
        (16, 4, u32::MAX),
        (32, 0, u32::MAX),
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(permissions.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    acl
}

#[test]
fn every_kind_of_file_survives_import_and_export() {
    let long_target = "t".repeat(200);
    let long_name = "n".repeat(255);
    let long_path = format!("dir/{long_name}");
    let big: Vec<u8> = (0..1_000_000u32).flat_map(u32::to_le_bytes).collect();
    // With the group 2000, after the group of the file.
    let mut acl = acl();
    acl.splice(28..28, [8, 0, 5, 0, 0xD0, 7, 0, 0]);
    let archive = tar(&[
        ("dir/", EntryType::Directory, "", b"", &[]),
        ("dir/big", EntryType::Regular, "", &big, &[]),
        ("dir/block", EntryType::Block, "", b"", &[]),
        ("dir/char", EntryType::Char, "", b"", &[]),
        ("dir/empty", EntryType::Regular, "", b"", &[]),
        ("dir/fifo", EntryType::Fifo, "", b"", &[]),
        (
            "dir/file",
            EntryType::Regular,
            "",
            b"content",
            &[
                ("mtime", b"1600000000.25"),
                ("uid", b"3000000"),
                ("gid", b"3000001"),
                // With a newline, which doesn't end the record.
                (
                    "SCHILY.xattr.security.capability",
                    b"\x01\0\0\x02\n\x04\0\0",
                ),
                ("SCHILY.xattr.system.posix_acl_access", &acl),
                ("SCHILY.xattr.user.empty", b""),
                ("SCHILY.xattr.user.name", b"value"),
            ],
        ),
        ("dir/hard", EntryType::Link, "dir/file", b"", &[]),
        ("dir/link", EntryType::Symlink, "../dir/file", b"", &[]),
        (
            "dir/long",
            EntryType::Symlink,
            "",
            b"",
            &[("linkpath", long_target.as_bytes())],
        ),
        (
            "dir/n",
            EntryType::Regular,
            "",
            b"long",
            &[("path", long_path.as_bytes())],
        ),
        (
            "dir/old",
            EntryType::Regular,
            "",
            b"",
            &[("mtime", b"-12.5")],
        ),
        (
            "dir/\u{fc}",
            EntryType::Regular,
            "",
            b"",
            &[("path", "dir/\u{fc}".as_bytes())],
        ),
        ("dir2/", EntryType::Directory, "", b"", &[]),
    ]);
    let (imported, disk) = import(&archive);
    assert_eq!(imported.files, 14);
    assert_eq!(imported.deleted, 0);
    // How Linux has an ACL: with a version of its own, and IDs only where a user or
    // a group has a name. That begins at a multiple of four.
    let acl_on_disk = [
        1, 0, 0, 0, 1, 0, 6, 0, 2, 0, 4, 0, 0xE8, 3, 0, 0, 4, 0, 4, 0, 8, 0, 5, 0, 0xD0, 7, 0, 0,
        16, 0, 4, 0, 32, 0, 0, 0,
    ];
    let mut places = (0..disk.len()).step_by(4);
    assert!(places.any(|place| disk[place..].starts_with(&acl_on_disk)));

    let counted = export_layer(Cursor::new(&disk), "", io::sink()).unwrap();
    assert_eq!(counted.files, 14);
    assert_eq!(counted.bytes, 4_000_000 + 7 + 4);
    assert_eq!(counted.deleted, 0);
    let exported = export(&disk, "");
    assert!(exported.ends_with(&[0; 1024]));
    let mut expected = entries(&archive);
    let mut found = entries(&exported);
    // The directory comes before what is in it, whose names are sorted.
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let names = |entries: &[(String, EntryType, String, Vec<u8>, String)]| {
        let names = entries.iter().map(|entry| entry.0.clone());
        names.collect::<Vec<_>>()
    };
    assert_eq!(names(&found), names(&expected));
    #[cfg(target_os = "linux")]
    assert_eq!(listed_by_tar(&exported), names(&entries(&exported)));
    for (found, expected) in found.iter().zip(&expected) {
        if found.0 == "dir/file" || found.0 == "dir/hard" {
            // Header numbers that PAX records replace differ.
            assert_eq!(
                (&found.1, &found.2, &found.3),
                (&expected.1, &expected.2, &expected.3)
            );
            continue;
        }
        if found.0 == "dir/old" {
            assert!(
                found
                    .4
                    .ends_with(&format!("mtime={}", hex::encode("-12.5")))
            );
            continue;
        }
        assert!(found == expected, "{} {} {}", found.0, found.4, expected.4);
    }
    // Everything again from the export: the same disk.
    let again = export(&import(&exported).1, "");
    assert_eq!(entries(&again), entries(&exported));
    let file = found.iter().find(|entry| entry.0 == "dir/file").unwrap();
    for record in [
        format!("mtime={}", hex::encode("1600000000.25")),
        format!("uid={}", hex::encode("3000000")),
        format!("gid={}", hex::encode("3000001")),
        format!("SCHILY.xattr.system.posix_acl_access={}", hex::encode(&acl)),
        "SCHILY.xattr.security.capability=010000020a040000".to_owned(),
        "SCHILY.xattr.user.empty= ".to_owned(),
        format!("SCHILY.xattr.user.name={}", hex::encode("value")),
    ] {
        assert!(
            format!("{} ", file.4).contains(&record),
            "{record}: {}",
            file.4
        );
    }
}

/// Who appends to an archive writes such layers.
#[test]
fn a_folder_keeps_its_files_wherever_its_entry_is() {
    use EntryType::{Directory, Regular};

    let (_, disk) = import(&tar(&[
        ("d/file", Regular, "", b"first", &[]),
        ("d/", Directory, "", b"", &[]),
        ("made/file", Regular, "", b"made", &[("mtime", b"7")]),
        ("twice/", Directory, "", b"", &[("uid", b"5")]),
        ("twice/a", Regular, "", b"a", &[]),
        ("twice/", Directory, "", b"", &[("mtime", b"9")]),
        ("twice/b", Regular, "", b"b", &[]),
    ]));
    let found = entries(&export(&disk, ""));
    let found: Vec<_> = found
        .iter()
        .map(|(path, _, _, content, numbers)| {
            let content = std::str::from_utf8(content).unwrap();
            (path.as_str(), content, numbers.as_str())
        })
        .collect();
    assert_eq!(
        found,
        [
            ("d/", "", "755 1000 100 1600000000"),
            ("d/file", "first", "4640 1000 100 1600000000"),
            // Without an entry, a folder belongs to root, and is as old as its file.
            ("made/", "", "755 0 0 7"),
            ("made/file", "made", "4640 1000 100 7"),
            ("twice/", "", "755 1000 100 9"),
            ("twice/a", "a", "4640 1000 100 1600000000"),
            ("twice/b", "b", "4640 1000 100 1600000000"),
        ]
    );
    // So does the root folder.
    let root = Reader::open(Cursor::new(&disk)).unwrap().root().unwrap();
    let Metadata { mode, uid, gid, .. } = root.metadata;
    assert_eq!((mode, uid, gid), (0o755, 0, 0));
}

#[test]
fn deleted_files_become_whiteouts_and_come_back() {
    let archive = tar(&[
        ("etc/.wh.passwd", EntryType::Regular, "", b"", &[]),
        ("etc/new", EntryType::Regular, "", b"new", &[]),
        ("opaque/", EntryType::Directory, "", b"", &[]),
        ("opaque/.wh..wh..opq", EntryType::Regular, "", b"", &[]),
        // Deleted and created again: nothing below may show.
        (".wh.again", EntryType::Regular, "", b"", &[]),
        ("again/", EntryType::Directory, "", b"", &[]),
        ("again/file", EntryType::Regular, "", b"", &[]),
        ("after/file", EntryType::Regular, "", b"", &[]),
        (".wh.after", EntryType::Regular, "", b"", &[]),
        (".wh.replaced", EntryType::Regular, "", b"", &[]),
        ("replaced", EntryType::Regular, "", b"", &[]),
        (".wh..wh.plnk", EntryType::Regular, "", b"", &[]),
        // What a directory hides comes before the directory itself.
        ("late/.wh..wh..opq", EntryType::Regular, "", b"", &[]),
        ("late/", EntryType::Directory, "", b"", &[]),
    ]);
    let (imported, disk) = import(&archive);
    assert_eq!(imported.deleted, 6);
    let names: Vec<_> = entries(&export(&disk, ""))
        .into_iter()
        .map(|entry| entry.0)
        .collect();
    assert_eq!(
        names,
        [
            "after/",
            "after/.wh..wh..opq",
            "after/file",
            "again/",
            "again/.wh..wh..opq",
            "again/file",
            "etc/",
            "etc/new",
            "etc/.wh.passwd",
            "late/",
            "late/.wh..wh..opq",
            "opaque/",
            "opaque/.wh..wh..opq",
            "replaced",
        ]
    );
    let etc: Vec<_> = entries(&export(&disk, "/etc"))
        .into_iter()
        .map(|entry| entry.0)
        .collect();
    assert_eq!(etc, ["new", ".wh.passwd"]);

    // Only the directory hides what is below, not what it replaces.
    let (_, disk) = import(&tar(&[
        ("file", EntryType::Regular, "", b"", &[]),
        ("file/", EntryType::Directory, "", b"", &[]),
        (".wh.both", EntryType::Regular, "", b"", &[]),
        ("both", EntryType::Regular, "", b"", &[]),
        ("both/", EntryType::Directory, "", b"", &[]),
    ]));
    let names = entries(&export(&disk, "")).into_iter().map(|entry| entry.0);
    let expected = ["both/", "both/.wh..wh..opq", "file/", "file/.wh..wh..opq"];
    assert_eq!(names.collect::<Vec<_>>(), expected);

    // A layer can also hide everything below it.
    let (imported, disk) = import(&tar(&[
        ("file", EntryType::Regular, "", b"", &[]),
        (".wh..wh..opq", EntryType::Regular, "", b"", &[]),
        ("./", EntryType::Directory, "", b"", &[]),
    ]));
    assert_eq!((imported.files, imported.deleted), (1, 1));
    let names = entries(&export(&disk, "")).into_iter().map(|entry| entry.0);
    assert_eq!(names.collect::<Vec<_>>(), [".wh..wh..opq", "file"]);
}

/// Linux formats disks with a folder of that name, but it's not special in a
/// layer.
#[test]
fn a_layer_can_have_or_delete_lost_and_found() {
    for (files, expected) in [
        (
            &[("lost+found", EntryType::Regular, "", &b"text"[..], &[][..])][..],
            &["lost+found"][..],
        ),
        (
            &[("lost+found/", EntryType::Directory, "", b"", &[])],
            &["lost+found/"],
        ),
        (
            &[(".wh.lost+found", EntryType::Regular, "", b"", &[])],
            &[".wh.lost+found"],
        ),
        (&[], &[]),
    ] {
        let found = entries(&export(&import(&tar(files)).1, ""));
        let names: Vec<_> = found.iter().map(|entry| entry.0.as_str()).collect();
        assert_eq!(names, expected);
    }
}

#[test]
fn attributes_that_linux_does_not_have_are_left_out() {
    let (_, disk) = import(&tar(&[
        (
            "file",
            EntryType::Regular,
            "",
            b"",
            &[
                ("SCHILY.xattr.com.apple.provenance", b"1"),
                ("SCHILY.xattr.user.", b"2"),
                ("SCHILY.xattr.user.name", b"3"),
            ],
        ),
        (
            "other",
            EntryType::Regular,
            "",
            b"",
            &[("SCHILY.xattr.com.apple.provenance", b"1")],
        ),
    ]));
    let found = entries(&export(&disk, ""));
    let numbers = "4640 1000 100 1600000000";
    assert_eq!(found[0].4, format!("{numbers} SCHILY.xattr.user.name=33"));
    assert_eq!(found[1].4, numbers);
}

#[test]
fn times_that_no_inode_has_become_the_nearest() {
    let time = |text: &'static str| -> [(&str, &[u8]); 1] { [("mtime", text.as_bytes())] };
    let (late, early) = (time("99999999999"), time("-99999999999.5"));
    let (_, disk) = import(&tar(&[
        ("early", EntryType::Regular, "", b"", &early),
        ("late", EntryType::Regular, "", b"", &late),
    ]));
    let found = entries(&export(&disk, ""));
    let mtime = |time: &str| format!("mtime={}", hex::encode(time));
    // 1901 and 2446.
    assert!(
        found[0].4.ends_with(&mtime("-2147483647.5")),
        "{:?}",
        found[0]
    );
    assert!(
        found[1].4.ends_with(&mtime("15032385535")),
        "{:?}",
        found[1]
    );
}

#[test]
fn many_files_take_several_groups() {
    // More inodes than one block group can have.
    let names: Vec<_> = (0..40_000).map(|index| format!("d/{index:05}")).collect();
    let mut files: Vec<Entry<'_>> = names
        .iter()
        .map(|name| (name.as_str(), EntryType::Regular, "", &b"x"[..], &[][..]))
        .collect();
    files.push(("d/e/", EntryType::Directory, "", b"", &[]));
    let (imported, disk) = import(&tar(&files));
    assert_eq!(imported.files, 40_001);
    assert_eq!(entries(&export(&disk, "d")).len(), 40_001);

    // Without contents, they need nothing of the second group but its inodes.
    let mut layer = Writer::new(Cursor::new(Vec::new()), 1 << 30).unwrap();
    for index in 0..40_000 {
        let file = layer.special(Metadata::default(), Kind::Fifo).unwrap();
        let name = index.to_string();
        layer.link(ROOT, name.as_bytes(), file).unwrap();
    }
    let (size, disk) = layer.finish().unwrap();
    assert_eq!(disk.get_ref().len() as u64, size);
    check(disk.get_ref());
}

/// A disk in memory. It only has the blocks that aren't empty.
#[derive(Default)]
struct SparseDisk {
    blocks: BTreeMap<u64, Vec<u8>>,
    at: u64,
}

impl SparseDisk {
    /// The block that comes next, where in it, and how much of `length` bytes
    /// is in it.
    fn next(&self, length: usize) -> (u64, usize, usize) {
        let start = (self.at % 4096) as usize;
        (self.at / 4096, start, length.min(4096 - start))
    }
}

impl Write for SparseDisk {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (number, start, length) = self.next(bytes.len());
        if bytes[..length] != [0; 4096][..length] {
            let block = self.blocks.entry(number).or_insert_with(|| vec![0; 4096]);
            block[start..start + length].copy_from_slice(&bytes[..length]);
        }
        self.at += length as u64;
        Ok(length)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for SparseDisk {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let (number, start, length) = self.next(buffer.len());
        match self.blocks.get(&number) {
            Some(block) => buffer[..length].copy_from_slice(&block[start..start + length]),
            None => buffer[..length].fill(0),
        }
        self.at += length as u64;
        Ok(length)
    }
}

impl Seek for SparseDisk {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        let io::SeekFrom::Start(at) = to else {
            unimplemented!()
        };
        self.at = at;
        Ok(at)
    }
}

/// An extent has up to 128 MiB, and the inode has room for four of them.
#[test]
fn large_files_take_several_extents() {
    // Each extent starts with a block that isn't empty. The last file has more than
    // 4 GiB.
    let contents = [2, 5, 33].map(|extents| {
        let block = |extent: u64| (extent * 32768, vec![extent as u8 + 1; 4096]);
        (0..extents).map(block).collect::<BTreeMap<_, _>>()
    });
    let mut layer = Writer::new(SparseDisk::default(), u64::MAX).unwrap();
    for (name, blocks) in [b"a", b"b", b"c"].into_iter().zip(contents.clone()) {
        let size = (blocks.len() as u64 - 1) * (128 << 20) + 4096;
        let content = SparseDisk { blocks, at: 0 };
        let file = layer.file(Metadata::default(), size, content).unwrap();
        layer.link(ROOT, name, file).unwrap();
    }
    let (size, disk) = layer.finish().unwrap();
    if cfg!(target_os = "linux") {
        let path = temp_file("large");
        let mut file = File::create(&path).unwrap();
        file.set_len(size).unwrap();
        for (number, block) in &disk.blocks {
            file.seek(io::SeekFrom::Start(number * 4096)).unwrap();
            file.write_all(block).unwrap();
        }
        check_file(&path);
    }
    let mut disk = Reader::open(disk).unwrap();
    for (inode, content) in [12, 13, 14].into_iter().zip(contents) {
        let inode = disk.inode(inode).unwrap();
        let mut file = SparseDisk::default();
        disk.copy(&inode, &mut file).unwrap();
        assert!(file.blocks == content, "{:?}", file.blocks.keys());
    }
}

#[test]
fn an_empty_layer_is_a_valid_disk() {
    let (imported, disk) = import(&tar(&[]));
    assert_eq!(imported.files, 0);
    // Containers share layers, so Linux must not mount any for writing. This is
    // ext4's feature RO_COMPAT_READONLY.
    assert_eq!(disk[1024 + 101] & 0x10, 0x10);
}

#[test]
fn unsafe_archives_are_refused() {
    let refused = |files: &[Entry<'_>]| {
        let error = write(tar(files).as_slice()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
        error.to_string()
    };
    let error = refused(&[("a/../../b", EntryType::Regular, "", b"", &[])]);
    assert!(error.contains(".."), "{error}");
    for name in ["d/.wh.", "d/.wh..", "d/.wh..."] {
        let error = refused(&[(name, EntryType::Regular, "", b"", &[])]);
        assert!(error.contains("deleted"), "{error}");
    }
    let long = "a/".repeat(2048);
    let long = [("path", long.as_bytes())];
    let error = refused(&[("long", EntryType::Regular, "", b"", &long)]);
    assert!(error.contains("4,095"), "{error}");
    let error = refused(&[
        ("link", EntryType::Symlink, "/etc", b"", &[]),
        ("link/passwd", EntryType::Regular, "", b"", &[]),
    ]);
    assert!(error.contains("parent"), "{error}");
    let error = refused(&[("hard", EntryType::Link, "missing", b"", &[])]);
    assert!(error.contains("target"), "{error}");
    let error = refused(&[("./", EntryType::Symlink, "/etc", b"", &[])]);
    assert!(error.contains("root"), "{error}");
    // One file among many: the error says which.
    let acl = [(
        "SCHILY.xattr.system.posix_acl_access",
        &b"\x02\0\0\0\x01"[..],
    )];
    let error = refused(&[("acl", EntryType::Regular, "", b"", &acl)]);
    assert!(error.starts_with("acl: "), "{error}");
    let large = [("SCHILY.xattr.user.large", &[1; 4096][..])];
    let error = refused(&[("large/", EntryType::Directory, "", b"", &large)]);
    assert!(error.starts_with("large/: "), "{error}");
}

/// Whoever calls it, the writer makes no damaged file system.
#[test]
fn names_that_no_file_can_have_are_refused() {
    let mut layer = Writer::new(Cursor::new(Vec::new()), 1 << 20).unwrap();
    let fifo = layer.special(Metadata::default(), Kind::Fifo).unwrap();
    for name in [&b""[..], b".", b"..", b"a/b", b"a\0b", &[b'a'; 256]] {
        assert!(layer.link(ROOT, name, fifo).is_err(), "{name:?}");
    }
    layer.link(ROOT, &[b'a'; 255], fifo).unwrap();
    for target in [&b""[..], b"a\0b", &[b'a'; 4096]] {
        assert!(layer.symlink(Metadata::default(), target).is_err());
    }
}

#[test]
fn paths_can_lead_back_up_inside_the_layer() {
    let (_, disk) = import(&tar(&[
        ("a/../dir/./file", EntryType::Regular, "", b"", &[]),
        ("hard", EntryType::Link, "x/../dir/file", b"", &[]),
    ]));
    let found = entries(&export(&disk, "a/../dir/../"));
    let names: Vec<_> = found.iter().map(|entry| entry.0.as_str()).collect();
    assert_eq!(names, ["dir/", "dir/file", "hard"]);
    assert_eq!(found[2].2, "dir/file");
}

#[test]
fn numbers_that_linux_has_no_room_for_are_refused() {
    let device = |major, minor| {
        let mut archive = tar(&[("device", EntryType::Char, "", b"", &[])]);
        let mut header = tar::Header::from_byte_slice(&archive[..512]).clone();
        header.set_device_major(major).unwrap();
        header.set_device_minor(minor).unwrap();
        header.set_cksum();
        archive[..512].copy_from_slice(header.as_bytes());
        write(archive.as_slice())
    };
    assert!(device((1 << 12) - 1, (1 << 20) - 1).is_ok());
    assert!(device(1 << 12, 0).is_err());
    assert!(device(0, 1 << 20).is_err());

    let names: Vec<_> = (0..65_000).map(|index| index.to_string()).collect();
    let mut files: Vec<Entry<'_>> = vec![("file", EntryType::Regular, "", b"", &[])];
    let link = |name| (name, EntryType::Link, "file", &b""[..], &[][..]);
    files.extend(names.iter().map(|name| link(name.as_str())));
    let error = write(tar(&files).as_slice()).unwrap_err().to_string();
    assert!(error.contains("65,000"), "{error}");
}

/// A small archive can ask for a lot.
#[test]
fn a_disk_gets_no_larger_than_allowed() {
    const MAX: u64 = 1 << 20;

    /// Fails the test if something behind the maximum is written.
    struct Small(Cursor<Vec<u8>>);

    impl Write for Small {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            assert!(self.0.position() + bytes.len() as u64 <= MAX);
            self.0.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Small {
        fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    let size = |archive: &[u8], max_size| {
        let written = write_ext4(Small(Cursor::new(Vec::new())), archive, max_size);
        written.map(|(_, size, _)| size)
    };
    let content = (
        "dir/file",
        EntryType::Regular,
        "",
        &[1; 99_999][..],
        &[][..],
    );
    let archive = tar(&[content]);
    let needed = size(&archive, MAX).unwrap();
    assert_eq!(size(&archive, needed).unwrap(), needed);
    assert!(size(&archive, needed - 1).is_err());

    let refused = |archive: &[u8]| {
        let error = size(archive, MAX).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge, "{error}");
        error.to_string()
    };
    let mut hole = tar::Header::new_gnu();
    hole.set_path("hole").unwrap();
    hole.set_entry_type(EntryType::GNUSparse);
    hole.set_size(0);
    hole.as_gnu_mut().unwrap().set_real_size(4 << 30);
    hole.set_cksum();
    assert!(refused(hole.as_bytes()).starts_with("hole: "));
    // Together with the other file, it has more bytes than a number can say.
    let records = [("size", &b"18446744073709551104"[..])];
    let huge = ("huge", EntryType::Regular, "", &b""[..], &records[..]);
    assert!(refused(&tar(&[content, huge])).starts_with("huge: "));

    // 1 MiB has 256 blocks, of which the file system's descriptors take 33.
    let names: Vec<_> = (0..224).map(|index| index.to_string()).collect();
    let add = |kind, target, content, records| -> Vec<Entry<'_>> {
        let names = names.iter().map(String::as_str);
        names
            .map(|name| (name, kind, target, content, records))
            .collect()
    };
    let empty = add(EntryType::Regular, "", &b""[..], &[]);
    refused(&tar(&empty));
    let links = add(EntryType::Link, "file", b"", &[]);
    let file = ("file", EntryType::Regular, "", &b"text"[..], &[][..]);
    refused(&tar(&[&[file], &links[1..]].concat()));
    let attribute = [("SCHILY.xattr.user.name", &b"value"[..])];
    let files = add(EntryType::Regular, "", b"text", &attribute);
    refused(&tar(&files[..112]));
    let path = "a/".repeat(250);
    let path = [("path", path.as_bytes())];
    refused(&tar(&[("", EntryType::Directory, "", b"", &path)]));

    let mut layer = Writer::new(Cursor::new(Vec::new()), u64::MAX).unwrap();
    let error = layer.file(Metadata::default(), (170 << 30) + 1, io::empty());
    assert!(error.unwrap_err().to_string().contains("170 GiB"));
}

/// What the archive's own checks tell, at the very end.
#[test]
fn damaged_compressed_layers_are_refused() {
    struct ByteByByte<'a>(&'a [u8]);

    impl Read for ByteByByte<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let length = buffer.len().min(1);
            self.0.read(&mut buffer[..length])
        }
    }

    let archive = tar(&[("file", EntryType::Regular, "", &[b'a'; 10_000], &[])]);
    // Without compression, a changed byte is still valid data.
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
    gzip.write_all(&archive).unwrap();
    let gzip = gzip.finish().unwrap();
    let read = |gzip: &[u8]| {
        let archive = super::super::decompressed(ByteByByte(gzip))?;
        write(archive).map(|(imported, _)| imported.bytes)
    };
    assert_eq!(read(&gzip).unwrap(), 10_000);
    assert!(read(&gzip[..gzip.len() - 4]).is_err());
    let mut damaged = gzip;
    let content = damaged.windows(4).position(|bytes| bytes == b"aaaa");
    damaged[content.unwrap()] = b'b';
    assert!(read(&damaged).is_err());
}

/// Numbers that other programs leave out, or write in their own way.
#[test]
fn owners_and_devices_in_other_notations() {
    let import_with = |kind, fields: &[(usize, &[u8])], records: &[(&str, &[u8])]| {
        let mut archive = tar(&[("file", kind, "", b"", records)]);
        let header = archive.len() - 3 * 512;
        let header = &mut archive[header..header + 512];
        for &(at, bytes) in fields {
            header[at..at + bytes.len()].copy_from_slice(bytes);
        }
        let mut header = tar::Header::from_byte_slice(header).clone();
        header.set_cksum();
        let start = archive.len() - 3 * 512;
        archive[start..start + 512].copy_from_slice(header.as_bytes());
        let (_, disk) = write(archive.as_slice())?;
        Ok::<_, io::Error>(entries(&export(&disk, "")).remove(0).4)
    };
    let empty = &[0; 8][..];
    let fields = [(100, empty), (108, empty), (116, empty), (136, &[0; 12])];
    let numbers = import_with(EntryType::Regular, &fields, &[]).unwrap();
    assert_eq!(numbers, "0 0 0 0");
    // -2 is `nobody` on some systems.
    let nobody = format!("uid={}", hex::encode("4294967294"));
    let minus_two = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE];
    for (fields, records) in [
        (&[(108, &minus_two[..])][..], &[][..]),
        (&[], &[("uid", &b"-2"[..])]),
    ] {
        let numbers = import_with(EntryType::Regular, fields, records).unwrap();
        assert!(numbers.ends_with(&nobody), "{numbers}");
    }
    for id in [&b"4294967296"[..], b"-2147483649", b"one"] {
        assert!(import_with(EntryType::Regular, &[], &[("gid", id)]).is_err());
    }
    // It would delete the file below if its numbers were 0.
    let numbers = [(329, empty), (337, empty)];
    let error = import_with(EntryType::Char, &numbers, &[]).unwrap_err();
    assert!(error.to_string().starts_with("file: "), "{error}");
}

/// A disk that Linux wrote. `scripts/ext4-disks.py` makes them, and says how.
fn disk_from_linux(name: &str) -> Vec<u8> {
    let disks = include_bytes!("../../../tests/data/ext4-disks.tar.gz");
    let mut disks = Archive::new(super::super::decompressed(&disks[..]).unwrap());
    while let Some(mut disk) = disks.next_entry().unwrap() {
        if disk.path == name.as_bytes() {
            let mut bytes = Vec::new();
            disk.read_to_end(&mut bytes).unwrap();
            return bytes;
        }
    }
    panic!("there is no disk {name}");
}

/// Linux uses more of ext4 than the writer here does.
#[test]
fn reads_what_a_container_changed() {
    use EntryType as Type;

    const FILE: &str = "644 0 0 1600000000";
    const FOLDER: &str = "755 0 0 1600000000";
    const DELETED: &str = "0 0 0 0";
    let disk = disk_from_linux("container.img");
    let found = entries(&export(&disk, "container/upper"));

    let mut expected = Vec::new();
    let mut add = |path: &str, kind, target: &str, content: &[u8], numbers: &str| {
        let (path, target) = (path.to_owned(), target.to_owned());
        expected.push((path, kind, target, content.to_vec(), numbers.to_owned()));
    };
    let capability = [&[1, 0, 0, 2, 0, 0x20][..], &[0; 14]].concat();
    let attributes = format!(
        "640 0 0 1600000000 SCHILY.xattr.security.capability={} \
         SCHILY.xattr.system.posix_acl_access={} SCHILY.xattr.user.large={}",
        hex::encode(capability),
        hex::encode(acl()),
        hex::encode([b'l'; 1000])
    );
    add("attributes", Type::Regular, "", b"", &attributes);
    add("block", Type::Block, "", b"", "600 0 0 1600000000 259:700");
    add("char", Type::Char, "", b"", "600 0 0 1600000000 1:3");
    add(".wh.deleted", Type::Regular, "", b"", DELETED);
    add("fifo", Type::Fifo, "", b"", "600 0 0 1600000000");
    let first = format!("644 100000 200000 0 mtime={}", hex::encode("-1.5"));
    add("first", Type::Regular, "", b"first", &first);
    let mut holes = vec![0; 9 * 8192 + 1];
    for index in 0..10 {
        holes[usize::from(index) * 8192] = b'0' + index;
    }
    let late = format!(
        "644 0 0 5000000000 mtime={}",
        hex::encode("5000000000.000000001")
    );
    add("holes", Type::Regular, "", &holes, &late);
    add(
        "long",
        Type::Symlink,
        &"t".repeat(60),
        b"",
        "777 0 0 1600000000",
    );
    add("many/", Type::Directory, "", b"", FOLDER);
    for index in 0..120 {
        add(
            &format!("many/{index:060}"),
            Type::Link,
            "first",
            b"",
            &first,
        );
    }
    add("merged/", Type::Directory, "", b"", FOLDER);
    add("merged/changed", Type::Regular, "", b"old and new", FILE);
    add("merged/.wh.socket", Type::Regular, "", b"", DELETED);
    let acl = format!(
        "{FOLDER} SCHILY.xattr.system.posix_acl_default={}",
        hex::encode(acl())
    );
    add("new/", Type::Directory, "", b"", &acl);
    add("replaced/", Type::Directory, "", b"", FOLDER);
    add("replaced/.wh..wh..opq", Type::Regular, "", b"", DELETED);
    add("replaced/new", Type::Regular, "", b"new", FILE);
    add("short", Type::Symlink, "target", b"", "777 0 0 1600000000");
    // The disk has the text there too, but Linux doesn't show it.
    let mut unwritten = vec![b'x'; 20_000];
    unwritten[4096..12288].fill(0);
    add("unwritten", Type::Regular, "", &unwritten, FILE);

    for (found, expected) in found.iter().zip(&expected) {
        assert!(found == expected, "{} {} {}", found.0, found.4, expected.4);
    }
    assert_eq!(found.len(), expected.len());

    // mkfs.ext4 makes a folder with that name and inode. Here it's a file.
    let found = entries(&export(&disk, ""));
    let found = found.iter().find(|entry| entry.0 == "lost+found");
    assert_eq!(found.unwrap().3, b"found");
}

#[test]
fn disks_in_use_or_with_redirects_are_refused() {
    for (disk, folder, expected) in [
        ("mounted-journal.img", "", "in use"),
        ("mounted-no-journal.img", "", "in use"),
        ("redirected.img", "folder/upper", "moved: overlayfs"),
        ("redirected.img", "file/upper", "merged/changed: overlayfs"),
    ] {
        let disk = Cursor::new(disk_from_linux(disk));
        let error = export_layer(disk, folder, io::sink()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}

/// Reads a file system that mkfs.ext4 made, with the features Linux uses.
#[test]
#[cfg(target_os = "linux")]
fn reads_what_mkfs_writes() {
    use std::os::unix::fs::symlink;

    let source = temp_file("source");
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(source.join("dir")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).flat_map(u32::to_le_bytes).collect();
    std::fs::write(source.join("big"), &big).unwrap();
    std::fs::hard_link(source.join("big"), source.join("dir/same")).unwrap();
    let holes = File::create(source.join("holes")).unwrap();
    holes.set_len(1_000_001).unwrap();
    symlink("big", source.join("short")).unwrap();
    symlink("l".repeat(100), source.join("long")).unwrap();
    for index in 0..2000 {
        std::fs::write(source.join(format!("dir/{index}")), "x").unwrap();
    }

    for (name, options) in [
        ("default", &[][..]),
        ("small", &["-b1024", "-I128", "-Obigalloc", "-C16384"]),
        // So many that their list takes several blocks.
        ("groups", &["-b1024", "-g512", "-N4096"]),
    ] {
        let path = temp_file(name);
        let output = Command::new("mkfs.ext4")
            .args(["-q", "-F", "-d"])
            .arg(&source)
            .args(options)
            .arg(&path)
            .arg("64M")
            .output()
            .expect("the tests need e2fsprogs");
        assert!(output.status.success(), "{output:?}");
        let disk = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        let found = entries(&export(&disk, ""));
        // mkfs.ext4 also makes the folder lost+found.
        assert_eq!(found.len(), 2006, "{name}");
        let find = |name: &str| found.iter().find(|entry| entry.0 == name).unwrap();
        assert!(find("big").3 == big);
        assert_eq!(find("dir/same").2, "big");
        assert!(find("holes").3 == vec![0; 1_000_001]);
        assert_eq!(find("short").2, "big");
        assert_eq!(find("long").2, "l".repeat(100));
    }
    std::fs::remove_dir_all(&source).unwrap();
}

#[test]
fn damaged_disks_are_errors() {
    let archive = tar(&[("dir/file", EntryType::Regular, "", b"content", &[])]);
    let (_, disk) = import(&archive);
    // Has room for 1 MiB: a damaged size can be anything.
    let read = |disk: &[u8]| {
        let mut archive = vec![0; 1 << 20];
        export_layer(Cursor::new(disk), "", archive.as_mut_slice())
    };
    assert!(read(&[0; 8192]).is_err());
    assert!(read(&disk[..disk.len() / 2]).is_err());
    // Whatever the damage, it neither panics nor hangs.
    for at in (1024..disk.len()).step_by(41) {
        let block = at / 4096;
        let unused = (2..33).contains(&block);
        if !unused {
            let mut disk = disk.clone();
            disk[at] ^= 0xFF;
            let _ = read(&disk);
        }
    }
    // The superblock has what everything else is found with.
    for at in 1024..1024 + 264 {
        for flip in [0x01, 0x48, 0xFF] {
            let mut disk = disk.clone();
            disk[at] ^= flip;
            let _ = read(&disk);
            if let Ok(mut reader) = ext4::Reader::open(Cursor::new(&disk)) {
                for number in 0..40 {
                    let _ = reader.inode(number);
                }
            }
        }
    }
}

/// One wrong field each, in a disk that is fine otherwise.
#[test]
fn disks_that_would_give_wrong_files_are_refused() {
    let attributes = [
        ("SCHILY.xattr.user.a", &[1; 2000][..]),
        ("SCHILY.xattr.user.b", &[2; 1900][..]),
    ];
    let (_, disk) = import(&tar(&[
        ("dir/", EntryType::Directory, "", b"", &[]),
        ("dir/file", EntryType::Regular, "", b"content", &[]),
        ("empty", EntryType::Regular, "", b"", &[]),
        ("link", EntryType::Symlink, "target", b"", &attributes),
    ]));
    let expected = entries(&export(&disk, ""));
    let u32_at = |at: usize| u32::from_le_bytes(disk[at..at + 4].try_into().unwrap());
    // There is one table of inodes. The writer numbers files from 12 on.
    let inode = |number: usize| u32_at(4096 + 8) as usize * 4096 + (number - 1) * 256;
    let [root, dir, empty, link, file] = [2, 12, 13, 14, 15].map(inode);
    let attributes = u32_at(link + 104) as usize * 4096;
    let export = |changes: &[(usize, &[u8])]| {
        let mut disk = disk.clone();
        for &(at, bytes) in changes {
            disk[at..at + bytes.len()].copy_from_slice(bytes);
        }
        let mut archive = Vec::new();
        let exported = export_layer(Cursor::new(disk), "", &mut archive);
        exported.map(|_| entries(&archive))
    };
    let refused = |changes: &[(usize, &[u8])], expected: &str| {
        let error = format!("{:#}", export(changes).unwrap_err());
        assert!(error.contains(expected), "{error}");
    };
    let same = |changes: &[(usize, &[u8])]| assert_eq!(export(changes).unwrap(), expected);

    // Blocks of 128 KiB.
    refused(&[(1024 + 24, &[7])], "superblock");
    // Without a journal, only the state says whether the disk was unmounted.
    for state in [0, 2, 3] {
        refused(&[(1024 + 58, &[state])], "e2fsck");
    }
    let features = 1024 + 96;
    refused(&[(features, &[0x46])], "e2fsck");
    // Each puts something in another place, or in another form.
    for feature in [0x1, 0x8, 0x10, 0x400, 0x1000, 0x8000, 0x1_0000, 0x2_0000] {
        let changed = (u32_at(features) | feature).to_le_bytes();
        let expected = format!("features {feature:#x} are");
        refused(&[(features, &changed)], &expected);
    }
    // Names say what kind of file they have. Nothing here needs that.
    same(&[(features, &[0x40])]);
    // Group descriptors that are twice as large have more bits for the number
    // of a block, and the superblock has more for how many there are.
    let [wide, size] = [(features, &[0xC2][..]), (1024 + 254, &[64])];
    same(&[wide, size]);
    refused(&[wide, size, (4096 + 40, &[1])], "block number");
    refused(&[wide, size, (1024 + 336, &[0xFF; 4])], "superblock");

    // The extent of a folder says where it is in the folder, and its length.
    let extent = dir + 40 + 12;
    refused(
        &[(dir + 4, &(1u32 << 30).to_le_bytes())],
        "dir/: the folder",
    );
    refused(&[(dir + 4, &8192u32.to_le_bytes())], "dir/: the ext4");
    refused(&[(extent, &[1])], "dir/: the ext4");
    refused(&[(extent + 4, &32769u16.to_le_bytes())], "dir/: the ext4");
    same(&[(extent + 4, &[2])]);
    refused(&[(root, &0x8000u16.to_le_bytes())], "directory");
    // The file `empty` gets the name of the folder that comes before it.
    let names = u32_at(root + 40 + 12 + 8) as usize * 4096;
    refused(&[(names + 42, &[3]), (names + 44, b"dir")], "one name");
    // Blocks that the file system doesn't have.
    refused(&[(file + 40 + 12 + 8, &[0xFF; 4])], "dir/file: the ext4");
    refused(&[(link + 104, &[0xFF; 4])], "link: the ext4");
    refused(&[(link + 118, &[1])], "link: the ext4");
    // Empty files can be without extents, as those that hcsshim writes are.
    same(&[(empty + 32, &[0; 4])]);

    // The blocks of a link count those of its attributes, which can be more
    // than one.
    same(&[(link + 28, &[128])]);
    refused(&[(link + 40, b"a\0")], "link: the ext4");
    refused(&[(link + 4, &[0])], "link: the ext4");

    // The first attribute gets a kind that Linux doesn't know, another name,
    // and a value that takes a part of the other one's.
    let first = attributes + 32;
    let found = export(&[(first + 1, &[99])]).unwrap();
    let hidden = found.iter().find(|entry| entry.0 == "link").unwrap();
    assert!(!hidden.4.contains("user.a=") && hidden.4.contains("user.b="));
    refused(&[(first + 16, b"\0")], "link: the ext4");
    refused(&[(first + 8, &4000u32.to_le_bytes())], "link: the ext4");
    refused(
        &[
            (first + 2, &100u16.to_le_bytes()),
            (first + 8, &3000u32.to_le_bytes()),
        ],
        "link: the ext4",
    );
}

/// A damaged disk can have any number of files.
#[test]
fn an_export_has_a_limit_for_its_memory() {
    let (_, disk) = import(&tar(&[
        ("dir/", EntryType::Directory, "", b"", &[]),
        ("dir/file", EntryType::Regular, "", b"", &[]),
        ("hard", EntryType::Link, "dir/file", b"", &[]),
    ]));
    let new = || Export::new(Reader::open(Cursor::new(&disk)).unwrap(), io::sink());

    // The paths of files that have other names too.
    for (used, fits) in [(MAX_LINK_PATHS - 108, true), (MAX_LINK_PATHS - 107, false)] {
        let mut export = new();
        let root = export.disk.root().unwrap();
        export.link_paths = used;
        export.open(&root, 0).unwrap();
        assert_eq!(export.walk().is_ok(), fits);
    }

    // The names in the folders that it isn't done with.
    let mut export = new();
    let (root, dir) = (export.disk.root().unwrap(), export.disk.inode(12).unwrap());
    export.open(&root, 0).unwrap();
    export.open[0].size = MAX_FOLDERS - 4095;
    assert!(export.open(&dir, 0).is_err());
    export.open[0].size -= 1;
    export.seen.clear();
    export.open(&dir, 0).unwrap();
}

/// Folders can have the same blocks on a damaged disk, and nothing of them or of
/// sockets gets into the archive.
#[test]
fn an_export_has_a_limit_for_what_nobody_sees() {
    let mut layer = Writer::new(Cursor::new(Vec::new()), 1 << 20).unwrap();
    let folder = layer.directory(ROOT, b"folder", Metadata::default());
    let socket = layer.special(Metadata::default(), Kind::Socket).unwrap();
    layer.link(folder.unwrap(), b"socket", socket).unwrap();
    let (_, disk) = layer.finish().unwrap();

    // The top folder, the one in it, and the socket.
    for (left, fits) in [(3 * 4096, true), (3 * 4096 - 1, false), (4096, false)] {
        let disk = Reader::open(disk.clone()).unwrap();
        let mut export = Export::new(disk, io::sink());
        export.unwritten = MAX_UNWRITTEN - left;
        let root = export.disk.root().unwrap();
        export.open(&root, 0).unwrap();
        assert_eq!(export.walk().is_ok(), fits, "{left}");
    }
}

#[test]
fn only_folders_can_be_exported() {
    let (_, disk) = import(&tar(&[
        ("dir/file", EntryType::Regular, "", b"", &[]),
        ("link", EntryType::Symlink, "dir", b"", &[]),
    ]));
    for (folder, code) in [
        ("missing", codes::ERROR_FILE_NOT_FOUND),
        ("dir/file", codes::ERROR_DIRECTORY),
        ("link", codes::ERROR_DIRECTORY),
    ] {
        let error = export_layer(Cursor::new(&disk), folder, io::sink()).unwrap_err();
        assert_eq!(error.code(), code, "{error:#}");
        assert!(format!("{error:#}").contains(folder), "{error:#}");
    }
}

/// Folders that an import never makes.
#[test]
fn folders_that_lead_too_far_are_refused() {
    type Disk = Cursor<Vec<u8>>;
    let refused = |fill: fn(&mut Writer<Disk>) -> io::Result<()>, expected: &str| {
        let mut layer = Writer::new(Disk::default(), 1 << 20).unwrap();
        fill(&mut layer).unwrap();
        let (_, disk) = layer.finish().unwrap();
        let error = export_layer(disk, "", io::sink()).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    };
    let in_itself = |layer: &mut Writer<Disk>| {
        let dir = layer.directory(ROOT, b"dir", Metadata::default())?;
        layer.link(dir, b"again", dir)
    };
    refused(in_itself, "dir/again/: the folder is in two places");
    let deep = |layer: &mut Writer<Disk>| {
        let mut dir = ROOT;
        for _ in 0..17 {
            dir = layer.directory(dir, &[b'd'; 250], Metadata::default())?;
        }
        Ok(())
    };
    refused(deep, "4,095");
}

/// What a container can do that an archive can't say.
#[test]
fn files_that_no_archive_can_have() {
    type Disk = Cursor<Vec<u8>>;
    let new = || Writer::new(Disk::default(), 1 << 20).unwrap();
    let with = |xattrs: &[(&[u8], &[u8])]| Metadata {
        xattrs: xattrs
            .iter()
            .map(|(name, value)| (name.to_vec(), value.to_vec()))
            .collect(),
        ..Metadata::default()
    };
    let finish = |layer: Writer<Disk>| layer.finish().unwrap().1.into_inner();

    // What a socket replaces has to be hidden, in the folders that show what
    // the layers below have.
    let mut layer = new();
    let origin = with(&[(ORIGIN_XATTR, b"id")]);
    let copied = layer.directory(ROOT, b"copied", origin.clone()).unwrap();
    let opaque = layer.directory(ROOT, b"opaque", origin).unwrap();
    layer.set_opaque(opaque);
    let new_one = layer.directory(ROOT, b"new", with(&[])).unwrap();
    for folder in [ROOT, copied, opaque, new_one] {
        let socket = layer.special(with(&[]), Kind::Socket).unwrap();
        layer.link(folder, b"socket", socket).unwrap();
    }
    let found = entries(&export(&finish(layer), ""));
    let names = found.iter().map(|entry| entry.0.as_str());
    let expected = [
        "copied/",
        "copied/.wh.socket",
        "new/",
        "opaque/",
        "opaque/.wh..wh..opq",
        ".wh.socket",
    ];
    assert_eq!(names.collect::<Vec<_>>(), expected);
    assert!(found.iter().all(|entry| !entry.4.contains("overlay")));

    // An equals sign ends the name of an attribute.
    let mut layer = new();
    let attributes = with(&[(b"user.a=b", b"1"), (b"user.\xFF", b"2")]);
    let file = layer.file(attributes, 0, io::empty()).unwrap();
    layer.link(ROOT, b"file", file).unwrap();
    let archive = export(&finish(layer), "");
    let mut archive = Archive::new(archive.as_slice());
    let records = archive.next_entry().unwrap().unwrap().records;
    let expected = [(b"SCHILY.xattr.user.\xFF".to_vec(), b"2".to_vec())];
    assert_eq!(records, expected.into());

    // Everyone would take this for a deleted file. After an error, the archive
    // doesn't look complete.
    let mut layer = new();
    for name in [&b".a"[..], b".wh.b"] {
        let file = layer.file(with(&[]), 1, &b"x"[..]).unwrap();
        layer.link(ROOT, name, file).unwrap();
    }
    let mut archive = Vec::new();
    let error = export_layer(Cursor::new(finish(layer)), "", &mut archive).unwrap_err();
    assert!(format!("{error:#}").contains(".wh.b: "), "{error:#}");
    assert_eq!(archive.len(), 1024);
}

/// A header's octal digits end there.
#[test]
fn files_can_have_8_gib() {
    let (_, mut disk) = import(&tar(&[("file", EntryType::Regular, "", b"", &[])]));
    // The high half of the size, in inode 12 of the only table of inodes.
    let table = u32::from_le_bytes(disk[4096 + 8..4096 + 12].try_into().unwrap());
    disk[table as usize * 4096 + 11 * 256 + 108] = 2;
    // Only has room for the header, not for the zeros.
    let mut header = [0; 512];
    assert!(export_layer(Cursor::new(disk), "", &mut header[..]).is_err());
    let mut archive = Archive::new(&header[..]);
    assert_eq!(archive.next_entry().unwrap().unwrap().size, 8 << 30);
}

#[test]
fn an_archive_that_could_not_be_written_is_an_error() {
    /// Notices it late, as a buffered writer does.
    struct Full;

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::StorageFull.into())
        }
    }

    let (_, disk) = import(&tar(&[]));
    assert!(export_layer(Cursor::new(disk), "", Full).is_err());
}

#[test]
fn a_layer_on_disk_is_a_fixed_vhd() {
    let path = temp_file("layer").with_extension("vhd");
    let _ = std::fs::remove_file(&path);
    let archive = tar(&[("file", EntryType::Regular, "", b"content", &[])]);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&archive).unwrap();
    let imported = import_layer(&path, gzip.finish().unwrap().as_slice()).unwrap();
    let disk = std::fs::read(&path).unwrap();
    assert_eq!(disk.len() as u64, imported.disk_size);
    let (disk, footer) = disk.split_at(disk.len() - 512);
    assert!(footer.starts_with(b"conectix"));
    assert_eq!(footer[48..56], (disk.len() as u64).to_be_bytes());
    // It doesn't replace a file, or delete one that was there.
    assert!(import_layer(&path, archive.as_slice()).is_err());
    assert!(path.exists());
    std::fs::remove_file(&path).unwrap();
    // The footer is a part of the file.
    for (size, fits) in [(imported.disk_size, true), (imported.disk_size - 1, false)] {
        let options = LinuxLayerImport::new().max_disk_size(size);
        assert_eq!(options.import(&path, archive.as_slice()).is_ok(), fits);
        assert_eq!(path.exists(), fits);
        let _ = std::fs::remove_file(&path);
    }
    for (archive, expected) in [
        (&b"not a tar, but long enough"[..], ""),
        (b"\x28\xB5\x2F\xFD", "zstd"),
    ] {
        let error = import_layer(&path, archive).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert!(!path.exists());
    }
}

#[cfg(any(windows, feature = "dkreg"))]
#[test]
fn a_root_hash_is_what_the_disk_has() {
    let path = temp_file("verity").with_extension("vhd");
    let archive = tar(&[("file", EntryType::Regular, "", b"content", &[])]);
    let _ = std::fs::remove_file(&path);
    let plain = import_layer(&path, archive.as_slice()).unwrap();
    assert_eq!(plain.root_hash, None);
    let error = root_hash(&path).unwrap_err();
    assert!(format!("{error:#}").contains("dm-verity"), "{error:#}");
    std::fs::remove_file(&path).unwrap();

    let options = LinuxLayerImport::new().dm_verity(true);
    let hashed = options.import(&path, archive.as_slice()).unwrap();
    assert_eq!(root_hash(&path).unwrap(), hashed.root_hash.unwrap());
    let disk = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(disk.len() as u64, hashed.disk_size);
    let (disk, footer) = disk.split_at(disk.len() - 512);
    assert!(footer.starts_with(b"conectix"));
    assert_eq!(footer[48..56], (disk.len() as u64).to_be_bytes());
    // The file system itself is the same, and the hashes are behind it.
    let (_, file_system) = import(&archive);
    assert!(disk.starts_with(&file_system));
    assert!(disk[file_system.len()..].starts_with(b"verity"));

    for (size, fits) in [(hashed.disk_size, true), (hashed.disk_size - 1, false)] {
        let options = options.clone().max_disk_size(size);
        let result = options.import(&path, archive.as_slice());
        // The same layer always gets the same root hash.
        assert_eq!(result.ok(), fits.then_some(hashed));
        assert_eq!(path.exists(), fits);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(feature = "dkreg")]
#[test]
fn a_disk_says_whether_it_hides_the_layers_below() {
    let path = temp_file("hides");
    for (name, hides) in [(".wh..wh..opq", true), ("dir/.wh..wh..opq", false)] {
        let (imported, disk) = import(&tar(&[(name, EntryType::Regular, "", b"", &[])]));
        assert_eq!(imported.hides_layers_below, hides);
        std::fs::write(&path, disk).unwrap();
        assert_eq!(hides_layers_below(&path).unwrap(), hides);
        std::fs::remove_file(&path).unwrap();
    }
}
