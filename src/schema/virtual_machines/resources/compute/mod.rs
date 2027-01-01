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

/// The size of the host's pages under a VM's memory.
/// Added in schema 2.2.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum MemoryBackingPageSize {
    /// 4 KiB.
    #[default]
    Small,
    /// 2 MiB.
    Large,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The memory of a VM.
#[doc(alias = "VirtualMachine_Memory")]
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Memory {
    /// Its size in MiB.
    #[serde(rename = "SizeInMB")]
    pub size_in_mb: u64,

    /// Whether the host can back the memory with its page file. Otherwise it
    /// reserves physical memory for all of it.
    #[serde(rename = "AllowOvercommit", skip_serializing_if = "is_default")]
    pub allow_overcommit: bool,

    /// The size of the host's pages to use if possible.
    /// Added in schema 2.2.
    #[serde(rename = "BackingPageSize", skip_serializing_if = "is_default")]
    pub backing_page_size: Option<MemoryBackingPageSize>,

    /// Whether each of the host's pages stays in physical memory once it was
    /// used.
    /// Added in schema 2.2.
    #[serde(rename = "PinBackingPages", skip_serializing_if = "is_default")]
    pub pin_backing_pages: Option<bool>,

    /// Whether the host never uses pages smaller than `backing_page_size`,
    /// unless it is very short of memory. With this, `Small` counts as `Large`.
    /// Added in schema 2.2.
    #[serde(rename = "ForbidSmallBackingPages", skip_serializing_if = "is_default")]
    pub forbid_small_backing_pages: Option<bool>,

    /// Whether a guest that supports it can tell the host which memory it needs
    /// soon, so that the host has it ready.
    #[serde(rename = "EnableHotHint", skip_serializing_if = "is_default")]
    pub enable_hot_hint: bool,

    /// Whether a guest that supports it can tell the host which memory it
    /// zeroed and doesn't use, so that the host can take it back.
    #[serde(rename = "EnableColdHint", skip_serializing_if = "is_default")]
    pub enable_cold_hint: bool,

    /// The same for memory that isn't zeroed, whose content the guest doesn't
    /// need any more.
    /// Added in schema 2.2.
    #[serde(rename = "EnableColdDiscardHint", skip_serializing_if = "is_default")]
    pub enable_cold_discard_hint: bool,

    /// Whether the host only commits memory when the VM first uses it.
    #[serde(rename = "EnableDeferredCommit", skip_serializing_if = "is_default")]
    pub enable_deferred_commit: bool,

    /// How much memory the host brings in at once when the VM touches a page
    /// that is missing, as an exponent of two. Microsoft doesn't give the unit.
    /// Windows 10, version 2004, has this field too.
    /// Added in schema 2.4.
    #[serde(rename = "FaultClusterSizeShift", skip_serializing_if = "is_default")]
    pub fault_cluster_size_shift: Option<u32>,

    /// The same for directly mapped memory. Windows 10, version 2004, has this
    /// field too.
    /// Added in schema 2.4.
    #[serde(
        rename = "DirectMapFaultClusterSizeShift",
        skip_serializing_if = "is_default"
    )]
    pub direct_map_fault_cluster_size_shift: Option<u32>,

    /// The size of the address range for devices below 4 GiB, in MiB.
    /// Added in schema 2.3.
    #[serde(rename = "LowMmioGapInMB", skip_serializing_if = "is_default")]
    pub low_mmio_gap_in_mb: Option<u64>,

    /// Where the address range for devices above 4 GiB starts, in MiB.
    /// Added in schema 2.3.
    #[serde(rename = "HighMmioBaseInMB", skip_serializing_if = "is_default")]
    pub high_mmio_base_in_mb: Option<u64>,

    /// The size of that range, in MiB.
    /// Added in schema 2.3.
    #[serde(rename = "HighMmioGapInMB", skip_serializing_if = "is_default")]
    pub high_mmio_gap_in_mb: Option<u64>,

    /// How host memory backs the VM's. Not in Microsoft's reference.
    #[serde(rename = "Backing", skip_serializing_if = "is_default")]
    pub backing: Option<MemoryBackingType>,

    /// The table of distances between NUMA nodes that the VM sees. Not in
    /// Microsoft's reference.
    #[serde(rename = "SlitType", skip_serializing_if = "is_default")]
    pub slit_type: Option<VirtualSlitType>,
}

