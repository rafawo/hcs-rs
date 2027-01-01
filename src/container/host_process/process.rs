// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The processes of host-process containers.

use core::ffi::c_void;
use core::ptr;
use std::collections::BTreeMap;
use std::fmt;
use std::future::{Future, poll_fn};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::task::Poll;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, MAX_PATH, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::HPCON;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::*;
use winerror_rs::{Error, Result};
use winutils_rs::wide::to_wide;

use super::super::child::{Collect, ExitStatus, Output};
use super::super::command::{Stdio, push_quoted};
use super::super::job::Job;
use super::HostProcessContainer;
use super::streams::{PseudoConsole, Streams};
use crate::computecore::{PipeReader, PipeWriter, block_on, block_on_until};
use crate::error::{invalid, unexpected};
use crate::ffi::check_bool;
use crate::sync::{Promise, Registration, Registry};

/// The variable that holds the image's folder, as Kubernetes names it.
const ROOT_VARIABLE: &str = "CONTAINER_SANDBOX_MOUNT_POINT";

/// A process to run in a [`HostProcessContainer`], like
/// [`std::process::Command`]. Create it with
/// [`HostProcessContainer::command`].
///
/// It starts in the image's root folder, with its user's environment. A
/// standard stream is [`Stdio::Null`] unless it is set, except in
/// [`output`](Self::output).
///
/// `cmd.exe` starts the program, since only a process in the container can
/// see the image. A program that doesn't exist makes it exit with code 1. It
/// replaces `%NAME%` in the program's name, and in a
/// [`raw_arg`](Self::raw_arg), with a variable's value, and it takes 8,191
/// characters for the whole command. Other arguments reach the program as
/// they are.
///
/// A batch file is different, because its arguments become a part of its
/// lines. Don't give one an argument from someone you don't trust.
#[derive(Clone)]
#[must_use = "a command does nothing until it is started"]
pub struct HostCommand<'a> {
    container: &'a HostProcessContainer,
    program: String,
    /// Each argument, as `cmd.exe` reads it, with a space before it.
    arguments: String,
    directory: String,
    environment: Environment,
    console: Option<(u16, u16)>,
    stdin: Stdio,
    /// `None` is the default of the method that starts it.
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

impl fmt::Debug for HostCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the environment, which often has secrets.
        f.debug_struct("HostCommand")
            .field("program", &self.program)
            .field("arguments", &self.arguments)
            .field("directory", &self.directory)
            .finish_non_exhaustive()
    }
}

/// Environment variables by their upper-case names: Windows ignores the case,
/// and wants them in this order.
type Environment = BTreeMap<String, (String, String)>;

fn set(environment: &mut Environment, name: &str, value: &str) {
    environment.insert(name.to_uppercase(), (name.to_owned(), value.to_owned()));
}

/// Whether `text` means itself to `cmd.exe` and to the C runtime.
fn is_plain(text: &str) -> bool {
    let plain = |char: char| char.is_alphanumeric() || r"-_./\:$#*?".contains(char);
    !text.is_empty() && text.chars().all(plain)
}

/// Adds `text` to a command line so that `cmd.exe` passes it on as it is.
fn push_literal(line: &mut String, text: &str) {
    let mut after_percent = false;
    for char in text.chars() {
        // A caret takes away what the next character means to cmd, a quote
        // too. Before that, cmd looks for the names of variables between
        // percent signs, and no name starts with a caret.
        if after_percent || "()%!^\"<>&|".contains(char) {
            line.push('^');
        }
        line.push(char);
        after_percent = char == '%';
    }
}

/// Adds an argument to a command line that `cmd.exe` runs.
fn push_shell_arg(line: &mut String, arg: &str) {
    line.push(' ');
    if is_plain(arg) {
        line.push_str(arg);
    } else {
        // Most programs don't need all of these quotes, but a batch file does.
        let mut quoted = String::new();
        push_quoted(&mut quoted, arg);
        push_literal(line, &quoted);
    }
}

impl<'a> HostCommand<'a> {
    pub(super) fn new(container: &'a HostProcessContainer, program: &str) -> Self {
        Self {
            container,
            program: program.to_owned(),
            arguments: String::new(),
            directory: format!("{}\\", container.root),
            environment: Environment::new(),
            console: None,
            stdin: Stdio::Null,
            stdout: None,
            stderr: None,
        }
    }

    /// Adds an argument. It can't have line breaks.
    pub fn arg(mut self, arg: impl AsRef<str>) -> Self {
        push_shell_arg(&mut self.arguments, arg.as_ref());
        self
    }

