// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What HCS returns about compute systems and their processes.

use crate::Guid;
use crate::schema;
use crate::schema::containers::resources::IsolationType;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a compute system is doing.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum State {
    /// It was created, but not started. HCS doesn't write this one, see
    /// [`Properties::state`].
    #[default]
    Created,
    /// It runs.
    Running,
    /// It is paused.
    Paused,
    /// It stopped. HCS says so in [`Properties::stopped`] instead.
    Stopped,
    /// It is the template of clones.
    SavedAsTemplate,
    /// It is prepared for a live migration that isn't finished. Not in Microsoft's
    /// reference.
    Migrating,
    /// HCS doesn't know.
    Unknown,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// An operating system.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum OsType {
    /// HCS doesn't know.
    #[default]
    Unknown,
    /// Windows.
    Windows,
    /// Linux.
    Linux,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What a compute system is.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum SystemType {
    /// A container.
    #[default]
    Container,
    /// A VM.
    VirtualMachine,
    /// The host. Not in Microsoft's reference.
    Host,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How a compute system stopped.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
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
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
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
    /// How much memory the guest has to spare, or `i32::MAX` if the host
    /// doesn't adjust the VM's memory (`balancing_enabled`). Microsoft doesn't
    /// give the unit.
    #[serde(rename = "AvailableMemory")]
    pub available_memory: i32,

    /// How much of its memory buffer the VM has, or `i32::MAX` in the same
    /// case.
    #[serde(rename = "AvailableMemoryBuffer")]
    pub available_memory_buffer: i32,

    /// What the host keeps for the VM, in 4 KiB pages.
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
    #[serde(rename = "VirtualMachineMemory", skip_serializing_if = "is_default")]
    pub virtual_machine_memory: Option<VmMemory>,

    /// The memory of each node.
    #[serde(rename = "VirtualNodes", skip_serializing_if = "is_default")]
    pub virtual_nodes: Vec<VirtualNodeInfo>,
}

/// The processor time that a system used.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorStats {
    /// The processor time used, in units of 100 ns.
    #[serde(rename = "TotalRuntime100ns")]
    pub total_runtime100ns: u64,

    /// The part of it in user mode.
    #[serde(rename = "RuntimeUser100ns", skip_serializing_if = "is_default")]
    pub runtime_user100ns: u64,

    /// The part of it in kernel mode.
    #[serde(rename = "RuntimeKernel100ns", skip_serializing_if = "is_default")]
    pub runtime_kernel100ns: u64,
}

/// The memory that a system uses.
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

/// How much a system read and wrote.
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

/// What a compute system used so far. Of a VM, Windows only knows the processor
/// time as a whole. The rest is missing or means nothing.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Statistics {
    /// When the numbers were collected.
    #[serde(rename = "Timestamp", skip_serializing_if = "is_default")]
    pub timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// When the system started.
    #[serde(rename = "ContainerStartTime", skip_serializing_if = "is_default")]
    pub container_start_time: Option<chrono::DateTime<chrono::Utc>>,

    /// How long it has run, in units of 100 ns.
    #[serde(rename = "Uptime100ns")]
    pub uptime100ns: u64,

    /// Processor time.
    #[serde(rename = "Processor", skip_serializing_if = "is_default")]
    pub processor: Option<ProcessorStats>,

    /// Memory.
    #[serde(rename = "Memory", skip_serializing_if = "is_default")]
    pub memory: Option<MemoryStats>,

    /// Storage.
    #[serde(rename = "Storage", skip_serializing_if = "is_default")]
    pub storage: Option<StorageStats>,
}

/// A process in a container.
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
    #[serde(rename = "CreateTimestamp", skip_serializing_if = "is_default")]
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
    /// The newest minor version of each major schema version that the agent
    /// supports. The older ones work too.
    #[serde(rename = "SupportedSchemaVersions", skip_serializing_if = "is_default")]
    pub supported_schema_versions: Vec<schema::Version>,

    /// The version of the protocol they use.
    #[serde(rename = "ProtocolVersion", skip_serializing_if = "is_default")]
    pub protocol_version: u32,

    /// What the agent can do.
    #[serde(
        rename = "GuestDefinedCapabilities",
        skip_serializing_if = "is_default"
    )]
    pub guest_defined_capabilities: serde_json::Value,
}

