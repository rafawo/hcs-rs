// Copyright  rafawo (rafawo1@hotmail.com). All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use crate::schema::utils::is_default;
use crate::schema::utils::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum FlexibleIoDeviceHostingModel {
    #[default]
    Internal,
    External,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct FlexibleIoDevice {
    #[serde(default, rename = "EmulatorId", skip_serializing_if = "is_default")]
    pub emulator_id: Guid,

    #[serde(default, rename = "HostingModel", skip_serializing_if = "is_default")]
    pub hosting_model: FlexibleIoDeviceHostingModel,

    #[serde(default, rename = "Configuration", skip_serializing_if = "is_default")]
    pub configuration: Vec<String>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualPciDevice {
    #[serde(default, rename = "Functions", skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<VirtualPciFunction>,

    /// Whether the guest learns which NUMA node the device is on.
    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "PropagateNumaAffinity",
        skip_serializing_if = "Option::is_none"
    )]
    pub propagate_numa_affinity: Option<bool>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualPciFunction {
    #[serde(
        default,
        rename = "DeviceInstancePath",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_instance_path: Option<String>,

    #[serde(
        default,
        rename = "VirtualFunction",
        skip_serializing_if = "Option::is_none"
    )]
    pub virtual_function: Option<u16>,

    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "AllowDirectTranslatedP2P",
        skip_serializing_if = "Option::is_none"
    )]
    pub allow_direct_translated_p2_p: Option<bool>,
}