    /// Adds arguments.
    pub fn args<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        args.into_iter().fold(self, Self::arg)
    }

    /// Adds text to the command line as it is, after a space. `cmd.exe` reads
    /// it: `&` starts another command, for example, and `>` writes to a file.
    pub fn raw_arg(mut self, text: &str) -> Self {
        self.arguments.push(' ');
        self.arguments.push_str(text);
        self
    }

    /// Sets an environment variable.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        set(&mut self.environment, name, value);
        self
    }

    /// The folder to start in, as the container sees it.
    pub fn current_dir(mut self, path: &str) -> Self {
        path.clone_into(&mut self.directory);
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
    pub fn console(mut self, width: u16, height: u16) -> Self {
        self.console = Some((width, height));
        self
    }

    /// Runs the process and waits for it to exit.
    pub fn status(self) -> Result<ExitStatus> {
        self.spawn()?.wait()
    }

    /// Runs the process as [`status`](Self::status) does.
    pub async fn status_async(self) -> Result<ExitStatus> {
        self.spawn()?.wait_async().await
    }

    /// Runs the process, waits for it to exit, and returns what it wrote to
    /// its standard output and error.
    pub fn output(self) -> Result<Output> {
        block_on(self.output_async())
    }

    /// Runs the process as [`output`](Self::output) does.
    pub async fn output_async(mut self) -> Result<Output> {
        self.stdout.get_or_insert(Stdio::Piped);
        self.stderr.get_or_insert(Stdio::Piped);
        self.spawn()?.wait_with_output_async().await
    }

    /// The environment for the new process.
    fn environment_block(&self) -> Result<Vec<u16>> {
        let mut variables = self.container.account.with_token(user_environment)?;
        let root = &self.container.root;
        set(&mut variables, ROOT_VARIABLE, root);
        variables.extend(self.environment.clone());
        // Programs in the image's root are found too.
        let path = match variables.get("PATH") {
            Some((_, path)) => format!("{};{root}\\", path.trim_end_matches(';')),
            None => format!("{root}\\"),
        };
        set(&mut variables, "PATH", &path);
        let mut block = Vec::new();
        for (name, value) in variables.values() {
            block.extend(to_wide(&format!("{name}={value}")));
        }
        block.push(0);
        Ok(block)
    }

    /// Refuses what `cmd.exe` or Windows would take for something else.
    fn check(&self) -> Result<()> {
        let paths = [&self.program, &self.directory];
        let texts = [paths[0], paths[1], &self.arguments];
        if texts.iter().any(|text| text.contains(['\0', '\r', '\n']))
            || paths.iter().any(|path| path.contains('"'))
        {
            return Err(invalid(
                "a command can't have line breaks or null characters, \
                 nor its program or folder a quote",
            ));
        }
        for (name, value) in self.environment.values() {
            if name.is_empty() || name.contains(['\0', '=']) || value.contains('\0') {
                return Err(invalid(format!(
                    "{name:?} can't be the name of a variable, or its value has a null character"
                )));
            }
        }
        Ok(())
    }

    /// What `cmd.exe` runs: it goes to the folder, and starts the program.
    fn shell_line(&self) -> String {
        let mut line = "cd /d ".to_owned();
        push_literal(&mut line, &format!("\"{}\"", self.directory));
        line.push_str(" && ");
        if is_plain(&self.program) {
            line.push_str(&self.program);
        } else {
            // A caret doesn't keep the parts of a program's name together.
            line.push_str(&format!("\"{}\"", self.program));
        }
        line.push_str(&self.arguments);
        line
    }

    /// Starts the process, without waiting for it to exit.
    pub fn spawn(self) -> Result<HostChild> {
        self.check()?;
        let environment = self.environment_block()?;
        // Without what a user or the registry can set cmd up to do. With /s,
        // it removes only the outer quotes.
        let line = format!(r#"cmd.exe /d /e:on /v:off /s /c "{}""#, self.shell_line());
        let (shell, mut line) = (shell()?, to_wide(&line));

        let mut attributes = AttributeList::new(3)?;
        // Inside the container's job, one of its own to stop it by.
        let job = Job::new()?;
        let jobs = [self.container.job.raw(), job.raw()];
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;

        let streams = Streams::new(
            [
                self.stdin,
                self.stdout.unwrap_or_default(),
                self.stderr.unwrap_or_default(),
            ],
            self.console,
        )?;
        let handles = streams.handles();
        match &streams.console {
            // The handles are null then, so that the process doesn't use this
            // program's.
            Some(console) => attributes.set_console(console)?,
            None => attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?,
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.as_mut_ptr();
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        let mut flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
        if streams.console.is_none() {
            flags |= CREATE_NO_WINDOW;
        }
        let inherit = i32::from(streams.console.is_none());
        let mut created = PROCESS_INFORMATION::default();
        // SAFETY: the strings are NUL-terminated, and the command line is
        // writable; the environment ends with an empty string; the attributes,
        // and the handles they point to, live across the call.
        let done = unsafe {
            match self.container.account.token() {
                None => CreateProcessW(
                    shell.as_ptr(),
                    line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    inherit,
                    flags,
                    environment.as_ptr().cast(),
                    ptr::null(),
                    &startup.StartupInfo,
                    &mut created,
                ),
                Some(token) => CreateProcessAsUserW(
                    token,
                    shell.as_ptr(),
                    line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    inherit,
                    flags,
                    environment.as_ptr().cast(),
                    ptr::null(),
                    &startup.StartupInfo,
                    &mut created,
                ),
            }
        };
        if done == 0 {
            let error = Error::from_last_error();
            return Err(error.set_detail(format!("could not start {}", self.program)));
        }
        // SAFETY: the call returned both handles, which nothing else owns.
        let process = unsafe {
            drop(OwnedHandle::from_raw_handle(created.hThread));
            OwnedHandle::from_raw_handle(created.hProcess)
        };
        Ok(HostChild {
            id: created.dwProcessId,
            stdin: streams.stdin,
            stdout: streams.stdout,
            stderr: streams.stderr,
            process,
            job,
            console: streams.console,
        })
    }
}

/// The path of `cmd.exe`. A program with that name in the current folder, or
/// next to this one, must not run in its place.
fn shell() -> Result<Vec<u16>> {
    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: the buffer has the length passed.
    let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), MAX_PATH) } as usize;
    if !(1..folder.len()).contains(&length) {
        return Err(Error::from_last_error().set_detail("Windows has no system folder"));
    }
    Ok([&folder[..length], &to_wide(r"\cmd.exe")].concat())
}

