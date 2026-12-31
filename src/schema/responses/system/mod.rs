// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What HCS returns about compute systems and their processes.

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// What a compute system is doing.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum State {
    /// It was created, but not started.
    #[default]
    Created,
    /// It runs.
    Running,
    /// It is paused.
    Paused,
    /// It stopped.
    Stopped,
    /// It is the template of clones.
    SavedAsTemplate,
    /// HCS doesn't know.
    Unknown,
}

/// An operating system.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum OsType {
    /// HCS doesn't know.
    #[default]
    Unknown,
    /// Windows.
    Windows,
    /// Linux.
    Linux,
}

/// What a compute system is.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum SystemType {
    /// A container.
    #[default]
    Container,
    /// A VM.
    VirtualMachine,
    /// The host.
    Host,
}

/// How a compute system stopped.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum NotificationType {
    /// It didn't stop.
    #[default]
    None,
    /// It shut down, by itself or because it was asked to.
    GracefulExit,
    /// It was terminated.
    ForcedExit,
    /// It stopped unexpectedly.
    UnexpectedExit,
    /// HCS doesn't know.
    Unknown,
}

/// The memory of one of a VM's virtual NUMA nodes.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualNodeInfo {
    /// The node's number.
    #[serde(rename = "VirtualNodeIndex")]
    pub virtual_node_index: u8,

    /// The number of the host's node that it is on.
    #[serde(rename = "PhysicalNodeNumber")]
    pub physical_node_number: u8,

    /// How many virtual processors it has.
    #[serde(rename = "VirtualProcessorCount")]
    pub virtual_processor_count: u32,

    /// How much memory it uses, in 4 KiB pages.
    #[serde(rename = "MemoryUsageInPages")]
    pub memory_usage_in_pages: u64,
}

/// The memory of a VM as a whole.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VmMemory {
    /// How much memory the guest has to spare.
    #[serde(rename = "AvailableMemory")]
    pub available_memory: i32,

    /// How much of its memory buffer the VM has.
    #[serde(rename = "AvailableMemoryBuffer")]
    pub available_memory_buffer: i32,

    /// What the host keeps for the VM.
    #[serde(rename = "ReservedMemory")]
    pub reserved_memory: u64,

    /// What the VM has, in 4 KiB pages.
    #[serde(rename = "AssignedMemory")]
    pub assigned_memory: u64,

    /// Whether the guest's memory is partly in a file on the host (smart
    /// paging).
    #[serde(rename = "SlpActive")]
    pub slp_active: bool,

    /// Whether the host adjusts the VM's memory.
    #[serde(rename = "BalancingEnabled")]
    pub balancing_enabled: bool,

    /// Whether the host is adjusting it now.
    #[serde(rename = "DmOperationInProgress")]
    pub dm_operation_in_progress: bool,
}

/// The memory of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MemoryInformationForVm {
    /// How many virtual NUMA nodes it has.
    #[serde(rename = "VirtualNodeCount")]
    pub virtual_node_count: u8,

    /// The memory as a whole.
    #[serde(rename = "VirtualMachineMemory")]
    pub virtual_machine_memory: VmMemory,

    /// The memory of each node.
    #[serde(default, rename = "VirtualNodes", skip_serializing_if = "is_default")]
    pub virtual_nodes: Vec<VirtualNodeInfo>,
}

/// CPU runtime statistics
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorStats {
    /// The processor time used, in units of 100 ns.
    #[serde(rename = "TotalRuntime100ns")]
    pub total_runtime100ns: u64,

    /// The part of it in user mode.
    #[serde(
        default,
        rename = "RuntimeUser100ns",
        skip_serializing_if = "is_default"
    )]
    pub runtime_user100ns: u64,

    /// The part of it in kernel mode.
    #[serde(
        default,
        rename = "RuntimeKernel100ns",
        skip_serializing_if = "is_default"
    )]
    pub runtime_kernel100ns: u64,
}

