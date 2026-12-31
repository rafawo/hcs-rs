// Copyright  rafawo (rafawo1@hotmail.com). All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ModifySettingRequest {
    #[serde(default, rename = "ResourcePath", skip_serializing_if = "is_default")]
    pub resource_path: String,

    #[serde(rename = "RequestType")]
    pub request_type: schema::requests::ModifyRequestType,

    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,

    #[serde(
        default,
        rename = "GuestRequest",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub guest_request: serde_json::Value,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PropertyType {
    #[default]
    Memory,
    GuestMemory,
    Statistics,
    ProcessList,
    TerminateOnLastHandleClosed,
    SharedMemoryRegion,
    GuestConnection,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PropertyQuery {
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

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SystemQuery {
    #[serde(default, rename = "Ids", skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,

    #[serde(default, rename = "Names", skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,

    #[serde(default, rename = "Types", skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<schema::responses::system::SystemType>,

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
