// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The disks and shares of virtual machines.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// What a SCSI disk is on the host.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum AttachmentType {
    /// A VHD or VHDX file.
    #[default]
    VirtualDisk,
    /// An ISO file, which is a DVD in the guest.
    Iso,
    /// A disk of the host.
    PassThru,
}

/// How the host caches a disk.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum CachingMode {
    /// Use uncached IO to read and write VHD files (default).
    #[default]
    Uncached,
    /// Use cached IO for all files.
    Cached,
    /// Use cached IO for all read-only files in the VHD chain, and uncached IO for writable files.
    ReadOnlyCached,
}

/// A disk of a SCSI controller.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Attachment {
    /// What it is on the host.
    #[serde(rename = "Type")]
    pub attachment_type: AttachmentType,

    /// The host's file or disk.
    #[serde(default, rename = "Path", skip_serializing_if = "is_default")]
    pub path: String,

    /// How the host caches it.
    #[serde(default, rename = "CachingMode", skip_serializing_if = "is_default")]
    pub caching_mode: CachingMode,

    /// Whether the guest can only read it.
    #[serde(rename = "ReadOnly")]
    pub read_only: bool,

    /// Added in schema 2.3.
    #[serde(
        default,
        rename = "SupportCompressedVolumes",
        skip_serializing_if = "Option::is_none"
    )]
    pub support_compressed_volumes: Option<bool>,

    /// Added in schema 2.6.
    #[serde(
        default,
        rename = "AlwaysAllowSparseFiles",
        skip_serializing_if = "Option::is_none"
    )]
    pub always_allow_sparse_files: Option<bool>,

    /// Added in schema 2.6.
    #[serde(
        default,
        rename = "SupportEncryptedFiles",
        skip_serializing_if = "Option::is_none"
    )]
    pub support_encrypted_files: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "IgnoreFlushes",
        skip_serializing_if = "Option::is_none"
    )]
    pub ignore_flushes: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "NoWriteHardening",
        skip_serializing_if = "Option::is_none"
    )]
    pub no_write_hardening: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "DisableExpansionOptimization",
        skip_serializing_if = "Option::is_none"
    )]
    pub disable_expansion_optimization: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "IgnoreRelativeLocator",
        skip_serializing_if = "Option::is_none"
    )]
    pub ignore_relative_locator: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "CaptureIoAttributionContext",
        skip_serializing_if = "Option::is_none"
    )]
    pub capture_io_attribution_context: Option<bool>,

    /// Not in Microsoft's reference.
    #[serde(
        default,
        rename = "ExtensibleVirtualDiskType",
        skip_serializing_if = "Option::is_none"
    )]
    pub extensible_virtual_disk_type: Option<String>,
}

/// Object describing a SCSI controller.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Scsi {
    /// Map of attachments, where the key is the integer LUN number on the controller.
    #[serde(rename = "Attachments")]
    pub attachments: std::collections::HashMap<u32, Attachment>,

    /// Disable interrupt batching (MNF) for storage to decrease latency and
    /// increase throughput, at per-interrupt processing cost.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "DisableInterruptBatching",
        skip_serializing_if = "Option::is_none"
    )]
    pub disable_interrupt_batching: Option<bool>,
}