/// How a system uses the processor's cache. Not in Microsoft's reference, so it
/// isn't known which query has this answer.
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

/// What `ComputeSystem::properties` returns, and `ComputeSystem::enumerate` for
/// each system: the answer to a
/// [`PropertyQuery`](crate::schema::requests::system::PropertyQuery). It has
/// what was asked for. What else it has depends on the query and the system:
/// the statistics of a Linux container even come without an ID. Of a system
/// that stopped, HCS only tells the ID, [`stopped`](Self::stopped) and
/// [`exit_type`](Self::exit_type).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Properties {
    /// The system's ID.
    #[serde(rename = "Id")]
    pub id: String,

    /// What it is. For a VM that stopped, HCS says
    /// [`Container`](SystemType::Container).
    #[serde(rename = "SystemType")]
    pub system_type: SystemType,

    /// Its operating system.
    #[serde(rename = "RuntimeOsType", skip_serializing_if = "is_default")]
    pub runtime_os_type: OsType,

    /// Its name.
    #[serde(rename = "Name", skip_serializing_if = "is_default")]
    pub name: String,

    /// Who it belongs to.
    #[serde(rename = "Owner", skip_serializing_if = "is_default")]
    pub owner: String,

    /// The ID that Hyper-V knows a VM by, which Hyper-V sockets need. The
    /// answer to a query without property types has it, until the VM stops.
    #[serde(rename = "RuntimeId", skip_serializing_if = "is_default")]
    pub runtime_id: Option<Guid>,

    /// The runtime ID of the template it was cloned from.
    #[serde(rename = "RuntimeTemplateId", skip_serializing_if = "is_default")]
    pub runtime_template_id: String,

    /// What it is doing. In the answer to a query without property types,
    /// `None` means [`Created`](State::Created), because HCS leaves that out,
    /// or that the system [`stopped`](Self::stopped). In other answers the
    /// state can be missing whatever it is.
    #[serde(rename = "State", skip_serializing_if = "is_default")]
    pub state: Option<State>,

    /// Whether it stopped.
    #[serde(rename = "Stopped", skip_serializing_if = "is_default")]
    pub stopped: bool,

    /// How it stopped.
    #[serde(rename = "ExitType", skip_serializing_if = "is_default")]
    pub exit_type: NotificationType,

    /// A VM's memory.
    #[serde(rename = "Memory", skip_serializing_if = "is_default")]
    pub memory: Option<MemoryInformationForVm>,

    /// What it used. For a Linux container, see
    /// [`lcow_metrics`](Self::lcow_metrics).
    #[serde(rename = "Statistics", skip_serializing_if = "is_default")]
    pub statistics: Option<Statistics>,

    /// The processes in it.
    #[serde(rename = "ProcessList", skip_serializing_if = "is_default")]
    pub process_list: Vec<ProcessDetails>,

    /// Whether it stops when its last handle closes.
    #[serde(
        rename = "TerminateOnLastHandleClosed",
        skip_serializing_if = "is_default"
    )]
    pub terminate_on_last_handle_closed: bool,

    /// The ID of the VM it runs in.
    #[serde(rename = "HostingSystemId", skip_serializing_if = "is_default")]
    pub hosting_system_id: String,

    /// The memory it shares with its host.
    #[serde(rename = "SharedMemoryRegionInfo", skip_serializing_if = "is_default")]
    pub shared_memory_region_info: Vec<SharedMemoryRegionInfo>,

    /// The connection to its agent.
    #[serde(rename = "GuestConnectionInfo", skip_serializing_if = "is_default")]
    pub guest_connection_info: Option<GuestConnectionInfo>,

    /// The answers to
    /// [`PropertyQuery::queries`](crate::schema::requests::system::PropertyQuery::queries),
    /// by name.
    /// Added in schema 2.5.
    #[serde(rename = "PropertyResponses", skip_serializing_if = "is_default")]
    pub property_responses: BTreeMap<String, crate::schema::responses::service::PropertyResponse>,

    /// The path of a running Windows container's folder in the object manager,
    /// such as `\\.\Silos\368`.
    /// Not in Microsoft's reference.
    #[serde(rename = "ObRoot", skip_serializing_if = "is_default")]
    pub ob_root: Option<String>,

    /// The number of the session in which the services of a running Windows
    /// container are.
    /// Not in Microsoft's reference.
    #[serde(rename = "ServiceSessionId", skip_serializing_if = "is_default")]
    pub service_session_id: Option<u32>,

    /// How a running Windows container is isolated. Windows Server 2022 doesn't
    /// say so.
    /// Not in Microsoft's reference.
    #[serde(rename = "IsolationType", skip_serializing_if = "is_default")]
    pub isolation_type: Option<IsolationType>,

    /// The ID that Hyper-V sockets have for a Windows container.
    /// Not in Microsoft's reference.
    #[serde(rename = "SystemGUID", skip_serializing_if = "is_default")]
    pub system_guid: Option<Guid>,

    /// What a Linux container used. The agent in its VM says it, HCS doesn't
    /// pass it on.
    /// Not in Microsoft's reference.
    #[serde(rename = "LCOWMetrics", skip_serializing_if = "is_default")]
    pub lcow_metrics: Option<super::control_group::Metrics>,
}

