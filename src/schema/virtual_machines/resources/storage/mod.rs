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
use std::collections::BTreeMap;

/// What a SCSI disk is on the host.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum AttachmentType {
    /// A VHD or VHDX file.
    #[default]
    VirtualDisk,
    /// An ISO file, which is a DVD in the guest.
    Iso,
    /// A disk of the host.
    PassThru,
    /// A disk of a driver on the host, which
    /// [`Attachment::extensible_virtual_disk_type`] names. Not in Microsoft's
    /// reference.
    ExtensibleVirtualDisk,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How the host caches a disk.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum CachingMode {
    /// It doesn't. This is the default.
    #[default]
    Uncached,
    /// It caches all files of the disk.
    Cached,
    /// It caches the files that are only read, such as the parents of a
    /// differencing disk.
    ReadOnlyCached,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A disk of a SCSI controller.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Attachment {
    /// What it is on the host.
    #[serde(rename = "Type")]
    pub attachment_type: AttachmentType,

    /// The host's file or disk.
    #[serde(rename = "Path", skip_serializing_if = "is_default")]
    pub path: String,

    /// How the host caches it.
    #[serde(rename = "CachingMode", skip_serializing_if = "is_default")]
    pub caching_mode: CachingMode,

    /// Whether the guest can only read it.
    #[serde(rename = "ReadOnly")]
    pub read_only: bool,

    /// Whether the disk's file can be on a compressed volume.
    /// Added in schema 2.3.
    #[serde(
        rename = "SupportCompressedVolumes",
        skip_serializing_if = "is_default"
    )]
    pub support_compressed_volumes: Option<bool>,

    /// Whether the disk's file can be sparse on any file system.
    /// Added in schema 2.6.
    #[serde(rename = "AlwaysAllowSparseFiles", skip_serializing_if = "is_default")]
    pub always_allow_sparse_files: Option<bool>,

    /// Whether the disk's file can be encrypted.
    /// Added in schema 2.6.
    #[serde(rename = "SupportEncryptedFiles", skip_serializing_if = "is_default")]
    pub support_encrypted_files: Option<bool>,

    /// Whether the host does nothing when the guest flushes the disk. Not in
    /// Microsoft's reference.
    #[serde(rename = "IgnoreFlushes", skip_serializing_if = "is_default")]
    pub ignore_flushes: Option<bool>,

    /// Whether to leave out what protects the disk's file when the power fails.
    /// Not in Microsoft's reference.
    #[serde(rename = "NoWriteHardening", skip_serializing_if = "is_default")]
    pub no_write_hardening: Option<bool>,

    /// What it does isn't documented. Not in Microsoft's reference.
    #[serde(
        rename = "DisableExpansionOptimization",
        skip_serializing_if = "is_default"
    )]
    pub disable_expansion_optimization: Option<bool>,

    /// Whether to ignore the relative path to the parent of a differencing
    /// disk. Not in Microsoft's reference.
    #[serde(rename = "IgnoreRelativeLocator", skip_serializing_if = "is_default")]
    pub ignore_relative_locator: Option<bool>,

    /// What it does isn't documented. Not in Microsoft's reference.
    #[serde(
        rename = "CaptureIoAttributionContext",
        skip_serializing_if = "is_default"
    )]
    pub capture_io_attribution_context: Option<bool>,

    /// The kind of driver, for [`AttachmentType::ExtensibleVirtualDisk`].
    /// Not in Microsoft's reference.
    #[serde(
        rename = "ExtensibleVirtualDiskType",
        skip_serializing_if = "is_default"
    )]
    pub extensible_virtual_disk_type: Option<String>,
}

/// A SCSI controller.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Scsi {
    /// The disks, by their numbers on the controller (LUN).
    #[serde(rename = "Attachments")]
    pub attachments: BTreeMap<u32, Attachment>,

    /// Whether each transfer interrupts the guest at once, instead of several
    /// together. This is faster, but costs more processor time.
    /// Added in schema 2.4.
    #[serde(
        rename = "DisableInterruptBatching",
        skip_serializing_if = "is_default"
    )]
    pub disable_interrupt_batching: Option<bool>,
}

