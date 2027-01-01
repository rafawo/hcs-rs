// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processor topology, features and CPU groups.

use crate::Guid;
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// A processor feature. The first ones are of x64, the ones from `Asid16` of
/// Arm64.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "the names of processor features")]
#[non_exhaustive]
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

/// A feature of x64 processors that belongs to `XSAVE`.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "the names of processor features")]
#[non_exhaustive]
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

/// Whether virtual processors can share a core of the host although the guest
/// doesn't see them as threads of one core. A guest that knows that they don't
/// can leave out slow protections between them.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NonArchitecturalCoreSharing {
    /// The guest isn't told.
    #[default]
    Unreported,
    /// They can't.
    Off,
    /// They can.
    On,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What happens if the host lacks a feature of a [`ProcessorFeatureSet`].
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProcessorFeatureSetMode {
    /// The VM isn't created. This is the default.
    #[default]
    Strict,
    /// The feature is left out.
    Permissive,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The processor features that a VM's guest sees.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorFeatureSet {
    /// The features.
    #[serde(rename = "ProcessorFeatures", skip_serializing_if = "is_default")]
    pub processor_features: Vec<ProcessorFeature>,

    /// The features that belong to `XSAVE`.
    #[serde(rename = "XsaveProcessorFeatures", skip_serializing_if = "is_default")]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// What happens if the host lacks one of them.
    #[serde(rename = "ProcessorFeatureSetMode", skip_serializing_if = "is_default")]
    pub processor_feature_set_mode: Option<ProcessorFeatureSetMode>,
}

/// What the processors of a host can do. Microsoft's reference doesn't say
/// which call returns it.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorCapabilitiesInfo {
    /// Their features.
    #[serde(rename = "ProcessorFeatures", skip_serializing_if = "is_default")]
    pub processor_features: Vec<ProcessorFeature>,

    /// The features that belong to `XSAVE`.
    #[serde(rename = "XsaveProcessorFeatures", skip_serializing_if = "is_default")]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// The size of the cache lines that a flush writes back, in units of 8
    /// bytes.
    #[serde(rename = "CacheLineFlushSize", skip_serializing_if = "is_default")]
    pub cache_line_flush_size: Option<u64>,

    /// How many bits a physical address has.
    #[serde(
        rename = "ImplementedPhysicalAddressBits",
        skip_serializing_if = "is_default"
    )]
    pub implemented_physical_address_bits: Option<u64>,

    /// Whether virtual processors can share a core unseen.
    #[serde(
        rename = "NonArchitecturalCoreSharing",
        skip_serializing_if = "is_default"
    )]
    pub non_architectural_core_sharing: Option<NonArchitecturalCoreSharing>,
}

/// What a VM needs of its host's processors:
/// `computecore::processor_compatibility_from_saved_state` returns this for a
/// saved VM. Windows Server 2025 writes more fields than this type has.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct VmProcessorRequirements {
    /// The features.
    #[serde(rename = "ProcessorFeatures", skip_serializing_if = "is_default")]
    pub processor_features: Vec<ProcessorFeature>,

    /// The features that belong to `XSAVE`.
    #[serde(rename = "XsaveProcessorFeatures", skip_serializing_if = "is_default")]
    pub xsave_processor_features: Vec<XsaveProcessorFeature>,

    /// The size of the cache lines that a flush writes back, in units of 8
    /// bytes.
    #[serde(rename = "CacheLineFlushSize", skip_serializing_if = "is_default")]
    pub cache_line_flush_size: Option<u64>,

    /// How many bits a physical address has. Windows Server 2025 can write 0
    /// here.
    #[serde(
        rename = "ImplementedPhysicalAddressBits",
        skip_serializing_if = "is_default"
    )]
    pub implemented_physical_address_bits: Option<u64>,

    /// Whether virtual processors can share a core unseen.
    #[serde(
        rename = "NonArchitecturalCoreSharing",
        skip_serializing_if = "is_default"
    )]
    pub non_architectural_core_sharing: Option<NonArchitecturalCoreSharing>,
}