/// How a virtual SMB share behaves.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualSmbShareOptions {
    /// Whether the guest can only read it.
    #[serde(default, rename = "ReadOnly", skip_serializing_if = "is_default")]
    pub read_only: bool,

    /// convert exclusive access to shared read access
    #[serde(default, rename = "ShareRead", skip_serializing_if = "is_default")]
    pub share_read: bool,

    /// all opens will use cached I/O
    #[serde(default, rename = "CacheIo", skip_serializing_if = "is_default")]
    pub cache_io: bool,

    // disable oplock support
    /// Turns off opportunistic locks, with which the guest caches files.
    #[serde(default, rename = "NoOplocks", skip_serializing_if = "is_default")]
    pub no_oplocks: bool,

    /// Acquire the backup privilege when attempting to open
    #[serde(
        default,
        rename = "TakeBackupPrivilege",
        skip_serializing_if = "is_default"
    )]
    pub take_backup_privilege: bool,

    /// Use the identity of the share root when opening
    #[serde(
        default,
        rename = "UseShareRootIdentity",
        skip_serializing_if = "is_default"
    )]
    pub use_share_root_identity: bool,

    /// disable Direct Mapping
    #[serde(default, rename = "NoDirectmap", skip_serializing_if = "is_default")]
    pub no_directmap: bool,

    /// disable Byterange locks
    #[serde(default, rename = "NoLocks", skip_serializing_if = "is_default")]
    pub no_locks: bool,

    /// disable Directory CHange Notifications
    #[serde(default, rename = "NoDirnotify", skip_serializing_if = "is_default")]
    pub no_dirnotify: bool,

    /// share is use for VM shared memory
    #[serde(default, rename = "VmSharedMemory", skip_serializing_if = "is_default")]
    pub vm_shared_memory: bool,

    /// allow access only to the files specified in AllowedFiles
    #[serde(
        default,
        rename = "RestrictFileAccess",
        skip_serializing_if = "is_default"
    )]
    pub restrict_file_access: bool,

    /// disable all oplocks except Level II
    #[serde(
        default,
        rename = "ForceLevelIIOplocks",
        skip_serializing_if = "is_default"
    )]
    pub force_level_ii_oplocks: bool,

    /// Allow the host to reparse this base layer
    #[serde(
        default,
        rename = "ReparseBaseLayer",
        skip_serializing_if = "is_default"
    )]
    pub reparse_base_layer: bool,

    /// Enable pseudo-oplocks
    #[serde(default, rename = "PseudoOplocks", skip_serializing_if = "is_default")]
    pub pseudo_oplocks: bool,

    /// All opens will use non-cached IO
    #[serde(default, rename = "NonCacheIo", skip_serializing_if = "is_default")]
    pub non_cache_io: bool,

    /// Enable pseudo directory change notifications
    #[serde(
        default,
        rename = "PseudoDirnotify",
        skip_serializing_if = "is_default"
    )]
    pub pseudo_dirnotify: bool,

    /// Block directory enumeration, renames, and deletes.
    #[serde(
        default,
        rename = "SingleFileMapping",
        skip_serializing_if = "is_default"
    )]
    pub single_file_mapping: bool,

    /// Support Cloud Files functionality.
    /// Added in schema 2.3.
    #[serde(
        default,
        rename = "SupportCloudFiles",
        skip_serializing_if = "Option::is_none"
    )]
    pub support_cloud_files: Option<bool>,

    /// Filter EFS attributes from the guest.
    /// Added in schema 2.4.
    #[serde(
        default,
        rename = "FilterEncryptionAttributes",
        skip_serializing_if = "Option::is_none"
    )]
    pub filter_encryption_attributes: Option<bool>,
}

/// A folder of the host that a Windows guest sees.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualSmbShare {
    /// The name of the share.
    #[serde(rename = "Name")]
    pub name: String,

    /// The host's folder.
    #[serde(rename = "Path")]
    pub path: String,

    /// The only files in the folder that the guest sees, if `options`
    /// restrict it to them.
    #[serde(default, rename = "AllowedFiles", skip_serializing_if = "is_default")]
    pub allowed_files: Vec<String>,

    /// How the share behaves.
    #[serde(default, rename = "Options", skip_serializing_if = "is_default")]
    pub options: VirtualSmbShareOptions,
}

/// The virtual SMB shares of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualSmb {
    /// Each share.
    #[serde(default, rename = "Shares", skip_serializing_if = "is_default")]
    pub shares: Vec<VirtualSmbShare>,

    /// How much of the host's file cache the guest can map, in MiB.
    #[serde(
        default,
        rename = "DirectFileMappingInMB",
        skip_serializing_if = "is_default"
    )]
    pub direct_file_mapping_in_mb: i64,
}

/// A folder of the host that a Linux guest sees.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Plan9Share {
    /// The name of the share.
    #[serde(rename = "Name")]
    pub name: String,

    /// The name by which the guest operating system can access this share,
    /// via the name parameter in Plan9 protocol.
    #[serde(default, rename = "AccessName", skip_serializing_if = "is_default")]
    pub access_name: String,

    /// The host's folder.
    #[serde(rename = "Path")]
    pub path: String,

    /// The vsock port of the server that the guest connects to.
    #[serde(rename = "Port")]
    pub port: u32,

    /// Added in schema 2.2.
    #[serde(default, rename = "AllowedFiles", skip_serializing_if = "is_default")]
    pub allowed_files: Vec<String>,

    /// [`Plan9Share::READ_ONLY`] and the other flags. Not in Microsoft's reference.
    #[serde(default, rename = "Flags", skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
}

