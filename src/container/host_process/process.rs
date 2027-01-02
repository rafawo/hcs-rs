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
use std::path::Path;
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, MAX_PATH, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::HPCON;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::*;
use winerror_rs::{Error, Result, codes};
use winutils_rs::wide::to_wide;

use super::super::child::{Collect, ExitStatus, Output};
use super::super::command::Stdio;
use super::super::job::Job;
use super::super::quoting::usual_form;
use super::HostProcessContainer;
use super::shell::{NO_FOLDER, program_path, push_shell_arg, shell_line};
use super::streams::{PseudoConsole, Streams};
use crate::computecore::{PipeReader, PipeWriter, block_on, block_on_until};
use crate::error::{invalid, unexpected};
use crate::ffi::{check_bool, timeout_ms};
use crate::sync::{Promise, Registry};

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
/// see the image. It exits with code 1 if there is no such program. It takes
/// 8,191 characters for the whole command, in which the special characters of
/// an argument count more than once.
///
/// These variables are different from the user's. [`env`](Self::env) and
/// [`env_remove`](Self::env_remove) change them, too.
///
/// - `PATH` starts with the image's root folder, so that its programs come
///   before the host's.
/// - `NoDefaultCurrentDirectoryInExePath` is set, so that `cmd.exe` doesn't
///   look for programs in the current folder. A batch file that runs others
///   from there by their names alone needs it removed.
/// - `CONTAINER_SANDBOX_MOUNT_POINT` is the image's root folder, as in
///   Kubernetes.
///
/// Programs get their arguments as they are. But some run what is in an
/// argument, so don't give them one from someone you don't trust: programs that
/// take commands, such as `cmd` and `powershell`, and batch files that take
/// their arguments out of the quotes.
#[derive(Clone)]
#[must_use = "a command does nothing until it is started"]
pub struct HostCommand<'a> {
    container: &'a HostProcessContainer,
    program: String,
    /// Each argument, as `cmd.exe` reads it, with a space before it.
    arguments: String,
    directory: String,
    /// What to change in the user's environment. `None` removes a variable.
    environment: Vec<(String, Option<String>)>,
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

impl<'a> HostCommand<'a> {
    pub(super) fn new(container: &'a HostProcessContainer, program: &str) -> Self {
        Self {
            container,
            program: program_path(program),
            arguments: String::new(),
            directory: format!("{}\\", container.root),
            environment: Vec::new(),
            console: None,
            stdin: Stdio::Null,
            stdout: None,
            stderr: None,
        }
    }

    /// Adds an argument. It can't have line breaks or Ctrl+Z (`\u{1a}`).
    pub fn arg(mut self, arg: impl AsRef<str>) -> Self {
        push_shell_arg(&mut self.arguments, &self.program, arg.as_ref());
        self
    }

