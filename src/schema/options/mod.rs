// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The options of the calls that change, save and stop compute systems.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

/// How to save a VM.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum SaveType {
    /// The system's memory and device states are saved to the runtime state file.
    #[default]
    ToFile,
    /// The system's device state is saved to the runtime state file. The system
    /// is then placed in a state such that other systems can be cloned from it.
    AsTemplate,
}

/// How and where to save a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SaveOptions {
    /// The type of save operation to be performed.
    #[serde(default, rename = "SaveType", skip_serializing_if = "is_default")]
    pub save_type: Option<SaveType>,

    /// The path to the file that will contain the saved state.
    #[serde(rename = "SaveStateFilePath")]
    pub saved_state_filepath: String,
}

/// How deep to suspend a VM.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[allow(missing_docs, reason = "Microsoft documents only the names")]
pub enum PauseSuspensionLevel {
    #[default]
    Suspend,
    MemoryLow,
    MemoryMedium,
    MemoryHigh,
}

// Pause reason that is indicated to components running in the Virtual Machine.
/// Why a VM is paused, which its guest is told.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PauseReason {
    /// No reason.
    #[default]
    None,
    /// It will be saved.
    Save,
    /// It will become a template for clones.
    Template,
}

// Notification data that is indicated to components running in the Virtual Machine.
/// What the guest is told before the VM pauses.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PauseNotification {
    /// Why the VM is paused.
    #[serde(default, rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: PauseReason,
}

// Options for HcsPauseComputeSystem
/// How to pause a VM.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PauseOptions {
    /// How deep to suspend it.
    #[serde(rename = "SuspensionLevel")]
    pub suspension_level: PauseSuspensionLevel,

    /// What to tell the guest.
    #[serde(
        default,
        rename = "HostedNotification",
        skip_serializing_if = "is_default"
    )]
    pub hosted_notification: PauseNotification,
}

/// How to export a layer.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ExportLayerOptions {
    /// Whether it is a container's writable layer.
    #[serde(
        default,
        rename = "IsWritableLayer",
        skip_serializing_if = "is_default"
    )]
    pub is_writable_layer: bool,
}

/// What a base layer is for.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum OsLayerType {
    /// Containers.
    #[default]
    Container,
    /// Utility VMs.
    Vm,
}

/// How to set up a base layer.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct OsLayerOptions {
    /// What the layer is for.
    #[serde(default, rename = "Type", skip_serializing_if = "is_default")]
    pub oslayer_type: OsLayerType,

    /// Whether to leave out the cache that speeds up checking the signatures
    /// of programs.
    #[serde(
        default,
        rename = "DisableCiCacheOptimization",
        skip_serializing_if = "is_default"
    )]
    pub disable_ci_cache_optimization: bool,

    /// Added in schema 2.5.
    #[serde(
        default,
        rename = "SkipUpdateBcdForBoot",
        skip_serializing_if = "Option::is_none"
    )]
    pub skip_update_bcd_for_boot: Option<bool>,
}

/// A console event for a Windows process.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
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
}

/// What to send to a process.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SignalProcessOptions {
    /// The console event.
    #[serde(default, rename = "Signal", skip_serializing_if = "is_default")]
    pub signal: ProcessSignal,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ShutdownOptions {
    /// What kind of mechanism used to perform the shutdown operation.
    #[serde(default, rename = "Mechanism", skip_serializing_if = "Option::is_none")]
    pub mechanism: Option<ShutdownMechanism>,

    /// What is the type of the shutdown operation.
    #[serde(default, rename = "Type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<ShutdownType>,

    /// If this shutdown is forceful or not.
    #[serde(default, rename = "Force", skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,

    /// Reason for the shutdown.
    #[serde(default, rename = "Reason", skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ShutdownMechanism {
    /// The agent in the VM.
    #[default]
    GuestConnection,
    /// Hyper-V's shutdown integration service.
    IntegrationService,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ShutdownType {
    /// Turn off.
    #[default]
    Shutdown,
    /// Hibernate.
    Hibernate,
    /// Start again.
    Reboot,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CrashOptions {
    /// How to crash the VM.
    #[serde(default, rename = "Type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<CrashType>,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum CrashType {
    /// Crash the guest through an architecturally defined mechanism.
    #[default]
    CrashGuest,
}
