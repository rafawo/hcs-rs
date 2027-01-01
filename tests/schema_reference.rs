// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Compares the schema's types with Microsoft's reference:
//! <https://learn.microsoft.com/virtualization/api/hcs/schemareference>.
//!
//! `schema_reference.json` has the reference's enums, with their names, and its
//! structs, with their fields and the type of each. `@` is followed by the
//! schema version that added the name or field. `@extra` is for what the
//! reference lacks: names of hcsshim, of older versions of the schema, and of
//! real answers.
//!
//! For a new name or field, add it to that file and to the crate's type. A new
//! type also goes to the list below.

#![cfg(feature = "schema")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// A type of the reference, and the crate's type for it.
struct Known {
    name: &'static str,
    path: &'static str,
    /// Reads a document, and returns what the type writes again.
    round_trip: fn(&Value) -> Result<Value, String>,
}

fn round_trip<T: Serialize + DeserializeOwned>(document: &Value) -> Result<Value, String> {
    let value: T = serde_json::from_value(document.clone()).map_err(|error| error.to_string())?;
    serde_json::to_value(value).map_err(|error| error.to_string())
}

macro_rules! types {
    ($($name:literal => $type:path,)*) => {
        const TYPES: &[Known] = &[$(Known {
            name: $name,
            path: stringify!($type),
            round_trip: round_trip::<$type>,
        }),*];
    };
}

