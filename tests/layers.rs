// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Native layer import and export. The synthetic archives run everywhere the runner
//! has administrator rights; the Nano Server test downloads the real base
//! layer from the Microsoft Container Registry.

#![cfg(all(windows, feature = "layers"))]

mod common;

use std::path::{Path, PathBuf};

use common::{nanoserver, temp_dir};
use hcs_rs::layers::{self, BaseLayerImport};
use tar::{EntryType, Header};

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
        entry(b, EntryType::Link, "Files/c", Some("Files/a.txt"), b"");
        entry(b, EntryType::Symlink, "Files/link", Some("a.txt"), b"");
    });
    let imported = result.unwrap();
    println!("{imported:?}");
    assert_eq!(imported.files, 5);
    assert_eq!(imported.bytes, 11);
    assert!(!imported.has_utility_vm);

    let a = layer.join(r"Files\a.txt");
    assert_eq!(std::fs::read(&a).unwrap(), b"hello");
    assert_eq!(
        std::fs::read(layer.join(r"Files\a.txt:meta")).unwrap(),
        b"stream"
    );
    assert_eq!(std::fs::read(layer.join(r"Files\b.txt")).unwrap(), b"hello");
    assert_eq!(std::fs::read(layer.join(r"Files\c")).unwrap(), b"hello");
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

/// The entries of an exported archive: name, kind, link target and data.
fn entries(archive: &[u8]) -> Vec<(String, EntryType, String, Vec<u8>)> {
    let mut tar = tar::Archive::new(archive);
    tar.entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let name = String::from_utf8(entry.path_bytes().into_owned()).unwrap();
            let link = entry
                .link_name_bytes()
                .map(|link| String::from_utf8(link.into_owned()).unwrap())
                .unwrap_or_default();
            let kind = entry.header().entry_type();
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
            (name, kind, link, data)
        })
        .collect()
}

/// The security descriptor of the entry `name` in an exported archive.
fn sddl_of(archive: &[u8], name: &str) -> String {
    use base64::Engine as _;
    use winutils_rs::security::SecurityDescriptor;

    let mut tar = tar::Archive::new(archive);
    let mut entries = tar.entries().unwrap().map(Result::unwrap);
    let mut entry = entries
        .find(|entry| *entry.path_bytes() == *name.as_bytes())
        .unwrap();
    let mut records = entry.pax_extensions().unwrap().unwrap();
    let raw = records
        .find_map(|record| {
            let record = record.unwrap();
            (record.key() == Ok("MSWINDOWS.rawsd")).then(|| record.value_bytes().to_vec())
        })
        .unwrap();
    let raw = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .unwrap();
    let descriptor = SecurityDescriptor::from_bytes(&raw).unwrap();
    descriptor.to_sddl().unwrap()
}

