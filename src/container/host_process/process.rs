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
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::*;
use winerror_rs::{Error, HResult, Result, codes};
use winutils_rs::guid::Guid;
use winutils_rs::wide::to_wide;

use super::super::command::{Collect, ExitStatus, Output, Stdio, push_arg};
use super::HostProcessContainer;
use crate::computecore::{PipeReader, PipeWriter, block_on, block_on_until};
use crate::ffi::{WideArg, check};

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
/// see the image. So `%NAME%` in an argument is replaced with the variable's
/// value, and a program that doesn't exist makes `cmd.exe` exit with code 1.
#[derive(Debug, Clone)]
#[must_use = "a command does nothing until it is started"]
pub struct HostCommand<'a> {
    container: &'a HostProcessContainer,
    line: String,
    directory: String,
    environment: BTreeMap<String, String>,
    console: Option<(u16, u16)>,
    stdin: Stdio,
    /// `None` is the default of the method that starts it.
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

/// Adds `arg` to a command line that `cmd.exe` runs.
fn push_shell_arg(line: &mut String, arg: &str) {
    let special = |char| "&|<>()^,;=!'`+[]{}~@".contains(char);
    if arg.contains(special) && !arg.contains([' ', '\t', '"']) {
        // Quotes make these ordinary characters.
        let slashes = arg.len() - arg.trim_end_matches('\\').len();
        if !line.is_empty() {
            line.push(' ');
        }
        line.push('"');
        line.push_str(arg);
        line.extend(std::iter::repeat_n('\\', slashes));
        line.push('"');
    } else {
        push_arg(line, arg);
    }
}

impl<'a> HostCommand<'a> {
    pub(super) fn new(container: &'a HostProcessContainer, program: &str) -> Self {
        let mut line = String::new();
        push_shell_arg(&mut line, program);
        Self {
            container,
            line,
            directory: format!("{}\\", container.root),
            environment: BTreeMap::new(),
            console: None,
            stdin: Stdio::Null,
            stdout: None,
            stderr: None,
        }
    }

    /// Adds an argument, quoted if needed.
    pub fn arg(mut self, arg: impl AsRef<str>) -> Self {
        push_shell_arg(&mut self.line, arg.as_ref());
        self
    }

    /// Adds arguments, each quoted if needed.
    pub fn args<S: AsRef<str>>(self, args: impl IntoIterator<Item = S>) -> Self {
        args.into_iter().fold(self, Self::arg)
    }

    /// Adds text to the command line as it is, after a space.
    pub fn raw_arg(mut self, text: &str) -> Self {
        self.line.push(' ');
        self.line.push_str(text);
        self
    }

    /// Sets an environment variable.
    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.environment.insert(name.to_owned(), value.to_owned());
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
        let mut set = |name: &str, value: &str| {
            variables.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
            variables.push((name.to_owned(), value.to_owned()));
        };
        set(ROOT_VARIABLE, &self.container.root);
        for (name, value) in &self.environment {
            set(name, value);
        }
        // Programs in the image's root are found too.
        match variables
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        {
            Some((_, path)) => {
                *path = format!("{};{}\\", path.trim_end_matches(';'), self.container.root);
            }
            None => variables.push(("PATH".to_owned(), format!("{}\\", self.container.root))),
        }
        variables.sort_by_key(|(name, _)| name.to_uppercase());
        let mut block = Vec::new();
        for (name, value) in variables {
            block.extend(to_wide(&format!("{name}={value}")));
        }
        block.push(0);
        Ok(block)
    }

    /// Starts the process, without waiting for it to exit.
    pub fn spawn(self) -> Result<HostChild> {
        if self.line.contains('\0') || self.directory.contains(['\0', '"']) {
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                "the command or its folder has a character that can't be used",
            ));
        }
        let environment = self.environment_block()?;
        // With /s, cmd removes only the outer quotes.
        let line = format!(
            r#"cmd.exe /d /s /c "cd /d "{}" && {}""#,
            self.directory, self.line
        );
        let mut line = to_wide(&line);

        let mut attributes = AttributeList::new(3)?;
        let job = [self.container.job.raw()];
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job)?;

        let (mut stdin, mut stdout, mut stderr) = (None, None, None);
        let mut console = None;
        // The process's ends of the pipes, open until it has started.
        let mut ends: Vec<OwnedHandle> = Vec::new();
        let mut handles: [HANDLE; 3] = [ptr::null_mut(); 3];
        if let Some((width, height)) = self.console {
            let (ours, input) = pipe(Direction::ToProcess, false)?;
            stdin = Some(PipeWriter::from(ours));
            let (ours, output) = pipe(Direction::FromProcess, false)?;
            stdout = Some(PipeReader::from(ours));
            console = Some(PseudoConsole::new(width, height, &input, &output)?);
        } else {
            for (index, stdio) in [
                self.stdin,
                self.stdout.unwrap_or_default(),
                self.stderr.unwrap_or_default(),
            ]
            .into_iter()
            .enumerate()
            {
                let end = match (stdio, index) {
                    (Stdio::Null, _) => null_device()?,
                    (Stdio::Piped, 0) => {
                        let (ours, end) = pipe(Direction::ToProcess, true)?;
                        stdin = Some(PipeWriter::from(ours));
                        end
                    }
                    (Stdio::Piped, _) => {
                        let (ours, end) = pipe(Direction::FromProcess, true)?;
                        let reader = Some(PipeReader::from(ours));
                        if index == 1 {
                            stdout = reader;
                        } else {
                            stderr = reader;
                        }
                        end
                    }
                };
                handles[index] = end.as_raw_handle();
                ends.push(end);
            }
            attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        }
        if let Some(console) = &console {
            attributes.set_console(console)?;
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.as_mut_ptr();
        // With a console the handles are null, so that the process doesn't
        // use this program's.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        let mut flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
        if console.is_none() {
            flags |= CREATE_NO_WINDOW;
        }
        let inherit = i32::from(console.is_none());
        let mut created = PROCESS_INFORMATION::default();
        // SAFETY: the command line is writable and NUL-terminated; the
        // environment ends with an empty string; the attributes, and the
        // handles they point to, live across the call.
        let done = unsafe {
            match self.container.account.token() {
                None => CreateProcessW(
                    ptr::null(),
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
                    ptr::null(),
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
            return Err(error.set_detail(format!("could not start {}", self.line)));
        }
        drop(ends);
        // SAFETY: the call returned both handles, which nothing else owns.
        let process = unsafe {
            drop(OwnedHandle::from_raw_handle(created.hThread));
            OwnedHandle::from_raw_handle(created.hProcess)
        };
        Ok(HostChild {
            id: created.dwProcessId,
            stdin,
            stdout,
            stderr,
            process,
            console,
        })
    }
}

/// The variables of the token's user and of the system.
fn user_environment(token: HANDLE) -> Result<Vec<(String, String)>> {
    let mut block = ptr::null_mut();
    // SAFETY: the token is open, and the output is valid.
    if unsafe { CreateEnvironmentBlock(&mut block, token, 0) } == 0 {
        return Err(Error::from_last_error());
    }
    let mut variables = Vec::new();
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
        if let Some(at) = entry.get(1..).and_then(|rest| rest.find('=')) {
            variables.push((entry[..=at].to_owned(), entry[at + 2..].to_owned()));
        }
    }
    // SAFETY: the block was allocated above and isn't used after this.
    unsafe { DestroyEnvironmentBlock(block) };
    Ok(variables)
}