/// Memory runtime statistics
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MemoryStats {
    /// The memory committed.
    #[serde(rename = "MemoryUsageCommitBytes")]
    pub memory_usage_commit_bytes: u64,

    /// The most memory that was committed.
    #[serde(rename = "MemoryUsageCommitPeakBytes")]
    pub memory_usage_commit_peak_bytes: u64,

    /// The physical memory used that isn't shared.
    #[serde(rename = "MemoryUsagePrivateWorkingSetBytes")]
    pub memory_usage_private_working_set_bytes: u64,
}

/// Storage runtime statistics
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct StorageStats {
    /// How often storage was read. A large read counts as several.
    #[serde(rename = "ReadCountNormalized")]
    pub read_count_normalized: u64,

    /// How much was read.
    #[serde(rename = "ReadSizeBytes")]
    pub read_size_bytes: u64,

    /// How often storage was written. A large write counts as several.
    #[serde(rename = "WriteCountNormalized")]
    pub write_count_normalized: u64,

    /// How much was written.
    #[serde(rename = "WriteSizeBytes")]
    pub write_size_bytes: u64,
}

/// Runtime statistics for a container
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Statistics {
    /// When the numbers were collected.
    #[serde(rename = "Timestamp")]
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// When the system started.
    #[serde(rename = "ContainerStartTime")]
    pub container_start_time: Option<chrono::DateTime<chrono::Utc>>,

    /// How long it has run, in units of 100 ns.
    #[serde(rename = "Uptime100ns")]
    pub uptime100ns: u64,

    /// Processor time.
    #[serde(rename = "Processor")]
    pub processor: ProcessorStats,

    /// Memory.
    #[serde(rename = "Memory")]
    pub memory: MemoryStats,

    /// Storage.
    #[serde(rename = "Storage")]
    pub storage: StorageStats,
}

/// Information about a process running in a container
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessDetails {
    /// The process ID.
    #[serde(rename = "ProcessId")]
    pub process_id: u32,

    /// The name of its program.
    #[serde(rename = "ImageName")]
    pub image_name: String,

    /// When it started.
    #[serde(rename = "CreateTimestamp")]
    pub create_timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// The processor time it used in user mode, in units of 100 ns.
    #[serde(rename = "UserTime100ns")]
    pub user_time100ns: u64,

    /// The processor time it used in kernel mode, in units of 100 ns.
    #[serde(rename = "KernelTime100ns")]
    pub kernel_time100ns: u64,

    /// The memory it committed.
    #[serde(rename = "MemoryCommitBytes")]
    pub memory_commit_bytes: u64,

    /// The physical memory it uses that isn't shared.
    #[serde(rename = "MemoryWorkingSetPrivateBytes")]
    pub memory_working_set_private_bytes: u64,

    /// The physical memory it uses that is shared.
    #[serde(rename = "MemoryWorkingSetSharedBytes")]
    pub memory_working_set_shared_bytes: u64,
}

/// Memory that a VM shares with its host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SharedMemoryRegionInfo {
    /// The name of the host's section.
    #[serde(rename = "SectionName")]
    pub section_name: String,

    /// Where the guest sees it.
    #[serde(rename = "GuestPhysicalAddress")]
    pub guest_physical_address: u64,
}

/// The connection to the agent in a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GuestConnectionInfo {
    /// Each schema version x.y stands for the range of versions a.b where a==x
    /// and b<=y. This list comes from the SupportedSchemaVersions field in GcsCapabilities.
    #[serde(
        default,
        rename = "SupportedSchemaVersions",
        skip_serializing_if = "is_default"
    )]
    pub supported_schema_versions: Vec<schema::Version>,

    /// The version of the protocol they use.
    #[serde(
        default,
        rename = "ProtocolVersion",
        skip_serializing_if = "is_default"
    )]
    pub protocol_version: u32,

    /// What the agent can do.
    #[serde(
        default,
        rename = "GuestDefinedCapabilities",
        skip_serializing_if = "serde_json::Value::is_null"
    )]
    pub guest_defined_capabilities: serde_json::Value,
}