types! {
    "ApplySecureBootTemplateType" => hcs_rs::schema::virtual_machines::resources::ApplySecureBootTemplateType,
    "Attachment" => hcs_rs::schema::virtual_machines::resources::storage::Attachment,
    "AttachmentType" => hcs_rs::schema::virtual_machines::resources::storage::AttachmentType,
    "AttributionRecord" => hcs_rs::schema::responses::attribution::AttributionRecord,
    "BasicInformation" => hcs_rs::schema::responses::service::BasicInformation,
    "Battery" => hcs_rs::schema::virtual_machines::resources::Battery,
    "BlackoutExitedEventDetails" => hcs_rs::schema::migration::BlackoutExitedEventDetails,
    "CPUStat" => hcs_rs::schema::responses::control_group::Cpu,
    "CPUUsage" => hcs_rs::schema::responses::control_group::CpuUsage,
    "CacheMode" => hcs_rs::schema::common::resources::CacheMode,
    "CacheQueryStatsResponse" => hcs_rs::schema::responses::system::CacheQueryStatsResponse,
    "CachingMode" => hcs_rs::schema::virtual_machines::resources::storage::CachingMode,
    "Chipset" => hcs_rs::schema::virtual_machines::resources::Chipset,
    "CimMount" => hcs_rs::schema::virtual_machines::resources::CimMount,
    "CloseHandle" => hcs_rs::schema::process::CloseHandle,
    "ComPort" => hcs_rs::schema::virtual_machines::resources::ComPort,
    "CombinedLayers" => hcs_rs::schema::containers::resources::CombinedLayers,
    "CompatibilityInfo" => hcs_rs::schema::migration::CompatibilityInfo,
    "ComputeSystem" => hcs_rs::schema::ComputeSystem,
    "ComputeSystemProperties" => hcs_rs::schema::responses::system::ComputeSystemProperties,
    "ConsoleImage" => hcs_rs::schema::responses::system::ConsoleImage,
    "ConsoleImageQuery" => hcs_rs::schema::requests::system::ConsoleImageQuery,
    "ConsoleSize" => hcs_rs::schema::process::ConsoleSize,
    "Container" => hcs_rs::schema::Container,
    "ContainerCredentialGuardAddInstanceRequest" => hcs_rs::schema::containers::credential_guard::CcgAddInstanceRequest,
    "ContainerCredentialGuardHvSocketServiceConfig" => hcs_rs::schema::containers::credential_guard::CcgHvSocketServiceConfig,
    "ContainerCredentialGuardInstance" => hcs_rs::schema::containers::credential_guard::CcgInstance,
    "ContainerCredentialGuardRemoveInstanceRequest" => hcs_rs::schema::containers::credential_guard::CcgRemoveInstanceRequest,
    "ContainerCredentialGuardState" => hcs_rs::schema::containers::credential_guard::CcgState,
    "ContainerCredentialGuardSystemInfo" => hcs_rs::schema::containers::credential_guard::CcgSystemInfo,
    "ContainerCredentialGuardTransport" => hcs_rs::schema::containers::credential_guard::CcgTransport,
    "Container_HvSocket" => hcs_rs::schema::containers::resources::HvSocket,
    "Container_IsolationType" => hcs_rs::schema::containers::resources::IsolationType,
    "Container_Memory" => hcs_rs::schema::containers::resources::Memory,
    "Container_Processor" => hcs_rs::schema::containers::resources::Processor,
    "ContainersDef_BatchedBinding" => hcs_rs::schema::container_definition::BatchedBinding,
    "ContainersDef_Container" => hcs_rs::schema::container_definition::ContainerDefinition,
    "ContainersDef_Device" => hcs_rs::schema::container_definition::DeviceDefinition,
    "CpuGroup" => hcs_rs::schema::processors::CpuGroup,
    "CpuGroupAffinity" => hcs_rs::schema::processors::CpuGroupAffinity,
    "CpuGroupConfig" => hcs_rs::schema::processors::CpuGroupConfig,
    "CpuGroupConfigurations" => hcs_rs::schema::processors::CpuGroupConfigurations,
    "CpuGroupProperty" => hcs_rs::schema::processors::CpuGroupProperty,
    "CrashOptions" => hcs_rs::schema::options::CrashOptions,
    "CrashReport" => hcs_rs::schema::responses::system::CrashReport,
    "CrashType" => hcs_rs::schema::options::CrashType,
    "CreateGroupOperation" => hcs_rs::schema::processors::CreateGroupOperation,
    "DebugOptions" => hcs_rs::schema::virtual_machines::DebugOptions,
    "DeleteGroupOperation" => hcs_rs::schema::processors::DeleteGroupOperation,
    "Device" => hcs_rs::schema::device_assignment::Device,
    "DeviceCategory" => hcs_rs::schema::container_definition::DeviceCategory,
    "DeviceExtension" => hcs_rs::schema::container_definition::DeviceExtension,
    "DeviceInstance" => hcs_rs::schema::container_definition::DeviceInstance,
    "DeviceNamespace" => hcs_rs::schema::container_definition::DeviceNamespace,
    "DeviceType" => hcs_rs::schema::device_assignment::DeviceType,
    "Devices" => hcs_rs::schema::virtual_machines::Devices,
    "EnhancedModeVideo" => hcs_rs::schema::virtual_machines::resources::EnhancedModeVideo,
    "EnlightenmentModifications" => hcs_rs::schema::processors::EnlightenmentModifications,
    "ErrorEvent" => hcs_rs::schema::responses::service::ErrorEvent,
    "EventData" => hcs_rs::schema::responses::service::EventData,
    "EventDataType" => hcs_rs::schema::responses::service::EventDataType,
    "ExitInitiator" => hcs_rs::schema::responses::attribution::ExitInitiator,
    "ExportLayerOptions" => hcs_rs::schema::options::ExportLayerOptions,
    "FileSystemFilterType" => hcs_rs::schema::layer_management::FileSystemFilterType,
    "FilesystemIsolationMode" => hcs_rs::schema::container_definition::FilesystemIsolationMode,
    "FilesystemLayer" => hcs_rs::schema::container_definition::FilesystemLayer,
    "FilesystemNamespace" => hcs_rs::schema::container_definition::FilesystemNamespace,
    "FilesystemNestingMode" => hcs_rs::schema::container_definition::FilesystemNestingMode,
    "FilteredPropertyQuery" => hcs_rs::schema::requests::service::FilteredPropertyQuery,
    "FirmwareFile" => hcs_rs::schema::virtual_machines::resources::FirmwareFile,
    "FlexibleIoDevice" => hcs_rs::schema::virtual_machines::resources::vpci::FlexibleIoDevice,
    "FlexibleIoDeviceHostingModel" => hcs_rs::schema::virtual_machines::resources::vpci::FlexibleIoDeviceHostingModel,
    "GetPropertyType" => hcs_rs::schema::requests::service::PropertyType,
    "GpuAssignmentMode" => hcs_rs::schema::virtual_machines::resources::gpu::GpuAssignmentMode,
    "GpuConfiguration" => hcs_rs::schema::virtual_machines::resources::gpu::GpuConfiguration,
    "GuestConnection" => hcs_rs::schema::virtual_machines::GuestConnection,
    "GuestConnectionInfo" => hcs_rs::schema::responses::system::GuestConnectionInfo,
    "GuestCrash" => hcs_rs::schema::responses::attribution::GuestCrash,
    "GuestCrashReporting" => hcs_rs::schema::virtual_machines::resources::GuestCrashReporting,
    "GuestModifySettingRequest" => hcs_rs::schema::requests::guest::GuestModifySettingRequest,
    "GuestOs" => hcs_rs::schema::GuestOs,
    "GuestState" => hcs_rs::schema::virtual_machines::GuestState,
    "GuestStateFileType" => hcs_rs::schema::virtual_machines::GuestStateFileType,
    "Heartbeat" => hcs_rs::schema::virtual_machines::services::Heartbeat,
    "HostFiles" => hcs_rs::schema::container_definition::HostFiles,
    "HostedSystem" => hcs_rs::schema::HostedSystem,
    "HugetlbStat" => hcs_rs::schema::responses::control_group::HugePages,
    "HvSocketAddress" => hcs_rs::schema::virtual_machines::resources::HvSocketAddress,
    "HvSocketServiceConfig" => hcs_rs::schema::hvsocket::HvSocketServiceConfig,
    "HvSocketSystemConfig" => hcs_rs::schema::hvsocket::HvSocketSystemConfig,
    "IdleProcessorsRequest" => hcs_rs::schema::processors::IdleProcessorsRequest,
    "InjectNonMaskableInterrupt" => hcs_rs::schema::responses::attribution::InjectNonMaskableInterrupt,
    "IntegrationComponentOperatingStateReason" => hcs_rs::schema::virtual_machines::services::IntegrationComponentOperatingStateReason,
    "IntegrationComponentOperationalState" => hcs_rs::schema::virtual_machines::services::IntegrationComponentOperationalState,
    "IntegrationComponentStatus" => hcs_rs::schema::virtual_machines::services::IntegrationComponentStatus,
    "InterfaceClass" => hcs_rs::schema::container_definition::InterfaceClass,
    "InterfaceClassType" => hcs_rs::schema::container_definition::InterfaceClassType,
    "InterruptModerationMode" => hcs_rs::schema::virtual_machines::resources::network::InterruptModerationMode,
    "IovSettings" => hcs_rs::schema::virtual_machines::resources::network::IovSettings,
    "IsolationSettings" => hcs_rs::schema::virtual_machines::IsolationSettings,
    "IsolationType" => hcs_rs::schema::virtual_machines::IsolationType,
    "JobCpu" => hcs_rs::schema::container_definition::JobCpu,
    "JobMemory" => hcs_rs::schema::container_definition::JobMemory,
    "JobNamespace" => hcs_rs::schema::container_definition::JobNamespace,
    "JobSystemRoot" => hcs_rs::schema::container_definition::JobSystemRoot,
    "JobTerminationPolicy" => hcs_rs::schema::container_definition::JobTerminationPolicy,
    "KernelIntegration" => hcs_rs::schema::virtual_machines::resources::KernelIntegration,
    "Keyboard" => hcs_rs::schema::virtual_machines::resources::Keyboard,
    "KvpExchange" => hcs_rs::schema::virtual_machines::services::KvpExchange,
    "KvpQuery" => hcs_rs::schema::virtual_machines::services::KvpQuery,
    "KvpSource" => hcs_rs::schema::virtual_machines::services::KvpSource,
    "Layer" => hcs_rs::schema::common::resources::Layer,
    "LayerData" => hcs_rs::schema::layer_management::LayerData,
    "Licensing" => hcs_rs::schema::virtual_machines::resources::Licensing,
    "LinuxKernelDirect" => hcs_rs::schema::virtual_machines::resources::LinuxKernelDirect,
    "LogicalProcessor" => hcs_rs::schema::processors::LogicalProcessor,
    "MappedDirectory" => hcs_rs::schema::containers::resources::MappedDirectory,
    "MappedPipe" => hcs_rs::schema::containers::resources::MappedPipe,
    "MappedPipePathType" => hcs_rs::schema::containers::resources::MappedPipePathType,
    "MappedVirtualDisk" => hcs_rs::schema::virtual_machines::resources::storage::MappedVirtualDisk,
    "MemoryBackingPageSize" => hcs_rs::schema::virtual_machines::resources::compute::MemoryBackingPageSize,
    "MemoryBackingType" => hcs_rs::schema::virtual_machines::resources::compute::MemoryBackingType,
    "MemoryEntry" => hcs_rs::schema::responses::control_group::MemoryEntry,
    "MemoryInformationForVm" => hcs_rs::schema::responses::system::MemoryInformationForVm,
    "MemoryMigrationTransferThrottleParams" => hcs_rs::schema::migration::MemoryMigrationTransferThrottleParams,
    "MemoryOomControl" => hcs_rs::schema::responses::control_group::MemoryOomControl,
    "MemoryStat" => hcs_rs::schema::responses::control_group::Memory,
    "MemoryStats" => hcs_rs::schema::responses::system::MemoryStats,
    "Metrics" => hcs_rs::schema::responses::control_group::Metrics,
    "MigrationCancelOptions" => hcs_rs::schema::migration::MigrationCancelOptions,
    "MigrationCompressionSettings" => hcs_rs::schema::migration::MigrationCompressionSettings,
    "MigrationEvent" => hcs_rs::schema::migration::MigrationEvent,
    "MigrationFinalOperation" => hcs_rs::schema::migration::MigrationFinalOperation,
    "MigrationFinalizedOptions" => hcs_rs::schema::migration::MigrationFinalizedOptions,
    "MigrationInitializeOptions" => hcs_rs::schema::migration::MigrationInitializeOptions,
    "MigrationMemoryTransport" => hcs_rs::schema::migration::MigrationMemoryTransport,
    "MigrationNetworkSettings" => hcs_rs::schema::migration::MigrationNetworkSettings,
    "MigrationOrigin" => hcs_rs::schema::migration::MigrationOrigin,
    "MigrationResult" => hcs_rs::schema::migration::MigrationResult,
    "MigrationStartOptions" => hcs_rs::schema::migration::MigrationStartOptions,
    "MigrationTransferOptions" => hcs_rs::schema::migration::MigrationTransferOptions,
    "ModificationRequest" => hcs_rs::schema::requests::service::ModificationRequest,
    "ModifyOperation" => hcs_rs::schema::process::ModifyOperation,
    "ModifyPropertyType" => hcs_rs::schema::requests::service::PropertyType,
    "ModifyRequestType" => hcs_rs::schema::requests::ModifyRequestType,
    "ModifyResourceType" => hcs_rs::schema::requests::guest::ModifyResourceType,
    "ModifySettingRequest" => hcs_rs::schema::requests::system::ModifySettingRequest,
    "MountManagerMountPoint" => hcs_rs::schema::container_definition::MountManagerMountPoint,
    "MountManagerNamespace" => hcs_rs::schema::container_definition::MountManagerNamespace,
    "Mouse" => hcs_rs::schema::virtual_machines::resources::Mouse,
    "NamedPipeNamespace" => hcs_rs::schema::container_definition::NamedPipeNamespace,
    "NamedPipeSymlink" => hcs_rs::schema::container_definition::NamedPipeSymlink,
    "Namespace" => hcs_rs::schema::container_definition::Namespace,
    "NetworkAdapter" => hcs_rs::schema::virtual_machines::resources::network::NetworkAdapter,
    "NetworkModifyRequest" => hcs_rs::schema::requests::guest::NetworkModifySettingRequest,
    "NetworkModifyRequestType" => hcs_rs::schema::requests::guest::NetworkModifyRequestType,
    "NetworkNamespace" => hcs_rs::schema::container_definition::NetworkNamespace,
    "Networking" => hcs_rs::schema::containers::resources::Networking,
    "NonArchitecturalCoreSharing" => hcs_rs::schema::processors::NonArchitecturalCoreSharing,
    "NotificationType" => hcs_rs::schema::responses::system::NotificationType,
    "Numa" => hcs_rs::schema::virtual_machines::resources::compute::Numa,
    "NumaProcessors" => hcs_rs::schema::virtual_machines::resources::compute::NumaProcessors,
    "NumaSetting" => hcs_rs::schema::virtual_machines::resources::compute::NumaSetting,
    "ObjectDirectory" => hcs_rs::schema::container_definition::ObjectDirectory,
    "ObjectDirectoryShadow" => hcs_rs::schema::container_definition::ObjectDirectoryShadow,
    "ObjectNamespace" => hcs_rs::schema::container_definition::ObjectNamespace,
    "ObjectSymlink" => hcs_rs::schema::container_definition::ObjectSymlink,
    "ObjectSymlinkScope" => hcs_rs::schema::container_definition::ObjectSymlinkScope,
    "OperationFailure" => hcs_rs::schema::responses::attribution::OperationFailure,
    "OperationFailureDetail" => hcs_rs::schema::responses::attribution::OperationFailureDetail,
    "OperationFailureInfo" => hcs_rs::schema::responses::system::OperationFailureInfo,
    "OperationInfo" => hcs_rs::schema::responses::system::OperationInfo,
    "OperationNotificationInfo" => hcs_rs::schema::responses::system::OperationNotificationInfo,
    "OperationProgress" => hcs_rs::schema::responses::system::OperationProgress,
    "OperationSystemMigrationNotificationInfo" => hcs_rs::schema::migration::OperationSystemMigrationNotificationInfo,
    "OperationType" => hcs_rs::schema::responses::system::OperationType,
    "OsLayerOptions" => hcs_rs::schema::options::OsLayerOptions,
    "OsLayerType" => hcs_rs::schema::options::OsLayerType,
    "OsType" => hcs_rs::schema::responses::system::OsType,
    "PathType" => hcs_rs::schema::common::resources::PathType,
    "PauseNotification" => hcs_rs::schema::options::PauseNotification,
    "PauseOptions" => hcs_rs::schema::options::PauseOptions,
    "PauseReason" => hcs_rs::schema::options::PauseReason,
    "PauseSuspensionLevel" => hcs_rs::schema::options::PauseSuspensionLevel,
    "PidsStat" => hcs_rs::schema::responses::control_group::Pids,
    "Plan9" => hcs_rs::schema::virtual_machines::resources::storage::Plan9,
    "Plan9Share" => hcs_rs::schema::virtual_machines::resources::storage::Plan9Share,
    "ProcessDetails" => hcs_rs::schema::responses::system::ProcessDetails,
    "ProcessModifyRequest" => hcs_rs::schema::process::ProcessModifyRequest,
    "ProcessParameters" => hcs_rs::schema::process::ProcessParameters,
    "ProcessSignal" => hcs_rs::schema::options::ProcessSignal,
    "ProcessStatus" => hcs_rs::schema::responses::system::ProcessStatus,
    "ProcessorCapabilitiesInfo" => hcs_rs::schema::processors::ProcessorCapabilitiesInfo,
    "ProcessorFeature" => hcs_rs::schema::processors::ProcessorFeature,
    "ProcessorFeatureSet" => hcs_rs::schema::processors::ProcessorFeatureSet,
    "ProcessorFeatureSetMode" => hcs_rs::schema::processors::ProcessorFeatureSetMode,
    "ProcessorLimits" => hcs_rs::schema::processors::ProcessorLimits,
    "ProcessorRange" => hcs_rs::schema::virtual_machines::resources::compute::ProcessorRange,
    "ProcessorStats" => hcs_rs::schema::responses::system::ProcessorStats,
    "ProcessorTopology" => hcs_rs::schema::processors::ProcessorTopology,
    "Properties" => hcs_rs::schema::responses::system::Properties,
    "PropertyResponse" => hcs_rs::schema::responses::service::PropertyResponse,
    "QoSCapabilities" => hcs_rs::schema::responses::service::QoSCapabilities,
    "RdpConnectionOptions" => hcs_rs::schema::virtual_machines::resources::RdpConnectionOptions,
    "RegistryChanges" => hcs_rs::schema::registry::RegistryChanges,
    "RegistryDeleteKey" => hcs_rs::schema::container_definition::RegistryDeleteKey,
    "RegistryFlushState" => hcs_rs::schema::containers::resources::RegistryFlushState,
    "RegistryHive" => hcs_rs::schema::registry::RegistryHive,
    "RegistryHiveStack" => hcs_rs::schema::container_definition::RegistryHiveStack,
    "RegistryKey" => hcs_rs::schema::registry::RegistryKey,
    "RegistryLayer" => hcs_rs::schema::container_definition::RegistryLayer,
    "RegistryMakeKey" => hcs_rs::schema::container_definition::RegistryMakeKey,
    "RegistryMakeValue" => hcs_rs::schema::container_definition::RegistryMakeValue,
    "RegistryNamespace" => hcs_rs::schema::container_definition::RegistryNamespace,
    "RegistryRedirectionNode" => hcs_rs::schema::container_definition::RegistryRedirectionNode,
    "RegistrySymlink" => hcs_rs::schema::container_definition::RegistrySymlink,
    "RegistryValue" => hcs_rs::schema::registry::RegistryValue,
    "RegistryValueType" => hcs_rs::schema::registry::RegistryValueType,
    "RestoreState" => hcs_rs::schema::virtual_machines::RestoreState,
    "ResultError" => hcs_rs::schema::responses::service::ResultError,
    "SaveOptions" => hcs_rs::schema::options::SaveOptions,
    "SaveType" => hcs_rs::schema::options::SaveType,
    "Scsi" => hcs_rs::schema::virtual_machines::resources::storage::Scsi,
    "SecuritySettings" => hcs_rs::schema::virtual_machines::SecuritySettings,
    "SerialConsole" => hcs_rs::schema::virtual_machines::resources::SerialConsole,
    "ServiceProperties" => hcs_rs::schema::responses::service::ServiceProperties,
    "Service_PropertyQuery" => hcs_rs::schema::requests::service::PropertyQuery,
    "Services" => hcs_rs::schema::virtual_machines::services::Services,
    "SetPropertyOperation" => hcs_rs::schema::processors::SetPropertyOperation,
    "SharedMemoryConfiguration" => hcs_rs::schema::virtual_machines::resources::SharedMemoryConfiguration,
    "SharedMemoryRegion" => hcs_rs::schema::virtual_machines::resources::SharedMemoryRegion,
    "SharedMemoryRegionInfo" => hcs_rs::schema::responses::system::SharedMemoryRegionInfo,
    "Shutdown" => hcs_rs::schema::virtual_machines::services::Shutdown,
    "ShutdownMechanism" => hcs_rs::schema::options::ShutdownMechanism,
    "ShutdownOptions" => hcs_rs::schema::options::ShutdownOptions,
    "ShutdownType" => hcs_rs::schema::options::ShutdownType,
    "SignalProcessOptions" => hcs_rs::schema::options::SignalProcessOptions,
    "StartOptions" => hcs_rs::schema::migration::StartOptions,
    "State" => hcs_rs::schema::responses::system::State,
    "StateOverride" => hcs_rs::schema::virtual_machines::resources::StateOverride,
    "Statistics" => hcs_rs::schema::responses::system::Statistics,
    "StdHandle" => hcs_rs::schema::process::StdHandle,
    "Storage" => hcs_rs::schema::containers::resources::Storage,
    "StorageQoS" => hcs_rs::schema::common::resources::StorageQoS,
    "StorageStats" => hcs_rs::schema::responses::system::StorageStats,
    "Subnode" => hcs_rs::schema::processors::Subnode,
    "SubnodeType" => hcs_rs::schema::processors::SubnodeType,
    "SystemExit" => hcs_rs::schema::responses::attribution::SystemExit,
    "SystemExitDetail" => hcs_rs::schema::responses::attribution::SystemExitDetail,
    "SystemExitStatus" => hcs_rs::schema::responses::system::SystemExitStatus,
    "SystemProcessorModificationRequest" => hcs_rs::schema::processors::SystemProcessorModificationRequest,
    "SystemQuery" => hcs_rs::schema::requests::system::SystemQuery,
    "SystemTime" => hcs_rs::schema::virtual_machines::resources::SystemTime,
    "SystemType" => hcs_rs::schema::responses::system::SystemType,
    "System_PropertyQuery" => hcs_rs::schema::requests::system::PropertyQuery,
    "System_PropertyType" => hcs_rs::schema::requests::system::PropertyType,
    "Throttle" => hcs_rs::schema::responses::control_group::Throttling,
    "TimeZoneInformation" => hcs_rs::schema::virtual_machines::resources::TimeZoneInformation,
    "Timesync" => hcs_rs::schema::virtual_machines::services::Timesync,
    "Topology" => hcs_rs::schema::virtual_machines::resources::compute::Topology,
    "TripleFault" => hcs_rs::schema::responses::attribution::TripleFault,
    "Uefi" => hcs_rs::schema::virtual_machines::resources::Uefi,
    "UefiBootDevice" => hcs_rs::schema::virtual_machines::resources::UefiBootDevice,
    "UefiBootEntry" => hcs_rs::schema::virtual_machines::resources::UefiBootEntry,
    "Version" => hcs_rs::schema::Version,
    "VideoMonitor" => hcs_rs::schema::virtual_machines::resources::VideoMonitor,
    "VirtioSerial" => hcs_rs::schema::virtual_machines::resources::VirtioSerial,
    "VirtioSerialPort" => hcs_rs::schema::virtual_machines::resources::VirtioSerialPort,
    "VirtualDeviceFailure" => hcs_rs::schema::responses::attribution::VirtualDeviceFailure,
    "VirtualDeviceFailureDetail" => hcs_rs::schema::responses::attribution::VirtualDeviceFailureDetail,
    "VirtualMachine" => hcs_rs::schema::VirtualMachine,
    "VirtualMachine_HvSocket" => hcs_rs::schema::virtual_machines::resources::HvSocket,
    "VirtualMachine_Memory" => hcs_rs::schema::virtual_machines::resources::compute::Memory,
    "VirtualMachine_Processor" => hcs_rs::schema::virtual_machines::resources::compute::Processor,
    "VirtualNodeInfo" => hcs_rs::schema::responses::system::VirtualNodeInfo,
    "VirtualPMemBackingType" => hcs_rs::schema::virtual_machines::resources::storage::VirtualPMemBackingType,
    "VirtualPMemController" => hcs_rs::schema::virtual_machines::resources::storage::VirtualPMemController,
    "VirtualPMemDevice" => hcs_rs::schema::virtual_machines::resources::storage::VirtualPMemDevice,
    "VirtualPMemImageFormat" => hcs_rs::schema::virtual_machines::resources::storage::VirtualPMemImageFormat,
    "VirtualPMemMapping" => hcs_rs::schema::virtual_machines::resources::storage::VirtualPMemMapping,
    "VirtualPciDevice" => hcs_rs::schema::virtual_machines::resources::vpci::VirtualPciDevice,
    "VirtualPciFunction" => hcs_rs::schema::virtual_machines::resources::vpci::VirtualPciFunction,
    "VirtualSlitType" => hcs_rs::schema::virtual_machines::resources::compute::VirtualSlitType,
    "VirtualSmb" => hcs_rs::schema::virtual_machines::resources::storage::VirtualSmb,
    "VirtualSmbShare" => hcs_rs::schema::virtual_machines::resources::storage::VirtualSmbShare,
    "VirtualSmbShareOptions" => hcs_rs::schema::virtual_machines::resources::storage::VirtualSmbShareOptions,
    "VmMemory" => hcs_rs::schema::responses::system::VmMemory,
    "VmProcessorRequirements" => hcs_rs::schema::processors::VmProcessorRequirements,
    "WindowsCrashPhase" => hcs_rs::schema::responses::system::WindowsCrashPhase,
    "WindowsCrashReport" => hcs_rs::schema::responses::system::WindowsCrashReport,
    "WindowsCrashReporting" => hcs_rs::schema::virtual_machines::resources::WindowsCrashReporting,
    "WorkerExit" => hcs_rs::schema::responses::attribution::WorkerExit,
    "WorkerExitDetail" => hcs_rs::schema::responses::attribution::WorkerExitDetail,
    "WorkerExitType" => hcs_rs::schema::responses::attribution::WorkerExitType,
    "XsaveProcessorFeature" => hcs_rs::schema::processors::XsaveProcessorFeature,
}