fn file(path: &str, access: u32, inheritable: bool) -> Result<OwnedHandle> {
    let path_arg = WideArg::new(path);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: i32::from(inheritable),
    };
    // SAFETY: the path and the attributes live across the call.
    let handle = unsafe {
        CreateFileW(
            path_arg.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &attributes,
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::from_last_error().set_detail(format!("could not open {path}")));
    }
    // SAFETY: the handle is new, and nothing else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn null_device() -> Result<OwnedHandle> {
    file("NUL", GENERIC_READ | GENERIC_WRITE, true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    ToProcess,
    FromProcess,
}

/// A pipe: our end, for overlapped I/O, and the process's.
fn pipe(direction: Direction, inheritable: bool) -> Result<(OwnedHandle, OwnedHandle)> {
    let path = format!(r"\\.\pipe\hcs-rs-{}", Guid::new()?);
    let path_arg = WideArg::new(&path);
    let (ours, access) = match direction {
        Direction::ToProcess => (PIPE_ACCESS_OUTBOUND, GENERIC_READ),
        Direction::FromProcess => (PIPE_ACCESS_INBOUND, GENERIC_WRITE),
    };
    // SAFETY: the path lives across the call.
    let handle = unsafe {
        CreateNamedPipeW(
            path_arg.as_ptr(),
            ours | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 16,
            1 << 16,
            0,
            ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(Error::from_last_error());
    }
    // SAFETY: the handle is new, and nothing else owns it.
    let ours = unsafe { OwnedHandle::from_raw_handle(handle) };
    // Only one client can connect, and nobody else knows the name.
    let theirs = file(&path, access, inheritable)?;
    Ok((ours, theirs))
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
        let done = unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), count, 0, &mut size)
        };
        if done == 0 {
            return Err(Error::from_last_error());
        }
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
        let value = console.0 as *const c_void;
        self.update(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            value,
            size_of::<HPCON>(),
        )
    }

    fn update(&mut self, attribute: u32, value: *const c_void, size: usize) -> Result<()> {
        // SAFETY: the list was initialized with room for each attribute, and
        // keeps only the pointer.
        let done = unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                attribute as usize,
                value,
                size,
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if done == 0 {
            return Err(Error::from_last_error());
        }
        Ok(())
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: the list was initialized, and isn't used after this.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

struct PseudoConsole(HPCON);

fn size(width: u16, height: u16) -> COORD {
    let clamp = |size: u16| size.min(i16::MAX as u16) as i16;
    COORD {
        X: clamp(width),
        Y: clamp(height),
    }
}

impl PseudoConsole {
    fn new(width: u16, height: u16, input: &OwnedHandle, output: &OwnedHandle) -> Result<Self> {
        let mut console = 0;
        // SAFETY: both handles are open, and the console duplicates them.
        check(unsafe {
            CreatePseudoConsole(
                size(width, height),
                input.as_raw_handle(),
                output.as_raw_handle(),
                0,
                &mut console,
            )
        })?;
        Ok(Self(console))
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        let console = self.0;
        // Closing waits until all of the output is read, on versions before
        // Windows 11 24H2, and the reader may be on this thread.
        std::thread::spawn(move || {
            // SAFETY: the console is open, and nothing uses it after this.
            unsafe { ClosePseudoConsole(console) };
        });
    }
}

/// A process running in a [`HostProcessContainer`]. Dropping it closes the
/// pipes but doesn't stop the process.
pub struct HostChild {
    id: u32,
    /// The process's standard input, if piped. Drop it to end the input.
    pub stdin: Option<PipeWriter>,
    /// The process's standard output, if piped.
    pub stdout: Option<PipeReader>,
    /// The process's standard error, if piped.
    pub stderr: Option<PipeReader>,
    process: OwnedHandle,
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
            return Err(Error::with_detail(
                codes::E_INVALIDARG,
                "the process has no console",
            ));
        };
        // SAFETY: the console is open.
        check(unsafe { ResizePseudoConsole(console.0, size(width, height)) })
    }

    /// Stops `cmd.exe` at once, but not what it started: for that, use
    /// [`HostProcessContainer::terminate`]. Does nothing if it already
    /// exited.
    pub fn kill(&self) -> Result<()> {
        if self.exit_status()?.is_some() {
            return Ok(());
        }
        // SAFETY: the handle is open.
        if unsafe { TerminateProcess(self.process.as_raw_handle(), 1) } == 0 {
            let error = Error::from_last_error();
            // It may have exited in between.
            return match self.exit_status()? {
                Some(_) => Ok(()),
                None => Err(error),
            };
        }
        Ok(())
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
        if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
            return Err(Error::from_last_error());
        }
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
        Exit::new(&self.process)?.await;
        self.exit_status()?
            .ok_or_else(|| Error::with_detail(codes::E_UNEXPECTED, "the process is still running"))
    }

    /// Reads the piped output to its end, then waits for the process to
    /// exit, as [`wait`](Self::wait) does.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(mut self) -> Result<Output> {
        let mut stdout = Collect::new(self.stdout.take());
        let mut stderr = Collect::new(self.stderr.take());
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
            let read_error = |error: std::io::Error| {
                let code = error
                    .raw_os_error()
                    .map_or(codes::E_FAIL, |code| HResult::from_win32(code as u32));
                Error::with_detail(code, format!("could not read the output: {error}"))
            };
            let stdout = stdout.poll(context).map_err(read_error)?;
            let stderr = stderr.poll(context).map_err(read_error)?;
            match status {
                Some(status) if stdout.is_ready() && stderr.is_ready() => Poll::Ready(Ok(status)),
                _ => Poll::Pending,
            }
        })
        .await
        .map(|status| Output {
            status,
            stdout: stdout.data,
            stderr: stderr.data,
        })
    }
}

