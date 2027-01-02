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

use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hcs_rs::computecore;
use hcs_rs::schema::layer_management::LayerData;
use hcs_rs::storage::{self, Sandbox, VmAccess};
use virtdisk_rs::{AttachFlags, VirtualDisk, Volume};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hcs-rs-storage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Attaches the VHD without the crate.
fn attach(vhd: &Path) -> VirtualDisk {
    let disk = VirtualDisk::open(vhd).open().unwrap();
    let options = disk.attach().flags(AttachFlags::NO_DRIVE_LETTER);
    options.attach().unwrap();
    disk
}

/// Whether the VHD is attached. Windows lists the long path, and that of the
/// temporary folder can be short, so this only compares the last two names.
fn attached(vhd: &Path) -> bool {
    let end = |path: &Path| {
        let mut names = path.iter().rev().map(|name| name.to_ascii_lowercase());
        (names.next(), names.next())
    };
    let attached = virtdisk_rs::attached_virtual_disks().unwrap();
    attached.iter().any(|path| end(path) == end(vhd))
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

    // Granting less than VMs have takes nothing away, and a file keeps what it
    // has from its folder.
    storage::grant_vm_group_access(&dir, VmAccess::ReadWrite).unwrap();
    let inherited = icacls(&file);
    assert!(inherited.contains("Virtual Machines:"), "{inherited}");
    storage::grant_vm_group_access(&dir, VmAccess::Read).unwrap();
    storage::revoke_vm_group_access(&file).unwrap();
    assert_eq!(icacls(&file), inherited);
    storage::revoke_vm_group_access(&dir).unwrap();
    let revoked = icacls(&file);
    assert!(!revoked.contains("Virtual Machines:"), "{revoked}");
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
    let disk = attach(&vhd);
    assert!(attached(&vhd));
    disk.detach().unwrap();
    drop(disk);
    assert!(!attached(&vhd));

    // With no parent layers HCS may refuse to initialize the writable
    // layer. Either way, nothing may stay attached.
    match sandbox.mount(&LayerData::default()) {
        Ok(mounted) => {
            println!("mounted at {}", mounted.path().display());
            assert!(mounted.path().to_string_lossy().starts_with(r"\\?\Volume{"));
            std::fs::read_dir(mounted.path()).unwrap();
            assert!(attached(&vhd));
            mounted.unmount().unwrap();
        }
        Err(error) => println!("mount with no layers failed: {error}"),
    }
    assert!(!attached(&vhd));

    let missing = storage::layer_data(&[dir.join("missing")]).unwrap();
    let error = sandbox.mount(&missing).unwrap_err();
    println!("mount with a missing layer failed: {error:#}");
    assert!(!attached(&vhd));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without that, its image decides how large it can get.
#[test]
fn a_sandbox_can_be_expanded() {
    let dir = temp_dir("expand");
    Sandbox::create_blank(&dir.join(storage::CONTAINER_BASE_VHD), 1 << 30).unwrap();
    let sandbox = Sandbox::create(&dir.join("sandbox.vhdx"), &dir).unwrap();
    // The second time, it's large enough already.
    for size in [3 << 30, 2 << 30] {
        sandbox.expand(size).unwrap();
    }

    let vhd = attach(sandbox.vhd());
    assert_eq!(vhd.size().unwrap().virtual_size, 3 << 30);
    let timeout = Duration::from_secs(30);
    let volume = vhd.disk().unwrap().bring_volume_online(timeout).unwrap();
    let ntfs = Volume::open(volume).unwrap().ntfs_info().unwrap();
    assert!(ntfs.total_sectors * u64::from(ntfs.bytes_per_sector) > 2 << 30);
    vhd.detach().unwrap();
    drop(vhd);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Windows only says "The system cannot find the file specified." and such.
#[test]
fn errors_name_the_files() {
    let dir = temp_dir("errors");
    let vhd = dir.join("sandbox.vhdx");
    let check = |error: hcs_rs::Error, names: &[&str]| {
        let detail = error.detail().unwrap();
        assert!(names.iter().all(|name| detail.contains(name)), "{error:?}");
    };

    let no_image = Sandbox::create(&vhd, &dir).unwrap_err();
    check(no_image, &["sandbox.vhdx", storage::CONTAINER_BASE_VHD]);
    let no_sandbox = Sandbox::open(&dir.join("missing.vhdx"));
    let no_sandbox = no_sandbox.mount(&LayerData::default()).unwrap_err();
    check(no_sandbox, &["missing.vhdx"]);
    let other_format = Sandbox::create_blank(&dir.join("sandbox.vhd"), 1 << 30);
    check(other_format.unwrap_err(), &["sandbox.vhd", ".vhdx"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn preparing_a_folder_that_is_no_base_layer_fails_cleanly() {
    let dir = temp_dir("not-a-layer");
    let error = storage::prepare_container_base_image(&dir, 1 << 30).unwrap_err();
    println!("{error:?}");
    assert!(!dir.join(storage::CONTAINER_BASE_VHD).exists());
    assert!(!dir.join(storage::CONTAINER_SCRATCH_VHD).exists());

    let error = storage::prepare_utility_vm_image(&dir, 1 << 30).unwrap_err();
    assert!(error.detail().unwrap().contains("BCD"), "{error:?}");
    assert!(!dir.join(storage::UTILITY_VM_BASE_VHD).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// HCS would follow them, and use or change files outside of the image.
#[test]
fn links_out_of_an_image_are_refused() {
    use std::os::windows::fs::{symlink_dir, symlink_file};

    let dir = temp_dir("links");
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    for name in ["BCD", "bootmgfw.efi", "SAM"] {
        std::fs::write(elsewhere.join(name), "").unwrap();
    }
    for (number, name) in [
        r"Files\EFI",
        r"Files\EFI\Microsoft\Boot",
        r"Files\Windows\System32\config",
        r"Files\Windows\System32\config\SAM",
    ]
    .into_iter()
    .enumerate()
    {
        let image = dir.join(number.to_string());
        let link = image.join(name);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        if name.ends_with("SAM") {
            symlink_file(elsewhere.join("SAM"), &link).unwrap();
        } else {
            symlink_dir(&elsewhere, &link).unwrap();
        }
        let results = [
            storage::prepare_container_base_image(&image, 1 << 30),
            storage::prepare_utility_vm_image(&image, 1 << 30),
        ];
        for result in results {
            let error = result.unwrap_err();
            assert!(error.detail().unwrap().contains("is a link"), "{error:?}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A mounted sandbox needs the VHD of its base image, and a running container
/// the registry.
#[test]
fn an_image_in_use_is_not_replaced() {
    let dir = temp_dir("in-use");
    let files = [
        storage::CONTAINER_BASE_VHD,
        storage::CONTAINER_SCRATCH_VHD,
        r"Hives\Software_Base",
        "Layout",
    ]
    .map(|name| dir.join(name));
    Sandbox::create_blank(&files[0], 1 << 30).unwrap();
    std::fs::create_dir(dir.join("Hives")).unwrap();
    for file in &files[1..] {
        std::fs::write(file, "").unwrap();
    }
    let check_refused = || {
        let error = storage::prepare_container_base_image(&dir, 1 << 30).unwrap_err();
        println!("{error:?}");
        assert!(files.iter().all(|file| file.is_file()));
    };

    let sandbox = Sandbox::create(&dir.join("sandbox.vhdx"), &dir).unwrap();
    let disk = attach(sandbox.vhd());
    check_refused();
    disk.detach().unwrap();
    drop(disk);

    let mut open = std::fs::OpenOptions::new();
    let hive = open.read(true).share_mode(0).open(&files[2]).unwrap();
    check_refused();
    drop(hive);

    // Now only Windows refuses it, since this is no base layer.
    let error = storage::prepare_container_base_image(&dir, 1 << 30).unwrap_err();
    let detail = error.detail().unwrap();
    assert!(detail.contains("set up the container image"), "{error:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn remove_image_deletes_the_folder() {
    let dir = temp_dir("remove");
    let layer = dir.join("layer");
    std::fs::create_dir_all(layer.join(r"Files\Windows")).unwrap();
    std::fs::write(layer.join(r"Files\Windows\file.txt"), b"x").unwrap();
    storage::remove_image(&layer).unwrap();
    assert!(!layer.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
