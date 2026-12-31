// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Queries and changes of the host's HCS service.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A property of the service.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PropertyType {
    /// The schema versions it supports.
    #[default]
    Basic,
    /// The host's memory.
    Memory,
    /// The host's CPU groups.
    CpuGroup,
    /// The host's processors.
    ProcessorTopology,
    /// How processor cache is divided.
    CacheAllocation,
    /// How processor cache is watched.
    CacheMonitoring,
    /// The credential guards of containers.
    ContainerCredentialGuard,
    /// Which quality of service controls the host has.
    QoSCapabilities,
    /// How memory bandwidth is divided.
    MemoryBwAllocation,
    /// No property.
    Undefined,
}

/// Asks for one property with a filter.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct FilteredPropertyQuery {
    /// The property.
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    /// The filter, whose type depends on the property.
    #[serde(
        default,
        rename = "Filter",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub filter: serde_json::Value,
}

/// Asks for properties of the service.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PropertyQuery {
    /// The properties. None is the same as `Basic`.
    #[serde(default, rename = "PropertyTypes", skip_serializing_if = "is_default")]
    pub property_types: Vec<PropertyType>,

    /// Properties with filters.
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

/// A change to the service.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ModificationRequest {
    /// The property to change.
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    /// Its new settings, whose type depends on the property.
    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,
}
