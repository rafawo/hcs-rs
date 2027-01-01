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
use std::collections::BTreeMap;

/// A property of the service. Only [`CpuGroup`](Self::CpuGroup) and
/// [`ContainerCredentialGuard`](Self::ContainerCredentialGuard) can be changed.
#[doc(alias = "GetPropertyType")]
#[doc(alias = "ModifyPropertyType")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum PropertyType {
    /// The schema versions it supports: a
    /// [`BasicInformation`](crate::schema::responses::service::BasicInformation).
    #[default]
    Basic,
    /// The host's memory. The crate has no type for the answer. Not in
    /// Microsoft's reference.
    Memory,
    /// The host's CPU groups: a
    /// [`CpuGroupConfigurations`](crate::schema::processors::CpuGroupConfigurations).
    /// A change is a
    /// [`HostProcessorModificationRequest`](crate::schema::processors::HostProcessorModificationRequest).
    CpuGroup,
    /// The host's processors: a
    /// [`ProcessorTopology`](crate::schema::processors::ProcessorTopology).
    ProcessorTopology,
    /// How processor cache is divided. The crate has no type for the answer.
    /// Not in Microsoft's reference.
    CacheAllocation,
    /// How processor cache is watched. The crate has no type for the answer.
    /// Not in Microsoft's reference.
    CacheMonitoring,
    /// The credential guards of containers: a
    /// [`CcgSystemInfo`](crate::schema::containers::credential_guard::CcgSystemInfo).
    /// A change is a
    /// [`CcgOperationRequest`](crate::schema::containers::credential_guard::CcgOperationRequest).
    ContainerCredentialGuard,
    /// Which quality of service controls the host has: a
    /// [`QoSCapabilities`](crate::schema::responses::service::QoSCapabilities).
    QoSCapabilities,
    /// How memory bandwidth is divided. The crate has no type for the answer.
    /// Not in Microsoft's reference.
    MemoryBwAllocation,
    /// No property. Not in Microsoft's reference.
    Undefined,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Asks for one property with a filter. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct FilteredPropertyQuery {
    /// The property.
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    /// The filter, whose type depends on the property.
    #[serde(rename = "Filter", skip_serializing_if = "is_default")]
    pub filter: serde_json::Value,
}

/// Asks for properties of the service, with `computecore::service_properties`.
/// The answer is a
/// [`ServiceProperties`](crate::schema::responses::service::ServiceProperties).
#[doc(alias = "Service_PropertyQuery")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PropertyQuery {
    /// The properties. None is the same as `Basic`.
    #[serde(rename = "PropertyTypes", skip_serializing_if = "is_default")]
    pub property_types: Vec<PropertyType>,

    /// Properties with filters. Not in Microsoft's reference.
    #[serde(rename = "FilteredQueries", skip_serializing_if = "is_default")]
    pub filtered_queries: Vec<FilteredPropertyQuery>,

    /// Newer properties, by name. The value is the document of the property's
    /// query, or `null` if it needs none. The answers are in
    /// [`ServiceProperties::property_responses`](crate::schema::responses::service::ServiceProperties::property_responses).
    /// Added in schema 2.5.
    #[serde(rename = "PropertyQueries", skip_serializing_if = "is_default")]
    pub property_queries: BTreeMap<String, serde_json::Value>,
}

/// A change to the service, for `computecore::modify_service_settings`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ModificationRequest {
    /// What to change: [`CpuGroup`](PropertyType::CpuGroup) or
    /// [`ContainerCredentialGuard`](PropertyType::ContainerCredentialGuard).
    #[serde(rename = "PropertyType")]
    pub property_type: PropertyType,

    /// The change. [`PropertyType`] says which type it has.
    #[serde(rename = "Settings", skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,
}
