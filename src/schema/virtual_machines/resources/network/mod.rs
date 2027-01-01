// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The network adapters of virtual machines.

use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A network adapter.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct NetworkAdapter {
    /// The HCN endpoint it is connected to.
    #[serde(rename = "EndpointId", skip_serializing_if = "is_default")]
    pub endpoint_id: Option<Guid>,

    /// Its MAC address, which must be the endpoint's.
    #[serde(rename = "MacAddress", skip_serializing_if = "is_default")]
    pub mac_address: Option<String>,

    /// Its ID in the guest, if not the one that its name gives.
    /// Added in schema 2.4.
    #[serde(rename = "InstanceId", skip_serializing_if = "is_default")]
    pub instance_id: Option<Guid>,

    /// Whether each packet interrupts the guest at once, instead of several
    /// together. This is faster, but costs more processor time.
    /// Added in schema 2.4.
    #[serde(
        rename = "DisableInterruptBatching",
        skip_serializing_if = "is_default"
    )]
    pub disable_interrupt_batching: Option<bool>,

    /// How it uses the virtual functions of a physical adapter (SR-IOV).
    /// Added in schema 2.4.
    #[serde(rename = "IovSettings", skip_serializing_if = "is_default")]
    pub iov_settings: Option<IovSettings>,

    /// In a change, whether the adapter gets connected or disconnected.
    /// `Default` leaves that as it is.
    /// Added in schema 2.4.
    #[serde(rename = "ConnectionState", skip_serializing_if = "is_default")]
    pub connection_state: Option<crate::schema::virtual_machines::resources::StateOverride>,
}

/// I/O virtualization (SR-IOV) settings of a network adapter.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct IovSettings {
    /// How much of the physical adapter's offloading it gets, compared with
    /// others. 0 turns it off.
    #[serde(rename = "OffloadWeight", skip_serializing_if = "is_default")]
    pub offload_weight: Option<u32>,

    /// How many pairs of queues it asks for.
    #[serde(rename = "QueuePairsRequested", skip_serializing_if = "is_default")]
    pub queue_pairs_requested: Option<u32>,

    /// How much the physical adapter holds back interrupts.
    #[serde(rename = "InterruptModeration", skip_serializing_if = "is_default")]
    pub interrupt_moderation: Option<InterruptModerationMode>,
}

/// How much a network adapter holds back interrupts, to send fewer of them.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