/// How a compute system stopped. It comes with the system's exit event, and
/// `ComputeSystem::wait_for_exit` returns it.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemExitStatus {
    /// The `HRESULT` it stopped with.
    #[serde(rename = "Status")]
    pub status: i32,

    /// How it stopped.
    /// Added in schema 2.2.
    #[serde(rename = "ExitType", skip_serializing_if = "is_default")]
    pub exit_type: NotificationType,

    /// What caused it, if HCS knows.
    /// Added in schema 2.4.
    #[serde(rename = "Attribution", skip_serializing_if = "is_default")]
    pub attribution: Vec<crate::schema::responses::attribution::AttributionRecord>,
}

/// Whether a process exited, and how. It comes with the process's exit event,
/// and `Process::properties` and `Process::wait_for_exit` return it.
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

    /// The `HRESULT` of waiting for it. 0x80070490 (`ERROR_NOT_FOUND`) means
    /// that HCS doesn't know the exit code.
    #[serde(rename = "LastWaitResult")]
    pub last_wait_result: i32,
}

/// How far the memory dump of a crashed guest got.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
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
    /// Windows writes the dump.
    Writing,
    /// The dump is complete.
    Complete,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// More about the crash of a Windows guest.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct WindowsCrashReport {
    /// The path of the dump, if `final_phase` is `Complete`.
    #[serde(rename = "DumpFile", skip_serializing_if = "is_default")]
    pub dump_file: String,

    /// The guest's major version.
    #[serde(rename = "OsMajorVersion", skip_serializing_if = "is_default")]
    pub os_major_version: u32,

    /// The guest's minor version.
    #[serde(rename = "OsMinorVersion", skip_serializing_if = "is_default")]
    pub os_minor_version: u32,

    /// The guest's build number.
    #[serde(rename = "OsBuildNumber", skip_serializing_if = "is_default")]
    pub os_build_number: u32,

    /// The major version of the guest's service pack.
    #[serde(
        rename = "OsServicePackMajorVersion",
        skip_serializing_if = "is_default"
    )]
    pub os_service_pack_major_version: u32,

    /// The minor version of the guest's service pack.
    #[serde(
        rename = "OsServicePackMinorVersion",
        skip_serializing_if = "is_default"
    )]
    pub os_service_pack_minor_version: u32,

    /// The product suites that the guest has.
    #[serde(rename = "OsSuiteMask", skip_serializing_if = "is_default")]
    pub os_suite_mask: u32,

    /// The guest's product type.
    #[serde(rename = "OsProductType", skip_serializing_if = "is_default")]
    pub os_product_type: u32,

    /// The `HRESULT` of writing the dump.
    #[serde(rename = "Status", skip_serializing_if = "is_default")]
    pub status: i32,

    /// How far the dump got.
    #[serde(rename = "FinalPhase", skip_serializing_if = "is_default")]
    pub final_phase: WindowsCrashPhase,
}

