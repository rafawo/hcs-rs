// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The host's GPUs in virtual machines.
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Which of the host's GPUs a VM uses.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum GpuAssignmentMode {
    /// None.
    #[default]
    Disabled,
    /// The host's default GPU, which is the one that it boots with.
    Default,
    /// Those in [`GpuConfiguration::assignment_request`], which can be none.
    List,
    /// All of them, also those that the host gets later.
    Mirror,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The GPUs of a VM, which it shares with the host, for a
/// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
/// with the path `VirtualMachine/ComputeTopology/Gpu`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GpuConfiguration {
    /// Which GPUs it uses.
    #[serde(rename = "AssignmentMode", skip_serializing_if = "is_default")]
    pub assignment_mode: GpuAssignmentMode,

    /// The GPUs to assign in `List` mode, by the paths of their device
    /// interfaces. The number is the partition to assign, or 0xffff for one
    /// that is free.
    #[serde(rename = "AssignmentRequest", skip_serializing_if = "is_default")]
    pub assignment_request: BTreeMap<String, u16>,

    /// Whether extensions of the GPU's vendor are allowed.
    #[serde(rename = "AllowVendorExtension", skip_serializing_if = "is_default")]
    pub allow_vendor_extension: bool,
}