#[test]
fn exported_base_layer_imports_again() {
    let build = |b: &mut tar::Builder<Vec<u8>>| {
        entry(b, EntryType::Directory, "Files/", None, b"");
        entry(b, EntryType::Directory, "Files/dir/", None, b"");
        pax(
            b,
            &[
                ("MSWINDOWS.fileattr", "33"), // READONLY | ARCHIVE
                ("LIBARCHIVE.creationtime", "1600000000.5"),
                ("MSWINDOWS.xattr.HCSRSTEST", "dmFsdWU="),
            ],
        );
        entry(b, EntryType::Regular, "Files/dir/a.txt", None, b"hello");
        entry(b, EntryType::Regular, "Files/dir/a.txt:s", None, b"stream");
        entry(
            b,
            EntryType::Link,
            "Files/dir/b.txt",
            Some("Files/dir/a.txt"),
            b"",
        );
        // As older archives have it. The administrators can only read.
        pax(
            b,
            &[("MSWINDOWS.sd", "O:BAG:BAD:P(A;;FA;;;SY)(A;;0x1200a9;;;BA)")],
        );
        entry(b, EntryType::Regular, "Files/dir/empty", None, b"");
        entry(b, EntryType::Symlink, "Files/link", Some("dir/a.txt"), b"");
    };
    let (layer, result) = import("export", build);
    result.unwrap();

    let mut first = Vec::new();
    let exported = layers::export_layer::<&Path>(&layer, &[], &mut first).unwrap();
    println!("{exported:?}");
    assert_eq!(exported.files, 6);
    assert_eq!(exported.bytes, 11);
    assert_eq!(exported.deleted, 0);
    let found = entries(&first);
    for (name, kind, link, data) in &found {
        println!("{kind:?} {name} {link} {}", data.len());
    }
    let find = |name: &str| found.iter().find(|entry| entry.0 == name).unwrap();
    assert_eq!(find("Files/dir/a.txt").3, b"hello");
    assert_eq!(find("Files/dir/a.txt:s").3, b"stream");
    assert_eq!(find("Files/dir/b.txt").1, EntryType::Link);
    assert_eq!(find("Files/dir/b.txt").2, "Files/dir/a.txt");
    assert_eq!(find("Files/link").1, EntryType::Symlink);
    assert_eq!(find("Files/link").2, "dir/a.txt");
    // Read back from the file, so the extended attribute was really set.
    let text = String::from_utf8_lossy(&first);
    assert!(text.contains("MSWINDOWS.xattr.HCSRSTEST=dmFsdWU="));
    assert!(text.contains("MSWINDOWS.fileattr=33"));
    assert!(text.contains("LIBARCHIVE.creationtime=1600000000.5"));
    let sddl = sddl_of(&first, "Files/dir/empty");
    println!("{sddl}");
    assert!(sddl.starts_with("O:BAG:BAD:"), "{sddl}");
    assert!(sddl.contains("(A;;FA;;;SY)(A;;0x1200a9;;;BA)"), "{sddl}");

    // A second trip changes nothing, times and security included.
    let again = temp_dir("export-again").join("layer");
    BaseLayerImport::new()
        .prepare_images(false)
        .import(&again, first.as_slice())
        .unwrap();
    let mut second = Vec::new();
    layers::export_layer::<&Path>(&again, &[], &mut second).unwrap();
    assert_eq!(entries(&second), found);
}