/// Requests whose operation and its details are one enum in the crate. They
/// have tests of their own.
const OPERATIONS: &[&str] = &[
    "ContainerCredentialGuardModifyOperation",
    "ContainerCredentialGuardOperationRequest",
    "HostProcessorModificationRequest",
    "ModifyServiceOperation",
    "hcs_rs::schema::containers::credential_guard::CcgOperationRequest",
    "hcs_rs::schema::processors::HostProcessorModificationRequest",
];

/// A field that the crate leaves out: a handle, which HCS uses only in memory.
const LEFT_OUT: (&str, &str) = ("RegistryLayer", "fileaccesstoken");

/// Newer flags and numbers whose `false` or zero isn't written. It means the
/// same as nothing, for hcsshim too.
const ZERO_IS_NOTHING: &[(&str, &str)] = &[
    ("Uefi", "StopOnBootFailure"),
    ("VirtualMachine_Memory", "EnableColdDiscardHint"),
    ("VirtualMachine_Processor", "EnablePerfmonIpt"),
    ("VirtualMachine_Processor", "EnablePerfmonLbr"),
    ("VirtualMachine_Processor", "EnablePerfmonPebs"),
    ("VirtualMachine_Processor", "EnablePerfmonPmu"),
    ("VirtualPMemDevice", "SizeBytes"),
];

