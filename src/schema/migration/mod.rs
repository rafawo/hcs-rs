// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Live migration of VMs. Not in Microsoft's reference: the types are those
//! of hcsshim.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// How to prepare a live migration: for
/// `ComputeSystem::initialize_live_migration_on_source` on the source, and in
/// [`VirtualMachine::migration_options`](crate::schema::VirtualMachine::migration_options)
/// on the destination.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationInitializeOptions {
    /// Which side this is.
    #[serde(rename = "Origin", skip_serializing_if = "is_default")]
    pub origin: Option<MigrationOrigin>,

    /// How the memory is sent. Both sides need it.
    #[serde(rename = "MemoryTransport", skip_serializing_if = "is_default")]
    pub memory_transport: Option<MigrationMemoryTransport>,

    /// How to slow the VM down while its memory is sent.
    #[serde(
        rename = "MemoryTransferThrottleParams",
        skip_serializing_if = "is_default"
    )]
    pub memory_transfer_throttle_params: Option<MemoryMigrationTransferThrottleParams>,

    /// How to compress the memory that is sent. The migration fails if only one
    /// side has this.
    #[serde(rename = "CompressionSettings", skip_serializing_if = "is_default")]
    pub compression_settings: Option<MigrationCompressionSettings>,

    /// Whether checksums verify the memory that was sent. Where this was tried,
    /// Windows Server 2025 didn't support it: the migration fails when the VM is
    /// already paused.
    #[serde(rename = "ChecksumVerification", skip_serializing_if = "is_default")]
    pub checksum_verification: Option<bool>,

    /// Whether to trace how the migration performs. The migration fails if only
    /// one side has this.
    #[serde(rename = "PerfTracingEnabled", skip_serializing_if = "is_default")]
    pub perf_tracing_enabled: Option<bool>,

    /// Whether to cancel the migration if the VM would be paused for longer
    /// than
    /// [`blackout_time_threshold_for_cancelling_migration`](MemoryMigrationTransferThrottleParams::blackout_time_threshold_for_cancelling_migration).
    #[serde(
        rename = "CancelIfBlackoutThresholdExceeds",
        skip_serializing_if = "is_default"
    )]
    pub cancel_if_blackout_threshold_exceeds: Option<bool>,

    /// Whether to wait longer, for hosts with different versions of Windows.
    #[serde(
        rename = "PrepareMemoryTransferMode",
        skip_serializing_if = "is_default"
    )]
    pub prepare_memory_transfer_mode: Option<bool>,

    /// For the destination: what the VM needs of its host, as the source tells
    /// it.
    #[serde(rename = "CompatibilityData", skip_serializing_if = "is_default")]
    pub compatibility_data: Option<CompatibilityInfo>,
}

/// How to end a live migration, for `ComputeSystem::finalize_live_migration`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationFinalizedOptions {
    /// Which side this is.
    #[serde(rename = "Origin", skip_serializing_if = "is_default")]
    pub origin: Option<MigrationOrigin>,

    /// What happens to the VM on this side.
    #[serde(rename = "FinalizedOperation", skip_serializing_if = "is_default")]
    pub finalized_operation: Option<MigrationFinalOperation>,
}

/// How to start a live migration: for
/// `ComputeSystem::start_live_migration_on_source` on the source, and in
/// [`StartOptions`] on the destination.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationStartOptions {
    /// Settings of the connection to the other host.
    #[serde(rename = "NetworkSettings", skip_serializing_if = "is_default")]
    pub network_settings: Option<MigrationNetworkSettings>,
}

/// How to transfer the VM's memory, for
/// `ComputeSystem::start_live_migration_transfer`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationTransferOptions {
    /// Which side this is.
    #[serde(rename = "Origin", skip_serializing_if = "is_default")]
    pub origin: Option<MigrationOrigin>,
}