/// How a system uses the processor's cache.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CacheQueryStatsResponse {
    /// How much of the level 3 cache it has.
    #[serde(rename = "L3OccupancyBytes")]
    pub l3_occupancy_bytes: u64,

    /// The memory traffic it caused.
    #[serde(rename = "L3TotalBwBytes")]
    pub l3_total_bw_bytes: u64,

    /// The part of that traffic to memory of the same NUMA node.
    #[serde(rename = "L3LocalBwBytes")]
    pub l3_local_bw_bytes: u64,
}

/// The answer to a
/// [`PropertyQuery`](crate::schema::requests::system::PropertyQuery). It
/// always says what the system is, and has only those of the other properties
/// that were asked for.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Properties {
    /// The system's ID.
    #[serde(rename = "Id")]
    pub id: String,

    /// What it is.
    #[serde(rename = "SystemType")]
    pub system_type: SystemType,

    /// Its operating system.
    #[serde(default, rename = "RuntimeOsType", skip_serializing_if = "is_default")]
    pub runtime_os_type: OsType,

    /// Its name.
    #[serde(default, rename = "Name", skip_serializing_if = "is_default")]
    pub name: String,

    /// Who it belongs to.
    #[serde(default, rename = "Owner", skip_serializing_if = "is_default")]
    pub owner: String,

    /// The ID that Hyper-V knows it by, which Hyper-V sockets need.
    #[serde(default, rename = "RuntimeId", skip_serializing_if = "is_default")]
    pub runtime_id: schema::utils::Guid,

    /// The runtime ID of the template it was cloned from.
    #[serde(
        default,
        rename = "RuntimeTemplateId",
        skip_serializing_if = "is_default"
    )]
    pub runtime_template_id: String,

    /// What it is doing.
    #[serde(default, rename = "State", skip_serializing_if = "is_default")]
    pub state: State,

    /// Whether it stopped.
    #[serde(default, rename = "Stopped", skip_serializing_if = "is_default")]
    pub stopped: bool,

    /// How it stopped.
    #[serde(default, rename = "ExitType", skip_serializing_if = "is_default")]
    pub exit_type: NotificationType,

    /// A VM's memory.
    #[serde(default, rename = "Memory", skip_serializing_if = "is_default")]
    pub memory: MemoryInformationForVm,

    /// What it used.
    #[serde(default, rename = "Statistics", skip_serializing_if = "is_default")]
    pub statistics: Statistics,

    /// The processes in it.
    #[serde(default, rename = "ProcessList", skip_serializing_if = "is_default")]
    pub process_list: Vec<ProcessDetails>,

    /// Whether it stops when its last handle closes.
    #[serde(
        default,
        rename = "TerminateOnLastHandleClosed",
        skip_serializing_if = "is_default"
    )]
    pub terminate_on_last_handle_closed: bool,

    /// The ID of the VM it runs in.
    #[serde(
        default,
        rename = "HostingSystemId",
        skip_serializing_if = "is_default"
    )]
    pub hosting_system_id: String,

    /// The memory it shares with its host.
    #[serde(
        default,
        rename = "SharedMemoryRegionInfo",
        skip_serializing_if = "is_default"
    )]
    pub shared_memory_region_info: Vec<SharedMemoryRegionInfo>,

    /// The connection to its agent.
    #[serde(
        default,
        rename = "GuestConnectionInfo",
        skip_serializing_if = "is_default"
    )]
    pub guest_connection_info: Option<GuestConnectionInfo>,

    /// This is a new response object, introduced in version 2.5, which maps
    /// the requested property names to their associated response objects.
    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "PropertyResponses",
        skip_serializing_if = "std::collections::HashMap::is_empty"
    )]
    pub property_responses:
        std::collections::HashMap<String, crate::schema::responses::service::PropertyResponse>,
}

/// What an exit event says about a compute system.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemExitStatus {
    /// The `HRESULT` it stopped with.
    #[serde(rename = "Status")]
    pub status: i32,

    /// Added in schema 2.2.
    #[serde(default, rename = "ExitType", skip_serializing_if = "is_default")]
    pub exit_type: NotificationType,

    /// Added in schema 2.4.
    #[serde(default, rename = "Attribution", skip_serializing_if = "Vec::is_empty")]
    pub attribution: Vec<crate::schema::responses::attribution::AttributionRecord>,
}