/// How a virtual SMB share behaves.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualSmbShareOptions {
    /// Whether the guest can only read it.
    #[serde(rename = "ReadOnly", skip_serializing_if = "is_default")]
    pub read_only: bool,

    /// Lets others read files that the guest opened for itself alone.
    #[serde(rename = "ShareRead", skip_serializing_if = "is_default")]
    pub share_read: bool,

    /// Opens all files with the host's cache.
    #[serde(rename = "CacheIo", skip_serializing_if = "is_default")]
    pub cache_io: bool,

    /// Turns off opportunistic locks, with which the guest caches files.
    #[serde(rename = "NoOplocks", skip_serializing_if = "is_default")]
    pub no_oplocks: bool,

    /// Opens files with the backup privilege.
    #[serde(rename = "TakeBackupPrivilege", skip_serializing_if = "is_default")]
    pub take_backup_privilege: bool,

    /// Opens files with the identity of the share's root, not the VM's.
    #[serde(rename = "UseShareRootIdentity", skip_serializing_if = "is_default")]
    pub use_share_root_identity: bool,

    /// Turns off mapping the host's files into the guest's memory.
    #[serde(rename = "NoDirectmap", skip_serializing_if = "is_default")]
    pub no_directmap: bool,

    /// Turns off locks on parts of files.
    #[serde(rename = "NoLocks", skip_serializing_if = "is_default")]
    pub no_locks: bool,

    /// Turns off notifications about changes in folders.
    #[serde(rename = "NoDirnotify", skip_serializing_if = "is_default")]
    pub no_dirnotify: bool,

    /// The share is for memory that the VM shares.
    #[serde(rename = "VmSharedMemory", skip_serializing_if = "is_default")]
    pub vm_shared_memory: bool,

    /// Shares only [`VirtualSmbShare::allowed_files`].
    #[serde(rename = "RestrictFileAccess", skip_serializing_if = "is_default")]
    pub restrict_file_access: bool,

    /// Allows only opportunistic locks of level II, with which the guest caches
    /// what it reads.
    #[serde(rename = "ForceLevelIIOplocks", skip_serializing_if = "is_default")]
    pub force_level_ii_oplocks: bool,

    /// The host can reparse this base layer.
    #[serde(rename = "ReparseBaseLayer", skip_serializing_if = "is_default")]
    pub reparse_base_layer: bool,

    /// Uses pseudo opportunistic locks. hcsshim sets this for all shares that
    /// the guest can only read.
    #[serde(rename = "PseudoOplocks", skip_serializing_if = "is_default")]
    pub pseudo_oplocks: bool,

    /// Opens all files without the host's cache.
    #[serde(rename = "NonCacheIo", skip_serializing_if = "is_default")]
    pub non_cache_io: bool,

    /// Uses pseudo notifications about changes in folders.
    #[serde(rename = "PseudoDirnotify", skip_serializing_if = "is_default")]
    pub pseudo_dirnotify: bool,

    /// The guest can't list folders, and can't rename or delete files.
    #[serde(rename = "SingleFileMapping", skip_serializing_if = "is_default")]
    pub single_file_mapping: bool,

    /// The guest can use files that are only in the cloud, such as OneDrive's.
    /// Added in schema 2.3.
    #[serde(rename = "SupportCloudFiles", skip_serializing_if = "is_default")]
    pub support_cloud_files: Option<bool>,

    /// Hides from the guest that files are encrypted.
    /// Added in schema 2.4.
    #[serde(
        rename = "FilterEncryptionAttributes",
        skip_serializing_if = "is_default"
    )]
    pub filter_encryption_attributes: Option<bool>,
}

/// A folder of the host that a Windows guest sees.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualSmbShare {
    /// The name of the share.
    #[serde(rename = "Name")]
    pub name: String,

    /// The host's folder.
    #[serde(rename = "Path")]
    pub path: String,

    /// The only files in the folder that the guest sees, if `options`
    /// restrict it to them.
    #[serde(rename = "AllowedFiles", skip_serializing_if = "is_default")]
    pub allowed_files: Vec<String>,

    /// How the share behaves.
    #[serde(rename = "Options", skip_serializing_if = "is_default")]
    pub options: VirtualSmbShareOptions,
}

/// The virtual SMB shares of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualSmb {
    /// Each share.
    #[serde(rename = "Shares", skip_serializing_if = "is_default")]
    pub shares: Vec<VirtualSmbShare>,

    /// How much of the host's file cache the guest can map, in MiB.
    #[serde(rename = "DirectFileMappingInMB", skip_serializing_if = "is_default")]
    pub direct_file_mapping_in_mb: i64,
}

