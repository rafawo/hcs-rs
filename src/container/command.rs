// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`Command`]: running a process in a container.

use core::fmt;
use std::collections::BTreeMap;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::child::{Child, ExitStatus, Output};
use super::linux;
use crate::computecore::{ComputeSystem, block_on};
#[cfg(feature = "guest")]
use crate::guest::{GuestConnection, GuestProcess};
use crate::schema::process::ProcessParameters;

/// What one of a process's standard streams is connected to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Stdio {
    /// Nothing: input is empty and output is discarded.
    #[default]
    Null,
    /// A pipe in the [`Child`].
    Piped,
}

/// What runs a [`Command`].
#[derive(Clone)]
enum Host<'a> {
    System(&'a ComputeSystem),
    /// The agent in a VM, and the container's ID.
    #[cfg(feature = "guest")]
    Guest(&'a GuestConnection, &'a str),
}

/// A process to run in a container, like [`std::process::Command`]. Create
/// it with [`Container::command`](super::Container::command).
///
/// The process sees only the environment of the container and what
/// [`env`](Self::env) adds, and starts in `C:\`. A standard stream is
/// [`Stdio::Null`] unless it is set, except in [`output`](Self::output).
#[derive(Clone)]
#[must_use = "a command does nothing until it is started"]
pub struct Command<'a> {
    host: Host<'a>,
    parameters: ProcessParameters,
    /// Whether a Linux guest runs it.
    #[cfg_attr(not(feature = "guest"), allow(dead_code))]
    linux: bool,
    /// What a process in a Linux container gets instead.
    oci: Option<OciProcess>,
    /// `None` is the default of the method that starts it.
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

impl fmt::Debug for Command<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the environment, which often has secrets.
        f.debug_struct("Command")
            .field("command_line", &self.parameters.command_line)
            .field("working_directory", &self.parameters.working_directory)
            .finish_non_exhaustive()
    }
}

/// How a process in a Linux container is described.
#[derive(Debug, Clone)]
enum OciProcess {
    /// By the container's own document.
    Init,
    Exec {
        /// The container's environment.
        env: BTreeMap<String, String>,
    },
}

impl OciProcess {
    fn document(&self, parameters: &ProcessParameters) -> Option<Value> {
        let Self::Exec { env } = self else {
            return None;
        };
        let mut env = env.clone();
        env.extend(
            parameters
                .environment
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        let mut process = linux::process(
            &parameters.command_args,
            &env,
            &parameters.working_directory,
        );
        if !parameters.user.is_empty() {
            process["user"]["username"] = parameters.user.as_str().into();
        }
        if parameters.emulate_console {
            linux::set_console(&mut process, parameters.console_size);
        }
        Some(process)
    }
}

/// Adds `arg` to `line`, quoted so that the C runtime's parser, which most
/// programs use, gets it back unchanged.
pub(super) fn push_arg(line: &mut String, arg: &str) {
    if !line.is_empty() {
        line.push(' ');
    }
    if arg.is_empty() || arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        push_quoted(line, arg);
    } else {
        line.push_str(arg);
    }
}

