// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Virtual machines on the real hypervisor.

#![cfg(windows)]

use hcs_rs::computecore::ComputeSystem;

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
