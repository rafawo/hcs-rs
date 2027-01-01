// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Pulls small images from the Microsoft Container Registry.

#![cfg(feature = "pull")]

mod common;

use common::temp_dir;
use hcs_rs::layers;

const LINUX_IMAGE: &str = "mcr.microsoft.com/oss/kubernetes/pause:3.9";

#[test]
fn pulls_a_linux_image() {
    let folder = temp_dir("pull-linux");
    // Two at once, which want the same disks.
    let pull = || layers::pull_linux(&folder, LINUX_IMAGE).unwrap();
    let (disks, other) = std::thread::scope(|scope| {
        let other = scope.spawn(pull);
        (pull(), other.join().unwrap())
    });
    println!("{disks:?}");
    assert!(!disks.is_empty());
    assert_eq!(other, disks);
    // Nothing else is left of either.
    let left = std::fs::read_dir(&folder)
        .unwrap()
        .map(|file| file.unwrap().path());
    let left: Vec<_> = left.filter(|path| !disks.contains(path)).collect();
    assert_eq!(left, [folder.join("downloads")]);
    let modified = |disk: &std::path::PathBuf| disk.metadata().unwrap().modified().unwrap();
    let times: Vec<_> = disks.iter().map(modified).collect();

    // Nothing to do the second time.
    let again = layers::pull_linux(&folder, LINUX_IMAGE).unwrap();
    assert_eq!(again, disks);
    assert_eq!(again.iter().map(modified).collect::<Vec<_>>(), times);

    let error = layers::pull_linux(&folder, "Not An Image").unwrap_err();
    println!("{error:#}");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[cfg(windows)]
#[test]
fn pulls_a_windows_image() {
    let folder = temp_dir("pull-windows");
    let store = layers::LayerStore::open(&folder).unwrap();
    let image = common::nanoserver().name().to_string();
    let layer = store.pull(&image).unwrap();
    assert!(layer.path().join(r"Files\Windows").is_dir());
    assert!(layer.has_utility_vm());
    let started = std::time::Instant::now();
    assert_eq!(store.pull(&image).unwrap(), layer);
    println!("again: {:?}", started.elapsed());
    store.remove(&layer).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
}