/// The processors of a VM.
#[doc(alias = "VirtualMachine_Processor")]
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

    /// Whether the guest can use the processor's performance counters.
    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonPmu", skip_serializing_if = "is_default")]
    pub enable_perfmon_pmu: bool,

    /// Whether the guest can use the event-based sampling of Intel's processors
    /// (PEBS).
    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonPebs", skip_serializing_if = "is_default")]
    pub enable_perfmon_pebs: bool,

    /// Whether the guest can read which branches the processor took last (LBR).
    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonLbr", skip_serializing_if = "is_default")]
    pub enable_perfmon_lbr: bool,

    /// Whether the guest can use Intel Processor Trace.
    /// Added in schema 2.2.
    #[serde(rename = "EnablePerfmonIpt", skip_serializing_if = "is_default")]
    pub enable_perfmon_ipt: bool,

    /// The processor time that it gets in any case, in the unit of `limit`.
    /// Added in schema 2.4.
    #[serde(rename = "Reservation", skip_serializing_if = "is_default")]
    pub reservation: Option<u64>,

    /// The processor frequency that the VM shouldn't exceed, in MHz.
    /// Added in schema 2.4.
    #[serde(rename = "MaximumFrequencyMHz", skip_serializing_if = "is_default")]
    pub maximum_frequency_mhz: Option<u32>,

    /// Whether the guest can use the architectural performance counters.
    /// Added in schema 2.5.
    #[serde(rename = "EnablePerfmonArchPmu", skip_serializing_if = "is_default")]
    pub enable_perfmon_arch_pmu: Option<bool>,

    /// Whether the host protects itself against CVE-2018-12207, a flaw of
    /// Intel's processors with which a guest can stop the host. It can make the
    /// guest slower, and does nothing on processors without the flaw.
    /// Added in schema 2.5.
    #[serde(rename = "EnablePageShattering", skip_serializing_if = "is_default")]
    pub enable_page_shattering: Option<bool>,

    /// Whether to hide from the guest that the processor can limit speculative
    /// execution. The guest then leaves out its protections against side
    /// channels, which often make it slower.
    /// Added in schema 2.5.
    #[serde(
        rename = "DisableSpeculationControls",
        skip_serializing_if = "is_default"
    )]
    pub disable_speculation_controls: Option<bool>,

    /// The processor features that the guest sees.
    /// Added in schema 2.5.
    #[serde(rename = "ProcessorFeatureSet", skip_serializing_if = "is_default")]
    pub processor_feature_set: Option<crate::schema::processors::ProcessorFeatureSet>,

    /// The CPU group that the VM is in.
    /// Added in schema 2.5.
    #[serde(rename = "CpuGroup", skip_serializing_if = "is_default")]
    pub cpu_group: Option<crate::schema::processors::CpuGroup>,

    /// How many processors each virtual NUMA node gets, for
    /// [`Numa::max_size_per_node`]. Needs Windows Server 2025 (build 26100).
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

    /// The virtual NUMA nodes. Needs Windows Server 2025 (build 26100). Not in
    /// Microsoft's reference.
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

/// A VM's virtual NUMA nodes. Either Windows divides the VM: then set
/// `max_size_per_node` and [`Processor::numa_processors_settings`]. Or
/// `settings` describes each of the `virtual_node_count` nodes. Not in
/// Microsoft's reference.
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

    /// The most memory that a node can have, in MiB.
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

    /// The number of the host's node that it is on. If all nodes have 0xFF
    /// here, the host chooses.
    #[serde(rename = "PhysicalNodeNumber", skip_serializing_if = "is_default")]
    pub physical_node_number: Option<u32>,

    /// The number of its virtual socket.
    #[serde(rename = "VirtualSocketNumber", skip_serializing_if = "is_default")]
    pub virtual_socket_number: Option<u32>,

    /// How many virtual processors it has. Together, the nodes have as many as
    /// the VM.
    #[serde(rename = "CountOfProcessors", skip_serializing_if = "is_default")]
    pub count_of_processors: Option<u32>,

    /// How much memory it has, in blocks of 1 MiB. Together, the nodes have as
    /// much as the VM.
    #[serde(rename = "CountOfMemoryBlocks", skip_serializing_if = "is_default")]
    pub count_of_memory_blocks: Option<u64>,

    /// What its memory is backed by. hcsshim only uses `Physical`.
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