/// How to cancel a live migration, for `ComputeSystem::cancel_live_migration`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationCancelOptions {
    /// Which side this is.
    #[serde(rename = "Origin", skip_serializing_if = "is_default")]
    pub origin: Option<MigrationOrigin>,
}

/// How to start a compute system, for `ComputeSystem::start`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct StartOptions {
    /// For the destination of a live migration.
    #[serde(
        rename = "DestinationMigrationOptions",
        skip_serializing_if = "is_default"
    )]
    pub destination_migration_options: Option<MigrationStartOptions>,
}

/// A side of a live migration.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MigrationOrigin {
    /// The host that has the VM.
    #[default]
    Source,
    /// The host that gets it.
    Destination,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How memory is sent.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MigrationMemoryTransport {
    /// Over a TCP connection.
    #[default]
    TCP,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How to slow a VM down while its memory is sent. The memory goes over in
/// several passes while the VM runs (the brownout), and in a last one while it
/// is paused (the blackout).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MemoryMigrationTransferThrottleParams {
    /// Whether to never slow it down.
    #[serde(rename = "SkipThrottling", skip_serializing_if = "is_default")]
    pub skip_throttling: Option<bool>,

    /// How much to slow it down, from 1 to 100 percent.
    #[serde(rename = "ThrottlingScale", skip_serializing_if = "is_default")]
    pub throttling_scale: Option<f64>,

    /// The least that the transfer can be throttled to, in percent.
    #[serde(
        rename = "MinimumThrottlePercentage",
        skip_serializing_if = "is_default"
    )]
    pub minimum_throttle_percentage: Option<u8>,

    /// How many passes to aim for before the VM is paused.
    #[serde(
        rename = "TargetNumberOfBrownoutTransferPasses",
        skip_serializing_if = "is_default"
    )]
    pub target_number_of_brownout_transfer_passes: Option<u32>,

    /// The pass from which on the VM is slowed down.
    #[serde(
        rename = "StartingBrownoutPassNumberForThrottling",
        skip_serializing_if = "is_default"
    )]
    pub starting_brownout_pass_number_for_throttling: Option<u32>,

    /// The most passes. After them, the VM is paused in any case.
    #[serde(
        rename = "MaximumNumberOfBrownoutTransferPasses",
        skip_serializing_if = "is_default"
    )]
    pub maximum_number_of_brownout_transfer_passes: Option<u32>,

    /// How long the last pass should take. Microsoft doesn't give the unit.
    #[serde(
        rename = "TargetBlackoutTransferTime",
        skip_serializing_if = "is_default"
    )]
    pub target_blackout_transfer_time: Option<u32>,

    /// How long the VM can be paused before the migration is cancelled, with
    /// [`cancel_if_blackout_threshold_exceeds`](MigrationInitializeOptions::cancel_if_blackout_threshold_exceeds).
    /// Microsoft doesn't give the unit.
    #[serde(
        rename = "BlackoutTimeThresholdForCancellingMigration",
        skip_serializing_if = "is_default"
    )]
    pub blackout_time_threshold_for_cancelling_migration: Option<u32>,
}

/// How memory is compressed.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationCompressionSettings {
    /// How many threads compress or decompress, at least 1. HCS lowers a number
    /// that is too high for the host or the VM.
    #[serde(rename = "ThrottleWorkerCount", skip_serializing_if = "is_default")]
    pub throttle_worker_count: Option<u32>,
}

/// What a VM needs of its host, in a form that only HCS reads.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CompatibilityInfo {
    /// The information.
    #[serde(
        rename = "Data",
        skip_serializing_if = "is_default",
        with = "crate::schema::utils::optional_base64_text"
    )]
    pub data: Option<Vec<u8>>,
}

/// What happens to a VM at the end of a live migration.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MigrationFinalOperation {
    /// It runs on.
    #[default]
    Resume,
    /// It stops.
    Stop,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Settings of the connection between the hosts.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MigrationNetworkSettings {
    /// A number for the connection, the same on both sides.
    #[serde(rename = "SessionId", skip_serializing_if = "is_default")]
    pub session_id: Option<u32>,
}

