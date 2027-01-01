// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`Child`]: a process running in a container, and how it ended.

use core::fmt;
use core::future::poll_fn;
use core::task::{Context, Poll};
use std::time::{Duration, Instant};

use winerror_rs::{Error, Result, codes};

use crate::computecore::{PipeReader, PipeWriter, Process, ProcessInfo, block_on, block_on_until};
use crate::error::{from_document, io_error, unexpected};
#[cfg(feature = "guest")]
use crate::guest::GuestProcess;
use crate::json::{from_json, to_json};
use crate::schema::process::{ConsoleSize, ModifyOperation, ProcessModifyRequest};
use crate::schema::responses::system::ProcessStatus;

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

    /// The exit code. For a Linux process that a signal ended, it is 128 plus
    /// the signal's number in a container, such as 137 after a
    /// [`kill`](Child::kill), and 0xffffffff in the VM itself.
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
    pub(super) fn from_system(process: Process, info: ProcessInfo) -> Self {
        Self {
            id: info.process_id,
            stdin: info.stdin,
            stdout: info.stdout,
            stderr: info.stderr,
            process: Running::System(process),
        }
    }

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
                stdin.finish_async().await?;
            }
            return Ok(());
        }
        drop(stdin);
        match &self.process {
            Running::System(process) => exiting(process.close_stdin_async().await),
            #[cfg(feature = "guest")]
            Running::Guest(_) => Ok(()),
        }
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
        let request = to_json(request);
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
    ///
    /// If its VM stops first, this fails, with `HCS_E_TERMINATED` for example.
    ///
    /// A process that a VM's agent runs without HCS, from a `GuestConnection`,
    /// may only count as exited once its piped output was read to its end. Read
    /// it, or call [`discard`](PipeReader::discard). Dropping
    /// [`stdout`](Self::stdout) and [`stderr`](Self::stderr) is enough for a
    /// Windows guest. In a Linux container the process then stops when it writes
    /// more, and its exit may never be reported.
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
        self.end_stdin().await?;
        self.exited().await
    }

    /// Ends the standard input before a wait, if it is still piped.
    async fn end_stdin(&mut self) -> Result<()> {
        #[cfg(feature = "guest")]
        if let Running::Guest(_) = self.process {
            // The process may exit without reading it, or only read it when its
            // output is read. So its end isn't waited for, and how the process
            // exited says more than an error here.
            if let Some(stdin) = self.stdin.take() {
                stdin.finish_detached();
            }
        }
        if self.stdin.is_some() {
            self.close_stdin_async().await?;
        }
        Ok(())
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
        ended(&process.wait_for_exit_async().await?)
    }

    /// Reads the piped output to its end, then waits for the process to
    /// exit, as [`wait`](Self::wait) does.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(mut self) -> Result<Output> {
        self.end_stdin().await?;
        let mut output = Collect::new(self.stdout.take(), self.stderr.take());
        poll_fn(|context| output.poll(context)).await?;
        let status = self.exited().await?;
        Ok(output.output(status))
    }
}

/// The output streams of a process, being read to their ends.
pub(super) struct Collect {
    /// `None` at the end.
    readers: [Option<PipeReader>; 2],
    data: [Vec<u8>; 2],
}

impl Collect {
    pub(super) fn new(stdout: Option<PipeReader>, stderr: Option<PipeReader>) -> Self {
        Self {
            readers: [stdout, stderr],
            data: Default::default(),
        }
    }

    /// Reads both at once: a process that fills one pipe stops until it is
    /// read.
    pub(super) fn poll(&mut self, context: &mut Context<'_>) -> Poll<Result<()>> {
        let mut buffer = [0; 4096];
        for (reader, data) in self.readers.iter_mut().zip(&mut self.data) {
            while let Some(open) = reader {
                match open.poll_read_into(context, &mut buffer) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(0)) => *reader = None,
                    Poll::Ready(Ok(len)) => data.extend_from_slice(&buffer[..len]),
                    Poll::Ready(Err(error)) => {
                        return Poll::Ready(Err(io_error(error, "could not read the output")));
                    }
                }
            }
        }
        if self.readers.iter().all(Option::is_none) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    pub(super) fn output(self, status: ExitStatus) -> Output {
        let [stdout, stderr] = self.data;
        Output {
            status,
            stdout,
            stderr,
        }
    }
}

/// How a process ended, from its last `document`.
fn ended(document: &str) -> Result<ExitStatus> {
    let status: ProcessStatus = from_json(document, "the exit status")?;
    // The exit code is 0 in these, as if the process had succeeded.
    if status.last_wait_result != 0 {
        return Err(Error::with_detail(
            from_document(status.last_wait_result),
            "HCS lost the process, whose VM may have stopped",
        ));
    }
    if !status.exited {
        return Err(unexpected("the process is still running"));
    }
    Ok(ExitStatus::new(status.exit_code))
}

/// A request to a process that has already exited is fine. While it exits, HCS
/// may find neither the process nor its input.
fn exiting(result: Result<()>) -> Result<()> {
    let gone = [codes::HCS_E_PROCESS_ALREADY_STOPPED, codes::ERROR_NOT_FOUND];
    match result {
        Err(error) if gone.contains(&error.code()) => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_process_is_no_success() {
        let status = |exited: bool, result: i32| {
            ended(&format!(
                r#"{{"ProcessId":7,"Exited":{exited},"ExitCode":0,"LastWaitResult":{result}}}"#
            ))
        };
        assert!(status(true, 0).unwrap().success());
        // What HCS says when the VM was terminated.
        let error = status(true, -1_070_137_081).unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_TERMINATED);
        let error = status(false, 0).unwrap_err();
        assert_eq!(error.code(), codes::E_UNEXPECTED);
    }
}