/// The bits of [`Plan9Share::flags`].
impl Plan9Share {
    /// The guest can't write to the share.
    pub const READ_ONLY: u32 = 0x1;
    /// Keeps the Linux owner, group and mode of files.
    pub const LINUX_METADATA: u32 = 0x4;
    /// Creates directories in case-sensitive mode.
    pub const CASE_SENSITIVE: u32 = 0x8;
    /// Opens files as the share's root, not as the VM.
    pub const USE_SHARE_ROOT_IDENTITY: u32 = 0x10;
    /// Shares only [`Plan9Share::allowed_files`].
    pub const RESTRICT_FILE_ACCESS: u32 = 0x80;
    /// The share accepts any number of connections.
    pub const UNLIMITED_CONNECTIONS: u32 = 0x100;
}

/// The Plan 9 shares of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Plan9 {
    /// Each share.
    #[serde(default, rename = "Shares", skip_serializing_if = "is_default")]
    pub shares: Vec<Plan9Share>,
}

/// A disk of a VM to mount in the guest.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct MappedVirtualDisk {
    /// Where to mount it.
    #[serde(default, rename = "ContainerPath", skip_serializing_if = "is_default")]
    pub container_path: String,

    /// The number of the disk on its controller.
    #[serde(default, rename = "Lun", skip_serializing_if = "is_default")]
    pub lun: u8,
}

/// The format of a persistent memory device's file.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum VirtualPMemImageFormat {
    /// A VHDX file.
    #[default]
    Vhdx,
    /// A VHD file with a fixed size.
    Vhd1,
}

/// Added in schema 2.2.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualPMemMapping {
    /// The host's file.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// The format of the file.
    #[serde(default, rename = "ImageFormat", skip_serializing_if = "is_default")]
    pub image_format: VirtualPMemImageFormat,
}

/// A persistent memory device.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualPMemDevice {
    /// The host's file.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// Whether the guest can only read it.
    #[serde(default, rename = "ReadOnly", skip_serializing_if = "is_default")]
    pub read_only: bool,

    /// The format of the file.
    #[serde(default, rename = "ImageFormat", skip_serializing_if = "is_default")]
    pub image_format: VirtualPMemImageFormat,

    /// Added in schema 2.2.
    #[serde(default, rename = "SizeBytes", skip_serializing_if = "is_default")]
    pub size_bytes: u64,

    /// Added in schema 2.2.
    #[serde(default, rename = "Mappings", skip_serializing_if = "is_default")]
    pub mappings: std::collections::HashMap<u64, VirtualPMemMapping>,
}

/// What backs persistent memory on the host.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum VirtualPMemBackingType {
    /// Virtual memory, of the file.
    #[default]
    Virtual,
    /// Physical memory.
    Physical,
}

/// The persistent memory of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VirtualPMemController {
    /// The devices, by their numbers.
    #[serde(rename = "Devices")]
    pub devices: std::collections::HashMap<u8, VirtualPMemDevice>,

    /// This field indicates how many empty devices to add to the controller.
    /// If non-zero, additional VirtualPMemDevice objects with no HostPath and
    /// no Mappings will be added to the Devices map to get up to the MaximumCount.
    /// These devices will be configured with either the MaximumSizeBytes field if non-zero,
    /// or with the default maximum, 512 Mb.
    #[serde(default, rename = "MaximumCount", skip_serializing_if = "is_default")]
    pub maximum_count: u8,

    /// The size of the largest device.
    #[serde(
        default,
        rename = "MaximumSizeBytes",
        skip_serializing_if = "is_default"
    )]
    pub maximum_size_bytes: u64,

    /// What backs the devices on the host.
    #[serde(default, rename = "Backing", skip_serializing_if = "is_default")]
    pub backing: VirtualPMemBackingType,
}
