// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The network adapters of virtual machines.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A network adapter.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NetworkAdapter {
    /// The HCN endpoint it is connected to.
    #[serde(rename = "EndpointId")]
    pub endpoint_id: schema::utils::Guid,

    /// Its MAC address, which must be the endpoint's.
    #[serde(default, rename = "MacAddress", skip_serializing_if = "is_default")]
    pub mac_address: Option<String>,

    /// Its ID in the guest.
    #[serde(rename = "InstanceId")]
    pub instance_id: schema::utils::Guid,

    /// Disable interrupt batching (MNF) for network to decrease latency and
    /// increase throughput, at per-interrupt processing cost.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "DisableInterruptBatching",
        skip_serializing_if = "Option::is_none"
    )]
    pub disable_interrupt_batching: Option<bool>,

    /// The I/O virtualization (IOV) offloading configuration.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "IovSettings",
        skip_serializing_if = "Option::is_none"
    )]
    pub iov_settings: Option<IovSettings>,

    /// When updating a network adapter, indicates whether the adapter should
    /// be connected, disconnected, or updated in place.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "ConnectionState",
        skip_serializing_if = "Option::is_none"
    )]
    pub connection_state: Option<crate::schema::virtual_machines::resources::StateOverride>,
}

/// I/O virtualization (SR-IOV) settings of a network adapter.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct IovSettings {
    /// The weight assigned to this port for I/O virtualization (IOV)
    /// offloading. Setting this to 0 disables IOV offloading.
    #[serde(
        default,
        rename = "OffloadWeight",
        skip_serializing_if = "Option::is_none"
    )]
    pub offload_weight: Option<u32>,

    /// The number of queue pairs requested for this port for I/O
    /// virtualization (IOV) offloading.
    #[serde(
        default,
        rename = "QueuePairsRequested",
        skip_serializing_if = "Option::is_none"
    )]
    pub queue_pairs_requested: Option<u32>,

    /// The interrupt moderation mode for I/O virtualization (IOV) offloading.
    #[serde(
        default,
        rename = "InterruptModeration",
        skip_serializing_if = "Option::is_none"
    )]
    pub interrupt_moderation: Option<InterruptModerationMode>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum InterruptModerationMode {
    /// The host's default.
    #[default]
    Default,
    /// It depends on the traffic.
    Adaptive,
    /// One interrupt for each packet.
    Off,
    /// A little.
    Low,
    /// Some.
    Medium,
    /// The most.
    High,
}