/// A folder of the host that a Linux guest sees.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Plan9Share {
    /// The name of the share.
    #[serde(rename = "Name")]
    pub name: String,

    /// The name by which the guest asks for the share: the `aname` of the Plan
    /// 9 protocol.
    #[serde(rename = "AccessName", skip_serializing_if = "is_default")]
    pub access_name: String,

    /// The host's folder.
    #[serde(rename = "Path")]
    pub path: String,

    /// The vsock port of the server that the guest connects to.
    #[serde(rename = "Port")]
    pub port: u32,

    /// The only files in the folder that the guest sees, with
    /// [`Plan9Share::RESTRICT_FILE_ACCESS`].
    /// Added in schema 2.2.
    #[serde(rename = "AllowedFiles", skip_serializing_if = "is_default")]
    pub allowed_files: Vec<String>,

    /// [`Plan9Share::READ_ONLY`] and the other flags. Not in Microsoft's
    /// reference.
    #[serde(rename = "Flags", skip_serializing_if = "is_default")]
    pub flags: Option<u32>,
}

/// The bits of [`Plan9Share::flags`].
impl Plan9Share {
    /// The guest can't write to the share.
    pub const READ_ONLY: u32 = 0x1;
    /// Keeps the Linux owner, group and mode of files.
    pub const LINUX_METADATA: u32 = 0x4;
    /// Folders that the guest creates tell upper from lower case.
    pub const CASE_SENSITIVE: u32 = 0x8;
    /// Opens files with the identity of the share's root, not the VM's.
    pub const USE_SHARE_ROOT_IDENTITY: u32 = 0x10;
    /// Shares only [`Plan9Share::allowed_files`].
    pub const RESTRICT_FILE_ACCESS: u32 = 0x80;
    /// The share accepts any number of connections.
    pub const UNLIMITED_CONNECTIONS: u32 = 0x100;
}

/// The Plan 9 shares of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Plan9 {
    /// Each share.
    #[serde(rename = "Shares", skip_serializing_if = "is_default")]
    pub shares: Vec<Plan9Share>,
}

/// A disk of a VM to mount in the guest.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MappedVirtualDisk {
    /// Where to mount it.
    #[serde(rename = "ContainerPath", skip_serializing_if = "is_default")]
    pub container_path: String,

    /// The number of the disk on its controller.
    #[serde(rename = "Lun", skip_serializing_if = "is_default")]
    pub lun: u8,
}

/// The format of a persistent memory device's file.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum VirtualPMemImageFormat {
    /// A VHDX file.
    #[default]
    Vhdx,
    /// A VHD file with a fixed size.
    Vhd1,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A file of the host in a persistent memory device.
/// Added in schema 2.2.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualPMemMapping {
    /// The host's file.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// The format of the file.
    #[serde(rename = "ImageFormat", skip_serializing_if = "is_default")]
    pub image_format: VirtualPMemImageFormat,
}

/// A persistent memory device.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualPMemDevice {
    /// The host's file.
    #[serde(rename = "HostPath")]
    pub host_path: String,

    /// Whether the guest can only read it.
    #[serde(rename = "ReadOnly", skip_serializing_if = "is_default")]
    pub read_only: bool,

    /// The format of the file.
    #[serde(rename = "ImageFormat", skip_serializing_if = "is_default")]
    pub image_format: VirtualPMemImageFormat,

    /// The size of the device, in bytes.
    /// Added in schema 2.2.
    #[serde(rename = "SizeBytes", skip_serializing_if = "is_default")]
    pub size_bytes: u64,

    /// Files at different places in the device, instead of one `host_path`. The
    /// keys are their offsets, in bytes.
    /// Added in schema 2.2.
    #[serde(rename = "Mappings", skip_serializing_if = "is_default")]
    pub mappings: BTreeMap<u64, VirtualPMemMapping>,
}

/// What backs persistent memory on the host.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum VirtualPMemBackingType {
    /// Virtual memory, of the file.
    #[default]
    Virtual,
    /// Physical memory.
    Physical,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The persistent memory of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VirtualPMemController {
    /// The devices, by their numbers.
    #[serde(rename = "Devices")]
    pub devices: BTreeMap<u8, VirtualPMemDevice>,

    /// How many devices the controller has in all, or 0 for only those in
    /// `devices`. HCS adds empty ones up to this number. They have
    /// `maximum_size_bytes`, or 512 MiB if that is 0.
    #[serde(rename = "MaximumCount", skip_serializing_if = "is_default")]
    pub maximum_count: u8,

    /// The size of the largest device, in bytes.
    #[serde(rename = "MaximumSizeBytes", skip_serializing_if = "is_default")]
    pub maximum_size_bytes: u64,

    /// What backs the devices on the host.
    #[serde(rename = "Backing", skip_serializing_if = "is_default")]
    pub backing: VirtualPMemBackingType,
}
