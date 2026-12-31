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

/// A change to a running compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ModifySettingRequest {
    /// The path of what to change in the system's document, such as
    /// `VirtualMachine/Devices/Scsi/0/Attachments/1`.
    #[serde(default, rename = "ResourcePath", skip_serializing_if = "is_default")]
    pub resource_path: String,

    /// What to do with it.
    #[serde(rename = "RequestType")]
    pub request_type: schema::requests::ModifyRequestType,

    /// The new settings: the part of the document at that path.
    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,

    /// A change for the agent in the VM to make too: a
    /// [`GuestModifySettingRequest`](crate::schema::requests::guest::GuestModifySettingRequest)
    /// for Windows.
    #[serde(
        default,
        rename = "GuestRequest",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub guest_request: serde_json::Value,
}

/// A property of a compute system.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PropertyType {
    /// A VM's memory, as its host sees it.
    #[default]
    Memory,
    /// A VM's memory, as its guest sees it.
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
}

/// Asks for properties of a compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PropertyQuery {
    /// The properties.
    #[serde(
        default,
        rename = "PropertyTypes",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub property_types: Vec<PropertyType>,

    /// This is a new property request object, introduced in version 2.5, which
    /// takes the names of the properties and their associated query objects if
    /// needed.
    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "Queries",
        skip_serializing_if = "std::collections::HashMap::is_empty"
    )]
    pub queries: std::collections::HashMap<String, serde_json::Value>,
}

/// Which compute systems to list: those that match one value of each list
/// that has any.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SystemQuery {
    /// The systems' IDs.
    #[serde(default, rename = "Ids", skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,

    /// Their names.
    #[serde(default, rename = "Names", skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,

    /// Their types.
    #[serde(default, rename = "Types", skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<schema::responses::system::SystemType>,

    /// Their owners.
    #[serde(default, rename = "Owners", skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ConsoleImageQuery {
    /// Requested width of the resulting image.
    #[serde(default, rename = "Width", skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,

    /// Requested height of the resulting image.
    #[serde(default, rename = "Height", skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,

    /// Flags that determine certain characteristics of the output of the
    /// returned image 0x00000001ul: The image data is returned in the
    /// OctetString format defined by the DMTF. The first four bytes of the
    /// data contains the number of octets (bytes), including the four-byte
    /// length, in the big-endian format.
    #[serde(default, rename = "Flags", skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
}
