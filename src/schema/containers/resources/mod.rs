// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What a container has, and may use.

use crate::Guid;
use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// How much processor time a container can use. HCS takes only one of the
/// fields.
#[doc(alias = "Container_Processor")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Processor {
    /// Limits it to the processor time of so many processors, for example 2.
    #[serde(rename = "Count", skip_serializing_if = "is_default")]
    pub count: Option<u32>,

    /// Its processor time relative to others when they compete, up to 10,000.
    #[serde(rename = "Weight", skip_serializing_if = "is_default")]
    pub weight: Option<u64>,

    /// The most processor time that it can use, from 1 to 10,000: hundredths of
    /// a percent of all processors of the host, or of the VM that it runs in.
    #[serde(rename = "Maximum", skip_serializing_if = "is_default")]
    pub maximum: Option<u64>,
}

/// The memory of a container.
#[doc(alias = "Container_Memory")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Memory {
    /// The most it can use, in MiB.
    #[serde(rename = "SizeInMB")]
    pub size_in_mb: u64,
}

/// Who can use Hyper-V sockets to and from a container.
#[doc(alias = "Container_HvSocket")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HvSocket {
    /// The services and their access. A container in a VM inherits the VM's.
    #[serde(rename = "Config", skip_serializing_if = "is_default")]
    pub config: Option<schema::hvsocket::HvSocketSystemConfig>,

    /// Whether PowerShell Direct works with the container.
    #[serde(rename = "EnablePowerShellDirect", skip_serializing_if = "is_default")]
    pub enable_powershell_direct: bool,
}

/// The network of a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Networking {
    /// Whether names without a dot are looked up as they are.
    #[serde(
        rename = "AllowUnqualifiedDnsQuery",
        skip_serializing_if = "is_default"
    )]
    pub allow_unqualified_dns_query: bool,

    /// The suffixes to try for short names, separated by commas.
    #[serde(rename = "DnsSearchList", skip_serializing_if = "is_default")]
    pub dns_search_list: String,

    /// The ID of a container whose network this one shares.
    #[serde(
        rename = "NetworkSharedContainerName",
        skip_serializing_if = "is_default"
    )]
    pub network_shared_container_name: String,

    /// The network namespace: the GUID of an HCN namespace for a Windows
    /// container, and any text that names it for a Linux one.
    #[serde(rename = "Namespace", skip_serializing_if = "is_default")]
    pub namespace: String,

    /// The IDs of HNS endpoints. New programs use `namespace`.
    #[serde(rename = "NetworkAdapters", skip_serializing_if = "is_default")]
    pub network_adapters: Vec<Guid>,
}

/// The layers of a container in a VM, for a guest request with
/// [`CombinedLayers`](schema::requests::guest::ModifyResourceType::CombinedLayers).
/// The agent in a Windows guest puts them under `container_root_path`, which is
/// the container's writable layer already, and ignores `scratch_path`. The
/// agent in a Linux guest joins them with `scratch_path` and shows the result
/// at `container_root_path`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CombinedLayers {
    /// The layers to put together.
    #[serde(rename = "Layers", skip_serializing_if = "is_default")]
    pub layers: Vec<schema::common::resources::Layer>,

    /// The folder for what the container changes.
    #[serde(rename = "ScratchPath", skip_serializing_if = "is_default")]
    pub scratch_path: String,

    /// Where the result shows up.
    #[serde(rename = "ContainerRootPath")]
    pub container_root_path: String,

    /// The filter that joins the layers in a Windows guest, if not
    /// [`Wcifs`](schema::layer_management::FileSystemFilterType::Wcifs).
    /// The agent of Windows Server 2022 and older refuses this field.
    /// Not in Microsoft's reference.
    #[serde(rename = "FilterType", skip_serializing_if = "is_default")]
    pub filter_type: Option<schema::layer_management::FileSystemFilterType>,
}

/// The file system of a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Storage {
    /// The read-only layers, the topmost first.
    #[serde(rename = "Layers", skip_serializing_if = "is_default")]
    pub layers: Vec<schema::common::resources::Layer>,

    /// The container's writable layer on top of them, which takes all changes.
    #[serde(rename = "Path")]
    pub path: String,

    /// Limits on how fast the container reads and writes. Windows Server 2022
    /// and 2025 take them for a process-isolated container, but don't apply
    /// them, and don't create a container in a VM that has them.
    #[serde(rename = "QoS", skip_serializing_if = "is_default")]
    pub qos: Option<schema::common::resources::StorageQoS>,

    /// Where a container with [`IsolationType::HostProcess`] finds its files,
    /// instead of in `C:\hpc`.
    /// Not in Microsoft's reference.
    #[serde(
        rename = "PrivilegedContainerRootPath",
        skip_serializing_if = "is_default"
    )]
    pub privileged_container_root_path: Option<String>,
}

/// How a container is isolated from the host, or from the VM that it runs in.
/// Not in Microsoft's reference.
#[doc(alias = "Container_IsolationType")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum IsolationType {
    /// As usual: it shares the kernel, but has files, processes and a network
    /// of its own.
    #[default]
    Process,
    /// Hardly: its processes are among the others there, and can use the same
    /// files and network.
    HostProcess,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A folder of the host in a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MappedDirectory {
    /// The host's folder.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// What `host_path` names.
    #[serde(rename = "HostPathType")]
    pub host_path_type: schema::common::resources::PathType,

    /// Where the container sees the folder.
    #[serde(rename = "ContainerPath")]
    pub container_path: String,

    /// Whether the container can only read the folder.
    #[serde(rename = "ReadOnly", skip_serializing_if = "is_default")]
    pub read_only: bool,

    /// Whether the container can use files that are only in the cloud, such as
    /// OneDrive's.
    /// Added in schema 2.3.
    #[serde(rename = "SupportCloudFiles", skip_serializing_if = "is_default")]
    pub support_cloud_files: Option<bool>,
}

/// What the path of a pipe names.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum MappedPipePathType {
    /// A pipe on the machine that reads the path, which goes to Windows
    /// unchanged.
    #[default]
    AbsolutePath,
    /// A pipe of a VM's host, which the VM reaches over virtual SMB.
    VirtualSmbPipeName,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A named pipe of the host in a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MappedPipe {
    /// The name of the pipe in the container, without `\\.\pipe\`.
    #[serde(rename = "ContainerPipeName")]
    pub container_pipe_name: String,

    /// The host's pipe, such as `\\.\pipe\service`.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// What `host_path` names.
    #[serde(rename = "HostPathType")]
    pub host_path_type: MappedPipePathType,
}

/// Whether a container keeps the changes to its registry, for a
/// [`ModifySettingRequest`](schema::requests::system::ModifySettingRequest)
/// with the path `Container/RegistryFlushState`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryFlushState {
    /// Whether the changes are written to the container's files. Otherwise they
    /// are lost when it stops.
    #[serde(rename = "Enabled")]
    pub enabled: bool,
}
