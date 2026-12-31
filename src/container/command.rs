// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`Command`]: running a process in a container.

use core::fmt;
use core::future::poll_fn;
use core::task::{Context, Poll};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use winerror_rs::{Error, HResult, Result, codes};

use super::linux;
use crate::computecore::{
    ComputeSystem, PipeReader, PipeWriter, Process, block_on, block_on_until,
};
#[cfg(feature = "guest")]
use crate::guest::{GuestConnection, GuestProcess};
use crate::schema::process::{
    CloseHandle, ConsoleSize, ModifyOperation, ProcessModifyRequest, ProcessParameters, StdHandle,
};
use crate::schema::responses::system::ProcessStatus;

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
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        line.push_str(arg);
        return;
    }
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
        let document = self.document();
        // With only one host there is only one pattern.
        #[cfg_attr(not(feature = "guest"), allow(clippy::infallible_destructuring_match))]
        let system = match self.host {
            Host::System(system) => system,
            #[cfg(feature = "guest")]
            Host::Guest(guest, id) => {
                let parameters = &self.parameters;
                let piped = [
                    parameters.create_std_in_pipe,
                    parameters.create_std_out_pipe,
                    parameters.create_std_err_pipe,
                ];
                let started = GuestProcess::start(guest, id, &document, piped).await?;
                let (process, (stdin, stdout, stderr)) = started;
                return Ok(Child::from_guest(process, stdin, stdout, stderr));
            }
        };
        let (process, info) = system.create_process_async(&document).await?;
        Ok(Child {
            id: info.process_id,
            stdin: info.stdin,
            stdout: info.stdout,
            stderr: info.stderr,
            process: Running::System(process),
        })
    }
}

/// How a process exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExitStatus {
    code: u32,
}

impl ExitStatus {
    pub(super) fn new(code: u32) -> Self {
        Self { code }
    }

    /// Whether the exit code is 0.
    pub fn success(self) -> bool {
        self.code == 0
    }

    /// The exit code.
    pub fn code(self) -> u32 {
        self.code
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Codes from a crash are NTSTATUS values, known by their hex form.
        if self.code >= 0x8000_0000 {
            write!(f, "exit code: {:#x}", self.code)
        } else {
            write!(f, "exit code: {}", self.code)
        }
    }
}

/// What a finished process returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// How it exited.
    pub status: ExitStatus,
    /// What it wrote to its standard output, if piped.
    pub stdout: Vec<u8>,
    /// What it wrote to its standard error, if piped.
    pub stderr: Vec<u8>,
}

/// A process running in a container. Dropping it closes the pipes but
/// doesn't stop the process.
#[derive(Debug)]
pub struct Child {
    id: u32,
    /// The process's standard input, if piped. Use
    /// [`close_stdin`](Child::close_stdin) to end it.
    pub stdin: Option<PipeWriter>,
    /// The process's standard output, if piped.
    pub stdout: Option<PipeReader>,
    /// The process's standard error, if piped.
    pub stderr: Option<PipeReader>,
    process: Running,
}

/// Who runs a [`Child`].
#[derive(Debug)]
enum Running {
    System(Process),
    #[cfg(feature = "guest")]
    Guest(GuestProcess),
}

impl Child {
    /// The process ID inside the container.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The process, for calls this type doesn't have. `None` if a guest's
    /// agent runs it without HCS.
    pub fn process(&self) -> Option<&Process> {
        match &self.process {
            Running::System(process) => Some(process),
            #[cfg(feature = "guest")]
            Running::Guest(_) => None,
        }
    }

    #[cfg(feature = "guest")]
    pub(crate) fn from_guest(
        process: GuestProcess,
        stdin: Option<PipeWriter>,
        stdout: Option<PipeReader>,
        stderr: Option<PipeReader>,
    ) -> Self {
        Self {
            id: process.id(),
            stdin,
            stdout,
            stderr,
            process: Running::Guest(process),
        }
    }

    /// Ends the standard input, so the process reads the end of its input.
    /// Flush an async writer first.
    ///
    /// HCS keeps its own handle to the pipe, so dropping
    /// [`stdin`](Self::stdin) isn't enough.
    pub fn close_stdin(&mut self) -> Result<()> {
        block_on(self.close_stdin_async())
    }

    /// Ends the standard input as [`close_stdin`](Self::close_stdin) does.
    pub async fn close_stdin_async(&mut self) -> Result<()> {
        let stdin = self.stdin.take();
        #[cfg(feature = "guest")]
        if let Running::Guest(_) = self.process {
            // Nobody else has the pipe.
            if let Some(stdin) = stdin {
                stdin.finish()?;
            }
            return Ok(());
        }
        drop(stdin);
        let request = ProcessModifyRequest {
            operation: ModifyOperation::CloseHandle,
            close_handle: Some(CloseHandle {
                handle: StdHandle::StdIn,
            }),
            ..ProcessModifyRequest::default()
        };
        exiting(self.modify(&request).await)
    }

    /// Changes the size of the console, in characters.
    pub fn resize_console(&self, width: u16, height: u16) -> Result<()> {
        block_on(self.resize_console_async(width, height))
    }

