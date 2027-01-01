// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Integration services of a VM: heartbeat, shutdown, time and key-value pairs.

use crate::schema::utils::is_default;
use crate::schema::virtual_machines::resources::StateOverride;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The integration services of a VM.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Services {
    /// Tells the host that the guest works.
    #[serde(rename = "Heartbeat", skip_serializing_if = "is_default")]
    pub heartbeat: Option<Heartbeat>,

    /// Shuts the guest down when the host asks for it.
    #[serde(rename = "Shutdown", skip_serializing_if = "is_default")]
    pub shutdown: Option<Shutdown>,

    /// Sets the guest's clock by the host's.
    #[serde(rename = "Timesync", skip_serializing_if = "is_default")]
    pub timesync: Option<Timesync>,

    /// Exchanges pairs of keys and values between host and guest.
    #[serde(rename = "KvpExchange", skip_serializing_if = "is_default")]
    pub kvp_exchange: Option<KvpExchange>,
}

/// Turns on the heartbeat service. It has no fields.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Heartbeat {}

/// Turns on the shutdown service. It has no fields.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Shutdown {}

/// Turns on the time synchronization service. It has no fields.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Timesync {}

/// The pairs of keys and values that host and guest exchange.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct KvpExchange {
    /// Whether the guest is told about its host's operating system.
    #[serde(
        rename = "EnableHostOSInfoKvpItems",
        skip_serializing_if = "is_default"
    )]
    pub enable_host_os_info_kvp_items: Option<StateOverride>,

    /// Pairs to set.
    #[serde(rename = "EntriesToBeAdded", skip_serializing_if = "is_default")]
    pub entries_to_be_added: BTreeMap<String, String>,

    /// The keys of pairs to remove.
    #[serde(rename = "EntriesToBeRemoved", skip_serializing_if = "is_default")]
    pub entries_to_be_removed: Vec<String>,
}

/// Asks for such pairs. Microsoft's reference doesn't say which call takes it.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct KvpQuery {
    /// Whose pairs.
    #[serde(rename = "Source", skip_serializing_if = "is_default")]
    pub source: Option<KvpSource>,

    /// The keys of the pairs.
    #[serde(rename = "Keys", skip_serializing_if = "is_default")]
    pub keys: Vec<String>,
}

/// Who set the pairs that a [`KvpQuery`] asks for.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum KvpSource {
    /// The host.
    #[default]
    KvpSetByHost,
    /// The guest.
    KvpSetByGuest,
    /// The guest's integration service, which describes the operating system.
    GuestOSInfo,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The state of an integration service. Microsoft's reference doesn't say which
/// query has this answer.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct IntegrationComponentStatus {
    /// Whether the VM has the service.
    #[serde(rename = "IsEnabled", skip_serializing_if = "is_default")]
    pub is_enabled: Option<bool>,

    /// How well it works.
    #[serde(rename = "State", skip_serializing_if = "is_default")]
    pub state: Option<IntegrationComponentOperationalState>,

    /// Why it works well or not.
    #[serde(rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: Option<IntegrationComponentOperatingStateReason>,
}

/// How well an integration service works.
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

/// Why an integration service works well or not.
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