/// What an exit event says about a process.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessStatus {
    /// The process ID.
    #[serde(rename = "ProcessId")]
    pub process_id: u32,

    /// Whether the process exited.
    #[serde(rename = "Exited")]
    pub exited: bool,

    /// Its exit code, if it exited and `last_wait_result` is 0.
    #[serde(rename = "ExitCode")]
    pub exit_code: u32,

    /// The `HRESULT` of waiting for it.
    #[serde(rename = "LastWaitResult")]
    pub last_wait_result: i32,
}

/// How far the memory dump of a crashed guest got.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum WindowsCrashPhase {
    /// No dump is written.
    #[default]
    Inactive,
    /// The guest reported why it crashed.
    CrashValues,
    /// The dump is about to start.
    Starting,
    /// The dump started.
    Started,
    /// The dump is being written.
    Writing,
    /// The dump is complete.
    Complete,
}

/// Windows specific crash information
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct WindowsCrashReport {
    /// The path of the dump, if `final_phase` is `Complete`.
    #[serde(default, rename = "DumpFile", skip_serializing_if = "is_default")]
    pub dump_file: String,

    /// The guest's major version.
    #[serde(default, rename = "OsMajorVersion", skip_serializing_if = "is_default")]
    pub os_major_version: u32,

    /// The guest's minor version.
    #[serde(default, rename = "OsMinorVersion", skip_serializing_if = "is_default")]
    pub os_minor_version: u32,

    /// The guest's build number.
    #[serde(default, rename = "OsBuildNumber", skip_serializing_if = "is_default")]
    pub os_build_number: u32,

    /// The major version of the guest's service pack.
    #[serde(
        default,
        rename = "OsServicePackMajorVersion",
        skip_serializing_if = "is_default"
    )]
    pub os_service_pack_major_version: u32,

    /// The minor version of the guest's service pack.
    #[serde(
        default,
        rename = "OsServicePackMinorVersion",
        skip_serializing_if = "is_default"
    )]
    pub os_service_pack_minor_version: u32,

    /// The product suites that the guest has.
    #[serde(default, rename = "OsSuiteMask", skip_serializing_if = "is_default")]
    pub os_suite_mask: u32,

    /// The guest's product type.
    #[serde(default, rename = "OsProductType", skip_serializing_if = "is_default")]
    pub os_product_type: u32,

    /// The `HRESULT` of writing the dump.
    #[serde(default, rename = "Status", skip_serializing_if = "is_default")]
    pub status: i32,

    /// How far the dump got.
    #[serde(default, rename = "FinalPhase", skip_serializing_if = "is_default")]
    pub final_phase: WindowsCrashPhase,
}

