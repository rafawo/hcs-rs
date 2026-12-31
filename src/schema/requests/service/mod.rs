// Copyright  rafawo (rafawo1@hotmail.com). All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PropertyType {
    #[default]
    Basic,
    Memory,
    CpuGroup,
    ProcessorTopology,
    CacheAllocation,
    CacheMonitoring,
    ContainerCredentialGuard,
    QoSCapabilities,
    MemoryBwAllocation,
    Undefined,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct FilteredPropertyQuery {
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    #[serde(
        default,
        rename = "Filter",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub filter: serde_json::Value,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PropertyQuery {
    #[serde(default, rename = "PropertyTypes", skip_serializing_if = "is_default")]
    pub property_types: Vec<PropertyType>,

    #[serde(
        default,
        rename = "FilteredQueries",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub filtered_queries: Vec<FilteredPropertyQuery>,

    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "PropertyQueries",
        skip_serializing_if = "std::collections::HashMap::is_empty"
    )]
    pub property_queries: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ModificationRequest {
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,
}
