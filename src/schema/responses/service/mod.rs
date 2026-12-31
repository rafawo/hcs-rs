// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What the host's HCS service returns.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// The answer to a
/// [`PropertyQuery`](crate::schema::requests::service::PropertyQuery).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ServiceProperties {
    /// The properties, in the order they were asked for.
    #[serde(default, rename = "Properties", skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<serde_json::Value>,

    /// This is a response object, introduced in version 2.5, which takes the
    /// name of the property and its associated query object if needed.
    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "PropertyResponses",
        skip_serializing_if = "std::collections::HashMap::is_empty"
    )]
    pub property_responses: std::collections::HashMap<String, PropertyResponse>,
}

/// What the service supports.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct BasicInformation {
    /// The newest minor version of each major schema version. The older ones
    /// work too.
    #[serde(
        default,
        rename = "SupportedSchemaVersions",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub supported_schema_versions: Vec<schema::Version>,
}

/// Which quality of service controls the host has.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct QoSCapabilities {
    /// Whether processor time can be controlled.
    #[serde(
        default,
        rename = "ProcessorQoSSupported",
        skip_serializing_if = "is_default"
    )]
    pub processor_qo_s_supported: bool,
}

// Data types for event data elements, based on EVT_VARIANT_TYPE
/// The type of an [`EventData`].
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum EventDataType {
    /// No data.
    #[default]
    Empty,
    /// Text.
    String,
    /// Text that isn't Unicode.
    AnsiString,
    /// A signed 8-bit number.
    SByte,
    /// An 8-bit number.
    Byte,
    /// A signed 16-bit number.
    Int16,
    /// A 16-bit number.
    UInt16,
    /// A signed 32-bit number.
    Int32,
    /// A 32-bit number.
    UInt32,
    /// A signed 64-bit number.
    Int64,
    /// A 64-bit number.
    UInt64,
    /// A 32-bit floating-point number.
    Single,
    /// A 64-bit floating-point number.
    Double,
    /// `true` or `false`.
    Boolean,
    /// Bytes.
    Binary,
    /// A GUID.
    Guid,
}

// Event data element
/// A value of an [`ErrorEvent`].
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct EventData {
    /// Its type.
    #[serde(rename = "Type")]
    pub data_type: EventDataType,

    /// The value, as text.
    #[serde(rename = "Value")]
    pub value: String,
}

// Error descriptor that provides the info of an error object
/// An event that led to an error.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ErrorEvent {
    /// The message.
    #[serde(rename = "Message")]
    pub message: String,

    /// The stack at the time, as text.
    #[serde(default, rename = "StackTrace", skip_serializing_if = "is_default")]
    pub stack_trace: String,

    /// The ID of the event's provider.
    #[serde(rename = "Provider")]
    pub provider: schema::utils::Guid,

    /// The event's number.
    #[serde(rename = "EventId")]
    pub event_id: u16,

    /// The event's flags.
    #[serde(default, rename = "Flags", skip_serializing_if = "is_default")]
    pub flags: u32,

    /// Where it came from.
    #[serde(default, rename = "Source", skip_serializing_if = "is_default")]
    pub source: String,

    /// The event's values.
    #[serde(default, rename = "Data", skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<EventData>,
}

// Extended error information returned by the HCS
/// Why a call failed.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ResultError {
    /// The `HRESULT`.
    #[serde(rename = "Error")]
    pub error: i32,

    /// What it means.
    #[serde(rename = "ErrorMessage")]
    pub error_message: String,

    /// The events that led to it.
    #[serde(default, rename = "ErrorEvents", skip_serializing_if = "Vec::is_empty")]
    pub error_events: Vec<ErrorEvent>,

    /// Attribution record.
    /// Added in schema 2.4.
    #[serde(default, rename = "Attribution", skip_serializing_if = "Vec::is_empty")]
    pub attribution: Vec<crate::schema::responses::attribution::AttributionRecord>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PropertyResponse {
    /// Why the property has no value.
    #[serde(default, rename = "Error", skip_serializing_if = "Option::is_none")]
    pub error: Option<ResultError>,

    /// The value, whose type depends on the property.
    #[serde(default, rename = "Response", skip_serializing_if = "Option::is_none")]
    pub response: Option<serde_json::Value>,
}
