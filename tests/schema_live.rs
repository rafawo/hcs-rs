// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The schema's types with documents of the real HCS.

#![cfg(all(windows, feature = "schema"))]

mod common;

use std::time::Duration;

use hcs_rs::computecore::{self, ComputeSystem};
use hcs_rs::schema::processors::{CpuGroupConfigurations, ProcessorTopology};
use hcs_rs::schema::requests::{service, system};
use hcs_rs::schema::responses::service::{BasicInformation, ServiceProperties};
use hcs_rs::schema::responses::system::{NotificationType, Properties, State, SystemExitStatus};
use hcs_rs::schema::virtual_machines::Devices;
use hcs_rs::schema::virtual_machines::resources::compute::{Memory, Processor, Topology};
use hcs_rs::schema::virtual_machines::resources::storage::Scsi;
use hcs_rs::schema::virtual_machines::resources::{Chipset, Uefi};
use hcs_rs::schema::virtual_machines::services::{Heartbeat, Services};
use hcs_rs::schema::{self, Version};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// Reads `document`, and checks that writing it again gives the same.
fn read<T: Serialize + DeserializeOwned>(document: &Value) -> T {
    println!("{document}");
    let value: T = serde_json::from_value(document.clone()).unwrap();
    let back = serde_json::to_value(&value).unwrap();
    assert_eq!(without_nothing(&back), without_nothing(document));
    value
}

/// A document, at all levels, without what says the same as a missing field.
fn without_nothing(document: &Value) -> Value {
    let document = match document {
        Value::Object(fields) => {
            let fields = fields.iter();
            let fields = fields.map(|(name, value)| (name.clone(), without_nothing(value)));
            fields.filter(|(_, value)| !value.is_null()).collect()
        }
        Value::Array(items) => items.iter().map(without_nothing).collect(),
        value => value.clone(),
    };
    let nothing = [json!(false), json!(0), json!(""), json!([]), json!({})];
    if nothing.contains(&document) {
        return Value::Null;
    }
    document
}

fn service_property<T: Serialize + DeserializeOwned>(property_type: service::PropertyType) -> T {
    let query = service::PropertyQuery {
        property_types: vec![property_type],
        ..service::PropertyQuery::default()
    };
    let query = serde_json::to_string(&query).unwrap();
    let document = computecore::service_properties(Some(&query)).unwrap();
    let properties: ServiceProperties = read(&serde_json::from_str(&document).unwrap());
    read(&properties.properties[0])
}

#[test]
fn service_properties() {
    let basic: BasicInformation = service_property(service::PropertyType::Basic);
    assert!(!basic.supported_schema_versions.is_empty());
    let topology: ProcessorTopology = service_property(service::PropertyType::ProcessorTopology);
    assert_eq!(
        topology.logical_processor_count,
        Some(topology.logical_processors.len() as u32)
    );
    let _: CpuGroupConfigurations = service_property(service::PropertyType::CpuGroup);
}

/// HCS takes a document with fields of newer schema versions, and one of the
/// names that were wrong before 0.10.
#[test]
fn machine_with_newer_fields() {
    let machine = schema::VirtualMachine {
        chipset: Chipset {
            uefi: Some(Uefi::default()),
            chassis_asset_tag: "hcs-rs".to_owned(),
            ..Chipset::default()
        },
        compute_topology: Topology {
            memory: Memory {
                size_in_mb: 512,
                allow_overcommit: true,
                high_mmio_gap_in_mb: Some(1024),
                ..Memory::default()
            },
            processor: Processor {
                count: 1,
                // Windows Server 2022 refuses this, with any value.
                maximum_frequency_mhz: (common::windows_build() >= 26100).then_some(0),
                enable_page_shattering: Some(false),
                ..Processor::default()
            },
            ..Topology::default()
        },
        devices: Devices {
            scsi: [(
                "0".to_owned(),
                Scsi {
                    disable_interrupt_batching: Some(true),
                    ..Scsi::default()
                },
            )]
            .into(),
            ..Devices::default()
        },
        services: Some(Services {
            heartbeat: Some(Heartbeat {}),
            ..Services::default()
        }),
        ..schema::VirtualMachine::default()
    };
    let system = schema::ComputeSystem {
        owner: "hcs-rs".to_owned(),
        schema_version: Version::schema_version_server_2022(),
        should_terminate_on_last_handle_closed: true,
        virtual_machine: Some(machine),
        ..schema::ComputeSystem::default()
    };
    let document = serde_json::to_string(&system).unwrap();
    println!("{document}");
    let id = format!("hcs-rs-schema-{}", std::process::id());
    let system = ComputeSystem::create(&id, &document).unwrap();
    system.start(None).unwrap();

    let query = system::SystemQuery {
        ids: vec![id.clone()],
        ..system::SystemQuery::default()
    };
    let query = serde_json::to_string(&query).unwrap();
    let systems = ComputeSystem::enumerate(Some(&query)).unwrap();
    // This shows whether a list has fields that the crate lacks.
    println!("{systems}");
    let systems: Vec<Properties> = serde_json::from_str(&systems).unwrap();
    assert_eq!(systems.len(), 1);
    assert_eq!(systems[0].id, id);

    let properties = system.properties(None).unwrap();
    let properties: Properties = read(&serde_json::from_str(&properties).unwrap());
    assert_eq!(properties.state, Some(State::Running));
    let query = system::PropertyQuery {
        property_types: vec![system::PropertyType::Memory],
        ..system::PropertyQuery::default()
    };
    let query = serde_json::to_string(&query).unwrap();
    let properties = system.properties(Some(&query)).unwrap();
    let properties: Properties = read(&serde_json::from_str(&properties).unwrap());
    let memory = properties.memory.unwrap().virtual_machine_memory.unwrap();
    assert!(memory.assigned_memory > 0);

    system.terminate(None).unwrap();
    let exit = system.wait_for_exit(Some(Duration::from_secs(60)));
    let exit: SystemExitStatus = read(&serde_json::from_str(&exit.unwrap()).unwrap());
    assert_eq!(exit.exit_type, NotificationType::ForcedExit);
}
