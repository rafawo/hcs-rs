// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Changes for the agent in a VM to make, in the `GuestRequest` of a
//! [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest).

use crate::schema;
use serde::{Deserialize, Serialize};

/// What a [`GuestModifySettingRequest`] changes.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum ModifyResourceType {
    /// The memory of a container.
    #[default]
    Memory,
    /// A folder of the host.
    MappedDirectory,
    /// A named pipe of the host.
    MappedPipe,
    /// A disk of the VM.
    MappedVirtualDisk,
    /// A container's file system.
    CombinedLayers,
    /// A network namespace.
    NetworkNamespace,
    /// Added in schema 2.3.
    CimMount,
    /// A network adapter.
    Network,
    /// Only for Linux guests. Not in Microsoft's reference.
    SCSIDevice,
    /// Only for Linux guests. Not in Microsoft's reference.
    VPCIDevice,
    /// Only for Linux guests. Not in Microsoft's reference.
    VPMemDevice,
}

/// A change for the agent to make.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct GuestModifySettingRequest {
    /// What to change.
    #[serde(rename = "ResourceType")]
    pub resource_type: ModifyResourceType,

    /// What to do with it.
    #[serde(rename = "RequestType")]
    pub request_type: schema::requests::ModifyRequestType,

    /// The new settings, whose type depends on `resource_type`.
    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,
}

/// The step of a change to a network adapter.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum NetworkModifyRequestType {
    /// Announces an adapter, before the VM gets it.
    #[default]
    PreAdd,
    /// Sets up the adapter that the VM got.
    Add,
    /// Removes it.
    Remove,
}

impl std::default::Default for NetworkAdapterId {
    fn default() -> Self {
        NetworkAdapterId::AdapterId(String::new())
    }
}

/// Which network adapter to change.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub enum NetworkAdapterId {
    /// The adapter's ID.
    AdapterId(String),
    /// Used for RS4 guests
    AdapterInstanceID(schema::utils::Guid),
}

/// A change to a network adapter for the agent to make.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NetworkModifySettingRequest {
    /// The step.
    #[serde(rename = "RequestType")]
    pub request_type: NetworkModifyRequestType,

    /// The adapter.
    #[serde(default, flatten)]
    pub adapter_id: NetworkAdapterId,

    /// Its HNS endpoint, for `PreAdd`.
    #[serde(
        default,
        rename = "Settings",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub settings: serde_json::Value,
}