/// A name that no enum has. They keep it, and never leave it out as their
/// default.
const UNKNOWN: &str = "FromTheFuture";

/// A name of an enum, which has no type, or a field of a struct.
struct Entry<'a> {
    name: &'a str,
    kind: &'a str,
    version: &'a str,
}

impl Entry<'_> {
    /// The minor version. What the reference lacks is newer than all others.
    fn minor(&self) -> u32 {
        self.version
            .strip_prefix("2.")
            .map_or(u32::MAX, |minor| minor.parse().unwrap())
    }
}

struct Reference(BTreeMap<String, BTreeMap<String, String>>);

impl Reference {
    fn load() -> Self {
        Self(serde_json::from_str(include_str!("schema_reference.json")).unwrap())
    }

    fn entries(&self, name: &str) -> Vec<Entry<'_>> {
        self.0[name]
            .iter()
            .filter(|(field, _)| (name, field.as_str()) != LEFT_OUT)
            .map(|(name, entry)| {
                let (kind, version) = entry.split_once('@').unwrap();
                let kind = kind.trim();
                Entry {
                    name,
                    kind,
                    version,
                }
            })
            .collect()
    }

    fn is_enum(&self, name: &str) -> bool {
        let entries = self.entries(name);
        entries.first().is_some_and(|entry| entry.kind.is_empty())
    }

    /// The crate's type for the reference's type `kind`, and a value of it with
    /// all its fields.
    fn example(&self, kind: &str) -> (String, Value) {
        if kind == "<uint16, 2> array" {
            return ("[u16; 2]".to_owned(), json!([1, 2]));
        }
        let list = kind.strip_prefix('<');
        if let Some(item) = list.and_then(|kind| kind.strip_suffix("> array")) {
            let (item_type, item) = self.example(item);
            return (format!("Vec<{item_type}>"), json!([item]));
        }
        let map = kind.strip_prefix("Map<");
        if let Some(entry) = map.and_then(|kind| kind.strip_suffix('>')) {
            let (key, value) = entry.split_once(", ").unwrap();
            let (key_type, key) = self.example(key);
            let (value_type, value) = self.example(value);
            // Keys are texts in JSON.
            let key = key.as_str().map_or(key.to_string(), str::to_owned);
            return (
                format!("BTreeMap<{key_type},{value_type}>"),
                json!({ key: value }),
            );
        }
        let (rust, value) = match kind {
            "bool" => ("bool", json!(true)),
            "uint8" => ("u8", json!(u8::MAX)),
            "uint16" => ("u16", json!(u16::MAX)),
            "uint32" => ("u32", json!(u32::MAX)),
            "uint64" => ("u64", json!(u64::MAX)),
            "int32" => ("i32", json!(i32::MIN)),
            "int64" => ("i64", json!(i64::MAX)),
            "double" => ("f64", json!(0.5)),
            "string" => ("String", json!("text")),
            "MacAddress" => ("String", json!("00-15-5D-52-C0-00")),
            "Guid" => ("Guid", json!("db20fa3e-c476-447f-94a5-51b8322c4c4f")),
            "DateTime" => ("DateTime<Utc>", json!("2024-05-06T07:08:09.123Z")),
            "ByteArray" | "NullableByteArray" => ("Vec<u8>", json!("AQID")),
            "string_binary" => ("Vec<u8>", json!("010203")),
            "Any" => ("Value", json!({ "Any": [1, "two"] })),
            _ => {
                let known = TYPES.iter().find(|known| known.name == kind).unwrap();
                let rust = known.path.rsplit("::").next().unwrap();
                if self.is_enum(kind) {
                    (rust, json!(UNKNOWN))
                } else {
                    let mut fields = self.entries(kind);
                    // Some types contain themselves.
                    fields.retain(|field| field.kind != format!("<{kind}> array"));
                    // It has one of its fields, so it is an enum in the crate.
                    if kind == "AttributionRecord" {
                        fields.truncate(1);
                    }
                    let example =
                        |field: &Entry| (field.name.to_owned(), self.example(field.kind).1);
                    (rust, fields.iter().map(example).collect())
                }
            }
        };
        (rust.to_owned(), value)
    }
}

