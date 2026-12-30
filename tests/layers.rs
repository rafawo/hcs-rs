// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Native layer import. The synthetic archives run everywhere the runner
//! has administrator rights; the Nano Server test downloads the real base
//! layer from the Microsoft Container Registry.

#![cfg(all(windows, feature = "layers"))]

use std::path::{Path, PathBuf};

use hcs_rs::layers::{self, BaseLayerImport};
use tar::{EntryType, Header};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hcs-rs-layers-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A PAX extended header for the entry that follows.
fn pax(builder: &mut tar::Builder<Vec<u8>>, records: &[(&str, &str)]) {
    let mut data = Vec::new();
    for (key, value) in records {
        let body = format!(" {key}={value}\n");
        // The length counts itself.
        let mut len = body.len() + 1;
        while format!("{len}{body}").len() != len {
            len += 1;
        }
        data.extend_from_slice(format!("{len}{body}").as_bytes());
    }
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::XHeader);
    header.set_size(data.len() as u64);
    header.set_cksum();
    builder.append(&header, data.as_slice()).unwrap();
}

/// Sets the name bytes directly, so tests can write names the tar crate
/// would refuse.
fn raw_name(header: &mut Header, name: &str) {
    let field = &mut header.as_old_mut().name;
    field.fill(0);
    field[..name.len()].copy_from_slice(name.as_bytes());
}

fn entry(
    builder: &mut tar::Builder<Vec<u8>>,
    kind: EntryType,
    name: &str,
    link: Option<&str>,
    data: &[u8],
) {
    let mut header = Header::new_ustar();
    header.set_entry_type(kind);
    raw_name(&mut header, name);
    if let Some(link) = link {
        let field = &mut header.as_old_mut().linkname;
        field.fill(0);
        field[..link.len()].copy_from_slice(link.as_bytes());
    }
    header.set_size(data.len() as u64);
    header.set_mode(if kind == EntryType::Directory {
        0o755
    } else {
        0o644
    });
    header.set_mtime(1_700_000_000);
    header.set_cksum();
    builder.append(&header, data).unwrap();
}

fn import(
    name: &str,
    build: impl FnOnce(&mut tar::Builder<Vec<u8>>),
) -> (PathBuf, hcs_rs::HcsResult<layers::ImportedLayer>) {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    let archive = builder.into_inner().unwrap();
    let layer = temp_dir(name).join("layer");
    let result = BaseLayerImport::new()
        .prepare_images(false)
        .import(&layer, archive.as_slice());
    (layer, result)
}

#[test]
fn imports_metadata_streams_and_links() {
    let (layer, result) = import("synthetic", |b| {
        entry(b, EntryType::Directory, "Files/", None, b"");
        pax(
            b,
            &[
                ("MSWINDOWS.fileattr", "33"), // READONLY | ARCHIVE
                ("LIBARCHIVE.creationtime", "1600000000.5"),
                ("MSWINDOWS.xattr.HCSRSTEST", "dmFsdWU="),
            ],
        );
        entry(b, EntryType::Regular, "Files/a.txt", None, b"hello");
        entry(b, EntryType::Regular, "Files/a.txt:meta", None, b"stream");
        entry(b, EntryType::Link, "Files/b.txt", Some("Files/a.txt"), b"");
        entry(b, EntryType::Symlink, "Files/link", Some("a.txt"), b"");
    });
    let imported = result.unwrap();
    println!("{imported:?}");
    assert_eq!(imported.files, 4);
    assert_eq!(imported.bytes, 11);
    assert!(!imported.has_utility_vm);

    let a = layer.join(r"Files\a.txt");
    assert_eq!(std::fs::read(&a).unwrap(), b"hello");
    assert_eq!(
        std::fs::read(layer.join(r"Files\a.txt:meta")).unwrap(),
        b"stream"
    );
    assert_eq!(std::fs::read(layer.join(r"Files\b.txt")).unwrap(), b"hello");
    let metadata = std::fs::metadata(&a).unwrap();
    assert!(metadata.permissions().readonly());
    let created = metadata
        .created()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    assert_eq!(created.as_millis(), 1_600_000_000_500);
    let modified = metadata
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    assert_eq!(modified.as_secs(), 1_700_000_000);
    assert_eq!(
        std::fs::read_link(layer.join(r"Files\link")).unwrap(),
        Path::new("a.txt")
    );

    // Both names are one file.
    let links = std::process::Command::new("fsutil")
        .args(["hardlink", "list"])
        .arg(&a)
        .output()
        .unwrap();
    let links = String::from_utf8_lossy(&links.stdout);
    println!("{links}");
    assert!(links.to_lowercase().contains("b.txt"), "{links}");
}

