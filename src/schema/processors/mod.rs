// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processor topology, features and CPU groups.

use serde::{Deserialize, Serialize};

/// A processor feature. The first ones are of x64, the ones from `Asid16` of
/// Arm64.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "the names of processor features")]
pub enum ProcessorFeature {
    #[default]
    Sse3,
    LahfSahf,
    Ssse3,
    Sse4_1,
    Sse4_2,
    Sse4A,
    Xop,
    Popcnt,
    Cmpxchg16B,
    Altmovcr8,
    Lzcnt,
    Misalignsse,
    MmxExt,
    Amd3Dnow,
    ExtAmd3Dnow,
    Page1Gb,
    AmdAes,
    Pclmulqdq,
    Pcid,
    Fma4,
    F16C,
    Rdrand,
    Rdwrfsgs,
    Smep,
    EnhancedFastString,
    Bmi1,
    Bmi2,
    Movbe,
    Npiep1,
    DepX87FpuSave,
    Rdseed,
    Adx,
    IntelPrefetch,
    Smap,
    Hle,
    Rtm,
    Rdtscp,
    Clflushopt,
    Clwb,
    Sha,
    X87PointersSaved,
    Invpcid,
    Ibrs,
    Stibp,
    Ibpb,
    UnrestrictedGuest,
    Mdd,
    FastShortRepMov,
    L1DCacheFlush,
    RdclNo,
    IbrsAll,
    SkipL1Df,
    SsbNo,
    RsbaNo,
    VirtSpecCtrl,
    Rdpid,
    Umip,
    MbsNo,
    MbClear,
    TaaNo,
    TsxCtrl,
    AcountMcount,
    TscInvariant,
    Clzero,
    Rdpru,
    La57,
    Mbec,
    NestedVirt,
    Psfd,
    CetSs,
    CetIbt,
    VmxExceptionInject,
    UmwaitTpause,
    Movdiri,
    Movdir64b,
    Cldemote,
    Serialize,
    TscDeadlineTmr,
    TscAdjust,
    FZLRepMovsb,
    FSRepStosb,
    FSRepCmpsb,
    SentinelAmd,
    Asid16,
    TGran16,
    TGran64,
    Haf,
    Hdbs,
    Pan,
    AtS1E1,
    Uao,
    El0Aarch32,
    Fp,
    FpHp,
    AdvSimd,
    AdvSimdHp,
    GicV3V4,
    PmuV3,
    PmuV3ArmV81,
    PmuV3ArmV84,
    ArmAes,
    PolyMul,
    Sha1,
    Sha256,
    Sha512,
    Crc32,
    Atomic,
    Rdm,
    Sha3,
    Sm3,
    Sm4,
    Dp,
    Fhm,
    DcCvap,
    DcCvadp,
    ApaBase,
    ApaEp,
    ApaEp2,
    ApaEp2Fp,
    ApaEp2Fpc,
    Jscvt,
    Fcma,
    RcpcV83,
    RcpcV84,
    Gpa,
    L1ipPipt,
    DzPermitted,
    SentinelArm,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "the names of processor features")]