/// The name, the type without `Option`, and the version of an entry. The
/// version is empty for what came with 2.0 or 2.1.
type Declaration = (String, String, String);

/// What the types in `src/schema` declare, by path. Only the source has the
/// documentation, and names beyond the reference.
fn source() -> BTreeMap<String, BTreeSet<Declaration>> {
    let mut types = BTreeMap::new();
    let schema = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/schema"));
    let mut folders = vec![("hcs_rs::schema".to_owned(), schema)];
    while let Some((module, folder)) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let module = match path.file_stem().unwrap().to_str().unwrap() {
                "mod" => module.clone(),
                name => format!("{module}::{name}"),
            };
            if path.is_dir() {
                folders.push((module, path));
            } else {
                read_types(module, &fs::read_to_string(path).unwrap(), &mut types);
            }
        }
    }
    types
}

/// Reads the types of one file, as rustfmt formats it.
fn read_types(mut module: String, text: &str, types: &mut BTreeMap<String, BTreeSet<Declaration>>) {
    let (mut module_docs, mut type_docs, mut docs) = (String::new(), String::new(), String::new());
    let mut json_name = None;
    let mut current = None;
    let lines = text.lines().map(str::trim);
    for line in lines.take_while(|line| *line != "#[cfg(test)]") {
        let mut words = line.split_whitespace();
        if let Some(text) = line.strip_prefix("//!") {
            module_docs += text;
        } else if let Some(text) = line.strip_prefix("///") {
            docs += text;
        } else if line.is_empty() {
            docs.clear();
        } else if let Some((_, name)) = line.split_once("rename = \"") {
            json_name = name.split('"').next();
        } else if line.starts_with("pub mod ") && line.ends_with('{') {
            module = format!("{module}::{}", words.nth(2).unwrap());
        } else if line.starts_with("pub struct ") || line.starts_with("pub enum ") {
            let path = format!("{module}::{}", words.nth(2).unwrap());
            let declarations = types.entry(path).or_default();
            current = line.ends_with('{').then_some(declarations);
            type_docs = std::mem::take(&mut docs);
        } else if line == "}" {
            current = None;
        } else if let Some(declarations) = &mut current {
            let declaration = line.strip_prefix("pub ").unwrap_or(line);
            let is_variant = line.starts_with(char::is_uppercase);
            if declaration == line && !is_variant {
                continue; // an attribute
            }
            let declaration = declaration
                .strip_suffix(',')
                .unwrap_or_else(|| panic!("{line}: import the type, so that this fits a line"));
            let end = if is_variant { '(' } else { ':' };
            let (name, kind) = declaration.split_once(end).unwrap_or((declaration, ""));
            let kind = without_paths(kind.trim_end_matches(')'));
            let inner = kind.strip_prefix("Option<");
            let kind = inner
                .and_then(|kind| kind.strip_suffix('>'))
                .unwrap_or(&kind);
            let version = [&docs, &type_docs, &module_docs]
                .into_iter()
                .find_map(|docs| documented_version(docs))
                .unwrap_or_default();
            let declaration = (
                described_name(name, json_name.take().unwrap_or(name)),
                kind.to_owned(),
                version.to_owned(),
            );
            // `Other` is for the names that the crate doesn't know.
            if name != "Other" {
                declarations.insert(declaration);
            }
            docs.clear();
        }
    }
}

