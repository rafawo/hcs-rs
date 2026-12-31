// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The memory and processors of virtual machines.
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// Added in schema 2.2.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum MemoryBackingPageSize {
    /// Small (4KB) page size unit
    #[default]
    Small,
    /// Large (2MB) page size unit
    Large,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The memory of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Memory {
    /// Its size in MiB.
    #[serde(rename = "SizeInMB")]
    pub size_in_mb: u64,

    /// If enabled, then the VM's memory is backed by the Windows pagefile rather than physically
    /// backed, statically allocated memory.
    #[serde(rename = "AllowOvercommit", skip_serializing_if = "is_default")]
    pub allow_overcommit: bool,

    /// The preferred page size unit (chunk size) used when allocating backing pages for the VM.
    /// Added in schema 2.2.
    #[serde(rename = "BackingPageSize", skip_serializing_if = "is_default")]
    pub backing_page_size: Option<MemoryBackingPageSize>,

    /// If enabled, then each backing page is physically pinned on first access.
    /// Added in schema 2.2.
    #[serde(rename = "PinBackingPages", skip_serializing_if = "is_default")]
    pub pin_backing_pages: Option<bool>,

    /// If enabled, then backing page chunks smaller than the backing page size are never used unless
    /// the system is under extreme memory pressure. If the backing page size is Small, then it is
    /// forced to Large when this option is enabled.
    /// Added in schema 2.2.
    #[serde(rename = "ForbidSmallBackingPages", skip_serializing_if = "is_default")]
    pub forbid_small_backing_pages: Option<bool>,

    /// If enabled, then the memory hot hint feature is exposed to the VM, allowing it to prefetch
    /// pages into its working set. (if supported by the guest operating system).
    #[serde(rename = "EnableHotHint", skip_serializing_if = "is_default")]
    pub enable_hot_hint: bool,

    /// If enabled, then the memory cold hint feature is exposed to the VM, allowing it to trim zeroed
    /// pages from its working set (if supported by the guest operating system).
    #[serde(rename = "EnableColdHint", skip_serializing_if = "is_default")]
    pub enable_cold_hint: bool,

    /// If enabled, then the memory cold discard hint feature is exposed to the VM, allowing it to trim
    /// non-zeroed pages from the working set (if supported by the guest operating system).
    /// Added in schema 2.2.
    #[serde(rename = "EnableColdDiscardHint", skip_serializing_if = "is_default")]
    pub enable_cold_discard_hint: bool,

    /// If enabled, then commit is not charged for each backing page until first access.
    #[serde(rename = "EnableDeferredCommit", skip_serializing_if = "is_default")]
    pub enable_deferred_commit: bool,

    /// Fault clustering size for primary RAM. Backported to windows 10 version
    /// 2004.
    /// Added in schema 2.4.
    #[serde(rename = "FaultClusterSizeShift", skip_serializing_if = "is_default")]
    pub fault_cluster_size_shift: Option<u32>,

    /// Fault clustering size for direct mapped memory. Backported to windows
    /// 10 version 2004.
    /// Added in schema 2.4.
    #[serde(
        rename = "DirectMapFaultClusterSizeShift",
        skip_serializing_if = "is_default"
    )]
    pub direct_map_fault_cluster_size_shift: Option<u32>,

    /// Low MMIO region allocated below 4GB.
    /// Added in schema 2.3.
    #[serde(rename = "LowMmioGapInMB", skip_serializing_if = "is_default")]
    pub low_mmio_gap_in_mb: Option<u64>,

    /// High MMIO region allocated above 4GB (base and size).
    /// Added in schema 2.3.
    #[serde(rename = "HighMmioBaseInMB", skip_serializing_if = "is_default")]
    pub high_mmio_base_in_mb: Option<u64>,

    /// Added in schema 2.3.
    #[serde(rename = "HighMmioGapInMB", skip_serializing_if = "is_default")]
    pub high_mmio_gap_in_mb: Option<u64>,

    /// How host memory backs the VM's. Not in Microsoft's reference.
    #[serde(rename = "Backing", skip_serializing_if = "is_default")]
    pub backing: Option<MemoryBackingType>,

    /// The table of distances between NUMA nodes that the VM sees. Not in Microsoft's reference.
    #[serde(rename = "SlitType", skip_serializing_if = "is_default")]
    pub slit_type: Option<VirtualSlitType>,
}

