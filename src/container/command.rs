// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`Command`]: running a process in a container.

use core::fmt;
use core::pin::Pin;
use core::task::{Context, Poll, ready};
use std::sync::Arc;

use serde_json::{Value, json};
use winerror_rs::Result;

use super::child::{Child, ExitStatus, Output, Place};
use super::oci;
use crate::computecore::{ComputeSystem, PipeReader, block_on, drop_on_pool};
#[cfg(feature = "guest")]
use crate::guest::{GuestConnection, GuestProcess};
use crate::json::to_json;
use crate::schema::process::ProcessParameters;
use crate::sync::detach;

/// What one of a process's standard streams is connected to.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum Stdio {
    /// Nothing: input is empty and output is discarded.
    #[default]
    Null,
    /// A pipe in the [`Child`]. Read an output to its end, or drop it: a program
    /// stops while its pipe is full, and a container in a VM can't stop then.
    Piped,
}

/// What runs a [`Command`].
#[derive(Clone)]
pub(crate) enum Runner<'a> {
    /// HCS, in this compute system. Also the VM that this is or is in, if that is
    /// known.
    Hcs(&'a ComputeSystem, Option<&'a Arc<ComputeSystem>>),
    /// The agent in a VM, and the container's ID.
    #[cfg(feature = "guest")]
    Agent(&'a GuestConnection, &'a str),
}

/// What a [`Command`] starts, and so how it is described.
#[derive(Clone)]
enum Kind {
    /// A Windows process, by a command line.
    Windows,
    /// A process of a Linux VM itself, by a list of arguments.
    Linux,
    /// The first process of a Linux container, by the container's document.
    LinuxInit,
    /// Another process in a Linux container, by the `process` of an OCI runtime
    /// specification.
    LinuxExec(Value),
}

/// A process to run in a container or a VM, like [`std::process::Command`].
/// Create it with [`Container::command`](super::Container::command),
/// [`LinuxContainer::command`](super::LinuxContainer::command) or
/// [`UtilityVm::command`](crate::utility_vm::UtilityVm::command).
///
/// A Windows process sees only the environment of the container or VM and what
/// [`env`](Self::env) adds, and starts in `C:\`. One in a Linux container starts
/// as the container's first process did, with the same user, environment and
/// folder. One in a Linux VM itself runs as root, starts in `/`, and has only a
/// `PATH`.
///
/// A standard stream is [`Stdio::Null`] unless it is set, except in
/// [`output`](Self::output).
#[derive(Clone)]
#[must_use = "a command does nothing until it is started"]
pub struct Command<'a> {
    runner: Runner<'a>,
    kind: Kind,
    parameters: ProcessParameters,
    stdin: Stdio,
    /// `None` is the default of the method that starts it.
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
    /// Which of these three need a pipe, also if nobody wants one.
    needed: [bool; 3],
    kill_on_drop: bool,
}

