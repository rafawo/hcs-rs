// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What the host's HCS service returns.

use crate::Guid;
use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What `computecore::service_properties` returns: the answer to a
/// [`PropertyQuery`](crate::schema::requests::service::PropertyQuery).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ServiceProperties {
    /// The properties, in the order they were asked for.
    /// [`PropertyType`](crate::schema::requests::service::PropertyType) says
    /// which type each one has.
    #[serde(rename = "Properties", skip_serializing_if = "is_default")]
    pub properties: Vec<serde_json::Value>,

    /// The answers to
    /// [`PropertyQuery::property_queries`](crate::schema::requests::service::PropertyQuery::property_queries),
    /// by name.
    /// Added in schema 2.5.
    #[serde(rename = "PropertyResponses", skip_serializing_if = "is_default")]
    pub property_responses: BTreeMap<String, PropertyResponse>,
}

/// What the service supports.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct BasicInformation {
    /// The newest minor version of each major schema version. The older ones
    /// work too.
    #[serde(rename = "SupportedSchemaVersions", skip_serializing_if = "is_default")]
    pub supported_schema_versions: Vec<schema::Version>,
}

/// Which quality of service controls the host has.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct QoSCapabilities {
    /// Whether processor time can be controlled.
    #[serde(rename = "ProcessorQoSSupported", skip_serializing_if = "is_default")]
    pub processor_qos_supported: bool,
}

/// The type of an [`EventData`].
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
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
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A value of an [`ErrorEvent`].
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct EventData {
    /// Its type.
    #[serde(rename = "Type")]
    pub data_type: EventDataType,

    /// The value. Microsoft's reference says that it is always text.
    #[serde(rename = "Value")]
    pub value: serde_json::Value,
}

/// An event that led to an error.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ErrorEvent {
    /// The message.
    #[serde(rename = "Message")]
    pub message: String,

    /// The stack at the time, as text.
    #[serde(rename = "StackTrace", skip_serializing_if = "is_default")]
    pub stack_trace: String,

    /// The ID of the event's provider.
    #[serde(rename = "Provider")]
    pub provider: Guid,

    /// The event's number.
    #[serde(rename = "EventId")]
    pub event_id: u16,

    /// The event's flags.
    #[serde(rename = "Flags", skip_serializing_if = "is_default")]
    pub flags: u32,

    /// Where it came from.
    #[serde(rename = "Source", skip_serializing_if = "is_default")]
    pub source: String,

    /// The event's values.
    #[serde(rename = "Data", skip_serializing_if = "is_default")]
    pub data: Vec<EventData>,
}

/// Why a call failed. HCS returns this document with most errors, and the crate
/// has its text in the [`detail`](crate::Error::detail) of the
/// [`Error`](crate::Error).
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
    /// Added in schema 2.4.
    #[serde(rename = "ErrorEvents", skip_serializing_if = "is_default")]
    pub error_events: Vec<ErrorEvent>,

    /// What caused it.
    /// Added in schema 2.4.
    #[serde(rename = "Attribution", skip_serializing_if = "is_default")]
    pub attribution: Vec<crate::schema::responses::attribution::AttributionRecord>,
}

/// The answer to one of the newer property queries: a value or an error.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PropertyResponse {
    /// Why the property has no value.
    #[serde(rename = "Error", skip_serializing_if = "is_default")]
    pub error: Option<ResultError>,

    /// The value, whose type depends on the property.
    #[serde(rename = "Response", skip_serializing_if = "is_default")]
    pub response: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str, json, to_value};

    use super::*;
    use crate::schema::responses::attribution::{
        AttributionRecord, OperationFailure, OperationFailureDetail,
    };

    /// Reads an error document, and checks that nothing of it is lost.
    fn read(text: &str) -> ResultError {
        let error: ResultError = from_str(text).unwrap();
        assert_eq!(to_value(&error).unwrap(), from_str::<Value>(text).unwrap());
        error
    }

    /// Windows Server 2025 answered with the first two.
    #[test]
    fn error_documents() {
        let error = read(
            r#"{"Error":-1070137075,"ErrorMessage":"The virtual machine or container JSON document is invalid.","ErrorEvents":[{"Message":"The specified compute system configuration is invalid.","Provider":"17103e3f-3c6e-4677-bb17-3b267eb5be57","EventId":11000,"Data":[{"Type":"String","Value":"0xC037010D"},{"Type":"String","Value":"Unknown object field '$.NotAField'"}]}]}"#,
        );
        assert_eq!(error.error_events[0].data[0].value, "0xC037010D");

        let error = read(
            r#"{"Error":-2147467259,"ErrorMessage":"failed to create container","Attribution":[{"OperationFailure":{"Detail":"Construct"}}]}"#,
        );
        let failure = OperationFailure {
            detail: Some(OperationFailureDetail::Construct),
        };
        let expected = [AttributionRecord::OperationFailure(failure)];
        assert_eq!(error.attribution, expected);

        let error = read(
            r#"{"Error":-1,"ErrorMessage":"","ErrorEvents":[{"Message":"","Provider":"00000000-0000-0000-0000-000000000000","EventId":0,"Data":[{"Type":"UInt32","Value":5}]}],"Attribution":[{"FromTheFuture":{"Code":3}}]}"#,
        );
        let other = AttributionRecord::Other(json!({ "FromTheFuture": { "Code": 3 } }));
        assert_eq!(error.attribution, [other]);
    }
}