/// The processors of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Processor {
    /// How many virtual processors it has.
    #[serde(rename = "Count")]
    pub count: u32,

    /// The most processor time it gets, from 1 to 100,000: thousandths of a
    /// percent.
    #[serde(rename = "Limit", skip_serializing_if = "is_default")]
    pub limit: Option<u64>,

    /// Its processor time relative to other VMs when they compete, up to
    /// 10,000.
    #[serde(rename = "Weight", skip_serializing_if = "is_default")]
    pub weight: Option<u64>,

    /// Whether the guest can run VMs of its own.
    #[serde(
        rename = "ExposeVirtualizationExtensions",
        skip_serializing_if = "is_default"
    )]
    pub expose_virtualization_extensions: bool,

    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonPmu", skip_serializing_if = "is_default")]
    pub enable_perfmon_pmu: bool,

    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonPebs", skip_serializing_if = "is_default")]
    pub enable_perfmon_pebs: bool,

    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonLbr", skip_serializing_if = "is_default")]
    pub enable_perfmon_lbr: bool,

    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonIpt", skip_serializing_if = "is_default")]
    pub enable_perfmon_ipt: bool,

    /// Added in schema 2.4.
    #[serde(rename = "Reservation", skip_serializing_if = "is_default")]
    pub reservation: Option<u64>,

    /// Provides the target maximum CPU frequency, in MHz, for a virtual
    /// machine.
    /// Added in schema 2.4.
    #[serde(rename = "MaximumFrequencyMHz", skip_serializing_if = "is_default")]
    pub maximum_frequency_mhz: Option<u32>,

    /// Added in schema 2.5.
    #[serde(rename = "EnablePerfmonArchPmu", skip_serializing_if = "is_default")]
    pub enable_perfmon_arch_pmu: Option<bool>,

    /// Useful to enable if you want to protect against the Intel Processor
    /// Machine Check Error vulnerability (CVE-2018-12207). For instance, if
    /// you have some virtual machines that you trust that won't cause denial
    /// of service on the virtualization hosts and some that you don't trust.
    /// Additionally, disabling this may improve guest performance for some
    /// workloads. This feature does nothing on non-Intel machines or on Intel
    /// machines that are not vulnerable to CVE-2018-12207.
    /// Added in schema 2.5.
    #[serde(rename = "EnablePageShattering", skip_serializing_if = "is_default")]
    pub enable_page_shattering: Option<bool>,

    /// Hides the presence of speculation controls commonly used by guest
    /// operating systems as part of side channel vulnerability mitigations.
    /// Additionally, these mitigations are often detrimental to guest
    /// operating system performance.
    /// Added in schema 2.5.
    #[serde(
        rename = "DisableSpeculationControls",
        skip_serializing_if = "is_default"
    )]
    pub disable_speculation_controls: Option<bool>,

    /// Processor features object with processor features bit fields.
    /// Added in schema 2.5.
    #[serde(rename = "ProcessorFeatureSet", skip_serializing_if = "is_default")]
    pub processor_feature_set: Option<crate::schema::processors::ProcessorFeatureSet>,

    /// An optional object that configures the CPU Group to which a Virtual
    /// Machine is going to bind to.
    /// Added in schema 2.5.
    #[serde(rename = "CpuGroup", skip_serializing_if = "is_default")]
    pub cpu_group: Option<crate::schema::processors::CpuGroup>,

    /// Not in Microsoft's reference.
    #[serde(rename = "NumaProcessorsSettings", skip_serializing_if = "is_default")]
    pub numa_processors_settings: Option<NumaProcessors>,
}

/// The memory and processors of a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Topology {
    /// The memory.
    #[serde(rename = "Memory")]
    pub memory: Memory,

    /// The processors.
    #[serde(rename = "Processor")]
    pub processor: Processor,

    /// The virtual NUMA nodes. Not in Microsoft's reference.
    #[serde(rename = "Numa", skip_serializing_if = "is_default")]
    pub numa: Option<Numa>,
}

/// How host memory backs a VM's. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MemoryBackingType {
    /// Physical memory that the host reserves.
    #[default]
    Physical,
    /// Virtual memory, which the host backs when it is used.
    Virtual,
    /// Some of each.
    Hybrid,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Where a VM's virtual SLIT (the table of distances between NUMA nodes) comes
/// from. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
pub enum VirtualSlitType {
    #[default]
    None,
    Firmware,
    Measured,
    FirmwareFallbackMeasured,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A VM's virtual NUMA nodes. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Numa {
    /// How many virtual nodes there are.
    #[serde(rename = "VirtualNodeCount", skip_serializing_if = "is_default")]
    pub virtual_node_count: Option<u8>,

    /// The numbers of the host's nodes to use if possible.
    #[serde(rename = "PreferredPhysicalNodes", skip_serializing_if = "is_default")]
    pub preferred_physical_nodes: Vec<i64>,

    /// Each virtual node.
    #[serde(rename = "Settings", skip_serializing_if = "is_default")]
    pub settings: Vec<NumaSetting>,

    /// The most memory that a node can have.
    #[serde(rename = "MaxSizePerNode", skip_serializing_if = "is_default")]
    pub max_size_per_node: Option<u64>,
}

/// One virtual NUMA node. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct NumaSetting {
    /// The number of the virtual node.
    #[serde(rename = "VirtualNodeNumber", skip_serializing_if = "is_default")]
    pub virtual_node_number: Option<u32>,

    /// The number of the host's node that it is on.
    #[serde(rename = "PhysicalNodeNumber", skip_serializing_if = "is_default")]
    pub physical_node_number: Option<u32>,

    /// The number of its virtual socket.
    #[serde(rename = "VirtualSocketNumber", skip_serializing_if = "is_default")]
    pub virtual_socket_number: Option<u32>,

    /// How many virtual processors it has.
    #[serde(rename = "CountOfProcessors", skip_serializing_if = "is_default")]
    pub count_of_processors: Option<u32>,

    /// How much memory it has, in blocks.
    #[serde(rename = "CountOfMemoryBlocks", skip_serializing_if = "is_default")]
    pub count_of_memory_blocks: Option<u64>,

    /// What its memory is backed by.
    #[serde(rename = "MemoryBackingType", skip_serializing_if = "is_default")]
    pub memory_backing_type: Option<MemoryBackingType>,
}

/// How processors spread over NUMA nodes. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct NumaProcessors {
    /// How many processors a node has.
    #[serde(rename = "count_per_node", skip_serializing_if = "is_default")]
    pub count_per_node: Option<ProcessorRange>,

    /// How many nodes a socket has.
    #[serde(rename = "node_per_socket", skip_serializing_if = "is_default")]
    pub node_per_socket: Option<u32>,
}

/// A range of processor counts. Not in Microsoft's reference.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct ProcessorRange {
    /// The most.
    #[serde(rename = "max", skip_serializing_if = "is_default")]
    pub max: Option<u32>,
}
