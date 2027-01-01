// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Storage workflows that need administrator rights and the Containers
//! feature, but no container image, which GitHub's Windows runners have.
//! Preparing a real base image needs an imported base layer; that is
//! tested with layer import.

#![cfg(all(windows, feature = "storage"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use hcs_rs::computecore;
use hcs_rs::schema::layer_management::LayerData;
use hcs_rs::storage::{self, Sandbox, VmAccess};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hcs-rs-storage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn attached(vhd: &Path) -> bool {
    let vhd = vhd.to_string_lossy().to_lowercase();
    virtdisk_rs::attached_virtual_disks()
        .unwrap()
        .iter()
        .any(|path| path.to_string_lossy().to_lowercase().ends_with(&vhd[2..]))
}

/// The DACL of `path` as icacls prints it.
fn icacls(path: &Path) -> String {
    let output = Command::new("icacls").arg(path).output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn grant_and_revoke_vm_group_access() {
    let dir = temp_dir("acl");
    let file = dir.join("disk.vhdx");
    std::fs::write(&file, b"not really a disk").unwrap();

    for (path, access) in [(&file, VmAccess::Read), (&dir, VmAccess::ReadWrite)] {
        storage::grant_vm_group_access(path, access).unwrap();
        let granted = icacls(path);
        println!("{granted}");
        assert!(granted.contains("Virtual Machines"), "{granted}");
        storage::revoke_vm_group_access(path).unwrap();
        let revoked = icacls(path);
        assert!(!revoked.contains("Virtual Machines:"), "{revoked}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows makes the list with a change from the one without it.
#[test]
fn several_threads_change_the_access_to_one_file() {
    let dir = temp_dir("acl-threads");
    let file = dir.join("disk.vhdx");
    std::fs::write(&file, b"not really a disk").unwrap();
    let vms: Vec<_> = (0..16)
        .map(|n| format!("6d0d9a8e-0000-4000-8000-{n:012}"))
        .collect();
    // The SIDs of these VMs start with the first group of their IDs.
    let with_access = |list: &str| list.matches("S-1-5-83-1-1829608078-").count();

    std::thread::scope(|scope| {
        for vm in &vms {
            scope.spawn(|| computecore::grant_vm_access(vm, &file).unwrap());
        }
        scope.spawn(|| storage::grant_vm_group_access(&file, VmAccess::Read).unwrap());
    });
    let granted = icacls(&file);
    assert_eq!(with_access(&granted), vms.len(), "{granted}");
    assert!(granted.contains("Virtual Machines:"), "{granted}");

    std::thread::scope(|scope| {
        for vm in &vms {
            scope.spawn(|| computecore::revoke_vm_access(vm, &file).unwrap());
        }
    });
    let revoked = icacls(&file);
    assert_eq!(with_access(&revoked), 0, "{revoked}");
    assert!(revoked.contains("Virtual Machines:"), "{revoked}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn grant_on_a_missing_path_names_it() {
    let dir = temp_dir("acl-missing");
    let missing = dir.join("missing.vhdx");
    let error = storage::grant_vm_group_access(&missing, VmAccess::Read).unwrap_err();
    assert!(
        error.detail().unwrap().contains("missing.vhdx"),
        "{error:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blank_sandbox_mount_leaves_nothing_attached() {
    let dir = temp_dir("sandbox");
    let vhd = dir.join("sandbox.vhdx");
    let sandbox = Sandbox::create_blank(&vhd, 1 << 30).unwrap();
    assert!(vhd.is_file());

    // With no parent layers HCS may refuse to initialize the writable
    // layer. Either way, nothing may stay attached.
    match sandbox.mount(&LayerData::default()) {
        Ok(mounted) => {
            println!("mounted at {}", mounted.path().display());
            assert!(mounted.path().to_string_lossy().starts_with(r"\\?\Volume{"));
            assert!(attached(&vhd));
            mounted.unmount().unwrap();
        }
        Err(error) => println!("mount with no layers failed: {error}"),
    }
    assert!(!attached(&vhd));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preparing_a_folder_that_is_no_base_layer_fails_cleanly() {
    let dir = temp_dir("not-a-layer");
    let error = storage::prepare_container_base_image(&dir, 1 << 30).unwrap_err();
    println!("{error:?}");
    assert!(!dir.join(storage::CONTAINER_BASE_VHD).exists());
    assert!(!dir.join(storage::CONTAINER_SCRATCH_VHD).exists());
    assert!(!storage::is_base_layer(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remove_image_deletes_the_folder() {
    let dir = temp_dir("remove");
    let layer = dir.join("layer");
    std::fs::create_dir_all(layer.join(r"Files\Windows")).unwrap();
    std::fs::write(layer.join(r"Files\Windows\file.txt"), b"x").unwrap();
    assert!(storage::is_base_layer(&layer));
    storage::remove_image(&layer).unwrap();
    assert!(!layer.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