/// The name in JSON, and that in Rust if it isn't the same.
fn described_name(rust: &str, json: &str) -> String {
    let plain = |name: &str| name.replace('_', "").to_lowercase();
    if plain(rust) == plain(json) || (plain(json) == "type" && rust.ends_with("_type")) {
        json.to_owned()
    } else {
        format!("{json} as {rust}")
    }
}

/// `Vec<C>` for `Vec<a::b::C>`.
fn without_paths(kind: &str) -> String {
    kind.split_inclusive(['<', ',', '>'])
        .map(|part| part.rsplit("::").next().unwrap().trim())
        .collect()
}

/// The version that the documentation `docs` names, if it does.
fn documented_version(docs: &str) -> Option<&str> {
    if docs.contains("Not in Microsoft's reference") {
        return Some("extra");
    }
    let (_, version) = docs.split_once("Added in schema ")?;
    version.split_whitespace().next()?.strip_suffix('.')
}

/// Serde ignores fields that a type lacks, and reads wrong names of an enum as
/// `Other`. So this compares the source.
#[test]
fn declarations_are_those_of_the_reference() {
    let reference = Reference::load();
    let mut source = source();
    let mut problems = Vec::new();
    for name in reference.0.keys() {
        if !TYPES.iter().any(|known| known.name == name) && !OPERATIONS.contains(&name.as_str()) {
            problems.push(format!("{name} isn't in the list of types"));
        }
    }
    let paths: BTreeSet<_> = TYPES.iter().map(|known| known.path).collect();
    for path in paths {
        // A type of the crate can stand for several of the reference.
        let names = TYPES.iter().filter(|known| known.path == path);
        let expected: BTreeSet<_> = names
            .flat_map(|known| {
                reference.entries(known.name).into_iter().map(|entry| {
                    let kind = match (known.name, entry.kind) {
                        (_, "") => String::new(),
                        // These are never negative.
                        ("Container_Processor", "int64") => "u64".to_owned(),
                        // hcsshim says that HCS doesn't write them well.
                        ("EventData", "string") => "Value".to_owned(),
                        (_, kind) => reference.example(kind).0,
                    };
                    let version = if entry.minor() > 1 { entry.version } else { "" };
                    (entry.name.to_owned(), kind, version.to_owned())
                })
            })
            .collect();
        let found = source.remove(path).unwrap_or_default();
        for (name, kind, version) in expected.difference(&found) {
            problems.push(format!(
                "{path} lacks {name}, type {kind:?}, version {version:?}"
            ));
        }
        for (name, kind, version) in found.difference(&expected) {
            problems.push(format!(
                "{path} has {name}, type {kind:?}, version {version:?}"
            ));
        }
    }
    for path in source.keys() {
        if !OPERATIONS.contains(&path.as_str()) {
            problems.push(format!("{path} isn't in the list of types"));
        }
    }
    assert!(
        problems.is_empty(),
        "The types differ from schema_reference.json. Correct their names, types and \
         documentation (\"Added in schema 2.4.\", \"Not in Microsoft's reference.\" for \
         \"extra\", neither for 2.0 and 2.1), or add to the file what it lacks.\n{problems:#?}"
    );
}