/// The crash of a VM's guest. It comes with the events `SystemCrashInitiated`
/// and `SystemCrashReport`, and `computecore::submit_wer_report` takes it.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CrashReport {
    /// The ID of the system that crashed.
    #[serde(rename = "SystemId")]
    pub system_id: String,

    /// An ID that connects the crash with other events in a trace.
    #[serde(rename = "ActivityId", skip_serializing_if = "is_default")]
    pub activity_id: Guid,

    /// More about a Windows guest, if the VM has [guest crash
    /// reporting](crate::schema::virtual_machines::Devices::guest_crash_reporting).
    #[serde(rename = "WindowsCrashInfo", skip_serializing_if = "is_default")]
    pub windows_crash_info: Option<WindowsCrashReport>,

    /// What the guest reported: for Windows, the bug check code and its four
    /// parameters.
    /// Added in schema 2.3.
    #[serde(rename = "CrashParameters", skip_serializing_if = "is_default")]
    pub crash_parameters: Vec<u64>,

    /// Text from the guest, which only Linux sends.
    /// Added in schema 2.3.
    #[serde(rename = "CrashLog", skip_serializing_if = "is_default")]
    pub crash_log: String,

    /// The `HRESULT` of reporting the crash.
    /// Added in schema 2.4.
    #[serde(rename = "Status", skip_serializing_if = "is_default")]
    pub status: Option<i32>,

    /// An ID that the guest reported. HCS doesn't know what it means.
    /// Added in schema 2.4.
    #[serde(rename = "PreOSId", skip_serializing_if = "is_default")]
    pub pre_os_id: Option<u32>,

    /// Whether the guest couldn't write a dump, because what it needs for that
    /// was missing or didn't work.
    /// Added in schema 2.4.
    #[serde(rename = "CrashStackUnavailable", skip_serializing_if = "is_default")]
    pub crash_stack_unavailable: Option<bool>,
}

/// The basic properties of a compute system. Microsoft's reference doesn't say
/// which query has this answer. `ComputeSystem::properties` and
/// `ComputeSystem::enumerate` return [`Properties`].
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ComputeSystemProperties {
    /// The system's ID.
    #[serde(rename = "Id", skip_serializing_if = "is_default")]
    pub id: Option<String>,

    /// Its name.
    #[serde(rename = "Name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    /// What it is.
    #[serde(rename = "SystemType", skip_serializing_if = "is_default")]
    pub system_type: Option<SystemType>,

    /// What it is doing.
    #[serde(rename = "State", skip_serializing_if = "is_default")]
    pub state: Option<State>,

    /// Who it belongs to.
    #[serde(rename = "Owner", skip_serializing_if = "is_default")]
    pub owner: Option<String>,

    /// The ID that Hyper-V knows it by.
    #[serde(rename = "RuntimeId", skip_serializing_if = "is_default")]
    pub runtime_id: Option<Guid>,

    /// Its operating system.
    #[serde(rename = "RuntimeOsType", skip_serializing_if = "is_default")]
    pub runtime_os_type: Option<OsType>,

    /// The ID of the VM it runs in.
    #[serde(rename = "HostingSystemId", skip_serializing_if = "is_default")]
    pub hosting_system_id: Option<String>,

    /// Whether it is a placeholder. Microsoft documents only the name.
    #[serde(rename = "IsDummy", skip_serializing_if = "is_default")]
    pub is_dummy: Option<bool>,

    /// The path of the container's folder in the object manager.
    #[serde(rename = "ObRoot", skip_serializing_if = "is_default")]
    pub ob_root: Option<String>,

    /// The runtime ID of the template it was cloned from.
    #[serde(rename = "RuntimeTemplateId", skip_serializing_if = "is_default")]
    pub runtime_template_id: Option<String>,
}

/// A picture of a VM's screen, the answer to a
/// [`ConsoleImageQuery`](crate::schema::requests::system::ConsoleImageQuery).
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ConsoleImage {
    /// The picture.
    #[serde(
        rename = "Image",
        skip_serializing_if = "is_default",
        with = "crate::schema::utils::optional_base64_text"
    )]
    pub image: Option<Vec<u8>>,
}

/// An operation on a compute system: a call, or something else that happened to
/// it, such as its exit. It comes with the event `VmLifecycle`.
/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationInfo {
    /// What was done.
    #[serde(rename = "Operation", skip_serializing_if = "is_default")]
    pub operation: Option<OperationType>,

    /// When it started.
    #[serde(rename = "StartTimestamp", skip_serializing_if = "is_default")]
    pub start_timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// When it ended.
    #[serde(rename = "EndTimestamp", skip_serializing_if = "is_default")]
    pub end_timestamp: Option<chrono::DateTime<chrono::Utc>>,

    /// How it failed, or `None` if it didn't.
    #[serde(rename = "FailureInfo", skip_serializing_if = "is_default")]
    pub failure_info: Option<OperationFailureInfo>,
}

