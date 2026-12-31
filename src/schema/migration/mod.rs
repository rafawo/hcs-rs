// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Live migration of VMs. Not in Microsoft's reference: the types are those
//! of hcsshim.

use serde::{Deserialize, Serialize};

/// A set of options for the migration workflow.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationInitializeOptions {
    /// The side of migration the workflow is performed on.
    #[serde(default, rename = "Origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<MigrationOrigin>,

    /// Specifies the settings for memory transfer during migration. On source,
    /// this setting is required when migration is started. On destination, this
    /// setting is required when migration is initiated.
    #[serde(
        default,
        rename = "MemoryTransport",
        skip_serializing_if = "Option::is_none"
    )]
    pub memory_transport: Option<MigrationMemoryTransport>,

    /// Specifies settings for throttling during memory transfer.
    #[serde(
        default,
        rename = "MemoryTransferThrottleParams",
        skip_serializing_if = "Option::is_none"
    )]
    pub memory_transfer_throttle_params: Option<MemoryMigrationTransferThrottleParams>,

    /// Specifies additional settings when compression is enabled.
    #[serde(
        default,
        rename = "CompressionSettings",
        skip_serializing_if = "Option::is_none"
    )]
    pub compression_settings: Option<MigrationCompressionSettings>,

    /// Enables memory checksum verification.
    #[serde(
        default,
        rename = "ChecksumVerification",
        skip_serializing_if = "Option::is_none"
    )]
    pub checksum_verification: Option<bool>,

    /// Enables performance tracing during migration.
    #[serde(
        default,
        rename = "PerfTracingEnabled",
        skip_serializing_if = "Option::is_none"
    )]
    pub perf_tracing_enabled: Option<bool>,

    /// Cancels the operation if the blackout threshold is exceeded.
    #[serde(
        default,
        rename = "CancelIfBlackoutThresholdExceeds",
        skip_serializing_if = "Option::is_none"
    )]
    pub cancel_if_blackout_threshold_exceeds: Option<bool>,

    /// Extends timeout for cross-version live migration.
    #[serde(
        default,
        rename = "PrepareMemoryTransferMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub prepare_memory_transfer_mode: Option<bool>,

    /// The compatibility information required for the destination VM.
    #[serde(
        default,
        rename = "CompatibilityData",
        skip_serializing_if = "Option::is_none"
    )]
    pub compatibility_data: Option<CompatibilityInfo>,
}

/// A set of additional options used for HcsLiveMigrationFinalization.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationFinalizedOptions {
    /// The side of migration the workflow is performed on.
    #[serde(default, rename = "Origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<MigrationOrigin>,

    /// The final state transition for the VM as part of concluding the LM
    /// workflow.
    #[serde(
        default,
        rename = "FinalizedOperation",
        skip_serializing_if = "Option::is_none"
    )]
    pub finalized_operation: Option<MigrationFinalOperation>,
}

/// Specifies options for starting a migration.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationStartOptions {
    /// Specifies network settings for the socket provided.
    #[serde(
        default,
        rename = "NetworkSettings",
        skip_serializing_if = "Option::is_none"
    )]
    pub network_settings: Option<MigrationNetworkSettings>,
}

/// Specifies options for the migration transfer phase.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationTransferOptions {
    /// The side of migration the workflow is performed on.
    #[serde(default, rename = "Origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<MigrationOrigin>,
}

/// A set of options used to cancel a live migration.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationCancelOptions {
    /// The side of migration the workflow is performed on.
    #[serde(default, rename = "Origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<MigrationOrigin>,
}

/// Specifies options for starting a compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct StartOptions {
    /// Specifies settings to use when starting a migration on the destination
    /// side.
    #[serde(
        default,
        rename = "DestinationMigrationOptions",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination_migration_options: Option<MigrationStartOptions>,
}

/// Where migration is initiated from.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum MigrationOrigin {
    /// The source side of migration.
    #[default]
    Source,
    /// The destination side of migration.
    Destination,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The transport protocol used for memory transfer during migration.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum MigrationMemoryTransport {
    /// The VM memory is copied over a TCP/IP connection.
    #[default]
    TCP,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Specifies settings for migration memory transfer throttling.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MemoryMigrationTransferThrottleParams {
    /// Whether throttling should be skipped.
    #[serde(
        default,
        rename = "SkipThrottling",
        skip_serializing_if = "Option::is_none"
    )]
    pub skip_throttling: Option<bool>,

    /// The scale of the throttling as a percentage (1-100).
    #[serde(
        default,
        rename = "ThrottlingScale",
        skip_serializing_if = "Option::is_none"
    )]
    pub throttling_scale: Option<f64>,

    /// The minimum percentage to which memory transfer can be throttled.
    #[serde(
        default,
        rename = "MinimumThrottlePercentage",
        skip_serializing_if = "Option::is_none"
    )]
    pub minimum_throttle_percentage: Option<u8>,

    /// The number of passes targeted before the VM enters blackout.
    #[serde(
        default,
        rename = "TargetNumberOfBrownoutTransferPasses",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_number_of_brownout_transfer_passes: Option<u32>,

    /// The transfer pass where throttling begins.
    #[serde(
        default,
        rename = "StartingBrownoutPassNumberForThrottling",
        skip_serializing_if = "Option::is_none"
    )]
    pub starting_brownout_pass_number_for_throttling: Option<u32>,

    /// The maximum number of passes before forcing blackout.
    #[serde(
        default,
        rename = "MaximumNumberOfBrownoutTransferPasses",
        skip_serializing_if = "Option::is_none"
    )]
    pub maximum_number_of_brownout_transfer_passes: Option<u32>,

    /// The expected duration for blackout transfer time.
    #[serde(
        default,
        rename = "TargetBlackoutTransferTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_blackout_transfer_time: Option<u32>,

    /// The blackout duration threshold for cancelling migration.
    #[serde(
        default,
        rename = "BlackoutTimeThresholdForCancellingMigration",
        skip_serializing_if = "Option::is_none"
    )]
    pub blackout_time_threshold_for_cancelling_migration: Option<u32>,
}

