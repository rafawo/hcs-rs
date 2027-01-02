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
#[cfg(feature = "dkreg")]
#[path = "common/registry.rs"]
mod registry;

use std::collections::HashMap;
use std::io::{self, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use common::{kept_dir, nanoserver, temp_dir};
use hcs_rs::codes;
use hcs_rs::layers::{self, LayerImport};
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

fn archive(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    builder.into_inner().unwrap()
}

fn import(
    name: &str,
    build: impl FnOnce(&mut tar::Builder<Vec<u8>>),
) -> (PathBuf, hcs_rs::Result<layers::ImportedLayer>) {
    let archive = archive(build);
    let layer = temp_dir(name).join("layer");
    let result = LayerImport::new()
        .prepare_images(false)
        .import_base(&layer, archive.as_slice());
    (layer, result)
}

#[test]
fn imports_metadata_streams_and_links() {
    let (layer, result) = import("synthetic", |b| {
        entry(b, EntryType::Directory, "./", None, b"");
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
        // NO_SCRUB_DATA | ENCRYPTED | ARCHIVE
        pax(b, &[("MSWINDOWS.fileattr", "147488")]);
        entry(b, EntryType::Regular, "Files/unusual", None, b"");
    });
    let imported = result.unwrap();
    println!("{imported:?}");
    assert_eq!(imported.files, 6);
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
    let unusual = std::fs::metadata(layer.join(r"Files\unusual")).unwrap();
    println!("{:#x}", unusual.file_attributes());
    assert_eq!(unusual.file_attributes() & 0x4000, 0, "it is encrypted");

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

/// HCS might follow them when it sets up the layer, or starts a container on it.
#[test]
fn refuses_links_to_the_registry_and_the_boot_configuration() {
    let folders = |b: &mut tar::Builder<Vec<u8>>, name: &str| {
        for (end, _) in name.match_indices('/') {
            entry(b, EntryType::Directory, &name[..=end], None, b"");
        }
    };
    let symlink = |b: &mut tar::Builder<Vec<u8>>, name: &str, attributes: &str| {
        folders(b, name);
        pax(b, &[("MSWINDOWS.fileattr", attributes)]);
        entry(b, EntryType::Symlink, name, Some("C:/Windows"), b"");
    };
    // A hard link to a symbolic one is one, too.
    let hard_link = |b: &mut tar::Builder<Vec<u8>>, name: &str| {
        folders(b, name);
        symlink(b, "UtilityVM/link", "1024");
        entry(b, EntryType::Link, name, Some("UtilityVM/link"), b"");
    };
    let check = |result: hcs_rs::Result<layers::ImportedLayer>| {
        let error = result.unwrap_err();
        println!("{error:#}");
        assert!(error.detail().unwrap().contains("is a link"), "{error:#}");
    };
    for (name, attributes) in [
        ("Hives/System_Delta", "1024"), // REPARSE_POINT
        ("Hives", "1040"),              // DIRECTORY too
        ("Files/Windows/System32/config/SYSTEM", "1024"),
        ("UtilityVM/Files/EFI", "1040"),
        ("UtilityVM/Files/EFI/Microsoft/Boot/BCD", "1024"),
    ] {
        check(import("link-for-hcs", |b| symlink(b, name, attributes)).1);
    }
    check(import("link-for-hcs", |b| hard_link(b, "Hives/SAM_BASE")).1);

    #[cfg(feature = "cimfs")]
    {
        let images = temp_dir("links-in-cimfs");
        let hive = "Files/windows/system32/config/SAM";
        for layer in [
            archive(|b| symlink(b, "Hives/SAM_BASE", "1024")),
            archive(|b| hard_link(b, "Hives/SAM_BASE")),
            archive(|b| symlink(b, hive, "1024")),
            archive(|b| hard_link(b, hive)),
        ] {
            let layer = layer.as_slice();
            check(layers::cim::import_layer(&images, "layer.cim", None, layer));
        }
        std::fs::remove_dir_all(&images).unwrap();
    }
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
    gz.write_all(&archive).unwrap();
    let gz = gz.finish().unwrap();

    let layer = temp_dir("gzip").join("layer");
    LayerImport::new()
        .prepare_images(false)
        .import_base(&layer, gz.as_slice())
        .unwrap();
    assert_eq!(
        std::fs::read(layer.join(r"Files\z.txt")).unwrap(),
        b"zipped"
    );
}

/// An archive that looks who has access to what HCS exports next to a sandbox in
/// `folder`.
struct Watched<'a> {
    archive: Vec<u8>,
    folder: &'a Path,
    access: String,
}

impl Write for Watched<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.access.is_empty() {
            let mut files = std::fs::read_dir(self.folder)?.map(|file| file.unwrap().path());
            let exported = files.find(|path| path.display().to_string().contains(".export-"));
            let mut command = std::process::Command::new("icacls");
            let output = command.arg(exported.unwrap()).arg("/t").output()?;
            self.access = String::from_utf8_lossy(&output.stdout).into_owned();
        }
        self.archive.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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

/// The PAX records of the entry `name` in an exported archive.
fn records_of(archive: &[u8], name: &str) -> HashMap<String, String> {
    let mut tar = tar::Archive::new(archive);
    let mut entries = tar.entries().unwrap().map(Result::unwrap);
    let mut entry = entries
        .find(|entry| *entry.path_bytes() == *name.as_bytes())
        .unwrap();
    let records = entry.pax_extensions().unwrap().into_iter().flatten();
    records
        .map(|record| {
            let record = record.unwrap();
            let (key, value) = (record.key().unwrap(), record.value().unwrap());
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

/// The security descriptor of the entry `name` in an exported archive.
fn sddl_of(archive: &[u8], name: &str) -> String {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use winutils_rs::security::SecurityDescriptor;

    let raw = &records_of(archive, name)["MSWINDOWS.rawsd"];
    let descriptor = SecurityDescriptor::from_bytes(&STANDARD.decode(raw).unwrap());
    descriptor.unwrap().to_sddl().unwrap()
}

#[test]
fn exported_base_layer_imports_again() {
    let build = |b: &mut tar::Builder<Vec<u8>>| {
        // Older archives have it in SDDL.
        let sddl = ("MSWINDOWS.sd", "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)");
        pax(b, &[sddl]);
        entry(b, EntryType::Directory, "Files/", None, b"");
        pax(b, &[sddl]);
        entry(b, EntryType::Directory, "Files/dir/", None, b"");
        pax(
            b,
            &[
                sddl,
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
        // The administrators can only read.
        pax(
            b,
            &[("MSWINDOWS.sd", "O:BAG:BAD:P(A;;FA;;;SY)(A;;0x1200a9;;;BA)")],
        );
        entry(b, EntryType::Regular, "Files/dir/empty", None, b"");
        pax(b, &[sddl]);
        entry(b, EntryType::Symlink, "Files/link", Some("dir/a.txt"), b"");
    };
    let (layer, result) = import("export", build);
    result.unwrap();

    let mut first = Vec::new();
    let exported = layers::export_base_layer(&layer, &mut first).unwrap();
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

    // A second trip changes nothing, security and most times included.
    let again = temp_dir("export-again").join("layer");
    LayerImport::new()
        .prepare_images(false)
        .import_base(&again, first.as_slice())
        .unwrap();
    let mut second = Vec::new();
    layers::export_base_layer(&again, &mut second).unwrap();
    assert_eq!(entries(&second), found);
    for (name, ..) in &found {
        let [first, second] = [&first, &second].map(|archive| {
            let mut records = records_of(archive, name);
            // Reading a file and giving it another name change these.
            records.retain(|key, _| !["atime", "ctime"].contains(&key.as_str()));
            records
        });
        assert_eq!(first, second, "{name}");
    }
}

/// A buffered writer only notices it when it's flushed.
#[test]
fn a_full_disk_is_an_error() {
    struct Full;

    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let (layer, result) = import("full", |b| {
        entry(b, EntryType::Directory, "Files/", None, b"");
    });
    result.unwrap();
    let archive = io::BufWriter::with_capacity(1 << 20, Full);
    let error = layers::export_base_layer(&layer, archive).unwrap_err();
    assert_eq!(error.code(), codes::ERROR_DISK_FULL, "{error:#}");
}

#[test]
fn refuses_what_a_layer_on_a_parent_cannot_have() {
    type Build = fn(&mut tar::Builder<Vec<u8>>);
    let cases: [(&str, Build); 7] = [
        ("not a Windows layer", |b| {
            entry(b, EntryType::Regular, "etc/passwd", None, b"");
        }),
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
        ("add a folder in its place", |b| {
            entry(b, EntryType::Regular, "Files/.wh.a", None, b"");
            entry(b, EntryType::Directory, "Files/a/", None, b"");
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
        let error = layers::import_layer(&layer, &[&parent], archive.as_slice()).unwrap_err();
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

#[test]
fn only_a_base_layer_has_no_parents() {
    let layer = Path::new(r"C:\layers\base");
    let none: [&Path; 0] = [];
    for error in [
        layers::import_layer(layer, &none, io::empty()).unwrap_err(),
        layers::export_layer(layer, &none, io::sink()).unwrap_err(),
    ] {
        assert!(error.detail().unwrap().contains("_base_layer"), "{error:#}");
    }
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
    for name in ["layer", "0123abcd", "caf\u{e9}", "Layer", "CAF\u{c9}"] {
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

    let programs_in = |folder: &Path| {
        let names = std::fs::read_dir(folder).unwrap();
        let mut programs: Vec<_> = names
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.to_lowercase().ends_with(".exe"))
            .collect();
        programs.sort();
        programs
    };
    let system32 = base.join(r"Files\Windows\System32");
    let programs = programs_in(&system32);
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
    let vm_system32 = Path::new(r"UtilityVM\Files\Windows\System32");
    let mut vm_programs = Vec::new();
    if has_utility_vm {
        for folder in ["", "Files/", "Files/Windows/", "Files/Windows/System32/"] {
            let name = format!("UtilityVM/{folder}");
            entry(&mut b, EntryType::Directory, &name, None, b"");
        }
        let name = "UtilityVM/Files/added.txt";
        entry(&mut b, EntryType::Regular, name, None, b"vm");
        vm_programs = programs_in(&base.join(vm_system32));
        for name in [&format!(".wh.{}", vm_programs[0]), &vm_programs[1]] {
            let name = format!("UtilityVM/Files/Windows/System32/{name}");
            entry(&mut b, EntryType::Regular, &name, None, b"replaced");
        }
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
    let imported = layers::import_layer(&child, &[base], archive.as_slice()).unwrap();
    println!("child: {imported:?} in {:?}", started.elapsed());
    assert_eq!(imported.has_utility_vm, has_utility_vm);
    if has_utility_vm {
        let files = child.join(r"UtilityVM\Files");
        assert_eq!(std::fs::read(files.join("added.txt")).unwrap(), b"vm");
        assert!(files.join(r"Windows\System32\ntdll.dll").is_file());
        assert!(!base.join(r"UtilityVM\Files\added.txt").exists());
        // The layer shares the other files with its parent, which keeps these.
        let program = |layer: &Path, index: usize| {
            std::fs::read(layer.join(vm_system32).join(&vm_programs[index])).ok()
        };
        assert_eq!(program(&child, 0), None);
        assert_eq!(program(&child, 1).as_deref(), Some(b"replaced".as_slice()));
        for index in [0, 1] {
            assert!(program(base, index).unwrap().starts_with(b"MZ"));
        }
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

    let mut changes = Watched {
        archive: Vec::new(),
        folder: dir,
        access: String::new(),
    };
    let exported = layers::export_sandbox(&sandbox, &parents, &mut changes).unwrap();
    println!("sandbox: {exported:?}");
    // As for the sandbox itself, nobody else has access to its files meanwhile.
    let access = changes.access;
    let count = |account: &str| access.matches(&format!("{account}:(")).count();
    let owner = "OWNER RIGHTS";
    let allowed = [r"NT AUTHORITY\SYSTEM", r"BUILTIN\Administrators", owner].map(count);
    assert!(allowed[0] > 0, "{access}");
    assert_eq!(count(""), allowed.iter().sum::<usize>(), "{access}");
    let changes = changes.archive;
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
    let imported = layers::import_layer(&committed, &parents, changes.as_slice()).unwrap();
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

    // The utility VM image doesn't get lost without an error.
    if has_utility_vm {
        let mut b = tar::Builder::new(Vec::new());
        entry(&mut b, EntryType::Directory, "Files/", None, b"");
        for (name, kind, _, data) in &found {
            if name.starts_with("Hives") {
                entry(&mut b, *kind, name, None, data);
            }
        }
        for folder in ["UtilityVM/", "UtilityVM/Files/"] {
            entry(&mut b, EntryType::Directory, folder, None, b"");
        }
        let name = "UtilityVM/Files/added.txt";
        entry(&mut b, EntryType::Regular, name, None, b"vm");
        let archive = b.into_inner().unwrap();
        let with_image = dir.join("with-image");
        layers::import_layer(&with_image, &[base], archive.as_slice()).unwrap();
        assert_not_exported(&with_image, base, "utility VM image");
        hcs_rs::storage::remove_image(&with_image).unwrap();
    }

    let _ = hcs_rs::storage::remove_image(&committed);
    let _ = hcs_rs::storage::remove_image(&child);
}

/// HCS doesn't export `layer`, and the error says `why`.
fn assert_not_exported(layer: &Path, base: &Path, why: &str) {
    let error = layers::export_layer(layer, &[base], io::sink()).unwrap_err();
    assert_eq!(error.code(), codes::ERROR_NOT_SUPPORTED, "{error:#}");
    assert!(error.detail().unwrap().contains(why), "{error:#}");
}

/// Puts links to folders, and a file with all kinds of metadata, on Nano Server.
/// A container adds to the file and makes a link of its own.
fn links_and_metadata(dir: &Path, base: &Path) {
    use hcs_rs::storage::Sandbox;

    let mut b = tar::Builder::new(Vec::new());
    entry(&mut b, EntryType::Directory, "Files/", None, b"");
    let folder = ("MSWINDOWS.fileattr", "1040"); // DIRECTORY | REPARSE_POINT
    let junction = ("MSWINDOWS.mountpoint", "1");
    for (name, target, records) in [
        ("Files/link", "Windows/System32", [folder].as_slice()),
        ("Files/junction", "C:/nowhere", &[folder, junction]),
    ] {
        pax(&mut b, records);
        entry(&mut b, EntryType::Symlink, name, Some(target), b"");
    }
    let access = "(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)";
    pax(
        &mut b,
        &[
            ("MSWINDOWS.fileattr", "34"), // HIDDEN | ARCHIVE
            ("MSWINDOWS.sd", &format!("O:BAG:BAD:P{access}")),
        ],
    );
    entry(&mut b, EntryType::Regular, "Files/a.txt", None, b"data");
    entry(&mut b, EntryType::Regular, "Files/a.txt:s", None, b"stream");
    let archive = b.into_inner().unwrap();
    let parent = dir.join("metadata");
    layers::import_layer(&parent, &[base], archive.as_slice()).unwrap();

    let parents = [parent.as_path(), base];
    let sandbox = Sandbox::create(&dir.join("metadata.vhdx"), base).unwrap();
    let mounted = sandbox
        .mount(&layers::layer_data(&parents).unwrap())
        .unwrap();
    let root = mounted.path();
    let target = |link| std::fs::read_link(root.join(link)).unwrap();
    assert_eq!(target("link"), Path::new(r"Windows\System32"));
    assert!(root.join(r"link\ntdll.dll").is_file());
    assert_eq!(target("junction"), Path::new(r"C:\nowhere"));
    let stream = std::fs::read(root.join("a.txt:s")).unwrap();
    assert_eq!(stream, b"stream");

    let file = std::fs::File::options()
        .append(true)
        .open(root.join("a.txt"));
    file.unwrap().write_all(b"!").unwrap();
    std::os::windows::fs::symlink_dir("Windows", root.join("made")).unwrap();
    mounted.unmount().unwrap();

    let mut changes = Vec::new();
    layers::export_sandbox(&sandbox, &parents, &mut changes).unwrap();
    let found = entries(&changes);
    for (name, kind, link, _) in found.iter().take(100) {
        println!("{kind:?} {name} {link}");
    }
    let find = |name: &str| found.iter().find(|entry| entry.0 == name).unwrap();
    assert_eq!(find("Files/a.txt").3, b"data!");
    assert_eq!(find("Files/a.txt:s").3, b"stream");
    let sddl = sddl_of(&changes, "Files/a.txt");
    assert!(sddl.contains(access), "{sddl}");
    assert_eq!(find("Files/made").1, EntryType::Symlink);
    assert_eq!(find("Files/made").2, "Windows");
    for (name, attribute) in [("Files/a.txt", 0x2), ("Files/made", 0x10)] {
        let attributes = &records_of(&changes, name)["MSWINDOWS.fileattr"];
        let attributes: u32 = attributes.parse().unwrap();
        assert_ne!(attributes & attribute, 0, "{name}: {attributes:#x}");
    }

    let _ = hcs_rs::storage::remove_image(&parent);
}

/// Commits a container that deleted files of a layer below it.
fn deletions_in_a_container(dir: &Path, base: &Path) {
    use hcs_rs::storage::Sandbox;

    let mut b = tar::Builder::new(Vec::new());
    for folder in ["", "gone/", "gone/sub/", "again/", "kept/", "$Recycle.Bin/"] {
        let name = format!("Files/{folder}");
        entry(&mut b, EntryType::Directory, &name, None, b"");
    }
    for file in [
        "gone/a.txt",
        "gone/sub/b.txt",
        "again/old.txt",
        "kept/c.txt",
        "kept/d.txt",
        "$Recycle.Bin/e.txt",
    ] {
        let name = format!("Files/{file}");
        entry(&mut b, EntryType::Regular, &name, None, b"old");
    }
    let archive = b.into_inner().unwrap();
    let parent = dir.join("before-deletions");
    layers::import_layer(&parent, &[base], archive.as_slice()).unwrap();
    // The archive has none.
    assert_not_exported(&parent, base, "registry hives");

    let parents = [parent.as_path(), base];
    let sandbox = Sandbox::create(&dir.join("deletions.vhdx"), base).unwrap();
    let mounted = sandbox
        .mount(&layers::layer_data(&parents).unwrap())
        .unwrap();
    let root = mounted.path();
    std::fs::remove_dir_all(root.join("gone")).unwrap();
    std::fs::remove_dir_all(root.join("again")).unwrap();
    std::fs::create_dir(root.join("again")).unwrap();
    std::fs::write(root.join(r"again\new.txt"), b"new").unwrap();
    std::fs::remove_file(root.join(r"kept\c.txt")).unwrap();
    std::fs::remove_file(root.join(r"$Recycle.Bin\e.txt")).unwrap();
    mounted.unmount().unwrap();

    let mut changes = Vec::new();
    let exported = layers::export_sandbox(&sandbox, &parents, &mut changes).unwrap();
    println!("{exported:?}");
    for (name, kind, ..) in entries(&changes).iter().take(100) {
        println!("{kind:?} {name}");
    }
    let committed = dir.join("after-deletions");
    layers::import_layer(&committed, &parents, changes.as_slice()).unwrap();

    let layers = [committed.as_path(), &parent, base];
    let sandbox = Sandbox::create(&dir.join("after-deletions.vhdx"), base).unwrap();
    let mounted = sandbox
        .mount(&layers::layer_data(&layers).unwrap())
        .unwrap();
    let files = ["gone", r"again\old.txt", r"again\new.txt", r"kept\c.txt"];
    let exist = files.map(|file| mounted.path().join(file).exists());
    assert_eq!(exist, [false, false, true, false], "{files:?}");
    assert!(mounted.path().join(r"kept\d.txt").exists());
    mounted.unmount().unwrap();

    // A file that replaces a deleted one, in either order.
    let mut b = tar::Builder::new(Vec::new());
    for folder in ["Files/", "Files/kept/"] {
        entry(&mut b, EntryType::Directory, folder, None, b"");
    }
    for name in [".wh.c.txt", "c.txt", "d.txt", ".wh.d.txt"] {
        let name = format!("Files/kept/{name}");
        entry(&mut b, EntryType::Regular, &name, None, b"replaced");
    }
    let archive = b.into_inner().unwrap();
    let replaced = dir.join("replaced");
    layers::import_layer(&replaced, &parents, archive.as_slice()).unwrap();
    for name in ["c.txt", "d.txt"] {
        let file = replaced.join(r"Files\kept").join(name);
        assert_eq!(std::fs::read(file).unwrap(), b"replaced", "{name}");
    }

    for layer in [&replaced, &committed, &parent] {
        let _ = hcs_rs::storage::remove_image(layer);
    }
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

    layers_on_a_parent(&dir, &layer);
    links_and_metadata(&dir, &layer);
    deletions_in_a_container(&dir, &layer);

    let _ = hcs_rs::storage::remove_image(&layer);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_administrators_have_access_to_new_folders() {
    use hcs_rs::layers::LayerStore;
    use hcs_rs::storage::Sandbox;

    let dir = temp_dir("store-access");
    // In SDDL, which is the same in every language.
    let access_list = |folder: &Path| {
        let saved = dir.join("access.txt");
        let mut icacls = std::process::Command::new("icacls");
        let output = icacls.arg(folder).arg("/save").arg(&saved).output();
        assert!(output.unwrap().status.success());
        let text = std::fs::read(&saved).unwrap();
        let text: Vec<_> = text
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect();
        let text = String::from_utf16(&text).unwrap();
        println!("{text}");
        text.lines().nth(1).unwrap().to_owned()
    };

    let root = dir.join("new").join("layers");
    LayerStore::open(&root).unwrap();
    let disks = dir.join("disks");
    Sandbox::create_blank(&disks.join("one.vhdx"), 1 << 30).unwrap();
    for folder in [root.as_path(), root.parent().unwrap(), &disks] {
        let list = access_list(folder);
        // Nothing comes from the folder above.
        assert!(list.starts_with("D:P"), "{list}");
        // OW is the owner, who may be a Hyper-V administrator.
        for who in ["SY", "BA", "OW"] {
            assert!(list.contains(&format!("(A;OICI;FA;;;{who})")), "{list}");
        }
        assert_eq!(list.matches('(').count(), 3, "{list}");
    }

    // A folder that exists keeps its list.
    let before = access_list(&dir);
    LayerStore::open(&dir).unwrap();
    Sandbox::create_blank(&dir.join("one.vhdx"), 1 << 30).unwrap();
    assert_eq!(access_list(&dir), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Pulls an image of Nano Server and three layers on it. One of them is there
/// twice, and one is what a container changed.
#[cfg(feature = "dkreg")]
fn pulls_several_layers(dir: &Path, store: &layers::LayerStore, base: &layers::StoredLayer) {
    use std::ops::ControlFlow;

    use dkreg::{Digest, ImageStore};
    use hcs_rs::layers::PullOptions;
    use serde_json::json;

    let mut b = tar::Builder::new(Vec::new());
    entry(&mut b, EntryType::Directory, "Files/", None, b"");
    entry(&mut b, EntryType::Regular, "Files/one.txt", None, b"one");
    let one = b.into_inner().unwrap();
    let diff_id = Digest::of(&one).to_string();
    let layer = store.import(&diff_id, Some(base), one.as_slice());
    let layer = layer.unwrap();
    let sandbox = layer.create_sandbox(&dir.join("changes.vhdx")).unwrap();
    let mounted = sandbox.mount(&layer.layer_data().unwrap()).unwrap();
    std::fs::remove_file(mounted.path().join("one.txt")).unwrap();
    std::fs::write(mounted.path().join("two.txt"), b"two").unwrap();
    mounted.unmount().unwrap();
    let mut two = Vec::new();
    layers::export_sandbox(&sandbox, &layer.paths(), &mut two).unwrap();
    std::fs::remove_file(sandbox.vhd()).unwrap();
    store.remove(&layer).unwrap();

    let nano: &dkreg::Image = nanoserver();
    let mut image_layers = nano.manifest().layers.clone();
    let mut diff_ids = nano.config().rootfs.diff_ids.clone();
    let registry = registry::Registry::start();
    for archive in [&one, &two, &one] {
        let layer = registry.add("application/vnd.oci.image.layer.v1.tar", archive);
        diff_ids.push(layer.digest);
        image_layers.push(layer);
    }
    let mut config = serde_json::to_value(&nano.config().platform).unwrap();
    config["rootfs"] = json!({"type": "layers", "diff_ids": diff_ids});
    let name = registry.add_image("several", &config, &image_layers);

    // The registry doesn't have Nano Server's layer, but the store does.
    let client = registry.client();
    let downloads = ImageStore::open(dir.join("downloads")).unwrap();
    let mut unpacked = Vec::new();
    let options = PullOptions::new().progress(|layer, _| {
        unpacked.push(layer.chain_id().to_string());
        ControlFlow::Continue(())
    });
    let pulled = store.pull_with(client.pull(&name), &downloads, options);
    let pulled = pulled.unwrap();
    unpacked.dedup();
    assert_eq!(unpacked.len(), 3);
    assert_eq!(pulled.config, config);
    assert_eq!(pulled.image.manifest().layers, image_layers);
    assert_eq!(pulled.layer.paths().len(), image_layers.len());
    for layer in downloads.images().unwrap()[0].layers() {
        assert!(!layer.is_stored().unwrap(), "{}", layer.digest());
    }

    let mut layer = pulled.layer;
    let sandbox = layer.create_sandbox(&dir.join("pulled.vhdx")).unwrap();
    let mounted = sandbox.mount(&layer.layer_data().unwrap()).unwrap();
    for name in ["one", "two"] {
        let file = mounted.path().join(name).with_extension("txt");
        assert_eq!(std::fs::read(file).unwrap(), name.as_bytes());
    }
    mounted.unmount().unwrap();
    std::fs::remove_file(sandbox.vhd()).unwrap();

    while layer != *base {
        let below = store.get(layer.parent_chain_id().unwrap());
        store.remove(&layer).unwrap();
        layer = below.unwrap().unwrap();
    }
}

#[test]
fn layer_store_shares_layers() {
    use hcs_rs::layers::{LayerStore, chain_id};
    use hcs_rs::storage::create_utility_vm_scratch;

    layers::check_can_import().unwrap();
    let dir = temp_dir("store");
    let store = LayerStore::open(&dir.join("layers")).unwrap();
    let sizes = LayerImport::new()
        .container_vhd_size(30 << 30)
        .utility_vm_vhd_size(20 << 30);
    let store = store.with_import_options(sizes);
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
    assert!(store.leftovers().unwrap().is_empty());

    // Neither does an import that the archive's reader stops.
    struct Stop;
    impl io::Read for Stop {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(hcs_rs::Error::new(codes::ERROR_CANCELLED).into())
        }
    }
    let error = store
        .import(
            &diff_id,
            Some(&base),
            io::Read::chain(&archive[..1024], Stop),
        )
        .unwrap_err();
    println!("{error:#}");
    assert_eq!(error.code(), codes::ERROR_CANCELLED);
    assert!(store.leftovers().unwrap().is_empty());

    // A layer in use stays as it is.
    let sandbox = base.create_sandbox(&dir.join("one.vhdx")).unwrap();
    let vm_disk = dir.join("vm.vhdx");
    create_utility_vm_scratch(&vm_disk, &base.utility_vm().unwrap()).unwrap();
    for (disk, size) in [(sandbox.vhd(), 30), (&vm_disk, 20)] {
        let disk = virtdisk_rs::VirtualDisk::open(disk).open().unwrap();
        assert_eq!(disk.size().unwrap().virtual_size, size << 30);
    }
    std::fs::remove_file(&vm_disk).unwrap();
    let mounted = sandbox.mount(&base.layer_data().unwrap()).unwrap();
    let error = store.remove(&base).unwrap_err();
    println!("{error:#}");
    assert_eq!(error.code(), codes::ERROR_ACCESS_DENIED);
    assert_eq!(store.get(base.chain_id()).unwrap().as_ref(), Some(&base));

    // A container's changes become a layer, also if a program with this ID was
    // killed while it did the same.
    std::fs::write(mounted.path().join("new.txt"), b"new").unwrap();
    mounted.unmount().unwrap();
    let old = format!("commit-{}-0.tar", std::process::id());
    let old = store.root().join(old);
    std::fs::write(&old, vec![1; 1 << 20]).unwrap();
    let top = store.commit(&sandbox, &base).unwrap();
    assert!(!old.exists());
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

    // A sandbox that was never mounted has no changes, but makes a layer.
    let unused = base.create_sandbox(&dir.join("unused.vhdx")).unwrap();
    let same = store.commit(&unused, &base).unwrap();
    assert_eq!(same.parent_chain_id(), Some(base.chain_id()));
    store.remove(&same).unwrap();

    #[cfg(feature = "dkreg")]
    pulls_several_layers(&dir, &store, &base);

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

/// The tests keep Nano Server for the next run. Windows owns most of its files,
/// so this is how to get rid of them.
#[test]
#[ignore = "the next run has to download Nano Server again"]
fn deletes_what_the_tests_keep() {
    use hcs_rs::layers::LayerStore;

    let store = LayerStore::open(&kept_dir().join("layers")).unwrap();
    for layer in store.list().unwrap() {
        println!("{}", layer.chain_id());
        store.remove(&layer).unwrap();
    }
    for chain_id in store.leftovers().unwrap() {
        store.remove_leftovers(&chain_id).unwrap();
    }
    std::fs::remove_dir_all(kept_dir()).unwrap();
}