impl fmt::Debug for Command<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parameters = &self.parameters;
        let (program, folder): (&dyn fmt::Debug, &dyn fmt::Debug) = match &self.kind {
            Kind::Windows => (&parameters.command_line, &parameters.working_directory),
            Kind::LinuxExec(process) => (&process["args"], &process["cwd"]),
            _ => (&parameters.command_args, &parameters.working_directory),
        };
        // Not the environment, which often has secrets.
        f.debug_struct("Command")
            .field("program", program)
            .field("current_dir", folder)
            .finish_non_exhaustive()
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
        Self::windows_on(Runner::Hcs(system, None), program)
    }

    /// Prepares to run `program` in any compute system that is a Linux VM. It
    /// runs in the VM itself, not in a container.
    pub fn linux(system: &'a ComputeSystem, program: &str) -> Self {
        Self::linux_on(Runner::Hcs(system, None), program)
    }

    /// Prepares to run `program` in any compute system that is a Linux
    /// container, such as one that [`ComputeSystem::open`] found.
    ///
    /// Windows doesn't know how that container's first process was set up. So
    /// this one runs as root, starts in `/`, and has a `PATH` and the
    /// capabilities that Docker gives to containers.
    /// [`configure_oci`](Self::configure_oci) changes that.
    pub fn in_linux_container(system: &'a ComputeSystem, program: &str) -> Self {
        Self::exec_on(Runner::Hcs(system, None), program, oci::process())
    }

    fn on(runner: Runner<'a>, kind: Kind) -> Self {
        Self {
            runner,
            kind,
            parameters: ProcessParameters::default(),
            stdin: Stdio::Null,
            stdout: None,
            stderr: None,
            needed: [false; 3],
            kill_on_drop: false,
        }
    }

    pub(crate) fn windows_on(runner: Runner<'a>, program: &str) -> Self {
        let mut command = Self::on(runner, Kind::Windows).current_dir(r"C:\");
        push_arg(&mut command.parameters.command_line, program);
        command
    }

    /// A process of a Linux VM itself.
    pub(crate) fn linux_on(runner: Runner<'a>, program: &str) -> Self {
        let mut command = Self::on(runner, Kind::Linux)
            .current_dir("/")
            // Otherwise it would have none, and a script would find nothing.
            .env("PATH", oci::PATH)
            .arg(program);
        // Without them, the agent closes all three. The next files that the
        // process opens take their numbers, and what it prints goes there.
        command.needed = [true; 3];
        command
    }

    /// The first process of a Linux container, which the container's document
    /// describes as `process`.
    pub(crate) fn init_on(runner: Runner<'a>, process: &Value) -> Self {
        let mut command = Self::on(runner, Kind::LinuxInit);
        command.parameters.emulate_console = process["terminal"] == true;
        command.needs_output()
    }

    /// Another process in a Linux container, which starts as `first` did.
    /// Without pipes, its streams are `/dev/null`.
    pub(crate) fn exec_on(runner: Runner<'a>, program: &str, mut first: Value) -> Self {
        first["args"] = json!([program]);
        first["terminal"] = false.into();
        Self::on(runner, Kind::LinuxExec(first))
    }

    /// For a process that fails when it writes to an output that isn't piped.
    pub(crate) fn needs_output(mut self) -> Self {
        self.needed = [false, true, true];
        self
    }

    /// Adds an argument, quoted if needed.
    ///
    /// `cmd /c` doesn't parse its command the usual way; use
    /// [`raw_arg`](Self::raw_arg) for one with quotes.
    pub fn arg(mut self, arg: impl AsRef<str>) -> Self {
        let arg = arg.as_ref();
        match &mut self.kind {
            Kind::Windows => push_arg(&mut self.parameters.command_line, arg),
            Kind::LinuxExec(process) => {
                if let Some(args) = process["args"].as_array_mut() {
                    args.push(arg.into());
                }
            }
            _ => self.parameters.command_args.push(arg.to_owned()),
        }
        self
    }

    /// Adds arguments, each quoted if needed.
    pub fn args<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        args.into_iter().fold(self, Self::arg)
    }

    /// Adds text to the command line as it is, after a space. Linux has no
    /// command line, so there this is [`arg`](Self::arg).
    pub fn raw_arg(mut self, text: &str) -> Self {
        if !matches!(self.kind, Kind::Windows) {
            return self.arg(text);
        }
        self.parameters.command_line.push(' ');
        self.parameters.command_line.push_str(text);
        self
    }

    /// Sets an environment variable. Its name can't be empty or have a `=`.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        let environment = &mut self.parameters.environment;
        match &mut self.kind {
            Kind::LinuxExec(process) => {
                oci::set_env(process, name, value);
                return self;
            }
            // `Path` and `PATH` are the same one there.
            Kind::Windows => {
                environment.retain(|known, _| known.to_uppercase() != name.to_uppercase());
            }
            _ => {}
        }
        environment.insert(name.to_owned(), value.to_owned());
        self
    }

    /// The folder to start in, as the container sees it.
    pub fn current_dir(mut self, path: &str) -> Self {
        match &mut self.kind {
            Kind::LinuxExec(process) => process["cwd"] = path.into(),
            _ => path.clone_into(&mut self.parameters.working_directory),
        }
        self
    }

    /// The container's user to run as. In a Linux container, a name or a
    /// number, and optionally a group after a colon. A process of a Linux VM
    /// itself always runs as root.
    ///
    /// Without it, programs run as `ContainerAdministrator` in a Windows
    /// container, and as `NT AUTHORITY\SYSTEM` in a Windows VM itself. Name
    /// `ContainerUser` for a program that needs fewer rights.
    pub fn user(mut self, name: &str) -> Self {
        match &mut self.kind {
            Kind::LinuxExec(process) => process["user"] = json!({ "username": name }),
            _ => name.clone_into(&mut self.parameters.user),
        }
        self
    }

    /// Sets the standard input.
    pub fn stdin(mut self, stdio: Stdio) -> Self {
        self.stdin = stdio;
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
    /// interactive programs. Its standard input and output are then always
    /// piped, and are a terminal's, with VT sequences. Standard error is part
    /// of the output.
    ///
    /// Read the output as long as the process runs, which stops while the pipe
    /// is full.
    ///
    /// The input of a console has no end. Write what ends the program, such as
    /// the line `exit` for a shell, or Ctrl+D (`\x04`) for many Linux programs.
    /// Dropping [`Child::stdin`] ends most programs on Windows Server 2025, and
    /// changes nothing on Windows Server 2022 or for Linux.
    ///
    /// Linux programs learn from the variable `TERM` what the terminal can do.
    /// It is `xterm`, unless the environment has another one. For a process in
    /// a Linux VM itself, the VM's agent ignores the size.
    pub fn console(mut self, width: u16, height: u16) -> Self {
        let parameters = &mut self.parameters;
        parameters.emulate_console = true;
        parameters.console_size = [height, width];
        match &mut self.kind {
            Kind::LinuxExec(process) => oci::set_console(process, width, height),
            Kind::Linux => {
                let term = parameters.environment.entry("TERM".to_owned());
                term.or_insert_with(|| oci::TERM.to_owned());
            }
            _ => {}
        }
        self
    }

    /// Whether to stop the process when its [`Child`] is dropped, or the future
    /// of a method here that starts it. It goes on otherwise.
    ///
    /// So async code can limit how long a command takes: put a timeout of its
    /// runtime around [`output_async`](Self::output_async), for example. The
    /// drop doesn't wait until the process has ended, and what the process
    /// started goes on. A process in a Linux VM itself goes on too, as with
    /// [`Child::kill`].
    pub fn kill_on_drop(mut self, kill: bool) -> Self {
        self.kill_on_drop = kill;
        self
    }

    /// Changes the process's document directly, for what the other methods
    /// don't cover. [`stdin`](Self::stdin), [`stdout`](Self::stdout) and
    /// [`stderr`](Self::stderr) decide which pipes it has. A process in a Linux
    /// container has another document, for
    /// [`configure_oci`](Self::configure_oci).
    pub fn configure(mut self, change: impl FnOnce(&mut ProcessParameters)) -> Self {
        change(&mut self.parameters);
        self
    }

    /// Changes how a process in a Linux container starts, for what the other
    /// methods don't cover, such as its capabilities: the `process` of an
    /// [OCI runtime specification]. Any other process has none, and this does
    /// nothing. The limits in `rlimits` are always the container's.
    ///
    /// [OCI runtime specification]: https://github.com/opencontainers/runtime-spec/blob/main/config.md#process
    pub fn configure_oci(mut self, change: impl FnOnce(&mut Value)) -> Self {
        if let Kind::LinuxExec(process) = &mut self.kind {
            change(process);
        }
        self
    }

    /// Starts the process, without waiting for it to exit.
    pub fn spawn(self) -> Result<Child> {
        block_on(self.spawn_async())
    }

    /// Starts the process as [`spawn`](Self::spawn) does.
    ///
    /// If the future is dropped before that is done, the process still starts,
    /// and its [`Child`] is dropped then.
    pub async fn spawn_async(self) -> Result<Child> {
        self.start(Stdio::Null).await
    }

    /// Runs the process and waits for it to exit. What it writes to a pipe or
    /// a console is dropped.
    pub fn status(self) -> Result<ExitStatus> {
        block_on(self.status_async())
    }

    /// Runs the process as [`status`](Self::status) does.
    pub async fn status_async(self) -> Result<ExitStatus> {
        let mut child = self.start(Stdio::Null).await?;
        discard(&mut child.stdout);
        discard(&mut child.stderr);
        child.wait_async().await
    }

    /// Runs the process, waits for it to exit, and returns what it wrote to
    /// its standard output and error.
    ///
    /// This may also wait for other programs, as
    /// [`Child::wait_with_output`] describes.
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
        let process = match &self.kind {
            Kind::Windows | Kind::Linux => return to_json(parameters),
            Kind::LinuxInit => None,
            Kind::LinuxExec(process) => Some(process),
        };
        to_json(&json!({
            "CreateStdInPipe": parameters.create_std_in_pipe,
            "CreateStdOutPipe": parameters.create_std_out_pipe,
            "CreateStdErrPipe": parameters.create_std_err_pipe,
            "OciProcess": process,
        }))
    }

    /// `default` is for the output streams that weren't set.
    async fn start(mut self, default: Stdio) -> Result<Child> {
        let console = self.parameters.emulate_console;
        let [wanted, piped] = if console {
            // Both ends of a console have to be there: Windows Server 2025 ends
            // a program whose console has no input, and output that nobody reads
            // stops it. Standard error is part of the output.
            [[true, true, false]; 2]
        } else {
            let wanted = [
                Some(&self.stdin),
                self.stdout.as_ref(),
                self.stderr.as_ref(),
            ]
            .map(|stdio| matches!(stdio.unwrap_or(&default), Stdio::Piped));
            [wanted, [0, 1, 2].map(|at| wanted[at] || self.needed[at])]
        };
        [
            self.parameters.create_std_in_pipe,
            self.parameters.create_std_out_pipe,
            self.parameters.create_std_err_pipe,
        ] = piped;
        let place = match self.kind {
            Kind::Windows => Place::Windows,
            Kind::Linux => Place::LinuxVm,
            Kind::LinuxInit | Kind::LinuxExec(_) => Place::LinuxContainer,
        };
        let kill_on_drop = self.kill_on_drop;
        let set_up = move |mut child: Child| {
            child.console = console;
            if kill_on_drop {
                child.kill_on_drop();
            }
            if !wanted[0] {
                child.stdin = None;
            }
            for (output, wanted) in [
                (&mut child.stdout, wanted[1]),
                (&mut child.stderr, wanted[2]),
            ] {
                match output {
                    _ if !wanted => discard(output),
                    // A process in a VM doesn't get to know that nobody reads
                    // any more. It would stop once the pipe is full, and its
                    // exit would never be reported.
                    Some(output) => output.discard_on_drop(),
                    None => {}
                }
            }
            child
        };
        let document = self.document();
        match self.runner {
            Runner::Hcs(system, vm) => {
                let started = system.start_process(&document)?;
                let vm = vm.cloned();
                let child = Start::new(async move {
                    let (process, info) = started.await?;
                    Ok(set_up(Child::from_system(process, info, place, vm)))
                });
                child.await
            }
            #[cfg(feature = "guest")]
            Runner::Agent(guest, id) => {
                let started = GuestProcess::start(guest.clone(), id.to_owned(), document, piped);
                let child = Start::new(async move {
                    let (process, pipes) = started.await?;
                    Ok(set_up(Child::from_guest(process, pipes)))
                });
                child.await
            }
        }
    }
}

/// Starts a process or creates a container, also if this is dropped before it
/// is done. Then the result is dropped as soon as it is there.
pub(super) struct Start<T: Send + 'static>(Option<Pin<Box<dyn Future<Output = T> + Send>>>);

impl<T: Send + 'static> Start<T> {
    pub(super) fn new(starting: impl Future<Output = T> + Send + 'static) -> Self {
        Self(Some(Box::pin(starting)))
    }
}

impl<T: Send + 'static> Future for Start<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let starting = self.0.as_mut().expect("it isn't done yet");
        let started = ready!(starting.as_mut().poll(context));
        self.0 = None;
        Poll::Ready(started)
    }
}

impl<T: Send + 'static> Drop for Start<T> {
    fn drop(&mut self) {
        if let Some(starting) = self.0.take() {
            detach(async { drop_on_pool(starting.await).await });
        }
    }
}

/// Reads `output` to its end in the background, and throws it away.
fn discard(output: &mut Option<PipeReader>) {
    if let Some(output) = output.take() {
        output.discard();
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
