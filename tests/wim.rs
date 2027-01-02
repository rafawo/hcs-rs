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
use std::os::windows::fs::{OpenOptionsExt, symlink_dir};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::Command;

use common::{nanoserver, temp_dir};
use hcs_rs::layers::LayerStore;
use hcs_rs::storage::{self, VmAccess};
use hcs_rs::utility_vm::UtilityVm;
use hcs_rs::wim::{Compression, WimFile, WimFlags};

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
    wim.close().unwrap();
    assert!(WimFile::create(&path, Compression::None).is_err());
    std::fs::write(source.join("second.txt"), "2").unwrap();
    let wim = WimFile::append(&path).unwrap();
    wim.capture(&source).unwrap();
    let old = "<IMAGE><NAME>Old</NAME><DESCRIPTION>Gone</DESCRIPTION></IMAGE>";
    wim.set_image_information(2, old).unwrap();
    // Any thread can do the rest.
    let named = "<IMAGE><NAME>Küche &amp; 😀</NAME></IMAGE>";
    let describes = std::thread::spawn(move || {
        wim.set_image_information(2, named).unwrap();
        let error = wim.set_image_information(3, named).unwrap_err();
        assert!(error.detail().unwrap().contains("image 3"), "{error:?}");
        let error = wim.set_image_information(1, "<IMAGE>").unwrap_err();
        println!("{error:?}");
        wim.close().unwrap();
    });
    describes.join().unwrap();

    let wim = WimFile::open(&path).unwrap();
    wim.set_temporary_folder(&dir).unwrap();
    assert_eq!(wim.image_count().unwrap(), 2);
    let information = wim.information().unwrap();
    println!("{information}");
    assert!(information.starts_with("<WIM>"));
    let second = wim.image_information(2).unwrap();
    assert!(second.contains("INDEX=\"2\""));
    assert!(second.contains("<NAME>Küche &amp; 😀</NAME>") && !second.contains("Gone"));
    assert!(second.contains("<FILECOUNT>"));
    assert!(wim.set_image_information(2, named).is_err());

    let target = dir.join(r"new\target");
    let mut reports = Vec::new();
    let flags = WimFlags::NO_RP_FIX | WimFlags::VERIFY;
    wim.apply_with(1, &target, flags, |percent| {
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

    let stopped = wim.apply_with(2, &target, flags, |_| ControlFlow::Break(()));
    println!("{:?}", stopped.unwrap_err());
    let panics = AssertUnwindSafe(|| wim.apply_with(2, &target, flags, |_| panic!("on purpose")));
    let panic = catch_unwind(panics).unwrap_err();
    assert_eq!(panic.downcast_ref(), Some(&"on purpose"));
    wim.apply(2, &target).unwrap();
    assert!(target.join("second.txt").exists());
    let error = wim.apply(3, &target).unwrap_err();
    println!("{error:?}");
    // The error names the file that is in use.
    let in_use = std::fs::File::options()
        .read(true)
        .share_mode(0)
        .open(target.join("second.txt"));
    let error = wim.apply(2, &target).unwrap_err();
    assert!(error.detail().unwrap().contains("second.txt"), "{error:?}");
    drop(in_use.unwrap());
    let error = wim.install(1, &dir.join("vm")).unwrap_err();
    assert!(error.detail().unwrap().contains("BCD"), "{error:?}");

    drop(wim);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn keeps_links_and_access_lists() {
    let dir = temp_dir("wim-links");
    let source = dir.join("source");
    std::fs::create_dir_all(source.join("folder")).unwrap();
    std::fs::write(source.join("file.txt"), "contents").unwrap();
    symlink_dir(source.join("folder"), source.join("link")).unwrap();
    for name in ["folder", "file.txt"] {
        storage::grant_vm_group_access(&source.join(name), VmAccess::Read).unwrap();
    }
    let path = dir.join("test.wim");
    let wim = WimFile::create(&path, Compression::None).unwrap();
    let go_on = |_| ControlFlow::Continue(());
    wim.capture(&source).unwrap();
    wim.capture_with(&source, WimFlags::empty(), go_on).unwrap();
    wim.close().unwrap();
    let wim = WimFile::open(&path).unwrap();

    let same = |link: PathBuf, folder: PathBuf| {
        let [link, folder] = [link, folder].map(|path| path.canonicalize().unwrap());
        assert_eq!(link, folder);
    };
    let has_entry = |path: PathBuf| {
        let output = Command::new("icacls").arg(path).output().unwrap();
        let list = String::from_utf8_lossy(&output.stdout).into_owned();
        println!("{list}");
        list.contains("Virtual Machines:")
    };
    let target = dir.join("target");
    wim.apply(1, &target).unwrap();
    same(target.join("link"), source.join("folder"));
    assert!(has_entry(target.join("folder")) && has_entry(target.join("file.txt")));

    let changed = dir.join("changed");
    let flags = WimFlags::NO_DIRACL | WimFlags::NO_FILEACL;
    wim.apply_with(2, &changed, flags, go_on).unwrap();
    same(changed.join("link"), changed.join("folder"));
    assert!(!has_entry(changed.join("folder")) && !has_entry(changed.join("file.txt")));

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