/// Adds `arg` in quotes, as [`push_arg`] does if it has to.
pub(super) fn push_quoted(line: &mut String, arg: &str) {
    line.push('"');
    let mut backslashes = 0;
    for char in arg.chars() {
        match char {
            '\\' => backslashes += 1,
            // Backslashes only count before a quote, where they are doubled.
            '"' => {
                line.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(char);
    }
    line.extend(std::iter::repeat_n('\\', backslashes));
    line.push('"');
}

impl<'a> Command<'a> {
    /// Prepares to run `program` in any compute system that runs Windows
    /// processes.
    pub fn new(system: &'a ComputeSystem, program: &str) -> Self {
        Self::windows_on(Host::System(system), program)
    }

    fn windows_on(host: Host<'a>, program: &str) -> Self {
        let mut parameters = ProcessParameters {
            working_directory: r"C:\".to_owned(),
            ..ProcessParameters::default()
        };
        push_arg(&mut parameters.command_line, program);
        Self {
            host,
            parameters,
            linux: false,
            oci: None,
            stdout: None,
            stderr: None,
        }
    }

    /// A command for a Linux guest, which gets its arguments as a list.
    pub(crate) fn linux(system: &'a ComputeSystem, program: &str) -> Self {
        Self::linux_on(Host::System(system), program)
    }

    fn linux_on(host: Host<'a>, program: &str) -> Self {
        Self {
            host,
            parameters: ProcessParameters {
                command_args: vec![program.to_owned()],
                working_directory: "/".to_owned(),
                ..ProcessParameters::default()
            },
            linux: true,
            oci: None,
            stdout: None,
            stderr: None,
        }
    }

    /// A command in a Linux container, with the environment `env`.
    pub(crate) fn in_linux_container(
        system: &'a ComputeSystem,
        program: &str,
        env: BTreeMap<String, String>,
    ) -> Self {
        let mut command = Self::linux(system, program);
        command.oci = Some(OciProcess::Exec { env });
        command
    }

    /// The process that a Linux container's document already describes.
    pub(crate) fn linux_init(system: &'a ComputeSystem) -> Self {
        Self::init_on(Host::System(system))
    }

    fn init_on(host: Host<'a>) -> Self {
        Self {
            host,
            parameters: ProcessParameters::default(),
            linux: true,
            oci: Some(OciProcess::Init),
            stdout: None,
            stderr: None,
        }
    }

    /// A command that the agent in a VM runs, in the container `id`.
    #[cfg(feature = "guest")]
    pub(crate) fn in_guest(
        guest: &'a GuestConnection,
        id: &'a str,
        program: &str,
        linux: bool,
    ) -> Self {
        let host = Host::Guest(guest, id);
        if linux {
            Self::linux_on(host, program)
        } else {
            Self::windows_on(host, program)
        }
    }

    /// A command that a Linux VM's agent runs in a container.
    #[cfg(feature = "guest")]
    pub(crate) fn in_guest_container(
        guest: &'a GuestConnection,
        id: &'a str,
        program: &str,
    ) -> Self {
        let mut command = Self::in_guest(guest, id, program, true);
        let env = BTreeMap::new();
        command.oci = Some(OciProcess::Exec { env });
        command
    }

    /// The process that a Linux container's document already describes.
    #[cfg(feature = "guest")]
    pub(crate) fn linux_init_in_guest(guest: &'a GuestConnection, id: &'a str) -> Self {
        Self::init_on(Host::Guest(guest, id))
    }

    /// Adds an argument, quoted if needed.
    ///
    /// `cmd /c` doesn't parse its command the usual way; use
    /// [`raw_arg`](Self::raw_arg) for one with quotes.
    pub fn arg(mut self, arg: impl AsRef<str>) -> Self {
        if self.parameters.command_args.is_empty() {
            push_arg(&mut self.parameters.command_line, arg.as_ref());
        } else {
            self.parameters.command_args.push(arg.as_ref().to_owned());
        }
        self
    }

    /// Adds arguments, each quoted if needed.
    pub fn args<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        args.into_iter().fold(self, Self::arg)
    }

    /// Adds text to the command line as it is, after a space.
    pub fn raw_arg(mut self, text: &str) -> Self {
        if !self.parameters.command_args.is_empty() {
            return self.arg(text);
        }
        self.parameters.command_line.push(' ');
        self.parameters.command_line.push_str(text);
        self
    }

    /// Sets an environment variable.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.parameters
            .environment
            .insert(name.to_owned(), value.to_owned());
        self
    }

    /// The folder to start in, as the container sees it.
    pub fn current_dir(mut self, path: &str) -> Self {
        path.clone_into(&mut self.parameters.working_directory);
        self
    }

    /// The container's user to run as, such as `ContainerAdministrator`. In a
    /// Linux container, a name or a number, and optionally a group after a
    /// colon.
    pub fn user(mut self, name: &str) -> Self {
        name.clone_into(&mut self.parameters.user);
        self
    }

    /// Sets the standard input.
    pub fn stdin(mut self, stdio: Stdio) -> Self {
        self.parameters.create_std_in_pipe = stdio == Stdio::Piped;
        self
    }

    /// Sets the standard output.
    pub fn stdout(mut self, stdio: Stdio) -> Self {
        self.stdout = Some(stdio);
        self
    }

    /// Sets the standard error.
    pub fn stderr(mut self, stdio: Stdio) -> Self {
        self.stderr = Some(stdio);
        self
    }

    /// Gives the process a console of this size, in characters, for
    /// interactive programs. Its input and output are then a terminal's, with
    /// VT sequences. Standard error is part of the output, so its own pipe
    /// isn't used.
    ///
    /// A process in a Linux VM itself, not in a container, gets a
    /// console without a size: its agent ignores it.
    pub fn console(mut self, width: u16, height: u16) -> Self {
        self.parameters.emulate_console = true;
        self.parameters.console_size = [height, width];
        self
    }

    /// Changes the process's document directly, for what the other methods
    /// don't cover.
    pub fn configure(mut self, change: impl FnOnce(&mut ProcessParameters)) -> Self {
        change(&mut self.parameters);
        self
    }

    /// Starts the process, without waiting for it to exit.
    pub fn spawn(self) -> Result<Child> {
        block_on(self.spawn_async())
    }

    /// Starts the process as [`spawn`](Self::spawn) does.
    pub async fn spawn_async(self) -> Result<Child> {
        self.start(Stdio::Null).await
    }

    /// Runs the process and waits for it to exit.
    pub fn status(self) -> Result<ExitStatus> {
        block_on(self.status_async())
    }

    /// Runs the process as [`status`](Self::status) does.
    pub async fn status_async(self) -> Result<ExitStatus> {
        self.start(Stdio::Null).await?.wait_async().await
    }

    /// Runs the process, waits for it to exit, and returns what it wrote to
    /// its standard output and error.
    pub fn output(self) -> Result<Output> {
        block_on(self.output_async())
    }

    /// Runs the process as [`output`](Self::output) does.
    pub async fn output_async(self) -> Result<Output> {
        self.start(Stdio::Piped)
            .await?
            .wait_with_output_async()
            .await
    }

    fn document(&self) -> String {
        let parameters = &self.parameters;
        let document = match &self.oci {
            None => serde_json::to_value(parameters),
            // Only a process that isn't the first has an `OciProcess`.
            Some(oci) => Ok(json!({
                "CreateStdInPipe": parameters.create_std_in_pipe,
                "CreateStdOutPipe": parameters.create_std_out_pipe,
                "CreateStdErrPipe": parameters.create_std_err_pipe,
                "EmulateConsole": parameters.emulate_console,
                "ConsoleSize": parameters.console_size,
                "OciProcess": oci.document(parameters),
            })),
        };
        document.expect("ProcessParameters serializes").to_string()
    }

    /// `default` is for the output streams that weren't set.
    async fn start(mut self, default: Stdio) -> Result<Child> {
        self.parameters.create_std_out_pipe = self.stdout.unwrap_or(default) == Stdio::Piped;
        self.parameters.create_std_err_pipe =
            self.stderr.unwrap_or(default) == Stdio::Piped && !self.parameters.emulate_console;
        // With only one host there is only one pattern.
        #[cfg_attr(not(feature = "guest"), allow(clippy::infallible_destructuring_match))]
        let system = match self.host {
            Host::System(system) => system,
            #[cfg(feature = "guest")]
            Host::Guest(guest, id) => return self.start_in_guest(guest, id).await,
        };
        let (process, info) = system.create_process_async(&self.document()).await?;
        Ok(Child::from_system(process, info))
    }

    /// The standard input, output and error that the process needs a pipe for,
    /// also if the caller doesn't.
    #[cfg(feature = "guest")]
    fn needed_pipes(&self) -> [bool; 3] {
        match self.oci {
            _ if !self.linux => [false; 3],
            // Without a pipe nobody reads the console, and it fills up.
            _ if self.parameters.emulate_console => [false, true, false],
            // It gets `/dev/null`.
            Some(OciProcess::Exec { .. }) => [false; 3],
            // Linux's agent gives it an input that ends, but an output that is
            // closed, and the process ends when it writes.
            Some(OciProcess::Init) => [false, true, true],
            // For a process of the VM itself the agent closes all three. The
            // next files that it opens take their numbers, and then what it
            // prints goes there.
            None => [true; 3],
        }
    }

    /// Lets the agent in a VM start the process, in the container `id`.
    #[cfg(feature = "guest")]
    async fn start_in_guest(mut self, guest: &GuestConnection, id: &str) -> Result<Child> {
        let needed = self.needed_pipes();
        let parameters = &mut self.parameters;
        let wanted = [
            parameters.create_std_in_pipe,
            parameters.create_std_out_pipe,
            parameters.create_std_err_pipe,
        ];
        let piped = [0, 1, 2].map(|stream| wanted[stream] || needed[stream]);
        [
            parameters.create_std_in_pipe,
            parameters.create_std_out_pipe,
            parameters.create_std_err_pipe,
        ] = piped;
        let started = GuestProcess::start(guest, id, &self.document(), piped).await?;
        let (process, (mut stdin, mut stdout, mut stderr)) = started;
        if let Some(stdin) = stdin.take_if(|_| !wanted[0]) {
            stdin.finish_detached();
        }
        for (output, wanted) in [(&mut stdout, wanted[1]), (&mut stderr, wanted[2])] {
            if let Some(output) = output.take_if(|_| !wanted) {
                output.discard();
            }
        }
        Ok(Child::from_guest(process, stdin, stdout, stderr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_when_needed() {
        for (arg, expected) in [
            ("plain", "plain"),
            ("", r#""""#),
            ("two words", r#""two words""#),
            (r"C:\a\", r"C:\a\"),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            let mut line = String::new();
            push_arg(&mut line, arg);
            assert_eq!(line, expected);
        }
    }
}