#[test]
fn every_name_and_field_round_trips() {
    let reference = Reference::load();
    for known in TYPES {
        let entries = reference.entries(known.name);
        if reference.is_enum(known.name) {
            for name in entries.iter().map(|entry| entry.name).chain([UNKNOWN]) {
                let name = json!(name);
                assert_eq!((known.round_trip)(&name), Ok(name), "{}", known.name);
            }
            continue;
        }
        for field in entries {
            let (_, value) = reference.example(field.kind);
            let back = (known.round_trip)(&json!({ field.name: value }))
                .unwrap_or_else(|error| panic!("{}.{}: {error}", known.name, field.name));
            assert_eq!(back[field.name], value, "{}.{}", known.name, field.name);
        }
    }
}

/// HCS refuses a document with a field that it doesn't know. So a field that
/// came after its type is written only if the caller sets it. Then it is also
/// written if it is zero, unless that means nothing.
#[test]
fn newer_fields_are_written_if_they_are_set() {
    let reference = Reference::load();
    for known in TYPES {
        // The statistics of a Linux container are only read.
        if reference.is_enum(known.name) || known.path.contains("::control_group::") {
            continue;
        }
        let empty = (known.round_trip)(&json!({})).unwrap();
        let mut fields = reference.entries(known.name);
        let oldest = fields.iter().map(Entry::minor).min();
        fields.retain(|field| field.minor() > 1);
        for field in fields {
            let place = (known.name, field.name);
            assert!(
                Some(field.minor()) == oldest || empty.get(field.name).is_none(),
                "{place:?} is written although it isn't set: make it an Option that is left out \
                 with skip_serializing_if"
            );
            let zero = match reference.example(field.kind).1 {
                Value::Bool(_) => json!(false),
                Value::Number(_) => json!(0),
                _ => continue,
            };
            let back = (known.round_trip)(&json!({ field.name: zero })).unwrap();
            assert_eq!(
                back.get(field.name).is_none(),
                ZERO_IS_NOTHING.contains(&place),
                "{place:?} isn't written if it is false or 0: make it an Option, or add it to \
                 ZERO_IS_NOTHING"
            );
        }
    }
}