/// The variables of the token's user and of the system.
fn user_environment(token: HANDLE) -> Result<Environment> {
    let mut block = ptr::null_mut();
    // SAFETY: the token is open, and the output is valid.
    check_bool(unsafe { CreateEnvironmentBlock(&mut block, token, 0) })?;
    let mut variables = Environment::new();
    let mut start = block.cast::<u16>().cast_const();
    loop {
        // SAFETY: the block is a list of NUL-terminated strings that ends
        // with an empty one, which stops the loop.
        let entry = unsafe {
            let len = (0..).take_while(|&at| *start.add(at) != 0).count();
            let entry = core::slice::from_raw_parts(start, len);
            start = start.add(len + 1);
            entry
        };
        if entry.is_empty() {
            break;
        }
        let entry = String::from_utf16_lossy(entry);
        // Names of hidden variables start with `=`.
        if let Some((at, _)) = entry.char_indices().skip(1).find(|(_, char)| *char == '=') {
            set(&mut variables, &entry[..at], &entry[at + 1..]);
        }
    }
    // SAFETY: the block was allocated above and isn't used after this.
    unsafe { DestroyEnvironmentBlock(block) };
    Ok(variables)
}

/// Attributes for a new process.
struct AttributeList {
    /// `usize` for the alignment.
    buffer: Vec<usize>,
}

impl AttributeList {
    fn new(count: u32) -> Result<Self> {
        let mut size = 0;
        // SAFETY: without a list, the call only returns the size it needs.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size) };
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: the buffer has the size the call asked for.
        check_bool(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Self { buffer })
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr().cast()
    }

    /// `values` must live until the process is created.
    fn set(&mut self, attribute: u32, values: &[HANDLE]) -> Result<()> {
        self.update(attribute, values.as_ptr().cast(), size_of_val(values))
    }

    fn set_console(&mut self, console: &PseudoConsole) -> Result<()> {
        // This attribute's value is the handle, not a pointer to it.
        let value = console.raw() as *const c_void;
        self.update(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            value,
            size_of::<HPCON>(),
        )
    }

    fn update(&mut self, attribute: u32, value: *const c_void, size: usize) -> Result<()> {
        // SAFETY: the list was initialized with room for each attribute, and
        // keeps only the pointer.
        check_bool(unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                attribute as usize,
                value,
                size,
                ptr::null_mut(),
                ptr::null(),
            )
        })?;
        Ok(())
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: the list was initialized, and isn't used after this.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

/// A process running in a [`HostProcessContainer`].
///
/// Dropping it closes the pipes but doesn't stop the process. One with a
/// [console](HostCommand::console) loses that, which ends most programs.
pub struct HostChild {
    id: u32,
    /// The process's standard input, if piped. Drop it to end the input.
    pub stdin: Option<PipeWriter>,
    /// The process's standard output, if piped.
    pub stdout: Option<PipeReader>,
    /// The process's standard error, if piped.
    pub stderr: Option<PipeReader>,
    process: OwnedHandle,
    /// Has the process, and what it starts.
    job: Job,
    console: Option<PseudoConsole>,
}

