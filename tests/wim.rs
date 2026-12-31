// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Captures and applies WIM images, and boots a VM from one.

#![cfg(all(
    windows,
    feature = "images",
    feature = "layers",
    feature = "containers"
))]

mod common;

use std::ops::ControlFlow;

use common::{nanoserver, temp_dir};
use hcs_rs::layers::LayerStore;
use hcs_rs::storage;
use hcs_rs::utility_vm::UtilityVm;
use hcs_rs::wim::{Compression, WimFile};

#[test]
fn captures_and_applies_images() {
    let dir = temp_dir("wim");
    let source = dir.join("source");
    std::fs::create_dir_all(source.join("folder")).unwrap();
    std::fs::write(source.join(r"folder\file.txt"), "contents").unwrap();
    std::fs::write(source.join("large.bin"), vec![7; 8 << 20]).unwrap();
    let path = dir.join("test.wim");

    let wim = WimFile::create(&path, Compression::Lzx).unwrap();
    assert_eq!(wim.image_count().unwrap(), 0);
    wim.capture(&source).unwrap();
    drop(wim);
    assert!(WimFile::create(&path, Compression::None).is_err());
    std::fs::write(source.join("second.txt"), "2").unwrap();
    let wim = WimFile::append(&path).unwrap();
    wim.capture(&source).unwrap();
    drop(wim);

    let wim = WimFile::open(&path).unwrap();
    assert_eq!(wim.image_count().unwrap(), 2);
    let information = wim.information().unwrap();
    println!("{information}");
    assert!(information.starts_with("<WIM>"));
    assert!(wim.image_information(2).unwrap().contains("INDEX=\"2\""));

    let target = dir.join("target");
    std::fs::create_dir(&target).unwrap();
    let mut reports = Vec::new();
    wim.apply_with(1, &target, |percent| {
        reports.push(percent);
        ControlFlow::Continue(())
    })
    .unwrap();
    println!("{reports:?}");
    assert!(reports.iter().all(|percent| *percent <= 100));
    assert!(!reports.is_empty());
    let file = std::fs::read_to_string(target.join(r"folder\file.txt"));
    assert_eq!(file.unwrap(), "contents");
    assert!(!target.join("second.txt").exists());

    let stopped = wim.apply_with(2, &target, |_| ControlFlow::Break(()));
    println!("{:?}", stopped.unwrap_err());
    let error = wim.apply(3, &target).unwrap_err();
    println!("{error:?}");

    drop(wim);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Nano Server's utility VM, by way of a WIM file.
#[test]
fn boots_a_vm_from_an_image() {
    let dir = temp_dir("wim-vm");
    let store = LayerStore::open(&dir.join("layers")).unwrap();
    let layer = nanoserver().layers().next().unwrap();
    let diff_id = layer.diff_id().to_string();
    let imported = store.import(&diff_id, None, layer.open().unwrap());
    let imported = imported.unwrap();
    let files = imported.utility_vm().unwrap().join("Files");
    let path = dir.join("nanoserver.wim");
    let wim = WimFile::create(&path, Compression::Xpress).unwrap();
    wim.capture(&files).unwrap();

    let image = dir.join("image");
    wim.install(1, &image).unwrap();
    assert!(wim.install(1, &image).is_err());
    drop(wim);
    let scratch = dir.join("vm.vhdx");
    storage::create_utility_vm_scratch(&scratch, &image).unwrap();
    let id = format!("hcs-rs-test-wim-vm-{}", std::process::id());
    let vm = UtilityVm::windows(&id, &image, &scratch).create().unwrap();
    vm.start().unwrap();
    let output = vm.command("cmd").args(["/c", "ver"]).output().unwrap();
    println!("{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Microsoft Windows"));

    drop(vm);
    storage::remove_image(&image).unwrap();
    store.remove(&imported).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
