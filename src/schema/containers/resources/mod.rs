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

/// Specifies CPU limits for a container.
/// Count, Maximum and Weight are all mutually exclusive.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Processor {
    /// Optional property that represents the fraction of the configured processor
    /// count in a container in relation to the processors available in the host.
    /// The fraction ultimately determines the portion of processor cycles that the
    /// threads in a container can use during each scheduling interval,
    /// as the number of cycles per 10,000 cycles.
    #[serde(rename = "Count", skip_serializing_if = "is_default")]
    pub count: Option<u32>,

    /// Optional property that limits the share of processor time given to the container
    /// relative to other workloads on the processor.
    /// The processor weight is a value between 0 and 10000.
    #[serde(rename = "Weight", skip_serializing_if = "is_default")]
    pub weight: Option<u64>,

    /// Optional property that determines the portion of processor cycles
    /// that the threads in a container can use during each scheduling interval,
    /// as the number of cycles per 10,000 cycles.
    /// Set processor maximum to a percentage times 100.
    #[serde(rename = "Maximum", skip_serializing_if = "is_default")]
    pub maximum: Option<u64>,
}

/// The memory of a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Memory {
    /// The most it can use, in MiB.
    #[serde(rename = "SizeInMB")]
    pub size_in_mb: u64,
}

/// Who can use Hyper-V sockets to and from a container.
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

    /// Guid in windows, string in linux
    #[serde(rename = "Namespace", skip_serializing_if = "is_default")]
    pub namespace: String,

    /// The IDs of HNS endpoints. New programs use `namespace`.
    #[serde(rename = "NetworkAdapters", skip_serializing_if = "is_default")]
    pub network_adapters: Vec<Guid>,
}

/// This class is used by a modify request to add or remove a combined layers
/// structure in the guest.
/// For windows, the GCS applies a filter in ContainerRootPath
/// using the specified layers as the parent content. Ignores property ScratchPath
/// since the container path is already the scratch path.
/// For linux, the GCS unions the specified layers and ScratchPath together, placing
/// the resulting union filesystem at ContainerRootPath.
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
}

/// The file system of a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Storage {
    /// List of layers that describe the parent hierarchy for a container's
    /// storage. These layers combined together, presented as a disposable
    /// and/or committable working storage, are used by the container to
    /// record all changes done to the parent layers.
    #[serde(rename = "Layers", skip_serializing_if = "is_default")]
    pub layers: Vec<schema::common::resources::Layer>,

    /// Path that points to the scratch space of a container, where parent
    /// layers are combined together to present a new disposable and/or committable
    /// layer with the changes done during its runtime.
    #[serde(rename = "Path")]
    pub path: String,

    /// Limits on how fast the container reads and writes.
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

/// How a container is isolated from the VM that it runs in. Not in Microsoft's
/// reference.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum IsolationType {
    /// Hardly: its processes are among the VM's own, and can use the VM's files
    /// and network.
    #[default]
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

    /// When set to true, the mapped directory in the compute system's guest
    /// will support cloud files.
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

/// Represents the flush state of the registry hive
/// for a windows container's job object.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryFlushState {
    /// Determines whether the flush state of the registry hive
    /// is enabled or not.
    /// When not enabled, flushes are ignored and changes to the
    /// registry are not preserved.
    #[serde(rename = "Enabled")]
    pub enabled: bool,
}
