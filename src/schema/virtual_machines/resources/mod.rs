// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The devices and settings of virtual machines.

pub mod compute;
pub mod gpu;
pub mod network;
pub mod storage;
pub mod vpci;
use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a VM boots from.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum UefiBootDevice {
    /// A disk of a SCSI controller.
    #[default]
    ScsiDrive,
    /// A virtual SMB share.
    VmbFs,
    /// The network.
    Network,
    /// A file on a disk.
    File,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A way to boot.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct UefiBootEntry {
    /// What to boot from.
    #[serde(rename = "DeviceType")]
    pub device_type: UefiBootDevice,

    /// What to start. For `VmbFs` and `File`, this is the path of the boot
    /// loader, such as `\EFI\Microsoft\Boot\bootmgfw.efi`. For `ScsiDrive`, it
    /// is the name of the controller in
    /// [`Devices::scsi`](crate::schema::virtual_machines::Devices::scsi). **Not
    /// tested** for disks.
    #[serde(rename = "DevicePath", skip_serializing_if = "is_default")]
    pub device_path: String,

    /// The number of the disk on that controller, for `ScsiDrive`.
    #[serde(rename = "DiskNumber", skip_serializing_if = "is_default")]
    pub disk_number: u16,

    /// Text for the boot loader.
    #[serde(rename = "OptionalData", skip_serializing_if = "is_default")]
    pub optional_data: String,

    /// The host's folder with the boot loader, for `VmbFs`. Without it, the
    /// firmware reads from the virtual SMB share with the name `os`.
    #[serde(rename = "VmbFsRootPath", skip_serializing_if = "is_default")]
    pub vmbfs_root_path: String,
}

/// Where the firmware's text goes.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum SerialConsole {
    /// The firmware decides.
    #[default]
    Default,
    /// Nowhere.
    Disabled,
    /// The first serial port.
    ComPort1,
    /// The second serial port.
    ComPort2,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The UEFI firmware, which boots from a disk, a share or the network.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Uefi {
    /// Whether the firmware can be debugged.
    #[serde(rename = "EnableDebugger", skip_serializing_if = "is_default")]
    pub enable_debugger: bool,

    /// The ID of the secure boot template, which has the keys to trust.
    #[serde(rename = "SecureBootTemplateId", skip_serializing_if = "is_default")]
    pub secure_boot_template_id: Option<Guid>,

    /// What to boot.
    #[serde(rename = "BootThis", skip_serializing_if = "is_default")]
    pub boot_this: Option<UefiBootEntry>,

    /// Where the firmware's text goes.
    #[serde(rename = "Console", skip_serializing_if = "is_default")]
    pub console: SerialConsole,

    /// Whether the VM stops if there is nothing that it can boot.
    /// Added in schema 2.2.
    #[serde(rename = "StopOnBootFailure", skip_serializing_if = "is_default")]
    pub stop_on_boot_failure: bool,

    /// What to do with the keys of `secure_boot_template_id`.
    /// Added in schema 2.3.
    #[serde(rename = "ApplySecureBootTemplate", skip_serializing_if = "is_default")]
    pub apply_secure_boot_template: Option<ApplySecureBootTemplateType>,
}

/// A Linux kernel to start without firmware.
/// Added in schema 2.2.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct LinuxKernelDirect {
    /// The host's file with the kernel.
    #[serde(rename = "KernelFilePath", skip_serializing_if = "is_default")]
    pub kernel_file_path: String,

    /// The host's file with the initial RAM disk.
    #[serde(rename = "InitRdPath", skip_serializing_if = "is_default")]
    pub init_rd_path: String,

    /// The kernel's command line.
    #[serde(rename = "KernelCmdLine", skip_serializing_if = "is_default")]
    pub kernel_cmd_line: String,
}

/// How a VM boots: one of `uefi` and `linux_kernel_direct`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Chipset {
    /// With UEFI firmware.
    #[serde(rename = "Uefi", skip_serializing_if = "is_default")]
    pub uefi: Option<Uefi>,

    /// Whether Num Lock is off at first.
    #[serde(rename = "IsNumLockDisabled", skip_serializing_if = "is_default")]
    pub is_num_lock_disabled: bool,

    /// The serial number of the main board that the guest sees.
    #[serde(rename = "BaseBoardSerialNumber", skip_serializing_if = "is_default")]
    pub base_board_serial_number: String,

    /// The serial number of the case that the guest sees.
    #[serde(rename = "ChassisSerialNumber", skip_serializing_if = "is_default")]
    pub chassis_serial_number: String,

    /// The asset tag of the case that the guest sees.
    #[serde(rename = "ChassisAssetTag", skip_serializing_if = "is_default")]
    pub chassis_asset_tag: String,

    /// Whether the VM's clock is in UTC, not in local time.
    #[serde(rename = "UseUtc", skip_serializing_if = "is_default")]
    pub use_utc: bool,

    /// With a Linux kernel, without firmware.
    /// Added in schema 2.2.
    #[serde(rename = "LinuxKernelDirect", skip_serializing_if = "is_default")]
    pub linux_kernel_direct: Option<LinuxKernelDirect>,

    /// Whether the guest can hibernate.
    /// Added in schema 2.5.
    #[serde(rename = "EnableHibernation", skip_serializing_if = "is_default")]
    pub enable_hibernation: Option<bool>,

    /// Settings for the firmware of a confidential VM.
    /// Not in Microsoft's reference.
    #[serde(rename = "FirmwareFile", skip_serializing_if = "is_default")]
    pub firmware_file: Option<FirmwareFile>,
}

