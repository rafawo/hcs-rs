// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Queries and changes of compute systems.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A change to a running compute system, for `ComputeSystem::modify`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ModifySettingRequest {
    /// The path of what to change in the system's document, such as
    /// `VirtualMachine/Devices/Scsi/0/Attachments/1`.
    #[serde(rename = "ResourcePath", skip_serializing_if = "is_default")]
    pub resource_path: String,

    /// What to do with it.
    #[serde(rename = "RequestType")]
    pub request_type: schema::requests::ModifyRequestType,

    /// The new settings: the part of the document at that path.
    #[serde(rename = "Settings", skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,

    /// A change for the agent in the VM to make too: a
    /// [`GuestModifySettingRequest`](crate::schema::requests::guest::GuestModifySettingRequest).
    #[serde(rename = "GuestRequest", skip_serializing_if = "is_default")]
    pub guest_request: serde_json::Value,
}

/// A property of a compute system.
#[doc(alias = "System_PropertyType")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum PropertyType {
    /// A VM's memory, as its host sees it.
    #[default]
    Memory,
    /// A VM's memory, as its guest sees it. Not in Microsoft's reference.
    GuestMemory,
    /// The processor time, memory and storage used.
    Statistics,
    /// The processes in a container.
    ProcessList,
    /// Whether the system stops when its last handle closes.
    TerminateOnLastHandleClosed,
    /// The memory that a VM shares with its host.
    SharedMemoryRegion,
    /// The connection to the agent in a VM.
    GuestConnection,
    /// The state of a VM's heartbeat service.
    /// [`Properties`](schema::responses::system::Properties) doesn't have the
    /// answer. Not in Microsoft's reference.
    ICHeartbeatStatus,
    /// The ID that Hyper-V sockets have for a Windows container. Not in
    /// Microsoft's reference.
    SystemGUID,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Asks for properties of a compute system, with `ComputeSystem::properties`.
/// The answer is a [`Properties`](schema::responses::system::Properties).
/// Without any property, it has the system's ID, owner and state, and a VM's
/// runtime ID.
#[doc(alias = "System_PropertyQuery")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PropertyQuery {
    /// The properties.
    #[serde(rename = "PropertyTypes", skip_serializing_if = "is_default")]
    pub property_types: Vec<PropertyType>,

    /// Newer properties, by name. The value is the document of the property's
    /// query, or `null` if it needs none. The answers are in
    /// [`Properties::property_responses`](schema::responses::system::Properties::property_responses).
    /// Added in schema 2.5.
    #[serde(rename = "Queries", skip_serializing_if = "is_default")]
    pub queries: BTreeMap<String, serde_json::Value>,
}

/// Which compute systems `ComputeSystem::enumerate` lists: those that match one
/// value of each list that has any.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemQuery {
    /// The systems' IDs.
    #[serde(rename = "Ids", skip_serializing_if = "is_default")]
    pub ids: Vec<String>,

    /// Their names.
    #[serde(rename = "Names", skip_serializing_if = "is_default")]
    pub names: Vec<String>,

    /// Their types.
    #[serde(rename = "Types", skip_serializing_if = "is_default")]
    pub types: Vec<schema::responses::system::SystemType>,

    /// Their owners.
    #[serde(rename = "Owners", skip_serializing_if = "is_default")]
    pub owners: Vec<String>,
}

/// Asks for a picture of a VM's screen, as a
/// [`ConsoleImage`](schema::responses::system::ConsoleImage). It belongs in the
/// [`queries`](PropertyQuery::queries) of a `PropertyQuery`, but Microsoft's
/// reference doesn't say under which name.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ConsoleImageQuery {
    /// The width that the picture should have.
    #[serde(rename = "Width", skip_serializing_if = "is_default")]
    pub width: Option<u16>,

    /// The height that the picture should have.
    #[serde(rename = "Height", skip_serializing_if = "is_default")]
    pub height: Option<u16>,

    /// 1 for an image in the DMTF's `OctetString` format: it starts with its
    /// length in bytes, including these four, as a big-endian number.
    #[serde(rename = "Flags", skip_serializing_if = "is_default")]
    pub flags: Option<u32>,
}