    /// Changes the size of the console, in characters.
    pub async fn resize_console_async(&self, width: u16, height: u16) -> Result<()> {
        #[cfg(feature = "guest")]
        if let Running::Guest(process) = &self.process {
            return process.resize_console(width, height).await;
        }
        self.modify(&ProcessModifyRequest {
            operation: ModifyOperation::ConsoleSize,
            console_size: Some(ConsoleSize { height, width }),
            ..ProcessModifyRequest::default()
        })
        .await
    }

    async fn modify(&self, request: &ProcessModifyRequest) -> Result<()> {
        let request = serde_json::to_string(request).expect("ProcessModifyRequest serializes");
        match &self.process {
            Running::System(process) => process.modify_async(&request).await,
            #[cfg(feature = "guest")]
            Running::Guest(_) => unreachable!("the agent takes other requests"),
        }
    }

    /// Stops the process at once. Does nothing if it already exited.
    ///
    /// Linux's guest agent only does this for processes in containers. To stop
    /// one in the VM itself, run `kill` there with its [`id`](Self::id).
    pub fn kill(&self) -> Result<()> {
        block_on(self.kill_async())
    }

    /// Stops the process at once. Does nothing if it already exited.
    pub async fn kill_async(&self) -> Result<()> {
        match &self.process {
            Running::System(process) => exiting(process.terminate_async(None).await),
            #[cfg(feature = "guest")]
            Running::Guest(process) => process.kill().await,
        }
    }

    /// Waits for the process to exit. As in the standard library, this first
    /// ends its standard input if it is still piped, so the process doesn't
    /// wait for more.
    pub fn wait(&mut self) -> Result<ExitStatus> {
        block_on(self.wait_async())
    }

    /// Waits for the process to exit, but for `timeout` at most: `None`
    /// means it still runs. The standard input stays open.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.exited(), deadline).transpose()
    }

    /// Waits for the process to exit as [`wait`](Self::wait) does.
    pub async fn wait_async(&mut self) -> Result<ExitStatus> {
        if self.stdin.is_some() {
            self.close_stdin_async().await?;
        }
        self.exited().await
    }

    async fn exited(&self) -> Result<ExitStatus> {
        // With only one host there is only one pattern.
        #[cfg_attr(not(feature = "guest"), allow(clippy::infallible_destructuring_match))]
        let process = match &self.process {
            Running::System(process) => process,
            #[cfg(feature = "guest")]
            Running::Guest(process) => {
                return process.exited().await.map(|code| ExitStatus { code });
            }
        };
        let document = process.wait_for_exit_async().await?;
        let status: ProcessStatus = serde_json::from_str(&document).map_err(|error| {
            Error::with_detail(
                codes::E_UNEXPECTED,
                format!("HCS reported an exit without a status: {error}: {document}"),
            )
        })?;
        Ok(ExitStatus {
            code: status.exit_code,
        })
    }

    /// Reads the piped output to its end, then waits for the process to
    /// exit, as [`wait`](Self::wait) does.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(mut self) -> Result<Output> {
        if self.stdin.is_some() {
            self.close_stdin_async().await?;
        }
        let mut stdout = Collect::new(self.stdout.take());
        let mut stderr = Collect::new(self.stderr.take());
        // Both at once: a process that fills one pipe stops until it is read.
        poll_fn(|context| {
            let stdout = stdout.poll(context)?;
            let stderr = stderr.poll(context)?;
            if stdout.is_ready() && stderr.is_ready() {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            }
        })
        .await
        .map_err(|error: std::io::Error| {
            let code = error
                .raw_os_error()
                .map_or(codes::E_FAIL, |code| HResult::from_win32(code as u32));
            Error::with_detail(code, format!("could not read the output: {error}"))
        })?;
        Ok(Output {
            status: self.exited().await?,
            stdout: stdout.data,
            stderr: stderr.data,
        })
    }
}

/// A stream being read to its end.
pub(super) struct Collect {
    /// `None` at the end.
    reader: Option<PipeReader>,
    pub(super) data: Vec<u8>,
}

impl Collect {
    pub(super) fn new(reader: Option<PipeReader>) -> Self {
        Self {
            reader,
            data: Vec::new(),
        }
    }

    pub(super) fn poll(&mut self, context: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let mut buffer = [0; 4096];
        while let Some(reader) = &mut self.reader {
            match reader.poll_read_into(context, &mut buffer) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(0)) => self.reader = None,
                Poll::Ready(Ok(len)) => self.data.extend_from_slice(&buffer[..len]),
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            }
        }
        Poll::Ready(Ok(()))
    }
}

/// A request to a process that has already exited is fine. While it exits, HCS
/// may find neither the process nor its input.
fn exiting(result: Result<()>) -> Result<()> {
    let not_found = HResult::from_win32(ERROR_NOT_FOUND);
    match result {
        Err(error) if [codes::HCS_E_PROCESS_ALREADY_STOPPED, not_found].contains(&error.code()) => {
            Ok(())
        }
        result => result,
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
