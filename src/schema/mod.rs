// Copyright (c) 2019-2020 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The JSON documents of the [HCS schema], which the calls in `computecore` and
//! `computestorage` take and return.
//!
//! The types cover versions 2.0 to 2.6. Field names follow Microsoft's
//! reference. What a version after 2.1 added says so, and is an `Option` if a
//! default value means something to HCS, so older hosts never see it unless you
//! set it. [`Version`] says which version a document is for.
//!
//! Reading a document gives fields that it leaves out their default value.
//! Names that this version of the crate doesn't know are kept in the `Other`
//! variant of an enum, which also writes them. Fields that it doesn't know are
//! lost. To change a document and keep them, read it as a
//! [`serde_json::Value`].
//!
//! A new version of the crate can add fields, and variants for names that were
//! `Other` before. So end structs with `..Default::default()`, and patterns
//! with `..`, even if they have all the fields that there are today. Clippy
//! warns about such a struct unless you allow it, as this example does:
//!
//! ```
//! use hcs_rs::schema::{ComputeSystem, Container, GuestOs, Version};
//!
//! #[allow(clippy::needless_update, reason = "GuestOs can get more fields")]
//! let system = ComputeSystem {
//!     owner: "example".to_owned(),
//!     schema_version: Version::schema_version_rs5(),
//!     container: Some(Container {
//!         guest_os: GuestOs {
//!             hostname: "web".to_owned(),
//!             ..GuestOs::default()
//!         },
//!         ..Container::default()
//!     }),
//!     should_terminate_on_last_handle_closed: true,
//!     ..ComputeSystem::default()
//! };
//! println!("{}", hcs_rs::serde_json::to_string_pretty(&system)?);
//! # Ok::<(), hcs_rs::serde_json::Error>(())
//! ```
//!
//! [HCS schema]: https://learn.microsoft.com/virtualization/api/hcs/schemareference

pub mod common;
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub mod container_definition;
pub mod containers;
pub mod device_assignment;
pub mod hvsocket;
pub mod layer_management;
pub mod migration;
pub mod options;
pub mod process;
pub mod processors;
pub mod registry;
pub mod requests;
pub mod responses;
pub(crate) mod utils;
pub mod virtual_machines;

use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A schema version. A minor version has everything that the smaller ones have.
/// Major versions don't mix.
///
/// [`VirtualMachine::version`] has this type too, but is the version of the
/// VM's virtual hardware. The default, 2.1, only makes sense for a schema.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Version {
    /// The major version.
    #[serde(default, rename = "Major")]
    pub major: u32,
    /// The minor version.
    #[serde(default, rename = "Minor")]
    pub minor: u32,
}

impl Default for Version {
    fn default() -> Self {
        Version::schema_version_rs5()
    }
}

impl Version {
    /// The schema of Windows 10, version 1809, and Windows Server 2019 (build
    /// 17763). The default.
    pub const fn schema_version_rs5() -> Self {
        Self { major: 2, minor: 1 }
    }

    /// The schema of Windows 10, version 1903 (build 18362).
    pub const fn schema_version_19h1() -> Self {
        Self { major: 2, minor: 2 }
    }

    /// The schema of Windows 10, version 2004 (build 19041).
    pub const fn schema_version_20h1() -> Self {
        Self { major: 2, minor: 3 }
    }

    /// The schema of Windows Server 2022 (build 20348).
    pub const fn schema_version_server_2022() -> Self {
        Self { major: 2, minor: 5 }
    }

    /// The schema of Windows 11, version 21H2 (build 22000).
    pub const fn schema_version_win11() -> Self {
        Self { major: 2, minor: 6 }
    }
}

/// Settings of the operating system in a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GuestOs {
    /// The computer name.
    #[serde(rename = "HostName", skip_serializing_if = "is_default")]
    pub hostname: String,
}

/// A container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Container {
    /// Settings of its operating system.
    #[serde(rename = "GuestOs", skip_serializing_if = "is_default")]
    pub guest_os: GuestOs,

    /// Its file system.
    #[serde(rename = "Storage", skip_serializing_if = "is_default")]
    pub storage: containers::resources::Storage,

    /// The host's folders that it sees.
    #[serde(rename = "MappedDirectories", skip_serializing_if = "is_default")]
    pub mapped_directories: Vec<containers::resources::MappedDirectory>,

    /// The host's named pipes that it sees.
    #[serde(rename = "MappedPipes", skip_serializing_if = "is_default")]
    pub mapped_pipes: Vec<containers::resources::MappedPipe>,

    /// How much memory it can use.
    #[serde(rename = "Memory", skip_serializing_if = "is_default")]
    pub memory: Option<containers::resources::Memory>,

    /// How much processor time it can use.
    #[serde(rename = "Processor", skip_serializing_if = "is_default")]
    pub processor: Option<containers::resources::Processor>,

    /// Its network.
    #[serde(rename = "Networking", skip_serializing_if = "is_default")]
    pub networking: containers::resources::Networking,

    /// Who can use its Hyper-V sockets.
    #[serde(rename = "HvSocket", skip_serializing_if = "is_default")]
    pub hvsocket: containers::resources::HvSocket,

    /// Its credentials for a group managed service account.
    #[serde(
        rename = "ContainerCredentialGuard",
        skip_serializing_if = "is_default"
    )]
    pub container_credential_guard: Option<containers::credential_guard::CcgState>,

    /// Changes to its registry when it is created.
    #[serde(rename = "RegistryChanges", skip_serializing_if = "is_default")]
    pub registry_changes: registry::RegistryChanges,

    /// The host's devices that it can use.
    #[serde(rename = "AssignedDevices", skip_serializing_if = "is_default")]
    pub assigned_devices: Vec<device_assignment::Device>,

    /// Extensions for its `assigned_devices`: what else of the host the
    /// container needs to use them.
    /// Added in schema 2.3.
    #[serde(
        rename = "AdditionalDeviceNamespace",
        skip_serializing_if = "is_default"
    )]
    pub additional_device_namespace: Option<container_definition::DeviceDefinition>,

    /// How a container in a VM is isolated from the VM, if not as usual.
    /// Not in Microsoft's reference.
    #[serde(rename = "IsolationType", skip_serializing_if = "is_default")]
    pub isolation_type: Option<containers::resources::IsolationType>,
}

