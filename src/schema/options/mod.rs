// Copyright  rafawo (rafawo1@hotmail.com). All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum SaveType {
    /// The system's memory and device states are saved to the runtime state file.
    #[default]
    ToFile,
    /// The system's device state is saved to the runtime state file. The system
    /// is then placed in a state such that other systems can be cloned from it.
    AsTemplate,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SaveOptions {
    /// The type of save operation to be performed.
    #[serde(default, rename = "SaveType", skip_serializing_if = "is_default")]
    pub save_type: Option<SaveType>,

    /// The path to the file that will contain the saved state.
    #[serde(rename = "SaveStateFilePath")]
    pub saved_state_filepath: String,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PauseSuspensionLevel {
    #[default]
    Suspend,
    MemoryLow,
    MemoryMedium,
    MemoryHigh,
}

// Pause reason that is indicated to components running in the Virtual Machine.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum PauseReason {
    #[default]
    None,
    Save,
    Template,
}

// Notification data that is indicated to components running in the Virtual Machine.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PauseNotification {
    #[serde(default, rename = "Reason", skip_serializing_if = "is_default")]
    pub reason: PauseReason,
}

// Options for HcsPauseComputeSystem
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PauseOptions {
    #[serde(rename = "SuspensionLevel")]
    pub suspension_level: PauseSuspensionLevel,

    #[serde(
        default,
        rename = "HostedNotification",
        skip_serializing_if = "is_default"
    )]
    pub hosted_notification: PauseNotification,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct ExportLayerOptions {
    #[serde(
        default,
        rename = "IsWritableLayer",
        skip_serializing_if = "is_default"
    )]
    pub is_writable_layer: bool,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum OsLayerType {
    #[default]
    Container,
    Vm,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct OsLayerOptions {
    #[serde(default, rename = "Type", skip_serializing_if = "is_default")]
    pub oslayer_type: OsLayerType,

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

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub enum ProcessSignal {
    #[default]
    CtrlC,
    CtrlBreak,
    CtrlClose,
    CtrlLogOff,
    CtrlShutdown,
}

#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct SignalProcessOptions {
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
    #[default]
    GuestConnection,
    IntegrationService,
}

/// Added in schema 2.5.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub enum ShutdownType {
    #[default]
    Shutdown,
    Hibernate,
    Reboot,
}

/// Added in schema 2.3.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct CrashOptions {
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
