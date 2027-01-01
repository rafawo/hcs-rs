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

/// Which of the host's GPUs a VM uses.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum GpuAssignmentMode {
    /// Do not assign GPU to the guest.
    #[default]
    Disabled,
    /// Assign the single default GPU to guest, which currently is POST GPU.
    Default,
    /// Assign the GPU(s)/partition(s) specified in AssignmentRequest to guest.
    /// If AssignmentRequest is empty, do not assign GPU to the guest.
    List,
    /// Assign all current and future GPUs to guest.
    Mirror,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The GPUs of a VM, which it shares with the host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GpuConfiguration {
    /// The mode used to assign GPUs to the guest.
    #[serde(rename = "AssignmentMode", skip_serializing_if = "is_default")]
    pub assignment_mode: GpuAssignmentMode,

    /// The GPUs to assign in `List` mode, by the paths of their device
    /// interfaces. The number is the partition to assign, or 0xffff for one
    /// that is free.
    #[serde(rename = "AssignmentRequest", skip_serializing_if = "is_default")]
    pub assignment_request: std::collections::HashMap<String, u16>,

    /// Whether we allow vendor extension.
    #[serde(rename = "AllowVendorExtension", skip_serializing_if = "is_default")]
    pub allow_vendor_extension: bool,
}
