// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Why a compute system stopped or a call failed.

use serde::{Deserialize, Serialize};

/// One cause of an exit or failure. Exactly one field is set.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct AttributionRecord {
    /// The VM's worker process ended.
    #[serde(
        default,
        rename = "WorkerExit",
        skip_serializing_if = "Option::is_none"
    )]
    pub worker_exit: Option<WorkerExit>,

    /// The guest crashed.
    #[serde(
        default,
        rename = "GuestCrash",
        skip_serializing_if = "Option::is_none"
    )]
    pub guest_crash: Option<GuestCrash>,

    /// The guest had a triple fault.
    #[serde(
        default,
        rename = "TripleFault",
        skip_serializing_if = "Option::is_none"
    )]
    pub triple_fault: Option<TripleFault>,

    /// The host sent the VM a non-maskable interrupt.
    #[serde(
        default,
        rename = "InjectNonMaskableInterrupt",
        skip_serializing_if = "Option::is_none"
    )]
    pub inject_non_maskable_interrupt: Option<InjectNonMaskableInterrupt>,

    /// An operation failed.
    #[serde(
        default,
        rename = "OperationFailure",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_failure: Option<OperationFailure>,

    /// The system stopped.
    #[serde(
        default,
        rename = "SystemExit",
        skip_serializing_if = "Option::is_none"
    )]
    pub system_exit: Option<SystemExit>,

    /// A virtual device failed.
    #[serde(
        default,
        rename = "VirtualDeviceFailure",
        skip_serializing_if = "Option::is_none"
    )]
    pub virtual_device_failure: Option<VirtualDeviceFailure>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct WorkerExit {
    /// Exit code of the virtual machine worker process.
    #[serde(default, rename = "ExitCode", skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u32>,

    /// How it ended.
    #[serde(default, rename = "Type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<WorkerExitType>,

    /// What made it end.
    #[serde(default, rename = "Detail", skip_serializing_if = "Option::is_none")]
    pub detail: Option<WorkerExitDetail>,

    /// Who made it end.
    #[serde(default, rename = "Initiator", skip_serializing_if = "Option::is_none")]
    pub initiator: Option<ExitInitiator>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum WorkerExitType {
    /// Not known.
    #[default]
    None,
    /// VM Failed to initialize.
    InitializationFailed,
    /// VM shutdown after complete stop.
    Stopped,
    /// VM shutdown after complete save.
    Saved,
    /// VM reset and the VM was configured to stop on reset.
    StoppedOnReset,
    /// VM worker process exited unexpectedly.
    UnexpectedStop,
    /// VM exit after failing to reset.
    ResetFailed,
    /// VM stopped because of an unrecoverable error (e.g., storage failure).
    UnrecoverableError,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub enum WorkerExitDetail {
    #[default]
    Invalid,
    PowerOff,
    PowerOffCritical,
    Reset,
    GuestCrash,
    GuestFirmwareCrash,
    TripleFault,
    DeviceFatalApicRequest,
    DeviceFatalMsrRequest,
    DeviceFatalException,
    DeviceFatalError,
    DeviceMachineCheck,
    EmulatorError,
    VidTerminate,
    ProcessUnexpectedExit,
    InitializationFailure,
    InitializationStartTimeout,
    ColdStartFailure,
    ResetStartFailure,
    FastRestoreStartFailure,
    RestoreStartFailure,
    FastSavePreservePartition,
    FastSavePreservePartitionHandleTransfer,
    FastSave,
    CloneTemplate,
    Save,
    Migrate,
    MigrateFailure,
    CannotReferenceVm,
    MgotUnregister,
    /// deprecated; use FastSavePreservePartitionWithHandleTransfer.
    /// Added in schema 2.5.
    FastSavePreservePartitionHandleTransferStorage,
    /// deprecated; see above.
    /// Added in schema 2.5.
    FastSavePreservePartitionHandleTransferNetworking,
    /// deprecated; see above.
    /// Added in schema 2.5.
    FastSavePreservePartitionHandleTransferStorageAndNetworking,
    /// Added in schema 2.5.
    FastSavePreservePartitionHsr,
    /// Added in schema 2.5.
    FastSavePreservePartitionWithHandleTransfer,
    /// Added in schema 2.5.
    FastSaveWithHandleTransfer,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ExitInitiator {
    /// Not known.
    #[default]
    None,
    /// Initiated by the guest OS (e.g. guest OS shutdown).
    GuestOS,
    /// Initiated by the management client.
    Client,
    /// Initiated internally (e.g. due to an error) by the virtual machine or
    /// HCS.
    Internal,
    /// Initiator is unknown, e.g. a process was terminated or crashed.
    Unknown,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct GuestCrash {
    /// Crash parameters as reported by the guest.
    #[serde(
        default,
        rename = "CrashParameters",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub crash_parameters: Vec<u64>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct TripleFault {
    /// The hypervisor's code for the fault.
    #[serde(default, rename = "ErrorType", skip_serializing_if = "Option::is_none")]
    pub error_type: Option<u64>,
}

/// A non-maskable interrupt (NMI) was inject by the host management client or
/// other tool.
/// Added in schema 2.4. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct InjectNonMaskableInterrupt {}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct OperationFailure {
    /// What failed.
    #[serde(default, rename = "Detail", skip_serializing_if = "Option::is_none")]
    pub detail: Option<OperationFailureDetail>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub enum OperationFailureDetail {
    #[default]
    Invalid,
    CreateInternalError,
    ConstructStateError,
    RuntimeOsTypeMismatch,
    /// `HcsCreateComputeSystem`.
    Construct,
    /// `HcsStartComputeSystem`.
    Start,
    /// `HcsPauseComputeSystem`.
    Pause,
    /// `HcsResumeComputeSystem`.
    Resume,
    /// `HcsShutdownComputeSystem`.
    Shutdown,
    /// `HcsTerminateComputeSystem`.
    Terminate,
    /// `HcsSaveComputeSystem`.
    Save,
    /// `HcsGetComputeSystemProperties`.
    GetProperties,
    /// `HcsModifyComputeSystem`.
    Modify,
    /// `HcsCrashComputeSystem`.
    Crash,
    /// A guest OS crash occurred during an HCS API call.
    GuestCrash,
    LifecycleNotify,
    /// `HcsCreateProcess`.
    ExecuteProcess,
    /// `HcsGetProcessInfo`.
    GetProcessInfo,
    WaitForProcess,
    /// `HcsSignalProcess`.
    SignalProcess,
    /// `HcsModifyProcess`.
    ModifyProcess,
    PrepareForHosting,
    RegisterHostedSystem,
    UnregisterHostedSystem,
    PrepareForClone,
    GetCloneTemplate,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SystemExit {
    /// Why it stopped.
    #[serde(default, rename = "Detail", skip_serializing_if = "Option::is_none")]
    pub detail: Option<SystemExitDetail>,

    /// Who stopped it.
    #[serde(default, rename = "Initiator", skip_serializing_if = "Option::is_none")]
    pub initiator: Option<ExitInitiator>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum SystemExitDetail {
    /// Not known.
    #[default]
    Invalid,
    /// A non-recoverable error occurred during an HCS API call.
    HcsApiFatalError,
    /// Forced exit due to stopping the vmcompute service.
    ServiceStop,
    /// If the initiator is `ExitInitiator::Client`, the exit is due to
    /// HcsShutdownComputeSystem If the initiator is `ExitInitiator::GuestOS`,
    /// the exit was initiated by the guest OS.
    Shutdown,
    /// Forced exit due to HcsTerminateComputeSystem.
    Terminate,
    /// The system exited unexpectedly, other attribution records may provide
    /// more information.
    UnexpectedExit,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualDeviceFailure {
    /// What the device was doing.
    #[serde(default, rename = "Detail", skip_serializing_if = "Option::is_none")]
    pub detail: Option<VirtualDeviceFailureDetail>,

    /// Friendly name of the virtual device.
    #[serde(default, rename = "Name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Id of the virtual device.
    #[serde(default, rename = "DeviceId", skip_serializing_if = "Option::is_none")]
    pub device_id: Option<crate::schema::utils::Guid>,

    /// Instance Id of the virtual device.
    #[serde(
        default,
        rename = "InstanceId",
        skip_serializing_if = "Option::is_none"
    )]
    pub instance_id: Option<crate::schema::utils::Guid>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub enum VirtualDeviceFailureDetail {
    #[default]
    None,
    Create,
    Initialize,
    StartReservingResources,
    FinishReservingResources,
    FreeReservedResources,
    SaveReservedResources,
    PowerOnCold,
    PowerOnRestore,
    PowerOff,
    Save,
    Resume,
    Pause,
    EnableOptimizations,
    StartDisableOptimizations,
    FinishDisableOptimizations,
    Reset,
    PostReset,
    Teardown,
    SaveCompatibilityInfo,
    MetricRestore,
    MetricEnumerate,
    MetricEnumerateForSave,
    MetricReset,
    MetricEnable,
    MetricDisable,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
