// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Compares the schema's types with Microsoft's reference:
//! <https://learn.microsoft.com/virtualization/api/hcs/schemareference>.
//! `schema_reference.json` has its enums, with their names, and its structs,
//! with each field's type and the schema version it was added in.

#![cfg(feature = "schema")]

use std::collections::BTreeSet;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// Checks one type, and returns what is wrong with it.
type Check = fn(&Value) -> Result<Value, String>;

fn round_trip<T: Serialize + DeserializeOwned>(document: &Value) -> Result<Value, String> {
    let value: T = serde_json::from_value(document.clone()).map_err(|error| error.to_string())?;
    serde_json::to_value(value).map_err(|error| error.to_string())
}

macro_rules! types {
    ($($name:literal => $type:path,)*) => {
        const TYPES: &[(&str, Check)] = &[$(($name, round_trip::<$type>)),*];
    };
}

types! {
    "ApplySecureBootTemplateType" => hcs_rs::schema::virtual_machines::resources::ApplySecureBootTemplateType,
    "Attachment" => hcs_rs::schema::virtual_machines::resources::storage::Attachment,
    "AttachmentType" => hcs_rs::schema::virtual_machines::resources::storage::AttachmentType,
    "AttributionRecord" => hcs_rs::schema::responses::attribution::AttributionRecord,
    "BasicInformation" => hcs_rs::schema::responses::service::BasicInformation,
    "Battery" => hcs_rs::schema::virtual_machines::resources::Battery,
    "CacheMode" => hcs_rs::schema::common::resources::CacheMode,
    "CachingMode" => hcs_rs::schema::virtual_machines::resources::storage::CachingMode,
    "Chipset" => hcs_rs::schema::virtual_machines::resources::Chipset,
    "CimMount" => hcs_rs::schema::virtual_machines::resources::CimMount,
    "CloseHandle" => hcs_rs::schema::process::CloseHandle,
    "ComPort" => hcs_rs::schema::virtual_machines::resources::ComPort,
    "CombinedLayers" => hcs_rs::schema::containers::resources::CombinedLayers,
    "ComputeSystem" => hcs_rs::schema::ComputeSystem,
    "ComputeSystemProperties" => hcs_rs::schema::responses::system::ComputeSystemProperties,
    "ConsoleImage" => hcs_rs::schema::responses::system::ConsoleImage,
    "ConsoleImageQuery" => hcs_rs::schema::requests::system::ConsoleImageQuery,
    "ConsoleSize" => hcs_rs::schema::process::ConsoleSize,
    "Container" => hcs_rs::schema::Container,
    "ContainerCredentialGuardAddInstanceRequest" => hcs_rs::schema::containers::credential_guard::CcgAddInstanceRequest,
    "ContainerCredentialGuardHvSocketServiceConfig" => hcs_rs::schema::containers::credential_guard::CcgHvSocketServiceConfig,
    "ContainerCredentialGuardInstance" => hcs_rs::schema::containers::credential_guard::CcgInstance,
    "ContainerCredentialGuardModifyOperation" => hcs_rs::schema::containers::credential_guard::CcgModifyOperationType,
    "ContainerCredentialGuardOperationRequest" => hcs_rs::schema::containers::credential_guard::CcgOperationRequest,
    "ContainerCredentialGuardRemoveInstanceRequest" => hcs_rs::schema::containers::credential_guard::CcgRemoveInstanceRequest,
    "ContainerCredentialGuardState" => hcs_rs::schema::containers::credential_guard::CcgState,
    "ContainerCredentialGuardSystemInfo" => hcs_rs::schema::containers::credential_guard::CcgSystemInfo,
    "ContainerCredentialGuardTransport" => hcs_rs::schema::containers::credential_guard::CcgTransport,
    "Container_HvSocket" => hcs_rs::schema::containers::resources::HvSocket,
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
    "FilesystemIsolationMode" => hcs_rs::schema::container_definition::FilesystemIsolationMode,
    "FilesystemLayer" => hcs_rs::schema::container_definition::FilesystemLayer,
    "FilesystemNamespace" => hcs_rs::schema::container_definition::FilesystemNamespace,
    "FilesystemNestingMode" => hcs_rs::schema::container_definition::FilesystemNestingMode,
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
    "Heartbeat" => hcs_rs::schema::virtual_machines::services::Heartbeat,
    "HostFiles" => hcs_rs::schema::container_definition::HostFiles,
    "HostProcessorModificationRequest" => hcs_rs::schema::processors::HostProcessorModificationRequest,
    "HostedSystem" => hcs_rs::schema::HostedSystem,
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
    "JobCpu" => hcs_rs::schema::container_definition::JobCpu,
    "JobMemory" => hcs_rs::schema::container_definition::JobMemory,
    "JobNamespace" => hcs_rs::schema::container_definition::JobNamespace,
    "JobSystemRoot" => hcs_rs::schema::container_definition::JobSystemRoot,
    "JobTerminationPolicy" => hcs_rs::schema::container_definition::JobTerminationPolicy,
    "Keyboard" => hcs_rs::schema::virtual_machines::resources::Keyboard,
    "KvpExchange" => hcs_rs::schema::virtual_machines::services::KvpExchange,
    "KvpQuery" => hcs_rs::schema::virtual_machines::services::KvpQuery,
    "KvpSource" => hcs_rs::schema::virtual_machines::services::KvpSource,
    "Layer" => hcs_rs::schema::common::resources::Layer,
    "LayerData" => hcs_rs::schema::layer_management::LayerData,
    "LinuxKernelDirect" => hcs_rs::schema::virtual_machines::resources::LinuxKernelDirect,
    "LogicalProcessor" => hcs_rs::schema::processors::LogicalProcessor,
    "MappedDirectory" => hcs_rs::schema::containers::resources::MappedDirectory,
    "MappedPipe" => hcs_rs::schema::containers::resources::MappedPipe,
    "MappedPipePathType" => hcs_rs::schema::containers::resources::MappedPipePathType,
    "MappedVirtualDisk" => hcs_rs::schema::virtual_machines::resources::storage::MappedVirtualDisk,
    "MemoryBackingPageSize" => hcs_rs::schema::virtual_machines::resources::compute::MemoryBackingPageSize,
    "MemoryInformationForVm" => hcs_rs::schema::responses::system::MemoryInformationForVm,
    "MemoryStats" => hcs_rs::schema::responses::system::MemoryStats,
    "ModificationRequest" => hcs_rs::schema::requests::service::ModificationRequest,
    "ModifyOperation" => hcs_rs::schema::process::ModifyOperation,
    "ModifyPropertyType" => hcs_rs::schema::requests::service::PropertyType,
    "ModifyRequestType" => hcs_rs::schema::requests::ModifyRequestType,
    "ModifyResourceType" => hcs_rs::schema::requests::guest::ModifyResourceType,
    "ModifyServiceOperation" => hcs_rs::schema::processors::ModifyServiceOperation,
    "ModifySettingRequest" => hcs_rs::schema::requests::system::ModifySettingRequest,
    "MountManagerMountPoint" => hcs_rs::schema::container_definition::MountManagerMountPoint,
    "MountManagerNamespace" => hcs_rs::schema::container_definition::MountManagerNamespace,
    "Mouse" => hcs_rs::schema::virtual_machines::resources::Mouse,
    "NamedPipeNamespace" => hcs_rs::schema::container_definition::NamedPipeNamespace,
    "NamedPipeSymlink" => hcs_rs::schema::container_definition::NamedPipeSymlink,
    "Namespace" => hcs_rs::schema::container_definition::Namespace,
    "NetworkAdapter" => hcs_rs::schema::virtual_machines::resources::network::NetworkAdapter,
    "NetworkNamespace" => hcs_rs::schema::container_definition::NetworkNamespace,
    "Networking" => hcs_rs::schema::containers::resources::Networking,
    "NonArchitecturalCoreSharing" => hcs_rs::schema::processors::NonArchitecturalCoreSharing,
    "NotificationType" => hcs_rs::schema::responses::system::NotificationType,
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
    "OperationType" => hcs_rs::schema::responses::system::OperationType,
    "OsLayerOptions" => hcs_rs::schema::options::OsLayerOptions,
    "OsLayerType" => hcs_rs::schema::options::OsLayerType,
    "OsType" => hcs_rs::schema::responses::system::OsType,
    "PathType" => hcs_rs::schema::common::resources::PathType,
    "PauseNotification" => hcs_rs::schema::options::PauseNotification,
    "PauseOptions" => hcs_rs::schema::options::PauseOptions,
    "PauseReason" => hcs_rs::schema::options::PauseReason,
    "PauseSuspensionLevel" => hcs_rs::schema::options::PauseSuspensionLevel,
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

/// Fields that the samples leave out.
const LEFT_OUT: &[(&str, &str)] = &[
    // HCS uses it only in memory: it is a handle.
    ("RegistryLayer", "fileaccesstoken"),
    // A registry value has one of these; the crate has an enum for them.
    ("RegistryValue", "StringValue"),
    ("RegistryValue", "DWordValue"),
    ("RegistryValue", "QWordValue"),
];

const CREDENTIAL_GUARD_DETAILS: (&str, &str) = (
    "ContainerCredentialGuardOperationRequest",
    "OperationDetails",
);

struct Reference(Map<String, Value>);

impl Reference {
    fn load() -> Self {
        Self(serde_json::from_str(include_str!("schema_reference.json")).unwrap())
    }

    /// Whether a field of type `kind` has structs that can nest without end.
    fn nests(&self, kind: &str) -> bool {
        ["ObjectDirectory", "RegistryMakeKey"]
            .iter()
            .any(|name| kind == format!("<{name}> array"))
    }

    /// A value of the reference's type `kind`: a field's type or a struct's
    /// name. Structs have all their fields, down to `depth` levels.
    fn sample(&self, kind: &str, depth: usize) -> Value {
        if let Some(item) = kind
            .strip_prefix('<')
            .and_then(|kind| kind.strip_suffix("> array"))
        {
            // `<uint16, 2>` is an array of two.
            return match item.strip_suffix(", 2") {
                Some(item) => json!([self.sample(item, depth), self.sample(item, depth)]),
                None => json!([self.sample(item, depth)]),
            };
        }
        if let Some(entry) = kind
            .strip_prefix("Map<")
            .and_then(|kind| kind.strip_suffix('>'))
        {
            let (key, value) = entry.split_once(", ").unwrap();
            let key = match self.sample(key, depth) {
                Value::String(key) => key,
                key => key.to_string(),
            };
            return json!({ key: self.sample(value, depth) });
        }
        match kind {
            "bool" => json!(true),
            "string" => json!("text"),
            "MacAddress" => json!("00-15-5D-52-C0-00"),
            "ByteArray" | "NullableByteArray" => json!("AQID"),
            "string_binary" => json!("010203"),
            "Guid" => json!("db20fa3e-c476-447f-94a5-51b8322c4c4f"),
            "DateTime" => json!("2024-05-06T07:08:09.123Z"),
            "Any" => json!({ "Any": [1, "two"] }),
            "uint8" => json!(u8::MAX),
            "uint16" => json!(u16::MAX),
            "uint32" => json!(u32::MAX),
            "uint64" => json!(u64::MAX),
            "int32" => json!(i32::MIN),
            "int64" => json!(i64::MAX),
            _ => match &self.0[kind] {
                Value::Array(names) => names.last().unwrap().clone(),
                Value::Object(fields) => fields
                    .iter()
                    .filter(|(field, _)| !LEFT_OUT.contains(&(kind, field)))
                    .filter(|(_, kind)| depth > 0 || !self.nests(field_type(kind)))
                    .map(|(field, field_kind)| {
                        // The crate has a type for these details.
                        if (kind, field.as_str()) == CREDENTIAL_GUARD_DETAILS {
                            return (field.clone(), json!({ "Id": "text" }));
                        }
                        let depth = depth.saturating_sub(1);
                        (field.clone(), self.sample(field_type(field_kind), depth))
                    })
                    .collect(),
                other => panic!("{kind}: {other}"),
            },
        }
    }
}

/// The type in `"type @version"`.
fn field_type(field: &Value) -> &str {
    field.as_str().unwrap().split_once(" @").unwrap().0
}

#[test]
fn every_type_and_field_of_the_reference_round_trips() {
    let reference = Reference::load();
    let mut problems = Vec::new();
    let known: BTreeSet<_> = TYPES.iter().map(|(name, _)| *name).collect();
    for name in reference.0.keys() {
        if !known.contains(name.as_str()) {
            problems.push(format!("{name}: missing"));
        }
    }
    for &(name, check) in TYPES {
        let Value::Object(fields) = &reference.0[name] else {
            for value in reference.0[name].as_array().unwrap() {
                match check(value) {
                    Ok(back) if back == *value => {}
                    other => problems.push(format!("{name}: {value} became {other:?}")),
                }
            }
            continue;
        };
        let Value::Object(document) = reference.sample(name, 2) else {
            unreachable!()
        };
        match check(&Value::Object(document.clone())) {
            Ok(Value::Object(back)) => {
                for field in fields.keys() {
                    if document.get(field) != back.get(field) {
                        problems.push(format!(
                            "{name}.{field}: {:?} became {:?}",
                            document.get(field),
                            back.get(field)
                        ));
                    }
                }
            }
            other => problems.push(format!("{name}: {other:?}")),
        }
    }
    assert!(problems.is_empty(), "{:#?}", problems);
}

#[test]
fn every_field_can_be_missing() {
    let reference = Reference::load();
    for &(name, check) in TYPES {
        // An addition without credentials would be read as a removal.
        let needs_a_field = name == "ContainerCredentialGuardAddInstanceRequest";
        if reference.0[name].is_object() && !needs_a_field {
            let read = check(&json!({}));
            assert!(read.is_ok(), "{name}: {read:?}");
        }
    }
}

#[test]
fn names_this_version_does_not_know_are_kept() {
    let reference = Reference::load();
    let name = json!("FromTheFuture");
    for &(kind, check) in TYPES {
        if reference.0[kind].is_array() {
            assert_eq!(check(&name), Ok(name.clone()), "{kind}");
        }
    }
}

#[test]
fn fields_that_only_hcsshim_has_round_trip() {
    let id = "db20fa3e-c476-447f-94a5-51b8322c4c4f";
    let container = json!({
        "IsolationType": "HostProcess",
        "Storage": { "Path": "C:\\scratch", "PrivilegedContainerRootPath": "C:\\root" },
    });
    let machine = json!({
        "Chipset": { "FirmwareFile": { "Parameters": "AQID" } },
        "ComputeTopology": { "Memory": { "SizeInMB": 512 }, "Processor": { "Count": 2 } },
        "ResourcePartitionId": id,
    });
    let properties = json!({
        "Id": "a container",
        "SystemType": "Container",
        "SystemGUID": id,
        "LCOWMetrics": {
            "pids": { "current": 2, "limit": 100 },
            "cpu": {
                "usage": { "total": 30, "kernel": 10, "user": 20, "per_cpu": [10, 20] },
                "throttling": { "periods": 3, "throttled_periods": 1, "throttled_time": 5 },
            },
            "memory": {
                "rss": 4096,
                "usage": { "limit": 65536, "usage": 8192, "max": 16384, "failcnt": 1 },
            },
            "memory_oom_control": { "oom_kill": 1 },
            "hugetlb": [{ "pagesize": "2MB", "usage": 2097152 }],
        },
    });

    let read = round_trip::<hcs_rs::schema::Container>(&container);
    assert_eq!(read, Ok(container));
    let read = round_trip::<hcs_rs::schema::VirtualMachine>(&machine);
    assert_eq!(read, Ok(machine));
    let read = round_trip::<hcs_rs::schema::responses::system::Properties>(&properties);
    assert_eq!(read, Ok(properties));
}

#[test]
fn a_value_that_is_set_is_written_even_if_it_is_zero() {
    use hcs_rs::schema::processors::ProcessorLimits;

    let limits = ProcessorLimits {
        reservation: Some(0),
        ..ProcessorLimits::default()
    };
    assert_eq!(
        serde_json::to_value(limits).unwrap(),
        json!({ "Reservation": 0 })
    );
}
