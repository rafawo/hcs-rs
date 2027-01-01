// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use std::io::Cursor;
use std::process::Command;

use super::*;

/// A tar entry: its path, type, link target, contents and PAX records.
type Entry<'a> = (
    &'a str,
    EntryType,
    &'a str,
    &'a [u8],
    &'a [(&'a str, &'a [u8])],
);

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
        if matches!(kind, EntryType::Char | EntryType::Block) {
            header.set_device_major(259).unwrap();
            header.set_device_minor(700).unwrap();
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
            let major = header.device_major().unwrap().unwrap();
            let minor = header.device_minor().unwrap().unwrap();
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

/// Imports `archive`, has e2fsck check the disk, and returns the disk.
fn import(archive: &[u8]) -> (ImportedLinuxLayer, Vec<u8>) {
    let (imported, size, disk) = write_ext4(Cursor::new(Vec::new()), archive).unwrap();
    let disk = disk.into_inner();
    assert_eq!(disk.len() as u64, size);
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
    let output = Command::new("e2fsck")
        .args(["-f", "-n"])
        .arg(&path)
        .output();
    std::fs::remove_file(&path).unwrap();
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
    let acl = acl();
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

    let exported = export(&disk, "");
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
}

#[test]
fn an_empty_layer_is_a_valid_disk() {
    let (imported, _) = import(&tar(&[]));
    assert_eq!(imported.files, 0);
}

#[test]
fn unsafe_archives_are_refused() {
    let refused = |files: &[Entry<'_>]| {
        write_ext4(Cursor::new(Vec::new()), tar(files).as_slice())
            .map(drop)
            .unwrap_err()
            .to_string()
    };
    let error = refused(&[("a/../../b", EntryType::Regular, "", b"", &[])]);
    assert!(error.contains(".."), "{error}");
    let error = refused(&[
        ("link", EntryType::Symlink, "/etc", b"", &[]),
        ("link/passwd", EntryType::Regular, "", b"", &[]),
    ]);
    assert!(error.contains("parent"), "{error}");
    let error = refused(&[("hard", EntryType::Link, "missing", b"", &[])]);
    assert!(error.contains("target"), "{error}");
    let error = refused(&[("./", EntryType::Symlink, "/etc", b"", &[])]);
    assert!(error.contains("root"), "{error}");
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
        write_ext4(Cursor::new(Vec::new()), archive.as_slice())
    };
    assert!(device((1 << 12) - 1, (1 << 20) - 1).is_ok());
    assert!(device(1 << 12, 0).is_err());
    assert!(device(0, 1 << 20).is_err());

    let names: Vec<_> = (0..65_000).map(|index| index.to_string()).collect();
    let mut files: Vec<Entry<'_>> = vec![("file", EntryType::Regular, "", b"", &[])];
    let link = |name| (name, EntryType::Link, "file", &b""[..], &[][..]);
    files.extend(names.iter().map(|name| link(name.as_str())));
    let error = write_ext4(Cursor::new(Vec::new()), tar(&files).as_slice());
    let error = error.map(drop).unwrap_err().to_string();
    assert!(error.contains("65,000"), "{error}");
}

/// Reads a file system that mkfs.ext4 made, with the features Linux uses.
#[test]
#[cfg(target_os = "linux")]
fn reads_what_linux_writes() {
    use std::os::unix::fs::symlink;

    let source = temp_file("source");
    let _ = std::fs::remove_dir_all(&source);
    std::fs::create_dir_all(source.join("upper/dir")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).flat_map(u32::to_le_bytes).collect();
    std::fs::write(source.join("upper/big"), &big).unwrap();
    std::fs::hard_link(source.join("upper/big"), source.join("upper/dir/same")).unwrap();
    let holes = File::create(source.join("upper/holes")).unwrap();
    holes.set_len(1_000_001).unwrap();
    symlink("big", source.join("upper/short")).unwrap();
    symlink("l".repeat(100), source.join("upper/long")).unwrap();
    for index in 0..2000 {
        std::fs::write(source.join(format!("upper/dir/{index}")), "x").unwrap();
    }

    for (name, options) in [
        ("default", &[][..]),
        ("small", &["-b", "1024", "-I", "128"]),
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

        let found = entries(&export(&disk, "upper"));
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
    for (archive, expected) in [
        (&b"not a tar, but long enough"[..], ""),
        (b"\x28\xB5\x2F\xFD", "zstd"),
    ] {
        let error = import_layer(&path, archive).unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert!(!path.exists());
    }
}