#[test]
fn refuses_what_a_layer_on_a_parent_cannot_have() {
    type Build = fn(&mut tar::Builder<Vec<u8>>);
    let cases: [(&str, Build); 5] = [
        ("no layer has the hard link target", |b| {
            entry(b, EntryType::Link, "Files/a", Some("Files/missing"), b"");
        }),
        ("deletion marker", |b| {
            entry(b, EntryType::Regular, "Files/.wh..wh..opq", None, b"");
        }),
        // It has no name to delete, and must not delete the folder.
        ("deletion marker", |b| {
            entry(b, EntryType::Regular, "Files/.wh.", None, b"");
        }),
        ("can't be deleted", |b| {
            entry(b, EntryType::Regular, "Hives/.wh.System_Delta", None, b"");
        }),
        ("invalid hard link", |b| {
            entry(b, EntryType::Link, "Files/a", Some("Hives/b"), b"");
        }),
    ];
    let dir = temp_dir("refused");
    let parent = dir.join("parent");
    std::fs::create_dir_all(parent.join("Files")).unwrap();
    for (index, (expected, build)) in cases.into_iter().enumerate() {
        let mut builder = tar::Builder::new(Vec::new());
        entry(&mut builder, EntryType::Directory, "Files/", None, b"");
        build(&mut builder);
        let archive = builder.into_inner().unwrap();
        let layer = dir.join(format!("layer{index}"));
        let error = layers::import_layer(&layer, archive.as_slice(), &[&parent]).unwrap_err();
        println!("{error:#}");
        assert!(error.detail().unwrap().contains(expected), "{error:#}");
    }
    // Nothing is left of the staging folders.
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".import-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// HCS has a current folder of its own.
#[test]
fn documents_have_absolute_paths() {
    let data = layers::layer_data(&[r"layers\top", r"C:\layers\base"]).unwrap();
    let paths: Vec<_> = data
        .layers
        .iter()
        .map(|layer| Path::new(&layer.path))
        .collect();
    let top = std::env::current_dir().unwrap().join(r"layers\top");
    assert_eq!(paths, [top.as_path(), Path::new(r"C:\layers\base")]);
}

/// The IDs must be the ones HCS itself makes from the same names.
#[test]
fn layer_ids_match_hcs() {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::core::GUID;

    let dll: Vec<u16> = "vmcompute.dll\0".encode_utf16().collect();
    // SAFETY: `dll` is a NUL-terminated string.
    let module = unsafe { LoadLibraryW(dll.as_ptr()) };
    assert!(!module.is_null(), "vmcompute.dll did not load");
    // SAFETY: the module is loaded, and the name is NUL-terminated.
    let function = unsafe { GetProcAddress(module, c"NameToGuid".as_ptr().cast()) }.unwrap();
    // SAFETY: this is the function's signature, as hcsshim declares it.
    let name_to_guid: unsafe extern "system" fn(*const u16, *mut GUID) -> i32 =
        unsafe { std::mem::transmute(function) };
    for name in ["layer", "0123abcd", "caf\u{e9}"] {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut id = GUID::from_u128(0);
        // SAFETY: `wide` is NUL-terminated and `id` is writable.
        assert_eq!(unsafe { name_to_guid(wide.as_ptr(), &mut id) }, 0);
        let expected = (u128::from(id.data1) << 96)
            | (u128::from(id.data2) << 80)
            | (u128::from(id.data3) << 64)
            | u128::from(u64::from_be_bytes(id.data4));
        let ours = layers::layer_id(&Path::new(r"C:\layers").join(name)).unwrap();
        assert_eq!(ours.to_u128(), expected, "{name}");
    }
}

/// Puts a layer on Nano Server, changes files in a container's sandbox on
/// top of it, and turns the changes into another layer.
fn layers_on_a_parent(dir: &Path, base: &Path) {
    use hcs_rs::storage::Sandbox;

    let system32 = base.join(r"Files\Windows\System32");
    let mut programs: Vec<String> = std::fs::read_dir(&system32)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.to_lowercase().ends_with(".exe"))
        .collect();
    programs.sort();
    let deleted = &programs[0];

    let mut b = tar::Builder::new(Vec::new());
    for folder in ["Files/", "Files/Windows/", "Files/Windows/System32/"] {
        entry(&mut b, EntryType::Directory, folder, None, b"");
    }
    let whiteout = format!("Files/Windows/System32/.wh.{deleted}");
    entry(&mut b, EntryType::Regular, &whiteout, None, b"");
    entry(&mut b, EntryType::Regular, "Files/added.txt", None, b"one");
    entry(&mut b, EntryType::Regular, "Files/gone.txt", None, b"two");
    entry(
        &mut b,
        EntryType::Link,
        "Files/added2.txt",
        Some("Files/added.txt"),
        b"",
    );
    entry(
        &mut b,
        EntryType::Link,
        "Files/linked.dll",
        Some("Files/Windows/System32/ntdll.dll"),
        b"",
    );
    let has_utility_vm = base.join(r"UtilityVM\Files").is_dir();
    if has_utility_vm {
        entry(&mut b, EntryType::Directory, "UtilityVM/", None, b"");
        entry(&mut b, EntryType::Directory, "UtilityVM/Files/", None, b"");
        let name = "UtilityVM/Files/added.txt";
        entry(&mut b, EntryType::Regular, name, None, b"vm");
        // As in Server Core: to a file of this layer, and to one of the base.
        for (name, target) in [
            ("shared.txt", "Files/added.txt"),
            ("shared.dll", "Files/Windows/System32/ntdll.dll"),
        ] {
            let name = format!("UtilityVM/Files/{name}");
            entry(&mut b, EntryType::Link, &name, Some(target), b"");
        }
    }
    let archive = b.into_inner().unwrap();

    let ntdll = std::fs::read(system32.join("ntdll.dll")).unwrap();
    let child = dir.join("child");
    let started = std::time::Instant::now();
    let imported = layers::import_layer(&child, archive.as_slice(), &[base]).unwrap();
    println!("child: {imported:?} in {:?}", started.elapsed());
    assert_eq!(imported.has_utility_vm, has_utility_vm);
    if has_utility_vm {
        let files = child.join(r"UtilityVM\Files");
        assert_eq!(std::fs::read(files.join("added.txt")).unwrap(), b"vm");
        assert!(files.join(r"Windows\System32\ntdll.dll").is_file());
        assert!(!base.join(r"UtilityVM\Files\added.txt").exists());
        assert_eq!(std::fs::read(files.join("shared.txt")).unwrap(), b"one");
        assert!(std::fs::read(files.join("shared.dll")).unwrap() == ntdll);
    }

    let parents = [child.as_path(), base];
    let layer_data = layers::layer_data(&parents).unwrap();
    let sandbox = Sandbox::create(&dir.join("sandbox.vhdx"), base).unwrap();
    let mounted = sandbox.mount(&layer_data).unwrap();
    let root = mounted.path();
    assert_eq!(std::fs::read(root.join("added.txt")).unwrap(), b"one");
    assert_eq!(std::fs::read(root.join("added2.txt")).unwrap(), b"one");
    assert!(std::fs::read(root.join("linked.dll")).unwrap() == ntdll);
    assert!(std::fs::read(root.join(r"Windows\System32\ntdll.dll")).unwrap() == ntdll);
    assert!(!root.join(r"Windows\System32").join(deleted).exists());
    assert!(root.join(r"Windows\System32").join(&programs[1]).exists());

    std::fs::remove_file(root.join("gone.txt")).unwrap();
    std::fs::write(root.join("added.txt"), b"changed").unwrap();
    std::fs::create_dir(root.join("new")).unwrap();
    std::fs::write(root.join(r"new\file.txt"), b"three").unwrap();
    std::fs::write(root.join(r"new\file.txt:s"), b"stream").unwrap();

    mounted.unmount().unwrap();

    let mut changes = Vec::new();
    let exported = layers::export_sandbox(&sandbox, &parents, &mut changes).unwrap();
    println!("sandbox: {exported:?}");
    let found = entries(&changes);
    for (name, kind, link, data) in found.iter().take(100) {
        println!("{kind:?} {name} {link} {}", data.len());
    }
    // Only the changes, not the parents' files.
    assert!(exported.files < 100, "{exported:?}");
    assert!(!found.iter().any(|entry| entry.0.ends_with("ntdll.dll")));
    let find = |name: &str| {
        let entry = found.iter().find(|entry| entry.0 == name);
        entry.unwrap_or_else(|| panic!("no {name}"))
    };
    assert_eq!(find("Files/added.txt").3, b"changed");
    assert_eq!(find("Files/new/file.txt").3, b"three");
    assert_eq!(find("Files/new/file.txt:s").3, b"stream");
    assert_eq!(find("Files/new").1, EntryType::Directory);
    find("Files/.wh.gone.txt");
    assert!(exported.deleted >= 1);

    let committed = dir.join("committed");
    let imported = layers::import_layer(&committed, changes.as_slice(), &parents).unwrap();
    println!("committed: {imported:?}");
    let parents = [committed.as_path(), &child, base];
    let layer_data = layers::layer_data(&parents).unwrap();
    let sandbox = Sandbox::create(&dir.join("sandbox2.vhdx"), base).unwrap();
    let mounted = sandbox.mount(&layer_data).unwrap();
    let root = mounted.path();
    assert_eq!(std::fs::read(root.join("added.txt")).unwrap(), b"changed");
    let new = root.join(r"new\file.txt");
    assert_eq!(std::fs::read(&new).unwrap(), b"three");
    let stream = std::fs::read(root.join(r"new\file.txt:s")).unwrap();
    assert_eq!(stream, b"stream");
    assert!(!root.join("gone.txt").exists());
    assert!(root.join(r"Windows\System32\ntdll.dll").exists());
    mounted.unmount().unwrap();

    // The layer itself exports with the same files and deletions.
    let mut archive = Vec::new();
    let exported = layers::export_layer(&committed, &parents[1..], &mut archive).unwrap();
    println!("committed again: {exported:?}");
    let names = |entries: &[(String, EntryType, String, Vec<u8>)]| {
        let mut names: Vec<_> = entries.iter().map(|entry| entry.0.clone()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&entries(&archive)), names(&found));

    let _ = hcs_rs::storage::remove_image(&committed);
    let _ = hcs_rs::storage::remove_image(&child);
}

