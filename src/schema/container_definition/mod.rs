// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The container definition: the namespaces a container is built from. HCS
//! accepts only the device part, as
//! [`Container::additional_device_namespace`](crate::schema::Container::additional_device_namespace).

use serde::{Deserialize, Serialize};

/// `ContainersDef_Container` in Microsoft's reference.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ContainerDefinition {
    #[serde(default, rename = "namespace", skip_serializing_if = "Option::is_none")]
    pub namespace: Option<Namespace>,
}

/// `ContainersDef_BatchedBinding` in Microsoft's reference.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct BatchedBinding {
    #[serde(default, rename = "filepath", skip_serializing_if = "Option::is_none")]
    pub filepath: Option<String>,

    #[serde(
        default,
        rename = "bindingroots",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub bindingroots: Vec<String>,
}

/// `ContainersDef_Device` in Microsoft's reference.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeviceDefinition {
    #[serde(
        default,
        rename = "device_extension",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub device_extension: Vec<DeviceExtension>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Namespace {
    #[serde(default, rename = "job", skip_serializing_if = "Option::is_none")]
    pub job: Option<JobNamespace>,

    #[serde(
        default,
        rename = "filesystem",
        skip_serializing_if = "Option::is_none"
    )]
    pub filesystem: Option<FilesystemNamespace>,

    #[serde(default, rename = "mountmgr", skip_serializing_if = "Option::is_none")]
    pub mountmgr: Option<MountManagerNamespace>,

    #[serde(default, rename = "namedpipe", skip_serializing_if = "Option::is_none")]
    pub namedpipe: Option<NamedPipeNamespace>,

    #[serde(default, rename = "ob", skip_serializing_if = "Option::is_none")]
    pub ob: Option<ObjectNamespace>,

    #[serde(default, rename = "registry", skip_serializing_if = "Option::is_none")]
    pub registry: Option<RegistryNamespace>,

    #[serde(default, rename = "network", skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkNamespace>,

    #[serde(default, rename = "device", skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceNamespace>,

    #[serde(default, rename = "hostfiles", skip_serializing_if = "Option::is_none")]
    pub hostfiles: Option<HostFiles>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct JobNamespace {
    #[serde(default, rename = "cpu", skip_serializing_if = "Option::is_none")]
    pub cpu: Option<JobCpu>,

    #[serde(default, rename = "memory", skip_serializing_if = "Option::is_none")]
    pub memory: Option<JobMemory>,

    #[serde(
        default,
        rename = "systemroot",
        skip_serializing_if = "Option::is_none"
    )]
    pub systemroot: Option<JobSystemRoot>,

    #[serde(
        default,
        rename = "terminationpolicy",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminationpolicy: Option<JobTerminationPolicy>,

    #[serde(
        default,
        rename = "threadimpersonation",
        skip_serializing_if = "Option::is_none"
    )]
    pub threadimpersonation: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct JobCpu {
    #[serde(default, rename = "rate", skip_serializing_if = "Option::is_none")]
    pub rate: Option<u32>,

    #[serde(default, rename = "weight", skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct JobMemory {
    #[serde(default, rename = "limit", skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct JobSystemRoot {
    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum JobTerminationPolicy {
    #[default]
    PermanentQuiescent,
    KillOnHandleClose,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct FilesystemNamespace {
    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,

    #[serde(default, rename = "isolation", skip_serializing_if = "Option::is_none")]
    pub isolation: Option<FilesystemIsolationMode>,

    #[serde(default, rename = "nesting", skip_serializing_if = "Option::is_none")]
    pub nesting: Option<FilesystemNestingMode>,

    #[serde(default, rename = "layer", skip_serializing_if = "Vec::is_empty")]
    pub layer: Vec<FilesystemLayer>,

    #[serde(default, rename = "bindings", skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<BatchedBinding>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum FilesystemIsolationMode {
    #[default]
    #[serde(rename = "hard")]
    Hard,
    #[serde(rename = "soft")]
    Soft,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum FilesystemNestingMode {
    #[default]
    #[serde(rename = "inner")]
    Inner,
    #[serde(rename = "outer")]
    Outer,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct FilesystemLayer {
    #[serde(
        default,
        rename = "identifier",
        skip_serializing_if = "Option::is_none"
    )]
    pub identifier: Option<crate::schema::utils::Guid>,

    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MountManagerNamespace {
    #[serde(default, rename = "mount_point", skip_serializing_if = "Vec::is_empty")]
    pub mount_point: Vec<MountManagerMountPoint>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MountManagerMountPoint {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NamedPipeNamespace {
    #[serde(default, rename = "symlink", skip_serializing_if = "Vec::is_empty")]
    pub symlink: Vec<NamedPipeSymlink>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NamedPipeSymlink {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ObjectNamespace {
    #[serde(default, rename = "shadow", skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ObjectDirectoryShadow>,

    #[serde(default, rename = "symlink", skip_serializing_if = "Vec::is_empty")]
    pub symlink: Vec<ObjectSymlink>,

    #[serde(default, rename = "objdir", skip_serializing_if = "Vec::is_empty")]
    pub objdir: Vec<ObjectDirectory>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ObjectDirectory {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, rename = "clonesd", skip_serializing_if = "Option::is_none")]
    pub clonesd: Option<String>,

    #[serde(default, rename = "shadow", skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ObjectDirectoryShadow>,

    #[serde(default, rename = "symlink", skip_serializing_if = "Vec::is_empty")]
    pub symlink: Vec<ObjectSymlink>,

    #[serde(default, rename = "objdir", skip_serializing_if = "Vec::is_empty")]
    pub objdir: Vec<ObjectDirectory>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ObjectDirectoryShadow {
    #[default]
    #[serde(rename = "false")]
    False,
    #[serde(rename = "true")]
    True,
    #[serde(rename = "ifexists")]
    IfExists,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ObjectSymlink {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, rename = "path", skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,

    #[serde(default, rename = "scope", skip_serializing_if = "Option::is_none")]
    pub scope: Option<ObjectSymlinkScope>,

    #[serde(
        default,
        rename = "pathtoclone",
        skip_serializing_if = "Option::is_none"
    )]
    pub pathtoclone: Option<String>,

    #[serde(
        default,
        rename = "access_mask",
        skip_serializing_if = "Option::is_none"
    )]
    pub access_mask: Option<u32>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ObjectSymlinkScope {
    #[default]
    Local,
    Global,
    GlobalDropSilo,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryNamespace {
    #[serde(default, rename = "symlink", skip_serializing_if = "Vec::is_empty")]
    pub symlink: Vec<RegistrySymlink>,

    #[serde(
        default,
        rename = "redirectionnode",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub redirectionnode: Vec<RegistryRedirectionNode>,

    #[serde(default, rename = "hivestack", skip_serializing_if = "Vec::is_empty")]
    pub hivestack: Vec<RegistryHiveStack>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistrySymlink {
    #[serde(default, rename = "key", skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,

    #[serde(default, rename = "target", skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryRedirectionNode {
    #[serde(
        default,
        rename = "containerpath",
        skip_serializing_if = "Option::is_none"
    )]
    pub containerpath: Option<String>,

    #[serde(default, rename = "hostpath", skip_serializing_if = "Option::is_none")]
    pub hostpath: Option<String>,

    #[serde(default, rename = "hivestack", skip_serializing_if = "Option::is_none")]
    pub hivestack: Option<String>,

    #[serde(
        default,
        rename = "access_mask",
        skip_serializing_if = "Option::is_none"
    )]
    pub access_mask: Option<u32>,

    #[serde(
        default,
        rename = "trustedhive",
        skip_serializing_if = "Option::is_none"
    )]
    pub trustedhive: Option<bool>,

    #[serde(default, rename = "exitnode", skip_serializing_if = "Option::is_none")]
    pub exitnode: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryHiveStack {
    #[serde(default, rename = "hive", skip_serializing_if = "Option::is_none")]
    pub hive: Option<String>,

    #[serde(default, rename = "layer", skip_serializing_if = "Vec::is_empty")]
    pub layer: Vec<RegistryLayer>,

    #[serde(default, rename = "mkkey", skip_serializing_if = "Vec::is_empty")]
    pub mkkey: Vec<RegistryMakeKey>,

    #[serde(default, rename = "delkey", skip_serializing_if = "Vec::is_empty")]
    pub delkey: Vec<RegistryDeleteKey>,
}

/// Added in schema 2.3. `fileaccesstoken` is left out: HCS uses it only in
/// memory.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryLayer {
    /// Added in schema 2.3.
    #[serde(default, rename = "hosthive", skip_serializing_if = "Option::is_none")]
    pub hosthive: Option<String>,

    /// Added in schema 2.3.
    #[serde(default, rename = "filepath", skip_serializing_if = "Option::is_none")]
    pub filepath: Option<String>,

    /// Added in schema 2.3.
    #[serde(
        default,
        rename = "identifier",
        skip_serializing_if = "Option::is_none"
    )]
    pub identifier: Option<crate::schema::utils::Guid>,

    /// Added in schema 2.3.
    #[serde(default, rename = "readonly", skip_serializing_if = "Option::is_none")]
    pub readonly: Option<bool>,

    /// Added in schema 2.3.
    #[serde(default, rename = "immutable", skip_serializing_if = "Option::is_none")]
    pub immutable: Option<bool>,

    /// Added in schema 2.3.
    #[serde(
        default,
        rename = "inherittrustclass",
        skip_serializing_if = "Option::is_none"
    )]
    pub inherittrustclass: Option<bool>,

    #[serde(
        default,
        rename = "trustedhive",
        skip_serializing_if = "Option::is_none"
    )]
    pub trustedhive: Option<bool>,

    /// Added in schema 2.3.
    #[serde(
        default,
        rename = "writethrough",
        skip_serializing_if = "Option::is_none"
    )]
    pub writethrough: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryMakeKey {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, rename = "clonesd", skip_serializing_if = "Option::is_none")]
    pub clonesd: Option<String>,

    #[serde(default, rename = "mkkey", skip_serializing_if = "Vec::is_empty")]
    pub mkkey: Vec<RegistryMakeKey>,

    #[serde(default, rename = "mkvalue", skip_serializing_if = "Vec::is_empty")]
    pub mkvalue: Vec<RegistryMakeValue>,

    #[serde(default, rename = "volatile", skip_serializing_if = "Option::is_none")]
    pub volatile: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryMakeValue {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(
        default,
        rename = "data_multistring",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_multistring: Option<String>,

    #[serde(
        default,
        rename = "data_dword",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_dword: Option<u32>,

    #[serde(
        default,
        rename = "data_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_string: Option<String>,

    #[serde(
        default,
        rename = "data_binary",
        skip_serializing_if = "Option::is_none",
        with = "crate::schema::utils::optional_base64"
    )]
    pub data_binary: Option<Vec<u8>>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct RegistryDeleteKey {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct NetworkNamespace {
    #[serde(
        default,
        rename = "compartment",
        skip_serializing_if = "Option::is_none"
    )]
    pub compartment: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeviceNamespace {
    #[serde(
        default,
        rename = "requires_driverstore",
        skip_serializing_if = "Option::is_none"
    )]
    pub requires_driverstore: Option<bool>,

    #[serde(
        default,
        rename = "device_category",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub device_category: Vec<DeviceCategory>,

    #[serde(
        default,
        rename = "device_instance",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub device_instance: Vec<DeviceInstance>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeviceExtension {
    #[serde(
        default,
        rename = "device_category",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_category: Option<DeviceCategory>,

    #[serde(default, rename = "namespace", skip_serializing_if = "Option::is_none")]
    pub namespace: Option<Namespace>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeviceCategory {
    #[serde(default, rename = "name", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(
        default,
        rename = "interface_class",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub interface_class: Vec<InterfaceClass>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeviceInstance {
    #[serde(default, rename = "id", skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    #[serde(
        default,
        rename = "location_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub location_path: Option<String>,

    #[serde(default, rename = "port_name", skip_serializing_if = "Option::is_none")]
    pub port_name: Option<String>,

    #[serde(
        default,
        rename = "interface_class",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub interface_class: Vec<InterfaceClass>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct InterfaceClass {
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<InterfaceClassType>,

    #[serde(
        default,
        rename = "identifier",
        skip_serializing_if = "Option::is_none"
    )]
    pub identifier: Option<crate::schema::utils::Guid>,

    #[serde(default, rename = "recurse", skip_serializing_if = "Option::is_none")]
    pub recurse: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum InterfaceClassType {
    /// Used only in the namespace portion of a device extension (i.e., an
    /// interface class that is added to the container definition when a given
    /// interface class is specified). This placeholder value will be replaced
    /// with the same type as the interface class that caused the device
    /// extension to be merged in.
    #[default]
    Inherit,
    /// Represents a single device instance.
    DeviceInstance,
    /// Represents all device interfaces of this class GUID on the system.
    ClassGuid,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct HostFiles {
    #[serde(
        default,
        rename = "base_image_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub base_image_path: Option<String>,

    #[serde(
        default,
        rename = "sandbox_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub sandbox_path: Option<String>,

    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    pub file: Vec<String>,
}