/// crash information reported through CrashReport notifications
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CrashReport {
    /// The ID of the system that crashed.
    #[serde(rename = "SystemId")]
    pub system_id: String,

    /// An ID that connects the crash with other events in a trace.
    #[serde(default, rename = "ActivityId", skip_serializing_if = "is_default")]
    pub activity_id: schema::utils::Guid,

    /// More about a Windows guest, if the VM has [guest crash
    /// reporting](crate::schema::virtual_machines::Devices::guest_crash_reporting).
    #[serde(
        default,
        rename = "WindowsCrashInfo",
        skip_serializing_if = "is_default"
    )]
    pub windows_crash_info: Option<WindowsCrashReport>,

    /// What the guest reported: for Windows, the bug check code and its four
    /// parameters.
    #[serde(
        default,
        rename = "CrashParameters",
        skip_serializing_if = "is_default"
    )]
    pub crash_parameters: Vec<u64>,

    /// Text from the guest, which only Linux sends.
    #[serde(default, rename = "CrashLog", skip_serializing_if = "is_default")]
    pub crash_log: String,

    /// Provides overall status on crash reporting, S_OK indicates success,
    /// other HRESULT values on error.
    /// Added in schema 2.4.
    #[serde(default, rename = "Status", skip_serializing_if = "Option::is_none")]
    pub status: Option<i32>,

    /// Opaque guest OS reported ID.
    /// Added in schema 2.4.
    #[serde(default, rename = "PreOSId", skip_serializing_if = "Option::is_none")]
    pub pre_os_id: Option<u32>,

    /// If true, the guest OS reported that a crash dump stack/handler was
    /// unavailable or could not be invoked.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "CrashStackUnavailable",
        skip_serializing_if = "Option::is_none"
    )]
    pub crash_stack_unavailable: Option<bool>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ComputeSystemProperties {
    /// The system's ID.
    #[serde(default, rename = "Id", skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    /// Its name.
    #[serde(default, rename = "Name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// What it is.
    #[serde(
        default,
        rename = "SystemType",
        skip_serializing_if = "Option::is_none"
    )]
    pub system_type: Option<SystemType>,

    /// What it is doing.
    #[serde(default, rename = "State", skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,

    /// Who it belongs to.
    #[serde(default, rename = "Owner", skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,

    /// The ID that Hyper-V knows it by.
    #[serde(default, rename = "RuntimeId", skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<crate::schema::utils::Guid>,

    /// Its operating system.
    #[serde(
        default,
        rename = "RuntimeOsType",
        skip_serializing_if = "Option::is_none"
    )]
    pub runtime_os_type: Option<OsType>,

    /// The ID of the VM it runs in.
    #[serde(
        default,
        rename = "HostingSystemId",
        skip_serializing_if = "Option::is_none"
    )]
    pub hosting_system_id: Option<String>,

    /// Whether it is a placeholder. Microsoft documents only the name.
    #[serde(default, rename = "IsDummy", skip_serializing_if = "Option::is_none")]
    pub is_dummy: Option<bool>,

    /// The path of the container's folder in the object manager.
    #[serde(default, rename = "ObRoot", skip_serializing_if = "Option::is_none")]
    pub ob_root: Option<String>,

    /// The runtime ID of the template it was cloned from.
    #[serde(
        default,
        rename = "RuntimeTemplateId",
        skip_serializing_if = "Option::is_none"
    )]
    pub runtime_template_id: Option<String>,
}

/// A picture of a VM's screen.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ConsoleImage {
    /// The picture.
    #[serde(
        default,
        rename = "Image",
        skip_serializing_if = "Option::is_none",
        with = "crate::schema::utils::optional_base64"
    )]
    pub image: Option<Vec<u8>>,
}

/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationInfo {
    /// Type of the operation.
    #[serde(default, rename = "Operation", skip_serializing_if = "Option::is_none")]
    pub operation: Option<OperationType>,

    /// Start time of the operation.
    #[serde(
        default,
        rename = "StartTimestamp",
        skip_serializing_if = "Option::is_none"
    )]
    pub start_timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// End time of the operation.
    #[serde(
        default,
        rename = "EndTimestamp",
        skip_serializing_if = "Option::is_none"
    )]
    pub end_timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// Contains extra information if the operation failed. If this field is
    /// not present, the operation succeeded.
    #[serde(
        default,
        rename = "FailureInfo",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure_info: Option<OperationFailureInfo>,
}

/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum OperationType {
    /// Not known.
    #[default]
    None,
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
    /// `HcsCreateProcess`.
    ExecuteProcess,
    /// `HcsGetProcessInfo`.
    GetProcessInfo,
    /// `HcsSignalProcess`.
    SignalProcess,
    /// `HcsModifyProcess`.
    ModifyProcess,
    /// `HcsCancelOperation`.
    CancelOperation,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationFailureInfo {
    /// The `HRESULT` of the operation.
    #[serde(default, rename = "Result", skip_serializing_if = "Option::is_none")]
    pub result: Option<i32>,
}

/// Payload of an operation's notification.
/// Added in schema 2.6. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct OperationNotificationInfo {}

/// Progress of an operation.
/// Added in schema 2.6. It has no fields.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct OperationProgress {}