/// Settings for the firmware of a confidential VM. Not in Microsoft's
/// reference, and an experiment in hcsshim: they may change.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct FirmwareFile {
    /// The settings, in the firmware's format.
    #[serde(
        rename = "Parameters",
        skip_serializing_if = "is_default",
        with = "crate::schema::utils::optional_base64_text"
    )]
    pub parameters: Option<Vec<u8>>,
}

/// A serial port of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ComPort {
    /// The host's named pipe that the port is connected to. If it is empty, the
    /// port isn't connected.
    #[serde(rename = "NamedPipe", skip_serializing_if = "is_default")]
    pub named_pipe: String,

    /// Whether the port is set up for a kernel debugger.
    #[serde(rename = "OptimizeForDebugger", skip_serializing_if = "is_default")]
    pub optimize_for_debugger: bool,
}

/// A virtio serial port.
/// Added in schema 2.2.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtioSerialPort {
    /// The host's named pipe that the port is connected to.
    #[serde(rename = "NamedPipe", skip_serializing_if = "is_default")]
    pub named_pipe: String,

    /// The name that the guest sees.
    #[serde(rename = "Name", skip_serializing_if = "is_default")]
    pub name: String,
}

/// The virtio serial ports of a VM.
/// Added in schema 2.2.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtioSerial {
    /// The ports, by their numbers.
    #[serde(rename = "Ports", skip_serializing_if = "is_default")]
    pub ports: BTreeMap<u32, VirtioSerialPort>,
}

/// Who can connect to a VM's screen, and where.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct RdpConnectionOptions {
    /// The security IDs of the users who can.
    #[serde(rename = "AccessSids", skip_serializing_if = "is_default")]
    pub access_sids: Vec<String>,

    /// The host's named pipe for the connection.
    #[serde(rename = "NamedPipe", skip_serializing_if = "is_default")]
    pub named_pipe: String,
}

/// A monitor.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VideoMonitor {
    /// Its width in pixels.
    #[serde(rename = "HorizontalResolution", skip_serializing_if = "is_default")]
    pub horizontal_resolution: u16,

    /// Its height in pixels.
    #[serde(rename = "VerticalResolution", skip_serializing_if = "is_default")]
    pub vertical_resolution: u16,

    /// Who can see it, and where.
    #[serde(rename = "ConnectionOptions", skip_serializing_if = "is_default")]
    pub connection_options: Option<RdpConnectionOptions>,
}

/// A mouse.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Mouse {}

/// A keyboard.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Keyboard {}

/// An enhanced session, over RDP to the guest.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct EnhancedModeVideo {
    /// Who can connect to it, and where.
    #[serde(rename = "ConnectionOptions", skip_serializing_if = "is_default")]
    pub connection_options: Option<RdpConnectionOptions>,
}

/// The memory dumps of a Windows guest.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct WindowsCrashReporting {
    /// The host's file for the dump.
    #[serde(rename = "DumpFileName")]
    pub dump_file_name: String,

    /// The largest dump to write, in bytes.
    #[serde(rename = "MaxDumpSize", skip_serializing_if = "is_default")]
    pub max_dump_size: i64,

    /// The kind of dump, such as `Full`. Not in Microsoft's reference.
    #[serde(rename = "DumpType", skip_serializing_if = "is_default")]
    pub dump_type: Option<String>,
}

/// What to do when the guest crashes.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct GuestCrashReporting {
    /// Where to write a Windows guest's memory.
    #[serde(rename = "WindowsCrashSettings", skip_serializing_if = "is_default")]
    pub windows_crash_settings: Option<WindowsCrashReporting>,
}

/// The license of the guest's Windows, for a
/// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
/// with the path `VirtualMachine/Devices/Licensing`. Not in Microsoft's
/// reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Licensing {
    /// The ID of the container that the license is for.
    #[serde(rename = "ContainerID")]
    pub container_id: Guid,

    /// The packages that are licensed.
    #[serde(rename = "PackageFamilyNames")]
    pub package_family_names: Vec<String>,
}

/// A battery that shows the host's.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Battery {}