#[test]
fn refuses_names_outside_the_layer() {
    for name in ["Files/../evil.txt", "/evil.txt", "Files/a:b/c"] {
        let (layer, result) = import("escape", |b| {
            entry(b, EntryType::Directory, "Files/", None, b"");
            entry(b, EntryType::Regular, name, None, b"x");
        });
        let error = result.unwrap_err();
        println!("{name}: {error:#}");
        assert!(!layer.parent().unwrap().join("evil.txt").exists());
    }
}

#[test]
fn refuses_to_write_through_a_link() {
    let target = temp_dir("link-target");
    let (layer, result) = import("through-link", |b| {
        entry(b, EntryType::Directory, "Files/", None, b"");
        pax(
            b,
            &[
                ("MSWINDOWS.fileattr", "1040"),
                ("MSWINDOWS.mountpoint", "1"),
            ],
        ); // DIRECTORY | REPARSE_POINT
        entry(
            b,
            EntryType::Symlink,
            "Files/out",
            Some(&target.display().to_string()),
            b"",
        );
        entry(b, EntryType::Regular, "Files/out/evil.txt", None, b"x");
    });
    let error = result.unwrap_err();
    println!("{error:#}");
    assert!(error.detail().unwrap().contains("is a link"), "{error:#}");
    assert!(!target.join("evil.txt").exists());
    assert!(layer.join(r"Files\out").exists());
}

#[test]
fn refuses_whiteouts_in_a_base_layer() {
    let (_, result) = import("whiteout", |b| {
        entry(b, EntryType::Directory, "Files/", None, b"");
        entry(b, EntryType::Regular, "Files/.wh.gone", None, b"");
    });
    let error = result.unwrap_err();
    assert!(error.detail().unwrap().contains("base layer"), "{error:#}");
}

#[test]
fn gzipped_archives_are_detected() {
    let mut builder = tar::Builder::new(Vec::new());
    entry(&mut builder, EntryType::Directory, "Files/", None, b"");
    entry(
        &mut builder,
        EntryType::Regular,
        "Files/z.txt",
        None,
        b"zipped",
    );
    let archive = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, &archive).unwrap();
    let gz = gz.finish().unwrap();

    let layer = temp_dir("gzip").join("layer");
    BaseLayerImport::new()
        .prepare_images(false)
        .import(&layer, gz.as_slice())
        .unwrap();
    assert_eq!(
        std::fs::read(layer.join(r"Files\z.txt")).unwrap(),
        b"zipped"
    );
}

/// Downloads Nano Server's base layer (about 120 MB), imports it and sets
/// up its container base image.
#[test]
fn imports_nanoserver() {
    use dkreg::{Client, ImageRef, ImageStore, Platform};

    // Process-isolated images match the host's build.
    let ver = std::process::Command::new("cmd")
        .args(["/c", "ver"])
        .output()
        .unwrap();
    let ver = String::from_utf8_lossy(&ver.stdout);
    let build: u32 = ver
        .split("10.0.")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|build| build.parse().ok())
        .unwrap_or_else(|| panic!("no build in {ver:?}"));
    let tag = if build >= 26100 {
        "ltsc2025"
    } else {
        "ltsc2022"
    };

    let dir = temp_dir("nanoserver");
    let store = ImageStore::open(dir.join("store")).unwrap();
    let name: ImageRef = format!("mcr.microsoft.com/windows/nanoserver:{tag}")
        .parse()
        .unwrap();
    let image = Client::new()
        .unwrap()
        .pull(&name)
        .platform(Platform::host())
        .to(&store)
        .unwrap();
    let base = image.layers().next().expect("Nano Server has a layer");
    let archive = base.open().unwrap();

    let layer = dir.join("layer");
    let started = std::time::Instant::now();
    let imported = layers::import_base_layer(&layer, archive).unwrap();
    println!("{imported:?} in {:?}", started.elapsed());
    assert!(imported.files > 1000);
    assert!(layer.join(r"Files\Windows\System32\ntdll.dll").is_file());
    assert!(layer.join(hcs_rs::storage::CONTAINER_BASE_VHD).is_file());
    assert!(layer.join(hcs_rs::storage::CONTAINER_SCRATCH_VHD).is_file());
    assert!(hcs_rs::storage::is_base_layer(&layer));

    let _ = hcs_rs::storage::remove_image(&layer);
    let _ = std::fs::remove_dir_all(&dir);
}