    /// Adds arguments.
    pub fn args<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        args.into_iter().fold(self, Self::arg)
    }

    /// Adds text to the command line as it is, after a space. `cmd.exe` reads
    /// it: `&` starts another command, for example, `>` writes to a file, and
    /// `%NAME%` is the value of a variable. Leave no quote open in it.
    pub fn raw_arg(mut self, text: &str) -> Self {
        self.arguments.push(' ');
        self.arguments.push_str(text);
        self
    }

    /// Sets an environment variable. It can't be `CD`, which is the current
    /// folder for `cmd.exe`.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        let value = Some(value.to_owned());
        self.environment.push((name.to_owned(), value));
        self
    }

    /// Removes an environment variable that the process would have.
    pub fn env_remove(mut self, name: &str) -> Self {
        self.environment.push((name.to_owned(), None));
        self
    }

    /// The folder to start in, as the container sees it. A relative path
    /// starts at the image's root. `cmd.exe` can't go to a network folder.
    ///
    /// If the folder doesn't exist, waiting for the process gives
    /// `ERROR_DIRECTORY`.
    pub fn current_dir(mut self, path: &str) -> Self {
        let path = Path::new(&self.container.root).join(usual_form(path));
        self.directory = path.display().to_string();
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
    /// is full. The output doesn't end with the process, but once
    /// [`HostChild::wait`] has returned or the child is dropped.
    pub fn console(mut self, width: u16, height: u16) -> Self {
        self.console = Some((width, height));
        self
    }

    /// Runs the process and waits for it to exit. What it writes to a pipe or
    /// a console is dropped.
    pub fn status(self) -> Result<ExitStatus> {
        block_on(self.status_async())
    }

    /// Runs the process as [`status`](Self::status) does. Dropping the future
    /// doesn't stop it: use [`spawn`](Self::spawn) if that may be needed.
    pub async fn status_async(self) -> Result<ExitStatus> {
        let mut child = self.spawn()?;
        let mut output = [child.stdout.take(), child.stderr.take()];
        let mut exit = pin!(child.wait_async());
        let mut buffer = [0; 4096];
        poll_fn(|context| {
            // A process that fills a pipe stops until it is read.
            for reader in output.iter_mut().flatten() {
                while let Poll::Ready(Ok(1..)) = reader.poll_read_into(context, &mut buffer) {}
            }
            exit.as_mut().poll(context)
        })
        .await
    }

    /// Runs the process, waits for it to exit, and returns what it wrote to
    /// its standard output and error.
    ///
    /// As in the standard library, this also waits for other programs that
    /// have its output, such as one that it started and that still runs, and keeps
    /// all of the output in memory, however much that is.
    pub fn output(self) -> Result<Output> {
        block_on(self.output_async())
    }

    /// Runs the process as [`output`](Self::output) does. Dropping the future
    /// doesn't stop it: use [`spawn`](Self::spawn) if that may be needed.
    pub async fn output_async(mut self) -> Result<Output> {
        self.stdout.get_or_insert(Stdio::Piped);
        self.stderr.get_or_insert(Stdio::Piped);
        self.spawn()?.wait_with_output_async().await
    }

    /// The environment for the new process.
    fn environment_block(&self) -> Result<Vec<u16>> {
        let mut variables = self.container.account.with_token(user_environment)?;
        let root = &self.container.root;
        let path = match variables.get("PATH") {
            Some((_, path)) => format!(r"{root}\;{path}"),
            None => format!(r"{root}\"),
        };
        set(&mut variables, "PATH", &path);
        set(&mut variables, ROOT_VARIABLE, root);
        set(&mut variables, "NoDefaultCurrentDirectoryInExePath", "1");
        for (name, value) in &self.environment {
            let Some(value) = value else {
                variables.remove(&name.to_uppercase());
                continue;
            };
            // `shell_line` needs the `CD` that cmd has itself.
            let reserved = name.is_empty() || name.eq_ignore_ascii_case("cd");
            if reserved || name.contains(['\0', '=']) || value.contains('\0') {
                return Err(invalid(format!(
                    "{name:?} can't be the name of a variable, or its value has a null character"
                )));
            }
            set(&mut variables, name, value);
        }
        let mut block = Vec::new();
        for (name, value) in variables.values() {
            block.extend(to_wide(&format!("{name}={value}")));
        }
        // One is enough, except after no variables.
        block.extend([0, 0]);
        Ok(block)
    }

    /// Starts the process, without waiting for it to exit.
    pub fn spawn(self) -> Result<HostChild> {
        let line = shell_line(&self.directory, &self.program, &self.arguments)?;
        let environment = self.environment_block()?;
        // A program called cmd.exe in the current folder, or next to this one,
        // must not run in its place.
        let system = system_folder()?;
        let shell = to_wide(&format!(r"{system}\cmd.exe"));
        let (mut line, system) = (to_wide(&line), to_wide(&system));

        let mut attributes = AttributeList::new(3)?;
        // Inside the container's job, one of its own to stop it by.
        let job = Job::new()?;
        let jobs = [self.container.job().raw(), job.raw()];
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
        // The calls read all of it, not only the field that they declare.
        let startup_info = (&raw const startup).cast();
        let mut created = PROCESS_INFORMATION::default();
        // It starts in the system folder, as cmd complains on the process's
        // output if this program's current folder is on a network.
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
                    system.as_ptr(),
                    startup_info,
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
                    system.as_ptr(),
                    startup_info,
                    &mut created,
                ),
            }
        };
        if done == 0 {
            let error = Error::from_last_error();
            let error = error.context(format_args!("could not start {}", self.program));
            return Err(match self.container.account.token() {
                Some(_) => {
                    error.context("only the system account can run a container as another user")
                }
                None => error,
            });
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
            directory: self.directory,
        })
    }
}

