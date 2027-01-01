// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The options of the calls that start, change, save and stop compute systems.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

#[doc(inline)]
pub use crate::schema::migration::StartOptions;

/// How to save a VM.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum SaveType {
    /// Saves the memory and the state of the devices.
    #[default]
    ToFile,
    /// Saves the state of the devices, and keeps the VM as a template for
    /// clones.
    AsTemplate,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How and where to save a VM, for `ComputeSystem::save`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SaveOptions {
    /// How to save it.
    #[serde(rename = "SaveType", skip_serializing_if = "is_default")]
    pub save_type: Option<SaveType>,

    /// The file for the saved state.
    #[serde(rename = "SaveStateFilePath")]
    pub save_state_file_path: String,
}

/// How deep to suspend a VM.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
#[non_exhaustive]
pub enum PauseSuspensionLevel {
    #[default]
    Suspend,
    MemoryLow,
    MemoryMedium,
    MemoryHigh,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Why a VM is paused, which its guest is told.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum PauseReason {
    /// No reason.
    #[default]
    None,
    /// It will be saved.
    Save,
    /// It will become a template for clones.
    Template,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What the guest is told before the VM pauses.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PauseNotification {
    /// Why the VM is paused.
    #[serde(rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: PauseReason,
}

/// How to pause a VM, for `ComputeSystem::pause`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct PauseOptions {
    /// How deep to suspend it.
    #[serde(rename = "SuspensionLevel")]
    pub suspension_level: PauseSuspensionLevel,

    /// What to tell the guest.
    #[serde(rename = "HostedNotification", skip_serializing_if = "is_default")]
    pub hosted_notification: PauseNotification,
}

/// How to export a layer, for `computestorage::export_layer`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ExportLayerOptions {
    /// Whether it is a container's writable layer.
    #[serde(rename = "IsWritableLayer", skip_serializing_if = "is_default")]
    pub is_writable_layer: bool,
}

/// What a base layer is for.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum OsLayerType {
    /// Containers.
    #[default]
    Container,
    /// Utility VMs.
    Vm,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How to set up a base layer, for `computestorage::setup_base_os_layer` and
/// `computestorage::setup_base_os_volume`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct OsLayerOptions {
    /// What the layer is for.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub os_layer_type: OsLayerType,

    /// Whether to leave out the cache that speeds up checking the signatures
    /// of programs.
    #[serde(
        rename = "DisableCiCacheOptimization",
        skip_serializing_if = "is_default"
    )]
    pub disable_ci_cache_optimization: bool,

    /// Whether to leave the boot configuration (BCD) as it is.
    /// Added in schema 2.5.
    #[serde(rename = "SkipUpdateBcdForBoot", skip_serializing_if = "is_default")]
    pub skip_update_bcd_for_boot: Option<bool>,
}

/// A console event for a Windows process.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub enum ProcessSignal {
    /// Ctrl+C.
    #[default]
    CtrlC,
    /// Ctrl+Break.
    CtrlBreak,
    /// The console closes.
    CtrlClose,
    /// The user logs off.
    CtrlLogOff,
    /// The system shuts down.
    CtrlShutdown,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// A console event for a Windows process, for `Process::signal`. A process in a
/// Linux guest takes the number of a signal instead, which this type can't
/// hold: `{"Signal": 15}`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct SignalProcessOptions {
    /// The event.
    #[serde(rename = "Signal", skip_serializing_if = "is_default")]
    pub signal: ProcessSignal,
}

/// How to shut down a compute system, for `ComputeSystem::shutdown`.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ShutdownOptions {
    /// What passes the request to the guest.
    #[serde(rename = "Mechanism", skip_serializing_if = "is_default")]
    pub mechanism: Option<ShutdownMechanism>,

    /// What the guest does.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub shutdown_type: Option<ShutdownType>,

    /// Whether to shut down even if programs object.
    #[serde(rename = "Force", skip_serializing_if = "is_default")]
    pub force: Option<bool>,

    /// The reason, as text.
    #[serde(rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: Option<String>,
}

/// What passes a request to shut down to the guest.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShutdownMechanism {
    /// The agent in the VM.
    #[default]
    GuestConnection,
    /// Hyper-V's shutdown integration service.
    IntegrationService,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// What a guest does when it shuts down.
/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShutdownType {
    /// Turn off.
    #[default]
    Shutdown,
    /// Hibernate.
    Hibernate,
    /// Start again.
    Reboot,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// How to crash the guest of a VM, for `ComputeSystem::crash`.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CrashOptions {
    /// How to crash it.
    #[serde(rename = "Type", skip_serializing_if = "is_default")]
    pub crash_type: Option<CrashType>,
}

/// How to crash a guest.
/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CrashType {
    /// In the way that the processor's architecture has for it.
    #[default]
    CrashGuest,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}