pub enum XsaveProcessorFeature {
    #[default]
    Xsave,
    #[serde(rename = "Xsave_Opt")]
    XsaveOpt,
    Avx,
    Avx2,
    Fma,
    Mpx,
    Avx512,
    Avx512Dq,
    Avx512Cd,
    Avx512Bw,
    Avx512Vl,
    #[serde(rename = "Xsave_Comp")]
    XsaveComp,
    #[serde(rename = "Xsave_Supervisor")]
    XsaveSupervisor,
    Xcr1,
    #[serde(rename = "Avx512_Bitalg")]
    Avx512Bitalg,
    #[serde(rename = "AVX512_Ifma")]
    Avx512Ifma,
    #[serde(rename = "Avx512_Vbmi")]
    Avx512Vbmi,
    #[serde(rename = "Avx512_Vbmi2")]
    Avx512Vbmi2,
    #[serde(rename = "Avx512_Vnni")]
    Avx512Vnni,
    Gfni,
    Vaes,
    #[serde(rename = "Avx512_Vpopcntdq")]
    Avx512Vpopcntdq,
    Vpclmulqdq,
    #[serde(rename = "Avx512_Bf16")]
    Avx512Bf16,
    #[serde(rename = "Avx512_Vp2Intersect")]
    Avx512Vp2Intersect,
    Avx512Fp16,
    Xfd,
    AmxTile,
    AmxBf16,
    AmxInt8,
    AvxVnni,
    SentinelAmdXsave,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum NonArchitecturalCoreSharing {
    /// The guest isn't told.
    #[default]
    Unreported,
    /// They never do.
    Off,
    /// They can.
    On,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ProcessorFeatureSetMode {
    /// Default mode that throws error when feature values not supported by the
    /// host are configured.
    #[default]
    Strict,
    /// mode that filters and leaves out the feature values not supported by
    /// the host.
    Permissive,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ProcessorFeatureSet {
    /// Processor features.
    #[serde(
        default,
        rename = "ProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub processor_features: Vec<ProcessorFeature>,

    /// Xsave processor features.
    #[serde(
        default,
        rename = "XsaveProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// Processor feature set mode.
    #[serde(
        default,
        rename = "ProcessorFeatureSetMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub processor_feature_set_mode: Option<ProcessorFeatureSetMode>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ProcessorCapabilitiesInfo {
    /// Processor features.
    #[serde(
        default,
        rename = "ProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub processor_features: Vec<ProcessorFeature>,

    /// Xsave processor features.
    #[serde(
        default,
        rename = "XsaveProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// Processor cache line flush size.
    #[serde(
        default,
        rename = "CacheLineFlushSize",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_line_flush_size: Option<u64>,

    /// Processor physical address bits.
    #[serde(
        default,
        rename = "ImplementedPhysicalAddressBits",
        skip_serializing_if = "Option::is_none"
    )]
    pub implemented_physical_address_bits: Option<u64>,

    /// Processor non architectural core sharing.
    #[serde(
        default,
        rename = "NonArchitecturalCoreSharing",
        skip_serializing_if = "Option::is_none"
    )]
    pub non_architectural_core_sharing: Option<NonArchitecturalCoreSharing>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct VmProcessorRequirements {
    /// Processor features.
    #[serde(
        default,
        rename = "ProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub processor_features: Vec<ProcessorFeature>,

    /// Xsave processor features.
    #[serde(
        default,
        rename = "XsaveProcessorFeatures",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// Processor cache line flush size.
    #[serde(
        default,
        rename = "CacheLineFlushSize",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_line_flush_size: Option<u64>,

    /// Processor physical address bits.
    #[serde(
        default,
        rename = "ImplementedPhysicalAddressBits",
        skip_serializing_if = "Option::is_none"
    )]
    pub implemented_physical_address_bits: Option<u64>,

    /// Processor non architectural core sharing.
    #[serde(
        default,
        rename = "NonArchitecturalCoreSharing",
        skip_serializing_if = "Option::is_none"
    )]
    pub non_architectural_core_sharing: Option<NonArchitecturalCoreSharing>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ProcessorLimits {
    /// Maximum amount of host CPU resources that the virtual machine can use.
    #[serde(default, rename = "Limit", skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,

    /// Value describing the relative priority of this virtual machine compared
    /// to other virtual machines.
    #[serde(default, rename = "Weight", skip_serializing_if = "Option::is_none")]
    pub weight: Option<u64>,

    /// Minimum amount of host CPU resources that the virtual machine is
    /// guaranteed.
    #[serde(
        default,
        rename = "Reservation",
        skip_serializing_if = "Option::is_none"
    )]
    pub reservation: Option<u64>,

    /// Provides the target maximum CPU frequency, in MHz, for a virtual
    /// machine.
    #[serde(
        default,
        rename = "MaximumFrequencyMHz",
        skip_serializing_if = "Option::is_none"
    )]
    pub maximum_frequency_mhz: Option<u32>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ProcessorTopology {
    /// How many logical processors the host has.
    #[serde(
        default,
        rename = "LogicalProcessorCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub logical_processor_count: Option<u32>,

    /// Each of them.
    #[serde(
        default,
        rename = "LogicalProcessors",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub logical_processors: Vec<LogicalProcessor>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct LogicalProcessor {
    /// Its number.
    #[serde(default, rename = "LpIndex", skip_serializing_if = "Option::is_none")]
    pub lp_index: Option<u32>,

    /// The number of its NUMA node.
    #[serde(
        default,
        rename = "NodeNumber",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_number: Option<u8>,

    /// The processor package it is in.
    #[serde(default, rename = "PackageId", skip_serializing_if = "Option::is_none")]
    pub package_id: Option<u32>,

    /// The core it is on.
    #[serde(default, rename = "CoreId", skip_serializing_if = "Option::is_none")]
    pub core_id: Option<u32>,

    /// The number of the host's virtual processor that runs on it.
    #[serde(
        default,
        rename = "RootVpIndex",
        skip_serializing_if = "Option::is_none"
    )]
    pub root_vp_index: Option<i32>,

    /// Added in schema 2.4.
    #[serde(default, rename = "Subnodes", skip_serializing_if = "Vec::is_empty")]
    pub subnodes: Vec<Subnode>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct Subnode {
    /// What it is.
    #[serde(default, rename = "Type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<SubnodeType>,

    /// Its ID.
    #[serde(default, rename = "Id", skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum SubnodeType {
    /// Any of them.
    #[default]
    Any,
    /// A socket.
    Socket,
    /// A cluster of cores.
    Cluster,
    /// The cores that share a level 3 cache.
    L3,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CpuGroup {
    /// The group's ID.
    #[serde(default, rename = "Id", skip_serializing_if = "Option::is_none")]
    pub id: Option<crate::schema::utils::Guid>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CpuGroupConfigurations {
    /// Each of the groups.
    #[serde(default, rename = "CpuGroups", skip_serializing_if = "Vec::is_empty")]
    pub cpu_groups: Vec<CpuGroupConfig>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CpuGroupConfig {
    /// The group's ID.
    #[serde(default, rename = "GroupId", skip_serializing_if = "Option::is_none")]
    pub group_id: Option<crate::schema::utils::Guid>,

    /// The processors in it.
    #[serde(default, rename = "Affinity", skip_serializing_if = "Option::is_none")]
    pub affinity: Option<CpuGroupAffinity>,

    /// Its properties.
    #[serde(
        default,
        rename = "GroupProperties",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub group_properties: Vec<CpuGroupProperty>,

    /// Hypervisor CPU group IDs exposed to clients.
    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "HypervisorGroupId",
        skip_serializing_if = "Option::is_none"
    )]
    pub hypervisor_group_id: Option<u64>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CpuGroupAffinity {
    /// How many processors there are.
    #[serde(
        default,
        rename = "LogicalProcessorCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub logical_processor_count: Option<u32>,

    /// Their numbers.
    #[serde(
        default,
        rename = "LogicalProcessors",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub logical_processors: Vec<u32>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CpuGroupProperty {
    /// Which property it is. 65536 is the cap of the group's processor time.
    #[serde(
        default,
        rename = "PropertyCode",
        skip_serializing_if = "Option::is_none"
    )]
    pub property_code: Option<u32>,

    /// Its value.
    #[serde(
        default,
        rename = "PropertyValue",
        skip_serializing_if = "Option::is_none"
    )]
    pub property_value: Option<u64>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct HostProcessorModificationRequest {
    /// What to do.
    #[serde(default, rename = "Operation", skip_serializing_if = "Option::is_none")]
    pub operation: Option<ModifyServiceOperation>,

    /// The matching details: a [`CreateGroupOperation`], a
    /// [`DeleteGroupOperation`] or a [`SetPropertyOperation`].
    #[serde(
        default,
        rename = "OperationDetails",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_details: Option<serde_json::Value>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ModifyServiceOperation {
    /// Creates a group.
    #[default]
    CreateGroup,
    /// Deletes a group.
    DeleteGroup,
    /// Sets a property of a group.
    SetProperty,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CreateGroupOperation {
    /// An ID for the group.
    #[serde(default, rename = "GroupId", skip_serializing_if = "Option::is_none")]
    pub group_id: Option<crate::schema::utils::Guid>,

    /// How many processors it gets.
    #[serde(
        default,
        rename = "LogicalProcessorCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub logical_processor_count: Option<u32>,

    /// Their numbers.
    #[serde(
        default,
        rename = "LogicalProcessors",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub logical_processors: Vec<u32>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct DeleteGroupOperation {
    /// The group, which must have no VMs.
    #[serde(default, rename = "GroupId", skip_serializing_if = "Option::is_none")]
    pub group_id: Option<crate::schema::utils::Guid>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SetPropertyOperation {
    /// The group.
    #[serde(default, rename = "GroupId", skip_serializing_if = "Option::is_none")]
    pub group_id: Option<crate::schema::utils::Guid>,

    /// Which property to set. 65536 is the cap of the group's processor time.
    #[serde(
        default,
        rename = "PropertyCode",
        skip_serializing_if = "Option::is_none"
    )]
    pub property_code: Option<u32>,

    /// Its new value.
    #[serde(
        default,
        rename = "PropertyValue",
        skip_serializing_if = "Option::is_none"
    )]
    pub property_value: Option<u64>,
}

/// Added in schema 2.1.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SystemProcessorModificationRequest {
    /// The group to move the system to.
    #[serde(default, rename = "GroupId", skip_serializing_if = "Option::is_none")]
    pub group_id: Option<crate::schema::utils::Guid>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct IdleProcessorsRequest {
    /// How many processors to leave idle.
    #[serde(
        default,
        rename = "IdleProcessorCount",
        skip_serializing_if = "Option::is_none"
    )]
    pub idle_processor_count: Option<u32>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub enum EnlightenmentModifications {
    #[default]
    Unreported,
    FavorAutoEoi,
    RsvdZ1,
}
