// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! PCI devices of virtual machines: the host's, and emulated ones.
use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// Where a device's emulator runs.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum FlexibleIoDeviceHostingModel {
    /// In the VM's worker process, as a COM server.
    #[default]
    Internal,
    /// In another program, which calls the host device virtualization
    /// functions.
    External,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A PCI device that a program on the host emulates.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct FlexibleIoDevice {
    /// The device's class ID: that of its COM class, or for an external
    /// emulator the one that
    /// `hypervdevicevirtualization::DeviceHost::create_pci_device` gets. The
    /// device's instance ID is its name in
    /// [`Devices::flexible_iov`](crate::schema::virtual_machines::Devices::flexible_iov).
    #[serde(rename = "EmulatorId", skip_serializing_if = "is_default")]
    pub emulator_id: Guid,

    /// Where the emulator runs.
    #[serde(rename = "HostingModel", skip_serializing_if = "is_default")]
    pub hosting_model: FlexibleIoDeviceHostingModel,

    /// Text for the emulator.
    #[serde(rename = "Configuration", skip_serializing_if = "is_default")]
    pub configuration: Vec<String>,
}

/// A PCI device of the host that a VM gets.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualPciDevice {
    /// The device's functions.
    #[serde(rename = "Functions", skip_serializing_if = "is_default")]
    pub functions: Vec<VirtualPciFunction>,

    /// Whether the guest learns which NUMA node the device is on. Needs Windows
    /// Server 2025 (build 26100). Not in Microsoft's reference.
    #[serde(rename = "PropagateNumaAffinity", skip_serializing_if = "is_default")]
    pub propagate_numa_affinity: Option<bool>,
}

/// A function of a PCI device.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualPciFunction {
    /// The instance path of the host's device.
    #[serde(rename = "DeviceInstancePath", skip_serializing_if = "is_default")]
    pub device_instance_path: Option<String>,

    /// The number of the virtual function, if the device has any.
    #[serde(rename = "VirtualFunction", skip_serializing_if = "is_default")]
    pub virtual_function: Option<u16>,

    /// Whether the device can reach other devices directly, with translated
    /// addresses.
    /// Added in schema 2.4.
    #[serde(
        rename = "AllowDirectTranslatedP2P",
        skip_serializing_if = "is_default"
    )]
    pub allow_direct_translated_p2p: Option<bool>,
}
