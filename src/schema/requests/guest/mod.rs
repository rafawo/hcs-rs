// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Changes for the agent in a VM to make, in the `GuestRequest` of a
//! [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest).

use crate::schema;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// What a [`GuestModifySettingRequest`] changes.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum ModifyResourceType {
    /// The memory of a container.
    #[default]
    Memory,
    /// A folder of the host.
    MappedDirectory,
    /// A named pipe of the host.
    MappedPipe,
    /// A disk of the VM.
    MappedVirtualDisk,
    /// A container's file system.
    CombinedLayers,
    /// A network namespace.
    NetworkNamespace,
    /// A CimFS image in a Windows guest: a
    /// [`CimMount`](crate::schema::virtual_machines::resources::CimMount).
    /// Added in schema 2.3.
    CimMount,
    /// A network adapter: a [`NetworkModifySettingRequest`] for a Windows guest.
    /// Not in Microsoft's reference.
    Network,
    /// The addresses for Hyper-V sockets in a Windows guest: an
    /// [`HvSocketAddress`](crate::schema::virtual_machines::resources::HvSocketAddress).
    /// Not in Microsoft's reference.
    HvSocket,
    /// A disk of a Linux guest, before HCS detaches it. Not in Microsoft's
    /// reference.
    SCSIDevice,
    /// A PCI device of a Linux guest. Not in Microsoft's reference.
    VPCIDevice,
    /// Persistent memory of a Linux guest. Not in Microsoft's reference.
    VPMemDevice,
    /// The limits of a Linux container. Not in Microsoft's reference.
    ContainerConstraints,
    /// The memory that all containers in a Linux guest can use together. The
    /// agent works it out again, after the VM's memory changed. Not in
    /// Microsoft's reference.
    PodCgroupMemoryLimit,
    /// The security policy of a confidential VM. Not in Microsoft's reference.
    SecurityPolicy,
    /// An addition to that policy. Not in Microsoft's reference.
    SecurityPolicyFragment,
    /// A disk for what a container changes, in a confidential Windows VM. Not
    /// in Microsoft's reference.
    MappedVirtualDiskForContainerScratch,
    /// CimFS images on the disks of a confidential Windows VM. Not in
    /// Microsoft's reference.
    WCOWBlockCims,
    /// A container's file system in a confidential Windows VM. Not in
    /// Microsoft's reference.
    CWCOWCombinedLayers,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A change for the agent to make.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GuestModifySettingRequest {
    /// What to change.
    #[serde(rename = "ResourceType")]
    pub resource_type: ModifyResourceType,

    /// What to do with it.
    #[serde(rename = "RequestType")]
    pub request_type: schema::requests::ModifyRequestType,

    /// The new settings, whose type depends on `resource_type`.
    #[serde(rename = "Settings", skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,
}

/// The step of a change to a network adapter. Not in Microsoft's reference.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum NetworkModifyRequestType {
    /// Announces an adapter, before the VM gets it.
    #[default]
    PreAdd,
    /// Sets up the adapter that the VM got.
    Add,
    /// Removes it.
    Remove,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A change to a network adapter for the agent to make. Not in Microsoft's
/// reference.
#[doc(alias = "NetworkModifyRequest")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct NetworkModifySettingRequest {
    /// The step.
    #[serde(rename = "RequestType")]
    pub request_type: NetworkModifyRequestType,

    /// The adapter's ID.
    #[serde(rename = "AdapterId")]
    pub adapter_id: String,

    /// Its HNS endpoint, for `PreAdd`.
    #[serde(rename = "Settings", skip_serializing_if = "is_default")]
    pub settings: serde_json::Value,
}
