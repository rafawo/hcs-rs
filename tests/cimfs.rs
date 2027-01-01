// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Writes and mounts CimFS images, and runs containers from them.

#![cfg(all(windows, feature = "cimfs", feature = "containers"))]

mod common;

use std::fs::File;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{nanoserver, temp_dir};
use hcs_rs::cimfs::{
    BlockImage, FileMetadata, ImageWriter, MountOptions, MountedImage, remove_image,
};
use hcs_rs::container::Container;
use hcs_rs::layers::{self, LayerStore, cim};
use hcs_rs::storage::Sandbox;
use winutils_rs::guid::Guid;

fn add(image: &mut ImageWriter, path: &str, contents: &str, metadata: &FileMetadata) {
    image
        .add_file(path, contents.len() as u64, metadata)
        .unwrap();
    image.write_all(contents.as_bytes()).unwrap();
}

#[test]
fn writes_forks_and_mounts_images() {
    let folder = temp_dir("cimfs");
    let plain = FileMetadata::default();
    let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let old = FileMetadata {
        last_write_time: Some(time),
        ..FileMetadata::default()
    };

    let mut image = ImageWriter::create(&folder, "base.cim").unwrap();
    image.add_directory("docs", &plain).unwrap();
    add(&mut image, "docs/old.txt", "old", &old);
    // Only the stream of this file is read, since Windows mixes them up.
    add(&mut image, "docs/noted.txt", "contents", &plain);
    image
        .add_alternate_stream("docs/noted.txt:note", 4)
        .unwrap();
    image.write_all(b"note").unwrap();
    add(&mut image, "docs/gone.txt", "gone", &plain);
    add(&mut image, "docs/changed.txt", "before", &plain);
    image.add_hard_link("docs/old.txt", "same.txt").unwrap();
    image.add_file("empty.txt", 0, &plain).unwrap();
    image.commit().unwrap();

    let mut image = ImageWriter::fork(&folder, "base.cim", "top.cim").unwrap();
    image.remove("docs/gone.txt").unwrap();
    println!("removed twice: {:?}", image.remove("docs/gone.txt"));
    add(&mut image, "docs/changed.txt", "after", &plain);
    image.add_hard_link("docs/old.txt", "link.txt").unwrap();
    // Too few and too many bytes.
    image.add_file("short.txt", 5, &plain).unwrap();
    assert!(image.write_all(b"123456").is_err());
    let error = image.add_directory("more", &plain).unwrap_err();
    assert!(format!("{error:?}").contains("short.txt"), "{error:?}");
    drop(image);

    // The image was given up, so its name is free.
    let mut image = ImageWriter::fork(&folder, "base.cim", "top.cim").unwrap();
    image.remove("docs/gone.txt").unwrap();
    add(&mut image, "docs/changed.txt", "after", &plain);
    image.add_hard_link("docs/old.txt", "link.txt").unwrap();
    image.commit().unwrap();

    let volume = Guid::new().unwrap();
    let base = MountedImage::mount_with_id(&folder, "base.cim", volume).unwrap();
    assert_eq!(base.volume_id(), volume);
    let top = MountedImage::mount(&folder, "top.cim").unwrap();
    let read = |image: &MountedImage, path: &str| {
        std::fs::read_to_string(image.path().join(path)).map_err(|error| error.kind())
    };
    assert_eq!(read(&base, r"docs\gone.txt").unwrap(), "gone");
    assert_eq!(read(&base, r"docs\changed.txt").unwrap(), "before");
    assert_eq!(read(&base, r"docs\noted.txt:note").unwrap(), "note");
    assert_eq!(read(&base, "empty.txt").unwrap(), "");
    assert_eq!(read(&base, "same.txt").unwrap(), "old");
    assert!(read(&top, r"docs\gone.txt").is_err());
    assert_eq!(read(&top, r"docs\changed.txt").unwrap(), "after");
    assert_eq!(read(&top, "link.txt").unwrap(), "old");
    let metadata = std::fs::metadata(top.path().join(r"docs\old.txt")).unwrap();
    assert_eq!(metadata.modified().unwrap(), time);
    assert!(std::fs::write(top.path().join("new.txt"), "x").is_err());

    // A volume can outlive its value.
    let volume = top.into_volume_id();
    let top = MountedImage::from_volume_id(volume);
    assert_eq!(read(&top, "link.txt").unwrap(), "old");
    let path = top.path().to_owned();
    top.dismount().unwrap();
    assert!(std::fs::read_dir(&path).is_err());
    base.dismount().unwrap();

    remove_image(&folder, "top.cim").unwrap();
    remove_image(&folder, "base.cim").unwrap();
    let left: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
    println!("left: {left:?}");
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Two images in files, the topmost first, and what they are merged into.
/// Newer versions of Windows than Windows Server 2025 have them.
#[test]
fn merges_and_verifies_block_images() {
    let folder = temp_dir("block-cims");
    let plain = FileMetadata::default();
    let image = |name: &str| BlockImage::file(folder.join(format!("{name}.bcim")), name);
    let base = image("base.cim");
    if let Err(error) = base.create() {
        println!("skipped, Windows can't write block images: {error:?}");
        let sources = [image("top.cim"), base.clone()];
        let merged = MountOptions {
            sources: &sources,
            ..MountOptions::default()
        };
        assert!(base.mount_with(&merged).is_err());
        assert!(base.merge(&sources[..1]).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
        return;
    }
    for verified in [false, true] {
        let image = |name: &str| image(&format!("{name}-{verified}.cim"));
        let create = |image: &BlockImage| match verified {
            false => image.create().unwrap(),
            true => image.create_verified().unwrap(),
        };
        let sources = [image("top"), image("base")];
        let mut base = create(&sources[1]);
        add(&mut base, "kept.txt", "kept", &plain);
        add(&mut base, "gone.txt", "gone", &plain);
        add(&mut base, "changed.txt", "before", &plain);
        base.commit().unwrap();
        let mut top = create(&sources[0]);
        add(&mut top, "changed.txt", "after", &plain);
        top.add_tombstone("gone.txt").unwrap();
        top.add_merge_link("kept.txt", "link.txt").unwrap();
        top.commit().unwrap();

        let merged = image("merged");
        let hash = if verified {
            merged.merge_verified(&sources).unwrap();
            let hash = sources[1].root_hash().unwrap();
            assert_ne!(hash, merged.root_hash().unwrap());
            let base = MountOptions {
                hash: Some(&hash),
                ..MountOptions::default()
            };
            let base = sources[1].mount_with(&base).unwrap();
            let kept = std::fs::read(base.path().join("kept.txt")).unwrap();
            assert_eq!(kept, b"kept");
            Some(merged.root_hash().unwrap())
        } else {
            merged.merge(&sources).unwrap();
            None
        };
        let volume = Guid::new().unwrap();
        let options = MountOptions {
            sources: &sources,
            hash: hash.as_ref(),
            volume: Some(volume),
        };
        let mounted = merged.mount_with(&options).unwrap();
        assert_eq!(mounted.volume_id(), volume);
        let read = |path: &str| std::fs::read_to_string(mounted.path().join(path));
        assert_eq!(read("kept.txt").unwrap(), "kept");
        assert_eq!(read("changed.txt").unwrap(), "after");
        assert_eq!(read("link.txt").unwrap(), "kept");
        assert!(read("gone.txt").is_err());
        mounted.dismount().unwrap();
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Runs `command` with cmd in a container from the image `name`.
fn run(folder: &Path, name: &str, commands: &[&str]) -> Vec<String> {
    let image = MountedImage::mount(folder, name).unwrap();
    let vhd = folder.join(format!("{name}.vhdx"));
    let sandbox = Sandbox::create_blank(&vhd, 20 << 30).unwrap();
    let mounted = sandbox.mount(&cim::layer_data(&image)).unwrap();
    let id = format!("hcs-rs-test-{name}-{}", std::process::id());
    let container = Container::builder(&id).create(mounted).unwrap();
    container.start().unwrap();
    let outputs = commands
        .iter()
        .map(|command| {
            let output = container
                .command("cmd")
                .raw_arg(&format!("/c {command}"))
                .user("ContainerAdministrator")
                .output()
                .unwrap();
            println!("{command}: {output:?}");
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        })
        .collect();
    container.close().unwrap();
    image.dismount().unwrap();
    wait_until_unused(folder);
    outputs
}

/// Windows Server 2022 uses an image for a moment after it was dismounted, and
/// can use it for good if it's mounted again meanwhile.
fn wait_until_unused(images: &Path) {
    const DELETE: u32 = 0x10000;
    let in_use = |path: PathBuf| File::options().access_mode(DELETE).open(path).is_err();
    let any_in_use = || {
        let mut files = std::fs::read_dir(images).unwrap();
        files.any(|file| in_use(file.unwrap().path()))
    };
    let start = Instant::now();
    while any_in_use() {
        assert!(start.elapsed() < Duration::from_secs(20), "still in use");
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("unused after {:?}", start.elapsed());
}

/// Nano Server and a layer with changed files and registry, from images.
#[test]
fn runs_containers_from_images() {
    let folder = temp_dir("cim-layers");

    // The layer on top is what a container changed.
    let store = LayerStore::open(&folder.join("store")).unwrap();
    let mut layers = nanoserver().layers();
    let layer = layers.next().unwrap();
    assert!(layers.next().is_none(), "Nano Server has one layer");
    let diff_id = layer.diff_id().to_string();
    let base = store.import(&diff_id, None, layer.open().unwrap()).unwrap();
    let sandbox = base.create_sandbox(&folder.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&base.layer_data().unwrap()).unwrap();
    let id = format!("hcs-rs-test-cim-change-{}", std::process::id());
    let container = Container::builder(&id).create(mounted).unwrap();
    container.start().unwrap();
    for command in [
        r"/c echo made in a container> C:\made.txt",
        r"/c reg add HKLM\Software\hcs-rs /v Test /d changed",
        r"/c del C:\License.txt",
    ] {
        let command = container.command("cmd").raw_arg(command);
        let output = command.user("ContainerAdministrator").output().unwrap();
        println!("{output:?}");
        assert!(output.status.success());
    }
    container.shutdown().unwrap();
    container.wait(Some(Duration::from_secs(60))).unwrap();
    container.close().unwrap();
    let mut change = Vec::new();
    layers::export_sandbox(&sandbox, &base.paths(), &mut change).unwrap();

    let images = folder.join("images");
    let start = SystemTime::now();
    let imported = cim::import_layer(&images, "base.cim", None, layer.open().unwrap()).unwrap();
    println!("{imported:?} in {:?}", start.elapsed().unwrap());
    assert!(imported.files > 1000);
    let imported = cim::import_layer(&images, "top.cim", Some("base.cim"), change.as_slice());
    println!("{:?}", imported.unwrap());
    wait_until_unused(&images);

    let commands = [
        "ver",
        r"type C:\made.txt",
        r"reg query HKLM\Software\hcs-rs /v Test",
        r"if exist C:\License.txt echo there",
        r"echo written> C:\new.txt& type C:\new.txt",
    ];
    let outputs = run(&images, "base.cim", &commands);
    assert!(outputs[0].contains("Microsoft Windows"));
    assert_eq!(outputs[1], "");
    assert_eq!(outputs[2], "");
    assert_eq!(outputs[3], "there");
    assert_eq!(outputs[4], "written");
    let outputs = run(&images, "top.cim", &commands);
    assert!(outputs[0].contains("Microsoft Windows"));
    assert_eq!(outputs[1], "made in a container");
    assert!(outputs[2].contains("changed"));
    assert_eq!(outputs[3], "");
    assert_eq!(outputs[4], "written");

    remove_image(&images, "top.cim").unwrap();
    remove_image(&images, "base.cim").unwrap();
    store.remove(&base).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_failed_import_leaves_no_image() {
    let folder = temp_dir("cimfs-failed");
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_path("Files/").unwrap();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_cksum();
    tar.append(&header, &b""[..]).unwrap();
    let content = vec![7; 4 << 20];
    header.set_path("Files/large").unwrap();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(content.len() as u64);
    header.set_cksum();
    tar.append(&header, content.as_slice()).unwrap();
    let archive = tar.into_inner().unwrap();

    // It ends in the middle of the file.
    let half = &archive[..archive.len() / 2];
    let error = cim::import_layer(&folder, "layer.cim", None, half).unwrap_err();
    println!("{error:#}");
    let files = std::fs::read_dir(&folder).unwrap();
    let left: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
    println!("left: {left:?}");
    assert!(!left.iter().any(|name| name == "layer.cim"), "{left:?}");

    // Whatever is left isn't in the way.
    cim::import_layer(&folder, "layer.cim", None, archive.as_slice()).unwrap();
    remove_image(&folder, "layer.cim").unwrap();
}