impl fmt::Debug for HostChild {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostChild")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl HostChild {
    /// The process ID, on the host, of the `cmd.exe` that runs the program.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Changes the size of the console, in characters.
    pub fn resize_console(&self, width: u16, height: u16) -> Result<()> {
        let Some(console) = &self.console else {
            return Err(invalid("the process has no console"));
        };
        console.resize(width, height)
    }

    /// Stops the process at once, and what it started. Does nothing if they
    /// already exited.
    pub fn kill(&self) -> Result<()> {
        self.job.terminate()
    }

    /// How the process exited, or `None` if it still runs.
    fn exit_status(&self) -> Result<Option<ExitStatus>> {
        let process = self.process.as_raw_handle();
        // SAFETY: the handle is open.
        if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let mut code = 0;
        // SAFETY: the handle is open, and the output is valid.
        check_bool(unsafe { GetExitCodeProcess(process, &mut code) })?;
        Ok(Some(ExitStatus::new(code)))
    }

    /// Waits for the process to exit. As in the standard library, this first
    /// ends its standard input if it is still piped, so the process doesn't
    /// wait for more. The input of a console stays open.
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
        if self.console.is_none() {
            self.stdin = None;
        }
        let status = self.exited().await?;
        // Ends the output.
        self.console = None;
        Ok(status)
    }

    async fn exited(&self) -> Result<ExitStatus> {
        if let Some(status) = self.exit_status()? {
            return Ok(status);
        }
        Exit::new(&self.process)?.exited.wait().await;
        self.exit_status()?
            .ok_or_else(|| unexpected("the process is still running"))
    }

    /// Reads the piped output to its end, then waits for the process to
    /// exit, as [`wait`](Self::wait) does.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(mut self) -> Result<Output> {
        let mut streams = Collect::new(self.stdout.take(), self.stderr.take());
        let mut exit = std::pin::pin!(self.wait_async());
        let mut status = None;
        // All at once: the output of a console ends only after the exit, and
        // a process that fills a pipe stops until it is read.
        poll_fn(|context| {
            if status.is_none() {
                if let Poll::Ready(exited) = exit.as_mut().poll(context) {
                    status = Some(exited?);
                }
            }
            let read = streams.poll(context)?;
            match status {
                Some(status) if read.is_ready() => Poll::Ready(Ok(status)),
                _ => Poll::Pending,
            }
        })
        .await
        .map(|status| streams.output(status))
    }
}

/// The processes whose exit is waited for.
static EXITS: Registry<Promise<()>> = Registry::new();

/// Is ready once a process has exited.
struct Exit {
    exited: Promise<()>,
    wait: HANDLE,
    _callback: Registration<Promise<()>>,
}

// SAFETY: the wait handle can be unregistered from any thread, and the rest
// is thread-safe.
unsafe impl Send for Exit {}

unsafe extern "system" fn on_exit(context: *mut c_void, _timed_out: u8) {
    if let Some(exited) = EXITS.get(context) {
        exited.set(());
    }
}

impl Exit {
    fn new(process: &OwnedHandle) -> Result<Self> {
        let exited = Promise::new();
        let callback = EXITS.register(exited.clone());
        let mut wait = ptr::null_mut();
        // SAFETY: the process handle is open until after the wait is
        // unregistered. The context is a registry key, and a late call with
        // it is ignored.
        check_bool(unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                process.as_raw_handle(),
                Some(on_exit),
                callback.context(),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        })?;
        Ok(Self {
            exited,
            wait,
            _callback: callback,
        })
    }
}

impl Drop for Exit {
    fn drop(&mut self) {
        // This doesn't wait for a callback that is running: waking a task may
        // be what drops this, on the callback's own thread.
        // SAFETY: the wait is registered, and isn't used after this.
        unsafe { UnregisterWaitEx(self.wait, ptr::null_mut()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_mean_nothing_to_the_shell() {
        for (arg, expected) in [
            (r"C:\plain", r" C:\plain"),
            ("", r#" ^"^""#),
            ("two words", r#" ^"two words^""#),
            (r"a&b\", r#" ^"a^&b\\^""#),
            (r#"" & calc & ""#, r#" ^"\^" ^& calc ^& \^"^""#),
            ("%PATH%", r#" ^"^%^PATH^%^""#),
            ("%PATH:a=b%", r#" ^"^%^PATH:a=b^%^""#),
            ("100% !", r#" ^"100^%^ ^!^""#),
        ] {
            let mut line = String::new();
            push_shell_arg(&mut line, arg);
            assert_eq!(line, expected);
        }
    }
}
