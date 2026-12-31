// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Virtual machines on the real hypervisor, and containers in them.

#![cfg(all(
    windows,
    feature = "containers",
    feature = "layers",
    feature = "sockets"
))]

mod common;
#[path = "common/nat.rs"]
mod nat;

use std::io::{Read, Write};
use std::time::Duration;

use common::{nanoserver, temp_dir};
use hcs_rs::computecore::ComputeSystem;
use hcs_rs::container::Container;
use hcs_rs::layers::LayerStore;
use hcs_rs::utility_vm::UtilityVm;
use nat::Nat;

const TIMEOUT: Duration = Duration::from_secs(60);

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// The smallest virtual machine there is: firmware with nothing to boot.
#[test]
fn starts_a_machine_without_disks() {
    let configuration = r#"{
        "Owner": "hcs-rs",
        "SchemaVersion": { "Major": 2, "Minor": 1 },
        "ShouldTerminateOnLastHandleClosed": true,
        "VirtualMachine": {
            "Chipset": { "Uefi": {} },
            "ComputeTopology": {
                "Memory": { "SizeInMB": 512, "AllowOvercommit": true },
                "Processor": { "Count": 1 }
            },
            "Devices": {}
        }
    }"#;
    let id = format!("hcs-rs-vm-{}", std::process::id());
    let system = ComputeSystem::create(&id, configuration).unwrap();
    println!("created: {}", system.properties(None).unwrap());
    system.start(None).unwrap();
    let properties = system.properties(None).unwrap();
    println!("started: {properties}");
    assert!(properties.contains(r#""State":"Running""#), "{properties}");
    system.terminate(None).unwrap();
}

/// A Windows utility VM from Nano Server, and a container in it.
#[test]
fn runs_a_hyper_v_isolated_container() {
    use hcs_rs::sockets::NamedPipeListener;

    let dir = temp_dir("utility-vm");
    let store = LayerStore::open(&dir.join("layers")).unwrap();
    let mut top = None;
    for layer in nanoserver().layers() {
        let diff_id = layer.diff_id().to_string();
        let imported = store.import(&diff_id, top.as_ref(), layer.open().unwrap());
        top = Some(imported.unwrap());
    }
    let top = top.expect("Nano Server has layers");

    let files = top.utility_vm().expect("Nano Server has a utility VM");
    let scratch = dir.join("vm.vhdx");
    hcs_rs::storage::create_utility_vm_scratch(&scratch, &files).unwrap();
    let id = format!("hcs-rs-test-vm-{}", std::process::id());
    let vm = UtilityVm::windows(&id, &files, &scratch).create().unwrap();
    let started = std::time::Instant::now();
    vm.start().unwrap();
    println!("the VM started in {:?}", started.elapsed());

    let output = vm.command("cmd").args(["/c", "ver"]).output().unwrap();
    println!("in the VM: {output:?}");
    assert!(text(&output.stdout).contains("Microsoft Windows"));

    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("from-host.txt"), "from the host").unwrap();
    let pipe = format!(r"\\.\pipe\hcs-rs-vm-{}", std::process::id());
    let mut listener = NamedPipeListener::bind(&pipe).unwrap();

    let nat = Nat::new();
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let container = Container::builder(&format!("{id}-container"))
        .hostname("in-a-vm")
        .map_directory(&shared, r"C:\shared", false)
        .map_directory(&shared.join("from-host.txt"), r"C:\one.txt", true)
        .map_pipe(&pipe, "host")
        .network_namespace(nat.namespace)
        .create_in(&vm, &sandbox, &top.layer_data().unwrap())
        .unwrap();
    container.start().unwrap();
    let run = |line: &str| {
        let output = container.command("cmd").raw_arg(line).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    assert_eq!(run("/c echo %COMPUTERNAME%").to_lowercase(), "in-a-vm");
    assert_eq!(run(r"/c type C:\shared\from-host.txt"), "from the host");
    assert_eq!(run(r"/c type C:\one.txt"), "from the host");
    run(r"/c echo from the container> C:\shared\new.txt");
    let new = std::fs::read(shared.join("new.txt")).unwrap();
    assert_eq!(text(&new), "from the container");

    let child = container
        .command("cmd")
        .raw_arg(r"/c findstr host < \\.\pipe\host")
        .stdout(hcs_rs::container::Stdio::Piped)
        .spawn()
        .unwrap();
    let mut stream = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
    stream.write_all(b"from the host\r\n").unwrap();
    drop(stream);
    let mut line = String::new();
    child.stdout.unwrap().read_to_string(&mut line).unwrap();
    assert_eq!(line.trim(), "from the host");

    nat.check(&container);

    // Another container in the same VM and network outlives the first.
    let second_sandbox = top.create_sandbox(&dir.join("second.vhdx")).unwrap();
    let second = Container::builder(&format!("{id}-second"))
        .network_namespace(nat.namespace)
        .create_in(&vm, &second_sandbox, &top.layer_data().unwrap())
        .unwrap();
    second.start().unwrap();
    container.close().unwrap();
    // It keeps the VM running.
    drop(vm);
    nat.check(&second);
    second.close().unwrap();
    nat.delete();
    assert!(ComputeSystem::open(&id).is_err());
    store.remove(&top).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
