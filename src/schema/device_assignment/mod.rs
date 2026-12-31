// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Devices of the host that a container can use.

use crate::schema;
use serde::{Deserialize, Serialize};

/// Added in schema 2.2.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum DeviceType {
    /// All devices with an interface class.
    #[default]
    ClassGuid,
    /// One device.
    DeviceInstance,
    /// Make all GPUs on the host visible to the container.
    GpuMirror,
}

/// A device, or a class of devices, for a container.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Device {
    /// The type of device to assign to the container.
    /// Added in schema 2.2.
    #[serde(default, rename = "Type", skip_serializing_if = "Option::is_none")]
    pub device_type: Option<DeviceType>,

    /// The interface class guid of the device interfaces to assign to the container.
    /// Only used when Type is ClassGuid.
    #[serde(rename = "InterfaceClassGuid")]
    pub interface_class_guid: schema::utils::Guid,

    /// The location path of the device to assign to the container.
    /// Only used when Type is DeviceInstance.
    /// Added in schema 2.2.
    #[serde(
        default,
        rename = "LocationPath",
        skip_serializing_if = "Option::is_none"
    )]
    pub location_path: Option<String>,
}