/// What an operation did, by the call that started it.
/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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

/// How an operation failed.
/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OperationFailureInfo {
    /// The `HRESULT` of the operation.
    #[serde(rename = "Result", skip_serializing_if = "is_default")]
    pub result: Option<i32>,
}

/// The data of a notification about an operation. Microsoft's reference gives
/// it no fields, and doesn't say which event has it.
/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct OperationNotificationInfo {}

/// How far an operation is. Microsoft's reference gives it no fields, and
/// doesn't say which event has it.
/// Added in schema 2.6.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct OperationProgress {}

#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str, to_value};

    use super::*;

    /// Reads an answer, and checks that nothing of it is lost.
    fn read(text: &str) -> Properties {
        let answer: Properties = from_str(text).unwrap();
        assert_eq!(to_value(&answer).unwrap(), from_str::<Value>(text).unwrap());
        answer
    }

    // These are from answers of Windows Server 2025.

    #[test]
    fn a_vm_that_was_not_started_has_no_state() {
        let answer = read(
            r#"{"Id":"vm","SystemType":"VirtualMachine","Owner":"hcs-rs","RuntimeId":"dba69887-438a-5307-afc1-d3981f55ba47"}"#,
        );
        assert_eq!(answer.state, None);
        assert!(answer.runtime_id.is_some());
    }

    #[test]
    fn a_running_vm_has_memory_if_it_was_asked_for() {
        let answer = read(
            r#"{"Id":"vm","SystemType":"VirtualMachine","RuntimeOsType":"Windows","Owner":"hcs-rs","RuntimeId":"43fa2ff4-8840-5ca8-9c2a-0f19d77a96df","State":"Running","Memory":{"VirtualNodeCount":1,"VirtualMachineMemory":{"AvailableMemory":2147483647,"AvailableMemoryBuffer":2147483647,"ReservedMemory":262144,"AssignedMemory":327680,"SlpActive":false,"BalancingEnabled":false,"DmOperationInProgress":false},"VirtualNodes":[{"VirtualNodeIndex":0,"PhysicalNodeNumber":0,"VirtualProcessorCount":2,"MemoryUsageInPages":327680}]}}"#,
        );
        assert_eq!(answer.state, Some(State::Running));
        let memory = answer.memory.unwrap().virtual_machine_memory.unwrap();
        assert_eq!(memory.assigned_memory, 327_680);
        assert_eq!(answer.statistics, None);
    }

    #[test]
    fn a_running_container_has_no_id_for_sockets() {
        let answer = read(
            r#"{"Id":"container","SystemType":"Container","RuntimeOsType":"Windows","Owner":"hcs-rs","ObRoot":"\\\\.\\Silos\\368","State":"Running","ServiceSessionId":1,"IsolationType":"Process"}"#,
        );
        assert_eq!(answer.runtime_id, None);
        assert_eq!(answer.ob_root.unwrap(), r"\\.\Silos\368");
        assert_eq!(answer.isolation_type, Some(IsolationType::Process));
    }

    #[test]
    fn a_system_that_stopped_has_no_state() {
        let answer = read(
            r#"{"Id":"vm","SystemType":"Container","Stopped":true,"ExitType":"UnexpectedExit"}"#,
        );
        assert_eq!(answer.state, None);
        assert_eq!(answer.exit_type, NotificationType::UnexpectedExit);
    }

    #[test]
    fn an_answer_to_queries_has_no_state_either() {
        let answer = read(
            r#"{"Id":"vm","SystemType":"VirtualMachine","PropertyResponses":{"CompatibilityInfo":{"Response":{"Data":"7QYRCA=="}}}}"#,
        );
        assert_eq!((answer.state, answer.runtime_id), (None, None));
    }

    #[test]
    fn the_statistics_of_a_linux_container_are_elsewhere() {
        let answer: Properties = from_str(
            r#"{"LCOWMetrics":{"cpu":{"usage":{"kernel":9892000,"total":14838000,"user":4946000}},"memory":{"usage":{"limit":18446744073709551615,"max":2576384,"usage":737280}}}}"#,
        )
        .unwrap();
        assert_eq!(answer.statistics, None);
        assert_eq!(answer.lcow_metrics.unwrap().memory.usage.usage, 737_280);
    }
}