/// A virtual machine.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualMachine {
    /// Whether the VM stops, instead of starting again, when it resets.
    #[serde(rename = "StopOnReset", skip_serializing_if = "is_default")]
    pub stop_on_reset: bool,

    /// How it boots.
    #[serde(rename = "Chipset")]
    pub chipset: virtual_machines::resources::Chipset,

    /// Its memory and processors.
    #[serde(rename = "ComputeTopology")]
    pub compute_topology: virtual_machines::resources::compute::Topology,

    /// Its devices.
    #[serde(rename = "Devices", skip_serializing_if = "is_default")]
    pub devices: virtual_machines::Devices,

    /// The files with its firmware's state, which only lives in memory
    /// otherwise.
    #[serde(rename = "GuestState", skip_serializing_if = "is_default")]
    pub guest_state: Option<virtual_machines::GuestState>,

    /// The saved state it starts from, instead of booting.
    #[serde(rename = "RestoreState", skip_serializing_if = "is_default")]
    pub restore_state: Option<virtual_machines::RestoreState>,

    /// Changes to a Windows guest's registry when it boots.
    #[serde(rename = "RegistryChanges", skip_serializing_if = "is_default")]
    pub registry_changes: registry::RegistryChanges,

    /// Limits on how fast it reads and writes its disks. Those of test VMs
    /// were as fast with them as without, on Windows Server 2022 and 2025.
    #[serde(rename = "StorageQoS", skip_serializing_if = "is_default")]
    pub storage_qos: Option<common::resources::StorageQoS>,

    /// The connection of HCS to the agent in the VM. With it, starting the VM
    /// waits for the agent.
    #[serde(rename = "GuestConnection", skip_serializing_if = "is_default")]
    pub guest_connection: Option<virtual_machines::GuestConnection>,

    /// The version of the VM's virtual hardware, such as 12.0, which decides
    /// which features it has. Without one, the VM gets the newest that the host
    /// has. Set both numbers: the default of [`Version`] is the version of a
    /// schema.
    /// Added in schema 2.5.
    #[serde(rename = "Version", skip_serializing_if = "is_default")]
    pub version: Option<Version>,

    /// The integration services of the VM. Most of them need a Windows guest.
    /// Added in schema 2.5.
    #[serde(rename = "Services", skip_serializing_if = "is_default")]
    pub services: Option<virtual_machines::services::Services>,

    /// How the VM receives a live migration, if it is a destination.
    /// Not in Microsoft's reference.
    #[serde(rename = "MigrationOptions", skip_serializing_if = "is_default")]
    pub migration_options: Option<migration::MigrationInitializeOptions>,

    /// How the VM is isolated from the host, if it is a confidential VM.
    /// Not in Microsoft's reference.
    #[serde(rename = "SecuritySettings", skip_serializing_if = "is_default")]
    pub security_settings: Option<virtual_machines::SecuritySettings>,

    /// How to find problems of the VM. Not in Microsoft's reference.
    #[serde(rename = "DebugOptions", skip_serializing_if = "is_default")]
    pub debug_options: Option<virtual_machines::DebugOptions>,

    /// The ID of the resource partition that the VM belongs to. The partition
    /// has a CPU group of its own, so the VM can't be in another one.
    /// Not in Microsoft's reference.
    #[serde(rename = "ResourcePartitionId", skip_serializing_if = "is_default")]
    pub resource_partition_id: Option<Guid>,
}

/// A new compute system, for `computecore::ComputeSystem::create`: one of
/// `container`, `virtual_machine` and `hosted_system`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ComputeSystem {
    /// Who the system belongs to, for finding it again.
    #[serde(rename = "Owner")]
    pub owner: String,

    /// The schema version of the document.
    #[serde(rename = "SchemaVersion")]
    pub schema_version: Version,

    /// The ID of the VM that runs `hosted_system`.
    #[serde(rename = "HostingSystemId", skip_serializing_if = "is_default")]
    pub hosting_system_id: String,

    /// The container to run in that VM: a [`HostedSystem`] for Windows.
    #[serde(rename = "HostedSystem", skip_serializing_if = "is_default")]
    pub hosted_system: serde_json::Value,

    /// A container on the host.
    #[serde(rename = "Container", skip_serializing_if = "is_default")]
    pub container: Option<Container>,

    /// A VM.
    #[serde(rename = "VirtualMachine", skip_serializing_if = "is_default")]
    pub virtual_machine: Option<VirtualMachine>,

    /// Whether the system stops when its last handle closes.
    #[serde(
        rename = "ShouldTerminateOnLastHandleClosed",
        skip_serializing_if = "is_default"
    )]
    pub should_terminate_on_last_handle_closed: bool,
}

/// A Windows container in a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HostedSystem {
    /// The schema version of the document.
    #[serde(rename = "SchemaVersion")]
    pub schema_version: Version,

    /// The container.
    #[serde(rename = "Container")]
    pub container: Container,
}
