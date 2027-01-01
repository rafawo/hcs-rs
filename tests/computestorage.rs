// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Layer storage calls that need administrator rights but no container
//! image, which GitHub's Windows runners have.

#![cfg(windows)]

use std::fs::File;
use std::os::windows::io::AsHandle;

use hcs_rs::computestorage;
use virtdisk_rs::VirtualDisk;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hcs-rs-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn format_writable_layer_vhd_and_find_its_volume() {
    let dir = temp_dir("sandbox");
    let path = dir.join("sandbox.vhdx");
    let disk = VirtualDisk::create(&path).size(1 << 30).create().unwrap();
    // HcsFormatWritableLayerVhd takes a VHD that isn't attached.
    computestorage::format_writable_layer_vhd(disk.as_handle()).unwrap();
    disk.attach().attach().unwrap();
    let volume = computestorage::layer_vhd_mount_path(disk.as_handle()).unwrap();
    println!("{}", volume.display());
    assert!(
        volume.to_string_lossy().starts_with(r"\\?\Volume{"),
        "{}",
        volume.display()
    );
    std::fs::read_dir(&volume).unwrap();

    disk.detach().unwrap();
    drop(disk);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mount_path_of_a_plain_file_fails() {
    let dir = temp_dir("plain");
    let file = File::create(dir.join("not-a-vhd")).unwrap();
    assert!(computestorage::layer_vhd_mount_path(file.as_handle()).is_err());
    drop(file);
    let _ = std::fs::remove_dir_all(&dir);
}

const NO_PARENTS: &str = r#"{"SchemaVersion":{"Major":2,"Minor":1},"Layers":[]}"#;

#[test]
fn import_from_a_missing_folder_fails() {
    let dir = temp_dir("import");
    let error =
        computestorage::import_layer(&dir.join("layer"), &dir.join("no-such-source"), NO_PARENTS)
            .unwrap_err();
    println!("{error:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows doesn't check the pointer to the options, so without any the
/// program would crash here.
#[test]
fn options_can_be_left_out() {
    let dir = temp_dir("options");
    // Neither folder exists.
    let (layer, other) = (&dir.join("layer"), &dir.join("other"));
    let results = [
        computestorage::export_layer(layer, other, NO_PARENTS, None),
        computestorage::setup_base_os_layer(layer, None, None),
        computestorage::setup_base_os_volume(layer, other, None),
        computestorage::initialize_writable_layer(layer, NO_PARENTS, None),
        computestorage::initialize_legacy_writable_layer(layer, other, NO_PARENTS, None),
    ];
    println!("{results:?}");
    assert!(results.iter().all(|result| result.is_err()));
    let _ = std::fs::remove_dir_all(&dir);
}
