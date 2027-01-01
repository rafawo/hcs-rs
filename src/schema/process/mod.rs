// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes in compute systems.
use crate::schema::utils::is_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How to start a process, for `ComputeSystem::create_process`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ProcessParameters {
    /// The program. If it is empty, `command_line` starts with it.
    #[serde(rename = "ApplicationName", skip_serializing_if = "is_default")]
    pub application_name: String,

    /// The command line.
    #[serde(rename = "CommandLine", skip_serializing_if = "is_default")]
    pub command_line: String,

    /// The program and its arguments, instead of `command_line`. Only the agent
    /// of a Linux guest takes it.
    #[serde(rename = "CommandArgs", skip_serializing_if = "is_default")]
    pub command_args: Vec<String>,

    /// The user it runs as. Empty is the default user.
    #[serde(rename = "User", skip_serializing_if = "is_default")]
    pub user: String,

    /// The folder it starts in.
    #[serde(rename = "WorkingDirectory", skip_serializing_if = "is_default")]
    pub working_directory: String,

    /// Its environment variables.
    #[serde(rename = "Environment", skip_serializing_if = "is_default")]
    pub environment: BTreeMap<String, String>,

    /// Whether it runs with few privileges.
    #[serde(rename = "RestrictedToken", skip_serializing_if = "is_default")]
    pub restricted_token: bool,

    /// Whether it gets a console. Then `create_std_err_pipe` doesn't count.
    #[serde(rename = "EmulateConsole", skip_serializing_if = "is_default")]
    pub emulate_console: bool,

    /// Whether to connect its standard input to a pipe.
    #[serde(rename = "CreateStdInPipe", skip_serializing_if = "is_default")]
    pub create_std_in_pipe: bool,

    /// Whether to connect its standard output to a pipe.
    #[serde(rename = "CreateStdOutPipe", skip_serializing_if = "is_default")]
    pub create_std_out_pipe: bool,

    /// Whether to connect its standard error to a pipe.
    #[serde(rename = "CreateStdErrPipe", skip_serializing_if = "is_default")]
    pub create_std_err_pipe: bool,

    /// The rows and the columns of the console, in this order.
    #[serde(rename = "ConsoleSize", skip_serializing_if = "is_default")]
    pub console_size: [u16; 2],

    /// Whether it runs in a session that the user already has.
    #[serde(rename = "UseExistingLogin", skip_serializing_if = "is_default")]
    pub use_existing_login: bool,

    /// Whether it gets the old console instead of `conhost`.
    #[serde(rename = "UseLegacyConsole", skip_serializing_if = "is_default")]
    pub use_legacy_console: bool,
}

/// What a [`ProcessModifyRequest`] does.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ModifyOperation {
    /// Resizes the console.
    #[default]
    ConsoleSize,
    /// Closes standard streams.
    CloseHandle,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// The size of a console.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct ConsoleSize {
    /// Its rows.
    #[serde(rename = "Height")]
    pub height: u16,

    /// Its columns.
    #[serde(rename = "Width")]
    pub width: u16,
}

/// A standard stream of a process.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum StdHandle {
    /// Standard input.
    #[default]
    StdIn,
    /// Standard output.
    StdOut,
    /// Standard error.
    StdErr,
    /// All three.
    All,
    /// A name that this version of the crate doesn't know.
    #[serde(untagged)]
    Other(String),
}

/// Closes a standard stream of a process.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct CloseHandle {
    /// Which one.
    #[serde(rename = "Handle")]
    pub handle: StdHandle,
}

/// A change to a running process, for `Process::modify`.
#[derive(Default, Deserialize, Serialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct ProcessModifyRequest {
    /// What to do.
    #[serde(rename = "Operation")]
    pub operation: ModifyOperation,

    /// The console's new size, for `ConsoleSize`.
    #[serde(rename = "ConsoleSize", skip_serializing_if = "is_default")]
    pub console_size: Option<ConsoleSize>,

    /// What to close, for `CloseHandle`.
    #[serde(rename = "CloseHandle", skip_serializing_if = "is_default")]
    pub close_handle: Option<CloseHandle>,
}
