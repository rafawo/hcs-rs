// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Integration services of a VM: heartbeat, shutdown, time and key-value pairs.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Services {
    /// Heartbeat integration component that is used to detect if a VM is
    /// operational.
    #[serde(rename = "Heartbeat", skip_serializing_if = "is_default")]
    pub heartbeat: Option<Heartbeat>,

    /// Shutdown integration component that is used for any shutdown-related
    /// actions.
    #[serde(rename = "Shutdown", skip_serializing_if = "is_default")]
    pub shutdown: Option<Shutdown>,

    /// Timesync integration component that syncs the guest's time based on
    /// host's time.
    #[serde(rename = "Timesync", skip_serializing_if = "is_default")]
    pub timesync: Option<Timesync>,

    /// Key-value exchange integration component to exchange key-value pairs
    /// between host and guests.
    #[serde(rename = "KvpExchange", skip_serializing_if = "is_default")]
    pub kvp_exchange: Option<KvpExchange>,
}

/// Turns on the heartbeat service.
/// Added in schema 2.5. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Heartbeat {}

/// Turns on the shutdown service.
/// Added in schema 2.5. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Shutdown {}

/// Turns on the time synchronization service.
/// Added in schema 2.5. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Timesync {}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct KvpExchange {
    /// Whether the guest is told about its host's operating system.
    #[serde(
        rename = "EnableHostOSInfoKvpItems",
        skip_serializing_if = "is_default"
    )]
    pub enable_host_os_info_kvp_items:
        Option<crate::schema::virtual_machines::resources::StateOverride>,

    /// Pairs to set.
    #[serde(rename = "EntriesToBeAdded", skip_serializing_if = "is_default")]
    pub entries_to_be_added: std::collections::HashMap<String, String>,

    /// The keys of pairs to remove.
    #[serde(rename = "EntriesToBeRemoved", skip_serializing_if = "is_default")]
    pub entries_to_be_removed: Vec<String>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct KvpQuery {
    /// The location of the key-value pairs depending on the type of the key-
    /// value pairs.
    #[serde(rename = "Source", skip_serializing_if = "is_default")]
    pub source: Option<KvpSource>,

    /// Keys in the key-value pair to be used for the query depending on the
    /// operation.
    #[serde(rename = "Keys", skip_serializing_if = "is_default")]
    pub keys: Vec<String>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum KvpSource {
    /// This source specifies to use the location of the key-value pairs set by
    /// host.
    #[default]
    KvpSetByHost,
    /// This source specifies to use the location of the key-value pairs set by
    /// guest.
    KvpSetByGuest,
    /// This source specifies to use the location of the populated information
    /// about guest's operating system.
    GuestOSInfo,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct IntegrationComponentStatus {
    /// If IC is enabled on this compute system.
    #[serde(rename = "IsEnabled", skip_serializing_if = "is_default")]
    pub is_enabled: Option<bool>,

    /// The current state of the IC inside the VM.
    #[serde(rename = "State", skip_serializing_if = "is_default")]
    pub state: Option<IntegrationComponentOperationalState>,

    /// Explanation for the State.
    #[serde(rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: Option<IntegrationComponentOperatingStateReason>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntegrationComponentOperationalState {
    /// Not known.
    #[default]
    Unknown,
    /// It works, but not well.
    Degraded,
    /// It isn't in use.
    Dormant,
    /// It failed.
    Error,
    /// The guest stopped answering.
    LostCommunication,
    /// It failed, and won't work again.
    NonRecoverableError,
    /// The guest never answered.
    NoContact,
    /// It works.
    Ok,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntegrationComponentOperatingStateReason {
    /// Not known.
    #[default]
    Unknown,
    /// Programs in the guest have problems.
    AppsInCriticalState,
    /// The guest didn't answer in time.
    CommunicationTimedOut,
    /// The guest couldn't be reached.
    FailedCommunication,
    /// Programs in the guest are fine.
    HealthyApps,
    /// Host and guest speak different versions of the protocol.
    ProtocolMismatch,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