#[derive(Default)]
struct ExitState {
    exited: bool,
    waker: Option<Waker>,
}

/// Is ready once a process has exited.
struct Exit {
    /// The callback uses it until the wait is unregistered.
    state: Arc<Mutex<ExitState>>,
    wait: HANDLE,
}

// SAFETY: the wait handle can be unregistered from any thread, and the state is
// behind a mutex.
unsafe impl Send for Exit {}

unsafe extern "system" fn on_exit(context: *mut c_void, _timed_out: u8) {
    // SAFETY: the context is the state of an `Exit`, which waits for this
    // callback before it drops the state.
    let state = unsafe { &*context.cast::<Mutex<ExitState>>() };
    let waker = {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        state.exited = true;
        state.waker.take()
    };
    if let Some(waker) = waker {
        waker.wake();
    }
}

impl Exit {
    fn new(process: &OwnedHandle) -> Result<Self> {
        let state = Arc::<Mutex<ExitState>>::default();
        let mut wait = ptr::null_mut();
        // SAFETY: the process handle is open, and the state lives until the
        // wait is unregistered.
        let done = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                process.as_raw_handle(),
                Some(on_exit),
                Arc::as_ptr(&state).cast(),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        };
        if done == 0 {
            return Err(Error::from_last_error());
        }
        Ok(Self { state, wait })
    }
}

impl Future for Exit {
    type Output = ();

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.exited {
            return Poll::Ready(());
        }
        state.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

impl Drop for Exit {
    fn drop(&mut self) {
        // SAFETY: the wait is registered, and this waits until its callback
        // is done, so the state can go.
        unsafe { UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_shell() {
        for (arg, expected) in [
            ("plain", "plain"),
            ("a&b", r#""a&b""#),
            (r"a&b\", r#""a&b\\""#),
            ("two words", r#""two words""#),
            ("", r#""""#),
        ] {
            let mut line = String::new();
            push_shell_arg(&mut line, arg);
            assert_eq!(line, expected);
        }
    }
}