/// Imports Nano Server's base layer, sets up its container base image, and
/// builds layers on top of it.
#[test]
fn imports_nanoserver() {
    let base = nanoserver()
        .layers()
        .next()
        .expect("Nano Server has a layer");
    let archive = base.open().unwrap();

    let dir = temp_dir("nanoserver");
    let layer = dir.join("layer");
    let started = std::time::Instant::now();
    let imported = layers::import_base_layer(&layer, archive).unwrap();
    println!("{imported:?} in {:?}", started.elapsed());
    assert!(imported.files > 1000);
    assert!(layer.join(r"Files\Windows\System32\ntdll.dll").is_file());
    assert!(layer.join(hcs_rs::storage::CONTAINER_BASE_VHD).is_file());
    assert!(layer.join(hcs_rs::storage::CONTAINER_SCRATCH_VHD).is_file());
    assert!(hcs_rs::storage::is_base_layer(&layer));

    layers_on_a_parent(&dir, &layer);

    let _ = hcs_rs::storage::remove_image(&layer);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_store_shares_layers() {
    use hcs_rs::layers::{LayerStore, chain_id};

    let dir = temp_dir("store");
    let store = LayerStore::open(&dir.join("layers")).unwrap();
    let nano = nanoserver().layers().next().unwrap();
    let diff_id = nano.diff_id().to_string();

    // Two imports at once: one does the work, the other waits for it.
    let (base, other) = std::thread::scope(|scope| {
        let import = || {
            let started = std::time::Instant::now();
            let layer = store.import(&diff_id, None, nano.open().unwrap());
            println!("base in {:?}", started.elapsed());
            layer
        };
        let other = scope.spawn(import);
        (import().unwrap(), other.join().unwrap().unwrap())
    });
    assert_eq!(base, other);
    assert_eq!(base.chain_id(), nano.chain_id().to_string());
    assert_eq!(base.parent_chain_id(), None);
    // The archive isn't read when the layer is there.
    let again = store.import(&diff_id, None, b"not a tar".as_slice());
    assert_eq!(again.unwrap(), base);

    // Content that isn't what the diff ID says leaves nothing behind.
    let mut b = tar::Builder::new(Vec::new());
    entry(&mut b, EntryType::Directory, "Files/", None, b"");
    entry(&mut b, EntryType::Regular, "Files/a.txt", None, b"a");
    let archive = b.into_inner().unwrap();
    let error = store
        .import(&diff_id, Some(&base), archive.as_slice())
        .unwrap_err();
    println!("{error:#}");
    assert!(error.detail().unwrap().contains("digest"), "{error:#}");
    let refused = chain_id(&diff_id, Some(base.chain_id())).unwrap();
    assert_eq!(store.get(&refused).unwrap(), None);
    assert!(!store.root().join(&refused["sha256:".len()..]).exists());

    // A container's changes become a layer.
    let sandbox = base.create_sandbox(&dir.join("one.vhdx")).unwrap();
    let mounted = sandbox.mount(&base.layer_data().unwrap()).unwrap();
    std::fs::write(mounted.path().join("new.txt"), b"new").unwrap();
    mounted.unmount().unwrap();
    let top = store.commit(&sandbox, &base).unwrap();
    println!("{} on {:?}", top.chain_id(), top.parent_chain_id());
    assert_eq!(top.parent_chain_id(), Some(base.chain_id()));
    let expected = chain_id(top.diff_id(), Some(base.chain_id())).unwrap();
    assert_eq!(top.chain_id(), expected);
    assert_eq!(top.paths(), [top.path(), base.path()]);

    let two = top.create_sandbox(&dir.join("two.vhdx")).unwrap();
    let mounted = two.mount(&top.layer_data().unwrap()).unwrap();
    let new = std::fs::read(mounted.path().join("new.txt")).unwrap();
    assert_eq!(new, b"new");
    mounted.unmount().unwrap();

    // A new handle sees the same layers.
    let store = LayerStore::open(store.root()).unwrap();
    assert_eq!(store.get(top.chain_id()).unwrap().as_ref(), Some(&top));
    assert_eq!(store.list().unwrap().len(), 2);

    let error = store.remove(&base).unwrap_err();
    assert!(error.detail().unwrap().contains(top.chain_id()));
    std::fs::remove_file(two.vhd()).unwrap();
    std::fs::remove_file(sandbox.vhd()).unwrap();
    store.remove(&top).unwrap();
    store.remove(&base).unwrap();
    assert!(store.list().unwrap().is_empty());
    let left: Vec<_> = std::fs::read_dir(store.root())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".lock"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
