// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Why a compute system stopped or a call failed.

use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// One cause of an exit or failure.
/// Added in schema 2.4.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AttributionRecord {
    /// The VM's worker process ended.
    WorkerExit(WorkerExit),
    /// The guest crashed.
    GuestCrash(GuestCrash),
    /// The guest had a triple fault.
    TripleFault(TripleFault),
    /// The host sent the VM a non-maskable interrupt.
    InjectNonMaskableInterrupt(InjectNonMaskableInterrupt),
    /// An operation failed.
    OperationFailure(OperationFailure),
    /// The system stopped.
    SystemExit(SystemExit),
    /// A virtual device failed.
    VirtualDeviceFailure(VirtualDeviceFailure),
    /// A record that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(serde_json::Value),
}

/// The end of a VM's worker process.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct WorkerExit {
    /// Its exit code.
    #[serde(rename = "ExitCode", skip_serializing_if = "is_default")]
    pub exit_code: Option<u32>,

    /// How it ended.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub exit_type: Option<WorkerExitType>,

    /// What made it end.
    #[serde(rename = "Detail", skip_serializing_if = "is_default")]
    pub detail: Option<WorkerExitDetail>,

    /// Who made it end.
    #[serde(rename = "Initiator", skip_serializing_if = "is_default")]
    pub initiator: Option<ExitInitiator>,
}

/// How a VM's worker process ended.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkerExitType {
    /// Not known.
    #[default]
    None,
    /// The VM couldn't be set up.
    InitializationFailed,
    /// The VM stopped.
    Stopped,
    /// The VM was saved.
    Saved,
    /// The VM reset, and has
    /// [`stop_on_reset`](crate::schema::VirtualMachine::stop_on_reset).
    StoppedOnReset,
    /// The process ended unexpectedly.
    UnexpectedStop,
    /// The VM couldn't reset.
    ResetFailed,
    /// The VM couldn't go on, for example because its disk failed.
    UnrecoverableError,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What made a VM's worker process end. The names are for people to read:
/// Microsoft advises programs against relying on them.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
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
    /// Replaced by
    /// [`FastSavePreservePartitionWithHandleTransfer`](Self::FastSavePreservePartitionWithHandleTransfer).
    /// Added in schema 2.5.
    FastSavePreservePartitionHandleTransferStorage,
    /// Replaced by
    /// [`FastSavePreservePartitionWithHandleTransfer`](Self::FastSavePreservePartitionWithHandleTransfer).
    /// Added in schema 2.5.
    FastSavePreservePartitionHandleTransferNetworking,
    /// Replaced by
    /// [`FastSavePreservePartitionWithHandleTransfer`](Self::FastSavePreservePartitionWithHandleTransfer).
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

/// Who stopped something.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExitInitiator {
    /// Not known.
    #[default]
    None,
    /// The guest, for example because it shut down.
    GuestOS,
    /// The program that manages the VM.
    Client,
    /// The VM or HCS, for example after an error.
    Internal,
    /// HCS doesn't know, for example because a process crashed.
    Unknown,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A crash of the guest.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GuestCrash {
    /// What the guest reported.
    #[serde(rename = "CrashParameters", skip_serializing_if = "is_default")]
    pub crash_parameters: Vec<u64>,
}

/// A triple fault of the guest.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct TripleFault {
    /// The hypervisor's code for the fault.
    #[serde(rename = "ErrorType", skip_serializing_if = "is_default")]
    pub error_type: Option<u64>,
}

/// A non-maskable interrupt (NMI) that a program on the host sent to the guest.
/// It has no fields.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct InjectNonMaskableInterrupt {}

/// A call that failed.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationFailure {
    /// What failed.
    #[serde(rename = "Detail", skip_serializing_if = "is_default")]
    pub detail: Option<OperationFailureDetail>,
}

/// What HCS was doing when a call failed.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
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
    /// The guest crashed during a call.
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

/// The end of a compute system.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemExit {
    /// Why it stopped.
    #[serde(rename = "Detail", skip_serializing_if = "is_default")]
    pub detail: Option<SystemExitDetail>,

    /// Who stopped it.
    #[serde(rename = "Initiator", skip_serializing_if = "is_default")]
    pub initiator: Option<ExitInitiator>,
}

/// Why a compute system stopped.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SystemExitDetail {
    /// Not known.
    #[default]
    Invalid,
    /// A call failed in a way from which the system couldn't recover.
    HcsApiFatalError,
    /// The HCS service stopped.
    ServiceStop,
    /// It shut down: because of `HcsShutdownComputeSystem` if the initiator is
    /// [`Client`](ExitInitiator::Client), and by itself if it is
    /// [`GuestOS`](ExitInitiator::GuestOS).
    Shutdown,
    /// `HcsTerminateComputeSystem` stopped it.
    Terminate,
    /// It wasn't expected. Other records may say more.
    UnexpectedExit,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A failure of a VM's virtual device.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualDeviceFailure {
    /// What the device was doing.
    #[serde(rename = "Detail", skip_serializing_if = "is_default")]
    pub detail: Option<VirtualDeviceFailureDetail>,

    /// The device's name.
    #[serde(rename = "Name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    /// Its ID.
    #[serde(rename = "DeviceId", skip_serializing_if = "is_default")]
    pub device_id: Option<Guid>,

    /// The ID of this instance of it.
    #[serde(rename = "InstanceId", skip_serializing_if = "is_default")]
    pub instance_id: Option<Guid>,
}

/// What a virtual device was doing when it failed. The names are for people to
/// read: Microsoft advises programs against relying on them.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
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
