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

use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// `ContainersDef_Container` in Microsoft's reference.
/// Added in schema 2.3.
#[doc(alias = "ContainersDef_Container")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ContainerDefinition {
    #[serde(rename = "namespace", skip_serializing_if = "is_default")]
    pub namespace: Option<Namespace>,
}

/// `ContainersDef_BatchedBinding` in Microsoft's reference.
/// Added in schema 2.3.
#[doc(alias = "ContainersDef_BatchedBinding")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct BatchedBinding {
    #[serde(rename = "filepath", skip_serializing_if = "is_default")]
    pub filepath: Option<String>,

    #[serde(rename = "bindingroots", skip_serializing_if = "is_default")]
    pub bindingroots: Vec<String>,
}

/// `ContainersDef_Device` in Microsoft's reference.
/// Added in schema 2.3.
#[doc(alias = "ContainersDef_Device")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeviceDefinition {
    #[serde(rename = "device_extension", skip_serializing_if = "is_default")]
    pub device_extension: Vec<DeviceExtension>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Namespace {
    #[serde(rename = "job", skip_serializing_if = "is_default")]
    pub job: Option<JobNamespace>,

    #[serde(rename = "filesystem", skip_serializing_if = "is_default")]
    pub filesystem: Option<FilesystemNamespace>,

    #[serde(rename = "mountmgr", skip_serializing_if = "is_default")]
    pub mountmgr: Option<MountManagerNamespace>,

    #[serde(rename = "namedpipe", skip_serializing_if = "is_default")]
    pub namedpipe: Option<NamedPipeNamespace>,

    #[serde(rename = "ob", skip_serializing_if = "is_default")]
    pub ob: Option<ObjectNamespace>,

    #[serde(rename = "registry", skip_serializing_if = "is_default")]
    pub registry: Option<RegistryNamespace>,

    #[serde(rename = "network", skip_serializing_if = "is_default")]
    pub network: Option<NetworkNamespace>,

    #[serde(rename = "device", skip_serializing_if = "is_default")]
    pub device: Option<DeviceNamespace>,

    #[serde(rename = "hostfiles", skip_serializing_if = "is_default")]
    pub hostfiles: Option<HostFiles>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct JobNamespace {
    #[serde(rename = "cpu", skip_serializing_if = "is_default")]
    pub cpu: Option<JobCpu>,

    #[serde(rename = "memory", skip_serializing_if = "is_default")]
    pub memory: Option<JobMemory>,

    #[serde(rename = "systemroot", skip_serializing_if = "is_default")]
    pub systemroot: Option<JobSystemRoot>,

    #[serde(rename = "terminationpolicy", skip_serializing_if = "is_default")]
    pub terminationpolicy: Option<JobTerminationPolicy>,

    #[serde(rename = "threadimpersonation", skip_serializing_if = "is_default")]
    pub threadimpersonation: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct JobCpu {
    #[serde(rename = "rate", skip_serializing_if = "is_default")]
    pub rate: Option<u32>,

    #[serde(rename = "weight", skip_serializing_if = "is_default")]
    pub weight: Option<u32>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct JobMemory {
    #[serde(rename = "limit", skip_serializing_if = "is_default")]
    pub limit: Option<u64>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct JobSystemRoot {
    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobTerminationPolicy {
    #[default]
    PermanentQuiescent,
    KillOnHandleClose,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct FilesystemNamespace {
    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,

    #[serde(rename = "isolation", skip_serializing_if = "is_default")]
    pub isolation: Option<FilesystemIsolationMode>,

    #[serde(rename = "nesting", skip_serializing_if = "is_default")]
    pub nesting: Option<FilesystemNestingMode>,

    #[serde(rename = "layer", skip_serializing_if = "is_default")]
    pub layer: Vec<FilesystemLayer>,

    #[serde(rename = "bindings", skip_serializing_if = "is_default")]
    pub bindings: Vec<BatchedBinding>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilesystemIsolationMode {
    #[default]
    #[serde(rename = "hard")]
    Hard,
    #[serde(rename = "soft")]
    Soft,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilesystemNestingMode {
    #[default]
    #[serde(rename = "inner")]
    Inner,
    #[serde(rename = "outer")]
    Outer,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct FilesystemLayer {
    #[serde(rename = "identifier", skip_serializing_if = "is_default")]
    pub identifier: Option<Guid>,

    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MountManagerNamespace {
    #[serde(rename = "mount_point", skip_serializing_if = "is_default")]
    pub mount_point: Vec<MountManagerMountPoint>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MountManagerMountPoint {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct NamedPipeNamespace {
    #[serde(rename = "symlink", skip_serializing_if = "is_default")]
    pub symlink: Vec<NamedPipeSymlink>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct NamedPipeSymlink {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ObjectNamespace {
    #[serde(rename = "shadow", skip_serializing_if = "is_default")]
    pub shadow: Option<ObjectDirectoryShadow>,

    #[serde(rename = "symlink", skip_serializing_if = "is_default")]
    pub symlink: Vec<ObjectSymlink>,

    #[serde(rename = "objdir", skip_serializing_if = "is_default")]
    pub objdir: Vec<ObjectDirectory>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ObjectDirectory {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "clonesd", skip_serializing_if = "is_default")]
    pub clonesd: Option<String>,

    #[serde(rename = "shadow", skip_serializing_if = "is_default")]
    pub shadow: Option<ObjectDirectoryShadow>,

    #[serde(rename = "symlink", skip_serializing_if = "is_default")]
    pub symlink: Vec<ObjectSymlink>,

    #[serde(rename = "objdir", skip_serializing_if = "is_default")]
    pub objdir: Vec<ObjectDirectory>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObjectDirectoryShadow {
    #[default]
    #[serde(rename = "false")]
    False,
    #[serde(rename = "true")]
    True,
    #[serde(rename = "ifexists")]
    IfExists,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ObjectSymlink {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "path", skip_serializing_if = "is_default")]
    pub path: Option<String>,

    #[serde(rename = "scope", skip_serializing_if = "is_default")]
    pub scope: Option<ObjectSymlinkScope>,

    #[serde(rename = "pathtoclone", skip_serializing_if = "is_default")]
    pub pathtoclone: Option<String>,

    #[serde(rename = "access_mask", skip_serializing_if = "is_default")]
    pub access_mask: Option<u32>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObjectSymlinkScope {
    #[default]
    Local,
    Global,
    GlobalDropSilo,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryNamespace {
    #[serde(rename = "symlink", skip_serializing_if = "is_default")]
    pub symlink: Vec<RegistrySymlink>,

    #[serde(rename = "redirectionnode", skip_serializing_if = "is_default")]
    pub redirectionnode: Vec<RegistryRedirectionNode>,

    #[serde(rename = "hivestack", skip_serializing_if = "is_default")]
    pub hivestack: Vec<RegistryHiveStack>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistrySymlink {
    #[serde(rename = "key", skip_serializing_if = "is_default")]
    pub key: Option<String>,

    #[serde(rename = "target", skip_serializing_if = "is_default")]
    pub target: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryRedirectionNode {
    #[serde(rename = "containerpath", skip_serializing_if = "is_default")]
    pub containerpath: Option<String>,

    #[serde(rename = "hostpath", skip_serializing_if = "is_default")]
    pub hostpath: Option<String>,

    #[serde(rename = "hivestack", skip_serializing_if = "is_default")]
    pub hivestack: Option<String>,

    #[serde(rename = "access_mask", skip_serializing_if = "is_default")]
    pub access_mask: Option<u32>,

    #[serde(rename = "trustedhive", skip_serializing_if = "is_default")]
    pub trustedhive: Option<bool>,

    #[serde(rename = "exitnode", skip_serializing_if = "is_default")]
    pub exitnode: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryHiveStack {
    #[serde(rename = "hive", skip_serializing_if = "is_default")]
    pub hive: Option<String>,

    #[serde(rename = "layer", skip_serializing_if = "is_default")]
    pub layer: Vec<RegistryLayer>,

    #[serde(rename = "mkkey", skip_serializing_if = "is_default")]
    pub mkkey: Vec<RegistryMakeKey>,

    #[serde(rename = "delkey", skip_serializing_if = "is_default")]
    pub delkey: Vec<RegistryDeleteKey>,
}

/// `fileaccesstoken` is left out: HCS uses it only in memory.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryLayer {
    /// Added in schema 2.3.
    #[serde(rename = "hosthive", skip_serializing_if = "is_default")]
    pub hosthive: Option<String>,

    /// Added in schema 2.3.
    #[serde(rename = "filepath", skip_serializing_if = "is_default")]
    pub filepath: Option<String>,

    /// Added in schema 2.3.
    #[serde(rename = "identifier", skip_serializing_if = "is_default")]
    pub identifier: Option<Guid>,

    /// Added in schema 2.3.
    #[serde(rename = "readonly", skip_serializing_if = "is_default")]
    pub readonly: Option<bool>,

    /// Added in schema 2.3.
    #[serde(rename = "immutable", skip_serializing_if = "is_default")]
    pub immutable: Option<bool>,

    /// Added in schema 2.3.
    #[serde(rename = "inherittrustclass", skip_serializing_if = "is_default")]
    pub inherittrustclass: Option<bool>,

    #[serde(rename = "trustedhive", skip_serializing_if = "is_default")]
    pub trustedhive: Option<bool>,

    /// Added in schema 2.3.
    #[serde(rename = "writethrough", skip_serializing_if = "is_default")]
    pub writethrough: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryMakeKey {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "clonesd", skip_serializing_if = "is_default")]
    pub clonesd: Option<String>,

    #[serde(rename = "mkkey", skip_serializing_if = "is_default")]
    pub mkkey: Vec<RegistryMakeKey>,

    #[serde(rename = "mkvalue", skip_serializing_if = "is_default")]
    pub mkvalue: Vec<RegistryMakeValue>,

    #[serde(rename = "volatile", skip_serializing_if = "is_default")]
    pub volatile: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryMakeValue {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "data_multistring", skip_serializing_if = "is_default")]
    pub data_multistring: Option<String>,

    #[serde(rename = "data_dword", skip_serializing_if = "is_default")]
    pub data_dword: Option<u32>,

    #[serde(rename = "data_string", skip_serializing_if = "is_default")]
    pub data_string: Option<String>,

    /// Written as base64. **Not tested**: HCS may expect another form.
    #[serde(
        rename = "data_binary",
        skip_serializing_if = "is_default",
        with = "crate::schema::utils::optional_base64_text"
    )]
    pub data_binary: Option<Vec<u8>>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RegistryDeleteKey {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct NetworkNamespace {
    #[serde(rename = "compartment", skip_serializing_if = "is_default")]
    pub compartment: Option<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeviceNamespace {
    #[serde(rename = "requires_driverstore", skip_serializing_if = "is_default")]
    pub requires_driverstore: Option<bool>,

    #[serde(rename = "device_category", skip_serializing_if = "is_default")]
    pub device_category: Vec<DeviceCategory>,

    #[serde(rename = "device_instance", skip_serializing_if = "is_default")]
    pub device_instance: Vec<DeviceInstance>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeviceExtension {
    #[serde(rename = "device_category", skip_serializing_if = "is_default")]
    pub device_category: Option<DeviceCategory>,

    #[serde(rename = "namespace", skip_serializing_if = "is_default")]
    pub namespace: Option<Namespace>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeviceCategory {
    #[serde(rename = "name", skip_serializing_if = "is_default")]
    pub name: Option<String>,

    #[serde(rename = "interface_class", skip_serializing_if = "is_default")]
    pub interface_class: Vec<InterfaceClass>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeviceInstance {
    #[serde(rename = "id", skip_serializing_if = "is_default")]
    pub id: Option<String>,

    #[serde(rename = "location_path", skip_serializing_if = "is_default")]
    pub location_path: Option<String>,

    #[serde(rename = "port_name", skip_serializing_if = "is_default")]
    pub port_name: Option<String>,

    #[serde(rename = "interface_class", skip_serializing_if = "is_default")]
    pub interface_class: Vec<InterfaceClass>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct InterfaceClass {
    #[serde(rename = "type", skip_serializing_if = "is_default")]
    pub class_type: Option<InterfaceClassType>,

    #[serde(rename = "identifier", skip_serializing_if = "is_default")]
    pub identifier: Option<Guid>,

    #[serde(rename = "recurse", skip_serializing_if = "is_default")]
    pub recurse: Option<bool>,
}

/// How to use an interface class. If two classes with the same identifier are
/// merged, the later one of these types counts.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InterfaceClassType {
    /// Only in the namespace of a [`DeviceExtension`]: the type of the
    /// interface class that brought the extension in.
    #[default]
    Inherit,
    /// One device.
    DeviceInstance,
    /// All devices with an interface of this class.
    ClassGuid,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HostFiles {
    #[serde(rename = "base_image_path", skip_serializing_if = "is_default")]
    pub base_image_path: Option<String>,

    #[serde(rename = "sandbox_path", skip_serializing_if = "is_default")]
    pub sandbox_path: Option<String>,

    #[serde(rename = "file", skip_serializing_if = "is_default")]
    pub file: Vec<String>,
}