/// What happened in a live migration. It comes with the event `LiveMigration`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationSystemMigrationNotificationInfo {
    /// The side that it happened on.
    #[serde(rename = "Origin", skip_serializing_if = "is_default")]
    pub origin: Option<MigrationOrigin>,

    /// What happened.
    #[serde(rename = "Event", skip_serializing_if = "is_default")]
    pub event: Option<MigrationEvent>,

    /// How the migration ended, if it did.
    #[serde(rename = "Result", skip_serializing_if = "is_default")]
    pub result: Option<MigrationResult>,

    /// More about the event. For
    /// [`BlackoutExited`](MigrationEvent::BlackoutExited), this is a
    /// [`BlackoutExitedEventDetails`].
    #[serde(rename = "AdditionalDetails", skip_serializing_if = "is_default")]
    pub additional_details: serde_json::Value,
}

/// How long the VM stood still, the
/// [`additional_details`](OperationSystemMigrationNotificationInfo::additional_details)
/// of [`MigrationEvent::BlackoutExited`].
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct BlackoutExitedEventDetails {
    /// How long the VM was paused, in milliseconds.
    #[serde(
        rename = "BlackoutDurationMilliseconds",
        skip_serializing_if = "is_default"
    )]
    pub blackout_duration_milliseconds: Option<u64>,

    /// When the VM ran again.
    #[serde(rename = "BlackoutStopTimestamp", skip_serializing_if = "is_default")]
    pub blackout_stop_timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

/// What happens in a live migration.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MigrationEvent {
    /// Not known.
    #[default]
    Unknown,
    /// The migration is over. Whether it worked is in
    /// [`result`](OperationSystemMigrationNotificationInfo::result).
    MigrationDone,
    /// The VM is paused, and the rest of its memory is sent.
    BlackoutStarted,
    /// The VM is offline.
    OfflineDone,
    /// The VM runs again.
    BlackoutExited,
    /// The migration is set up.
    SetupDone,
    /// Memory is being sent.
    TransferInProgress,
    /// The VM was recovered after a failure.
    MigrationRecoveryDone,
    /// The migration failed.
    MigrationFailed,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How a live migration ended.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MigrationResult {
    /// Not known.
    #[default]
    Invalid,
    /// It succeeded.
    Success,
    /// It was cancelled.
    MigrationCancelled,
    /// The guest cancelled it.
    GuestInitiatedCancellation,
    /// It failed on the source.
    SourceMigrationFailed,
    /// It failed on the destination.
    DestinationMigrationFailed,
    /// It failed, and so did recovering the VM.
    MigrationRecoveryFailed,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn options_and_events() {
        let options = MigrationInitializeOptions {
            origin: Some(MigrationOrigin::Destination),
            memory_transport: Some(MigrationMemoryTransport::TCP),
            compatibility_data: Some(CompatibilityInfo {
                data: Some(vec![1, 2, 3]),
            }),
            ..MigrationInitializeOptions::default()
        };
        assert_eq!(
            serde_json::to_value(&options).unwrap(),
            json!({
                "Origin": "Destination",
                "MemoryTransport": "TCP",
                "CompatibilityData": { "Data": "AQID" },
            })
        );
        let event: OperationSystemMigrationNotificationInfo = serde_json::from_value(json!({
            "Origin": "Source",
            "Event": "BlackoutExited",
            "Result": "SomethingNew",
            "AdditionalDetails": { "BlackoutDurationMilliseconds": 12 },
        }))
        .unwrap();
        assert_eq!(event.event, Some(MigrationEvent::BlackoutExited));
        let result = MigrationResult::Other("SomethingNew".to_owned());
        assert_eq!(event.result, Some(result));
        let details: BlackoutExitedEventDetails =
            serde_json::from_value(event.additional_details).unwrap();
        assert_eq!(details.blackout_duration_milliseconds, Some(12));
    }
}