/// New limits on a VM's processor time, for a
/// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
/// with the path `VirtualMachine/ComputeTopology/Processor/Limits`.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorLimits {
    /// The most processor time that the VM gets, from 1 to 100,000: thousandths
    /// of a percent.
    #[serde(rename = "Limit", skip_serializing_if = "is_default")]
    pub limit: Option<u64>,

    /// Its processor time relative to other VMs when they compete, up to
    /// 10,000.
    #[serde(rename = "Weight", skip_serializing_if = "is_default")]
    pub weight: Option<u64>,

    /// The processor time that it gets in any case, in the unit of `limit`.
    #[serde(rename = "Reservation", skip_serializing_if = "is_default")]
    pub reservation: Option<u64>,

    /// The processor frequency that the VM shouldn't exceed, in MHz.
    #[serde(rename = "MaximumFrequencyMHz", skip_serializing_if = "is_default")]
    pub maximum_frequency_mhz: Option<u32>,
}

/// The host's processors: the service's answer to
/// [`PropertyType::ProcessorTopology`](crate::schema::requests::service::PropertyType::ProcessorTopology).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessorTopology {
    /// How many logical processors the host has.
    #[serde(rename = "LogicalProcessorCount", skip_serializing_if = "is_default")]
    pub logical_processor_count: Option<u32>,

    /// Each of them.
    #[serde(rename = "LogicalProcessors", skip_serializing_if = "is_default")]
    pub logical_processors: Vec<LogicalProcessor>,
}

/// A logical processor of the host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct LogicalProcessor {
    /// Its number.
    #[serde(rename = "LpIndex", skip_serializing_if = "is_default")]
    pub lp_index: Option<u32>,

    /// The number of its NUMA node.
    #[serde(rename = "NodeNumber", skip_serializing_if = "is_default")]
    pub node_number: Option<u8>,

    /// The processor package it is in.
    #[serde(rename = "PackageId", skip_serializing_if = "is_default")]
    pub package_id: Option<u32>,

    /// The core it is on.
    #[serde(rename = "CoreId", skip_serializing_if = "is_default")]
    pub core_id: Option<u32>,

    /// The number of the host's virtual processor that runs on it.
    #[serde(rename = "RootVpIndex", skip_serializing_if = "is_default")]
    pub root_vp_index: Option<i32>,

    /// The parts of the NUMA node that it is in.
    /// Added in schema 2.4.
    #[serde(rename = "Subnodes", skip_serializing_if = "is_default")]
    pub subnodes: Vec<Subnode>,
}

/// A part of a NUMA node.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Subnode {
    /// What it is.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub subnode_type: Option<SubnodeType>,

    /// Its ID.
    #[serde(rename = "Id", skip_serializing_if = "is_default")]
    pub id: Option<u64>,
}

/// What a [`Subnode`] is.
/// Added in schema 2.4.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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

/// The CPU group that a VM is in. A
/// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
/// for `VirtualMachine/ComputeTopology/Processor/CpuGroup` changes it.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CpuGroup {
    /// The group's ID. An ID of zeros takes a VM out of its group.
    #[serde(rename = "Id", skip_serializing_if = "is_default")]
    pub id: Option<Guid>,
}

/// The host's CPU groups: the service's answer to
/// [`PropertyType::CpuGroup`](crate::schema::requests::service::PropertyType::CpuGroup).
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CpuGroupConfigurations {
    /// Each of the groups.
    #[serde(rename = "CpuGroups", skip_serializing_if = "is_default")]
    pub cpu_groups: Vec<CpuGroupConfig>,
}

/// A CPU group of the host.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CpuGroupConfig {
    /// The group's ID.
    #[serde(rename = "GroupId", skip_serializing_if = "is_default")]
    pub group_id: Option<Guid>,

    /// The processors in it.
    #[serde(rename = "Affinity", skip_serializing_if = "is_default")]
    pub affinity: Option<CpuGroupAffinity>,

    /// Its properties.
    #[serde(rename = "GroupProperties", skip_serializing_if = "is_default")]
    pub group_properties: Vec<CpuGroupProperty>,

    /// The ID that the hypervisor has for it.
    /// Added in schema 2.5.
    #[serde(rename = "HypervisorGroupId", skip_serializing_if = "is_default")]
    pub hypervisor_group_id: Option<u64>,
}

/// The logical processors of a CPU group.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CpuGroupAffinity {
    /// How many processors there are.
    #[serde(rename = "LogicalProcessorCount", skip_serializing_if = "is_default")]
    pub logical_processor_count: Option<u32>,

    /// Their numbers.
    #[serde(rename = "LogicalProcessors", skip_serializing_if = "is_default")]
    pub logical_processors: Vec<u32>,
}