/// A date and time, as in Win32's `SYSTEMTIME`. In a [`TimeZoneInformation`]
/// with the year 0, `day` counts the weeks: 5 is the month's last.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemTime {
    /// The year.
    #[serde(rename = "Year")]
    pub year: u16,
    /// The month, from 1.
    #[serde(rename = "Month")]
    pub month: u16,
    /// The day of the week, from 0 for Sunday.
    #[serde(rename = "DayOfWeek")]
    pub day_of_week: u16,
    /// The day of the month.
    #[serde(rename = "Day")]
    pub day: u16,
    /// The hour.
    #[serde(rename = "Hour")]
    pub hour: u16,
    /// The minute.
    #[serde(rename = "Minute")]
    pub minute: u16,
    /// The second.
    #[serde(rename = "Second")]
    pub second: u16,
    /// The milliseconds.
    #[serde(rename = "Milliseconds")]
    pub milliseconds: u16,
}

/// A time zone, as in Win32's `TIME_ZONE_INFORMATION`, for the agent of a
/// Windows guest: `guest::GuestListener::set_time_zone` takes it.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct TimeZoneInformation {
    /// The minutes to add to local time for UTC.
    #[serde(rename = "Bias")]
    pub bias: i32,

    /// The name of standard time.
    #[serde(rename = "StandardName")]
    pub standard_name: String,

    /// When standard time starts.
    #[serde(rename = "StandardDate")]
    pub standard_date: SystemTime,

    /// The minutes to add to `bias` in standard time.
    #[serde(rename = "StandardBias")]
    pub standard_bias: i32,

    /// The name of daylight saving time.
    #[serde(rename = "DaylightName")]
    pub daylight_name: String,

    /// When daylight saving time starts.
    #[serde(rename = "DaylightDate")]
    pub daylight_date: SystemTime,

    /// The minutes to add to `bias` in daylight saving time.
    #[serde(rename = "DaylightBias")]
    pub daylight_bias: i32,
}

/// The addresses that a Windows guest uses for Hyper-V sockets, for a guest
/// request with
/// [`HvSocket`](crate::schema::requests::guest::ModifyResourceType::HvSocket).
/// Its agent needs them each time that the VM starts. HCS sends them itself if
/// the VM has a
/// [`guest_connection`](crate::schema::VirtualMachine::guest_connection).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HvSocketAddress {
    /// The VM's own address.
    #[serde(rename = "LocalAddress")]
    pub local_address: Guid,

    /// The address of its host.
    #[serde(rename = "ParentAddress")]
    pub parent_address: Guid,
}

/// The Hyper-V sockets of a VM.
#[doc(alias = "VirtualMachine_HvSocket")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct HvSocket {
    /// The services and their access.
    #[serde(rename = "HvSocketConfig", skip_serializing_if = "is_default")]
    pub hvsocket_config: crate::schema::hvsocket::HvSocketSystemConfig,
}

/// A CimFS image to mount in a Windows guest, for a guest request with
/// [`CimMount`](crate::schema::requests::guest::ModifyResourceType::CimMount).
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CimMount {
    /// The folder of the image.
    #[serde(rename = "ImagePath", skip_serializing_if = "is_default")]
    pub image_path: String,

    /// The name of the file system in it, such as `layer.cim`.
    #[serde(rename = "FileSystemName", skip_serializing_if = "is_default")]
    pub file_system_name: String,

    /// An ID for the volume that shows the files.
    #[serde(rename = "VolumeGuid", skip_serializing_if = "is_default")]
    pub volume_guid: Guid,

    /// Flags for Windows's `CimMountImage`: 0x2 for direct access to the files
    /// (DAX), 0x10 for an image on a block device, 0x20 for one in a single
    /// file, 0x80 for one whose content is verified.
    /// Added in schema 2.5.
    #[serde(rename = "MountFlags", skip_serializing_if = "is_default")]
    pub mount_flags: Option<u32>,
}

/// A part of a section that a VM shares with its host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SharedMemoryRegion {
    /// The name of the host's section.
    #[serde(rename = "SectionName")]
    pub section_name: String,

    /// Where the part starts in the section, in bytes.
    #[serde(rename = "StartOffset", skip_serializing_if = "is_default")]
    pub start_offset: u64,

    /// Its length in bytes.
    #[serde(rename = "Length")]
    pub length: u64,

    /// Whether the guest can write to it.
    #[serde(rename = "AllowGuestWrite", skip_serializing_if = "is_default")]
    pub allow_guest_write: bool,

    /// Whether the guest isn't told about it.
    #[serde(rename = "HiddenFromGuest", skip_serializing_if = "is_default")]
    pub hidden_from_guest: bool,
}

/// The memory that a VM shares with its host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SharedMemoryConfiguration {
    /// Each region.
    #[serde(rename = "Regions", skip_serializing_if = "is_default")]
    pub regions: Vec<SharedMemoryRegion>,
}

/// The kernel integration device. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct KernelIntegration {}

/// Overrides a mode that the system otherwise picks.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StateOverride {
    /// The system picks the mode.
    #[default]
    Default,
    /// Off.
    Disabled,
    /// On.
    Enabled,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What to do with the keys of a secure boot template.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApplySecureBootTemplateType {
    /// Leaves the keys as they are.
    #[default]
    Skip,
    /// Sets the template's keys.
    Apply,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