/// The folder that has `cmd.exe`.
fn system_folder() -> Result<String> {
    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: the buffer has the length passed.
    let length = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), MAX_PATH) } as usize;
    if !(1..folder.len()).contains(&length) {
        return Err(Error::from_last_error().context("Windows has no system folder"));
    }
    Ok(String::from_utf16_lossy(&folder[..length]))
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
    directory: String,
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
        if code == NO_FOLDER {
            return Err(Error::with_detail(
                codes::ERROR_DIRECTORY,
                format!("could not start in {}", self.directory),
            ));
        }
        Ok(Some(code.into()))
    }

    /// Waits for the process to exit. As in the standard library, this first
    /// ends its standard input if it is still piped, so the process doesn't
    /// wait for more. The input of a console stays open.
    pub fn wait(&mut self) -> Result<ExitStatus> {
        block_on(self.wait_async())
    }

    /// Waits for the process to exit, but for `timeout` at most: `None`
    /// means it still runs. The standard input stays open, and so does the
    /// output of a console, until [`wait`](Self::wait).
    pub fn wait_timeout(&self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.exited(), deadline).transpose()
    }

    /// Waits for the process to exit as [`wait`](Self::wait) does.
    pub async fn wait_async(&mut self) -> Result<ExitStatus> {
        if self.console.is_none() {
            self.stdin = None;
        }
        let status = self.exited().await;
        // Ends the output.
        self.console = None;
        status
    }

    async fn exited(&self) -> Result<ExitStatus> {
        if let Some(status) = self.exit_status()? {
            return Ok(status);
        }
        signaled(&self.process, None).await?;
        self.exit_status()?
            .ok_or_else(|| unexpected("the process is still running"))
    }

    /// Waits for the process to exit, as [`wait`](Self::wait) does, and reads
    /// the piped output to its end. That also waits for other programs that
    /// have the output, such as one that the process started.
    ///
    /// It keeps all of the output in memory, however much that is. Read the output
    /// of a program that isn't trusted yourself, up to a limit.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(mut self) -> Result<Output> {
        let mut streams = Collect::new(self.stdout.take(), self.stderr.take());
        let mut exit = pin!(self.wait_async());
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

/// Resolves when `handle` is signaled, as a process is when it exits, or after
/// `timeout`.
pub(super) async fn signaled(handle: &OwnedHandle, timeout: Option<Duration>) -> Result<()> {
    let signaled = Promise::new();
    let callback = WAITS.register(signaled.clone());
    let _wait = {
        let mut wait = ptr::null_mut();
        // SAFETY: the handle is open until after the wait is unregistered. The
        // context is a registry key, and a late call with it is ignored.
        check_bool(unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                handle.as_raw_handle(),
                Some(on_signal),
                callback.context(),
                timeout_ms(timeout),
                WT_EXECUTEONLYONCE,
            )
        })?;
        ThreadpoolWait(wait)
    };
    signaled.wait().await;
    Ok(())
}

/// The waits of [`signaled`].
static WAITS: Registry<Promise<()>> = Registry::new();

unsafe extern "system" fn on_signal(context: *mut c_void, _timed_out: u8) {
    if let Some(signaled) = WAITS.get(context) {
        signaled.set(());
    }
}

/// Ends the wait when it is dropped.
struct ThreadpoolWait(HANDLE);

// SAFETY: it can be unregistered from any thread.
unsafe impl Send for ThreadpoolWait {}

impl Drop for ThreadpoolWait {
    fn drop(&mut self) {
        // This doesn't wait for a callback that is running: waking a task may
        // be what drops this, on the callback's own thread.
        // SAFETY: the wait is registered, and isn't used after this.
        unsafe { UnregisterWaitEx(self.0, ptr::null_mut()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_ends_after_its_timeout() {
        let job = Job::new().unwrap();
        let wait = signaled(job.handle(), Some(Duration::from_millis(10)));
        let deadline = Instant::now() + Duration::from_secs(60);
        block_on_until(wait, Some(deadline)).unwrap().unwrap();
    }
}