/// A property of a CPU group.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CpuGroupProperty {
    /// Which property it is, as in [`SetPropertyOperation::property_code`].
    #[serde(rename = "PropertyCode", skip_serializing_if = "is_default")]
    pub property_code: Option<u32>,

    /// Its value, as in [`SetPropertyOperation::property_value`].
    #[serde(rename = "PropertyValue", skip_serializing_if = "is_default")]
    pub property_value: Option<u64>,
}

/// Changes the host's CPU groups, as the settings of a
/// [`ModificationRequest`](crate::schema::requests::service::ModificationRequest).
#[doc(alias = "ModifyServiceOperation")]
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "Operation", content = "OperationDetails")]
#[non_exhaustive]
pub enum HostProcessorModificationRequest {
    /// Creates a group.
    CreateGroup(CreateGroupOperation),
    /// Deletes a group.
    DeleteGroup(DeleteGroupOperation),
    /// Sets a property of a group.
    SetProperty(SetPropertyOperation),
}

/// The CPU group to create.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CreateGroupOperation {
    /// An ID for the group.
    #[serde(rename = "GroupId", skip_serializing_if = "is_default")]
    pub group_id: Option<Guid>,

    /// How many processors it gets.
    #[serde(rename = "LogicalProcessorCount", skip_serializing_if = "is_default")]
    pub logical_processor_count: Option<u32>,

    /// Their numbers.
    #[serde(rename = "LogicalProcessors", skip_serializing_if = "is_default")]
    pub logical_processors: Vec<u32>,
}

/// The CPU group to delete.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DeleteGroupOperation {
    /// The group, which must have no VMs.
    #[serde(rename = "GroupId", skip_serializing_if = "is_default")]
    pub group_id: Option<Guid>,
}

/// The property of a CPU group to set.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SetPropertyOperation {
    /// The group.
    #[serde(rename = "GroupId", skip_serializing_if = "is_default")]
    pub group_id: Option<Guid>,

    /// Which property to set. 0x10000 is the share of its processors' time
    /// that the group gets, 0x20000 its scheduling priority, and 0x30000 its
    /// reserve of idle processors. These codes are hcsshim's: Microsoft's
    /// reference has none.
    #[serde(rename = "PropertyCode", skip_serializing_if = "is_default")]
    pub property_code: Option<u32>,

    /// Its new value. For the share of time, 65,536 is all of it.
    #[serde(rename = "PropertyValue", skip_serializing_if = "is_default")]
    pub property_value: Option<u64>,
}

/// Moves a compute system to a CPU group. Microsoft's reference doesn't say
/// what takes it. For a running VM, hcsshim sends a [`CpuGroup`].
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SystemProcessorModificationRequest {
    /// The group to move the system to.
    #[serde(rename = "GroupId", skip_serializing_if = "is_default")]
    pub group_id: Option<Guid>,
}

/// How many of its processors a VM leaves idle, for a
/// [`ModifySettingRequest`](crate::schema::requests::system::ModifySettingRequest)
/// with the path `VirtualMachine/ComputeTopology/Processor/IdledProcessors`.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct IdleProcessorsRequest {
    /// The number of idle processors.
    #[serde(rename = "IdleProcessorCount", skip_serializing_if = "is_default")]
    pub idle_processor_count: Option<u32>,
}

/// Changes to what Hyper-V offers to a guest that knows that it is in a VM.
/// Microsoft documents only the names. Windows Server 2025 writes a list of
/// them next to the fields of [`VmProcessorRequirements`].
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
pub enum EnlightenmentModifications {
    #[default]
    Unreported,
    FavorAutoEoi,
    RsvdZ1,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_operation_is_written_with_its_details() {
        use HostProcessorModificationRequest::{CreateGroup, DeleteGroup, SetProperty};

        let create = CreateGroupOperation {
            logical_processor_count: Some(2),
            logical_processors: vec![0, 1],
            ..Default::default()
        };
        let set = SetPropertyOperation {
            property_code: Some(0x10000),
            ..Default::default()
        };
        for (request, text) in [
            (
                CreateGroup(create),
                r#"{"Operation":"CreateGroup","OperationDetails":{"LogicalProcessorCount":2,"LogicalProcessors":[0,1]}}"#,
            ),
            (
                DeleteGroup(DeleteGroupOperation::default()),
                r#"{"Operation":"DeleteGroup","OperationDetails":{}}"#,
            ),
            (
                SetProperty(set),
                r#"{"Operation":"SetProperty","OperationDetails":{"PropertyCode":65536}}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), text);
            assert_eq!(
                serde_json::from_str::<HostProcessorModificationRequest>(text).unwrap(),
                request
            );
        }
    }
}