/// Specifies compression settings for migration.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationCompressionSettings {
    /// The compression or decompression thread count. Values higher than what
    /// the host and VM configuration can support will be adjusted. The value
    /// should be non-zero.
    #[serde(
        default,
        rename = "ThrottleWorkerCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub throttle_worker_count: Option<u32>,
}

/// Opaque VM compatibility data, primarily used in migration.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CompatibilityInfo {
    /// The raw compatibility information.
    #[serde(
        default,
        rename = "Data",
        skip_serializing_if = "Option::is_none",
        with = "crate::schema::utils::optional_base64"
    )]
    pub data: Option<Vec<u8>>,
}

/// The final operation performed on the compute system to finalize the live
/// migration workflow.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum MigrationFinalOperation {
    /// Resumes the VM.
    #[default]
    Resume,
    /// Stops the VM.
    Stop,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Specifies the transport protocol for network connection provided by client.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MigrationNetworkSettings {
    /// The session ID associated with the socket connection between source and
    /// destination.
    #[serde(default, rename = "SessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u32>,
}

/// A notification payload describing the current state of an in-progress live
/// migration operation. It is emitted by HCS over the migration notification
/// channel as the workflow progresses.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct OperationSystemMigrationNotificationInfo {
    /// Which side of the live migration this notification pertains to (source
    /// or destination).
    #[serde(default, rename = "Origin", skip_serializing_if = "Option::is_none")]
    pub origin: Option<MigrationOrigin>,

    /// The type of live migration event being reported.
    #[serde(default, rename = "Event", skip_serializing_if = "Option::is_none")]
    pub event: Option<MigrationEvent>,

    /// An optional outcome accompanying the event. It is typically populated
    /// for terminal events.
    #[serde(default, rename = "Result", skip_serializing_if = "Option::is_none")]
    pub result: Option<MigrationResult>,

    /// Carries extra event-specific information whose schema depends on the
    /// event being reported. HCS models this as the schema `Any` type; we keep
    /// it as raw JSON so callers can decode it into the concrete event-specific
    /// struct (e.g. BlackoutExitedEventDetails for
    /// MigrationEventBlackoutExited) once they have inspected Event.
    #[serde(
        default,
        rename = "AdditionalDetails",
        skip_serializing_if = "Option::is_none"
    )]
    pub additional_details: Option<serde_json::Value>,
}

/// Carries additional details reported alongside MigrationEventBlackoutExited,
/// describing the blackout that just ended. Mirrors the HCS
/// MigrationBlackoutExitedEventDetails schema.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct BlackoutExitedEventDetails {
    /// The duration of the blackout phase, in milliseconds.
    #[serde(
        default,
        rename = "BlackoutDurationMilliseconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub blackout_duration_milliseconds: Option<u64>,

    /// The timestamp at which the blackout phase ended.
    #[serde(
        default,
        rename = "BlackoutStopTimestamp",
        skip_serializing_if = "Option::is_none"
    )]
    pub blackout_stop_timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

/// Describes a live migration event reported by HCS.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum MigrationEvent {
    /// An unspecified or unrecognized event.
    #[default]
    Unknown,
    /// Migration has completed.
    MigrationDone,
    /// The VM has entered the blackout phase.
    BlackoutStarted,
    /// Taking the VM offline has completed.
    OfflineDone,
    /// The VM has successfully started again after the blackout phase.
    BlackoutExited,
    /// The live migration setup has completed.
    SetupDone,
    /// The VM is still transferring memory and other necessary state.
    TransferInProgress,
    /// Migration recovery has been performed.
    MigrationRecoveryDone,
    /// Migration failed.
    MigrationFailed,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Describes the possible result of a migration operation.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum MigrationResult {
    /// An invalid or unspecified result.
    #[default]
    Invalid,
    /// The migration operation succeeded.
    Success,
    /// The migration was cancelled.
    MigrationCancelled,
    /// The guest initiated the cancellation.
    GuestInitiatedCancellation,
    /// The migration failed on the source side.
    SourceMigrationFailed,
    /// The migration failed on the destination side.
    DestinationMigrationFailed,
    /// The migration recovery failed.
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
            serde_json::from_value(event.additional_details.unwrap()).unwrap();
        assert_eq!(details.blackout_duration_milliseconds, Some(12));
    }
}
