// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! [`Child`]: a process running in a container, and how it ended.

use core::fmt;
use core::future::{pending, poll_fn};
use core::task::{Context, Poll};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use winerror_rs::{Error, HResult, Result, codes};

use super::stdin::ChildStdin;
use super::system;
use crate::computecore::{
    ComputeSystem, GONE, PipeReader, Process, ProcessInfo, block_on, block_on_until, drop_on_pool,
    sleep,
};
use crate::error::{from_document, invalid, io_error, unexpected};
#[cfg(feature = "guest")]
use crate::guest::{GuestProcess, Pipes};
use crate::json::{from_json, to_json};
use crate::schema::process::{ConsoleSize, ModifyOperation, ProcessModifyRequest};
use crate::schema::responses::system::{ProcessStatus, Properties, State};
use crate::sync::{Promise, detach, race};

/// How a process exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExitStatus {
    code: u32,
}

impl From<u32> for ExitStatus {
    /// The status of a process with this exit code, such as in the tests of a
    /// program that runs commands.
    fn from(code: u32) -> Self {
        Self { code }
    }
}

impl ExitStatus {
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

/// A signal for [`Child::signal`]: an event of a console for a Windows process,
/// or one of Linux's signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Signal {
    /// Ctrl+C.
    CtrlC,
    /// Ctrl+Break.
    CtrlBreak,
    /// The console closes.
    CtrlClose,
    /// The user logs off.
    CtrlLogOff,
    /// The system shuts down.
    CtrlShutdown,
    /// The signal of Linux with this number: 15 is `SIGTERM`.
    Linux(i32),
}

/// A process running in a container or a VM.
///
/// Dropping it ends the process's input, but doesn't stop the process, unless
/// [`Command::kill_on_drop`](super::Command::kill_on_drop) was set. What the
/// process writes after that goes nowhere. So does the rest of
/// [`stdout`](Self::stdout) or [`stderr`](Self::stderr), if only that is dropped.
///
/// HCS can't always reach a process that still runs. While its container is
/// shutting down, or its VM is paused, [`kill`](Self::kill),
/// [`signal`](Self::signal) and [`resize_console`](Self::resize_console) fail,
/// with `HCS_E_INVALID_STATE` for example, and nothing happens to the process. In
/// a paused Linux VM, they wait until it is resumed or stopped.
#[derive(Debug)]
pub struct Child {
    id: u32,
    /// The process's standard input, if piped. Drop it to end the input.
    pub stdin: Option<ChildStdin>,
    /// The process's standard output, if piped.
    pub stdout: Option<PipeReader>,
    /// The process's standard error, if piped.
    pub stderr: Option<PipeReader>,
    /// Whether it has a console, whose input has no end.
    pub(super) console: bool,
    place: Place,
    process: Running,
    /// What a signal failed with because the process is gone.
    gone: Promise<Error>,
    /// Is set a second after somebody began to wait for the exit of a process
    /// that is gone.
    overdue: OnceLock<Promise<()>>,
    killer: Option<KillOnDrop>,
}

/// Where a process runs, which decides what it can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Windows,
    LinuxContainer,
    /// The VM's agent only knows how to start such a process.
    LinuxVm,
}

/// Who runs a [`Child`].
#[derive(Debug, Clone)]
pub(super) enum Running {
    /// HCS, maybe in a VM.
    System(Arc<Process>, Option<Arc<ComputeSystem>>),
    #[cfg(feature = "guest")]
    Guest(GuestProcess),
}

/// What became of a request for a process.
enum Answer {
    Done,
    /// The process is gone, as this says.
    Gone(Error),
    /// The process still runs, but HCS can't reach it now.
    OutOfReach(Error),
}

impl Running {
    async fn kill(&self) -> Result<()> {
        match self {
            Self::System(process, _) => process.terminate_async(None).await,
            #[cfg(feature = "guest")]
            Self::Guest(process) => process.signal(None).await,
        }
    }

    /// Resolves as soon as the process's VM isn't paused.
    async fn resumed(&self) {
        let vm = match self {
            Self::System(_, Some(vm)) => vm,
            _ => return,
        };
        let paused = |vm: Properties| vm.state == Some(State::Paused);
        while system::properties(vm, None).await.is_ok_and(paused) {
            sleep(Duration::from_millis(250)).await;
        }
    }

    /// Has HCS close its handle to the standard input. An agent has none.
    ///
    /// This waits and tries again while HCS can't reach the process, which would
    /// wait for more input forever once it goes on. HCS doesn't always say so:
    /// while a Windows VM is paused, it closes the handle, but a process in a
    /// container never gets to know.
    pub(super) async fn close_stdin(self) -> Result<()> {
        loop {
            self.resumed().await;
            let closed = match &self {
                Self::System(process, _) => process.close_stdin_async().await,
                #[cfg(feature = "guest")]
                Self::Guest(_) => Ok(()),
            };
            match self.answer(closed).await? {
                Answer::Done | Answer::Gone(_) => return Ok(()),
                Answer::OutOfReach(_) => {}
            }
        }
    }

    /// Whether the process has exited, as far as this program knows by now.
    pub(super) fn has_exited(&self) -> bool {
        block_on_until(self.exited(), Some(Instant::now())).is_some()
    }

    /// Resolves when the process has exited.
    async fn exited(&self) -> Result<ExitStatus> {
        match self {
            Self::System(process, _) => {
                let status = process.wait_for_exit_async().await?;
                ended(&from_json(&status, "the exit status")?)
            }
            #[cfg(feature = "guest")]
            Self::Guest(process) => process.exited().await.map(ExitStatus::from),
        }
    }

    /// Whether the process still runs. If it is just ending, this waits for
    /// that, for a second at most. Fails if nobody knows.
    async fn still_runs(&self) -> Result<bool> {
        let exited = async {
            match self.exited().await {
                Ok(_) => Ok(false),
                // The agent is gone.
                #[cfg(feature = "guest")]
                Err(error) if matches!(self, Self::Guest(_)) => Err(error),
                // HCS may know more when it is asked.
                Err(_) => pending().await,
            }
        };
        let asked = async {
            sleep(Duration::from_secs(1)).await;
            match self {
                // If its container has stopped, that is an exit without a code.
                Self::System(process, _) => Ok(!status(process).await?.exited),
                #[cfg(feature = "guest")]
                Self::Guest(_) => Ok(true),
            }
        };
        race(exited, asked).await
    }

    /// What the outcome of a request for the process means.
    async fn answer(&self, result: Result<()>) -> Result<Answer> {
        let error = match result {
            // Windows denies the access to a process that is just ending.
            Err(error) if error.code() != codes::ERROR_ACCESS_DENIED => error,
            _ => return Ok(Answer::Done),
        };
        if GONE.contains(&error.code()) {
            return Ok(Answer::Gone(error));
        }
        if !OUT_OF_REACH.contains(&error.code()) {
            return Err(error);
        }
        match self.still_runs().await {
            Ok(true) => Ok(Answer::OutOfReach(error.context(
                "the process still runs, but its container is shutting down or its VM is paused",
            ))),
            Ok(false) => Ok(Answer::Gone(error)),
            Err(_) => Err(error),
        }
    }
}

/// Stops the process when it is dropped, but doesn't wait for that.
#[derive(Debug)]
struct KillOnDrop(Running);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let process = self.0.clone();
        let asked = Promise::new();
        let answered = asked.clone();
        detach(async move {
            loop {
                let killed = process.kill().await;
                answered.set(());
                match process.answer(killed).await {
                    // It may take a while, for example until its VM is resumed.
                    Ok(Answer::OutOfReach(_)) => process.resumed().await,
                    _ => break,
                }
            }
            drop_on_pool(process).await;
        });
        // HCS answers at once, unless the process is in a paused Linux VM. This
        // program may end now, and the request with it.
        let moment = Instant::now() + Duration::from_millis(100);
        block_on_until(asked.wait(), Some(moment));
    }
}

impl Child {
    /// `vm` is the one that the process runs in, if that is known.
    pub(super) fn from_system(
        process: Process,
        info: ProcessInfo,
        place: Place,
        vm: Option<Arc<ComputeSystem>>,
    ) -> Self {
        let process = Running::System(Arc::new(process), vm);
        let stdin = |pipe| ChildStdin::new(pipe, Some(process.clone()));
        Self {
            id: info.process_id,
            stdin: info.stdin.map(stdin),
            stdout: info.stdout,
            stderr: info.stderr,
            console: false,
            place,
            process,
            gone: Promise::new(),
            overdue: OnceLock::new(),
            killer: None,
        }
    }

    #[cfg(feature = "guest")]
    pub(crate) fn from_guest(process: GuestProcess, (stdin, stdout, stderr): Pipes) -> Self {
        Self {
            id: process.id(),
            stdin: stdin.map(|pipe| ChildStdin::new(pipe, None)),
            stdout,
            stderr,
            console: false,
            place: process.place(),
            process: Running::Guest(process),
            gone: Promise::new(),
            overdue: OnceLock::new(),
            killer: None,
        }
    }

    /// The process without its streams.
    pub(super) fn running(&self) -> Running {
        self.process.clone()
    }

    pub(super) fn kill_on_drop(&mut self) {
        self.killer = Some(KillOnDrop(self.process.clone()));
    }

    /// The process's ID. For a process in a Linux container, it is the one in
    /// the VM: the container's own programs see another one.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The process, for calls this type doesn't have. `None` if a guest's
    /// agent runs it without HCS.
    pub fn process(&self) -> Option<&Process> {
        match &self.process {
            Running::System(process, _) => Some(process),
            #[cfg(feature = "guest")]
            Running::Guest(_) => None,
        }
    }

    /// Changes the size of the console, in characters. Does nothing if the
    /// process already exited, and fails if it can't be reached, as the type's
    /// documentation says.
    ///
    /// Linux's guest agent only does this for processes in containers.
    pub fn resize_console(&self, width: u16, height: u16) -> Result<()> {
        block_on(self.resize_console_async(width, height))
    }

    /// Changes the size of the console as
    /// [`resize_console`](Self::resize_console) does.
    pub async fn resize_console_async(&self, width: u16, height: u16) -> Result<()> {
        self.check_place()?;
        let result = match &self.process {
            Running::System(process, _) => {
                let request = to_json(&ProcessModifyRequest {
                    operation: ModifyOperation::ConsoleSize,
                    console_size: Some(ConsoleSize { height, width }),
                    ..ProcessModifyRequest::default()
                });
                process.modify_async(&request).await
            }
            #[cfg(feature = "guest")]
            Running::Guest(process) => process.resize_console(width, height).await,
        };
        match self.process.answer(result).await? {
            Answer::Done | Answer::Gone(_) => Ok(()),
            Answer::OutOfReach(error) => Err(error),
        }
    }

    /// Sends the process a signal, for example so that it cleans up and exits.
    /// Does nothing if it already exited, and fails if it can't be reached, as
    /// the type's documentation says.
    ///
    /// A Windows program gets it as if it had a console. If it doesn't handle
    /// the signal, it ends with the exit code 0xC000013A. One that really has a
    /// [console](super::Command::console) gets nothing, although this succeeds:
    /// write Ctrl+C (`\x03`) to its input instead.
    ///
    /// In a Nano Server image, a program that handles a signal goes on for as
    /// long as it wants. In Server Core, that is only so for
    /// [`CtrlC`](Signal::CtrlC) and [`CtrlBreak`](Signal::CtrlBreak). The others
    /// always end a program there, with the same exit code: when it has handled
    /// the signal, or after 5 seconds. This only returns then. The signal stays
    /// sent if the future of [`signal_async`](Self::signal_async) is dropped, and
    /// [`kill`](Self::kill) works meanwhile.
    ///
    /// Linux's guest agent only does this for processes in containers.
    pub fn signal(&self, signal: Signal) -> Result<()> {
        block_on(self.signal_async(signal))
    }

    /// Sends a signal as [`signal`](Self::signal) does.
    pub async fn signal_async(&self, signal: Signal) -> Result<()> {
        self.check_place()?;
        let name: Value = match (self.place, signal) {
            (Place::Windows, Signal::CtrlC) => "CtrlC".into(),
            (Place::Windows, Signal::CtrlBreak) => "CtrlBreak".into(),
            (Place::Windows, Signal::CtrlClose) => "CtrlClose".into(),
            (Place::Windows, Signal::CtrlLogOff) => "CtrlLogOff".into(),
            (Place::Windows, Signal::CtrlShutdown) => "CtrlShutdown".into(),
            // The agent takes 0 for no signal at all, and kills the process.
            (Place::LinuxContainer, Signal::Linux(number @ 1..)) => number.into(),
            _ => {
                return Err(invalid(format!(
                    "{signal:?} isn't for this process: Linux takes `Signal::Linux` with a \
                     number above 0, and Windows takes the others"
                )));
            }
        };
        let options = json!({ "Signal": name });
        let result = match &self.process {
            Running::System(process, _) => process.signal_async(Some(&options.to_string())).await,
            #[cfg(feature = "guest")]
            Running::Guest(process) => process.signal(Some(options)).await,
        };
        match result {
            // The process is just ending.
            Err(error) if error.code() == codes::ERROR_GEN_FAILURE => Ok(()),
            result => self.signaled(result).await,
        }
    }

    /// Stops the process at once, but not what it started. Does nothing if it
    /// already exited, and fails if it can't be reached, as the type's
    /// documentation says.
    ///
    /// Linux's guest agent only does this for processes in containers. To stop
    /// one in the VM itself, run `kill` there with its [`id`](Self::id).
    pub fn kill(&self) -> Result<()> {
        block_on(self.kill_async())
    }

    /// Stops the process as [`kill`](Self::kill) does.
    pub async fn kill_async(&self) -> Result<()> {
        self.check_place()?;
        self.signaled(self.process.kill().await).await
    }

    /// Fails for a process that can't be asked for anything. The agent would
    /// answer that its container doesn't exist, as if the process was gone.
    fn check_place(&self) -> Result<()> {
        match self.place {
            Place::LinuxVm => Err(Error::with_detail(
                codes::ERROR_NOT_SUPPORTED,
                "Linux's guest agent only does this for processes in containers",
            )),
            _ => Ok(()),
        }
    }

    /// Takes the outcome of a signal, which is fine if the process is gone. Those
    /// who wait for the exit get to know that.
    async fn signaled(&self, result: Result<()>) -> Result<()> {
        match self.process.answer(result).await? {
            Answer::Done => Ok(()),
            Answer::Gone(error) => {
                self.gone.set(error);
                Ok(())
            }
            Answer::OutOfReach(error) => Err(error),
        }
    }

    /// Waits for the process to exit. As in the standard library, this first
    /// ends its standard input if it is still piped, so the process doesn't
    /// wait for more. The input of a console stays open.
    ///
    /// Piped output has to be read meanwhile, as
    /// [`wait_with_output`](Self::wait_with_output) does, or thrown away with
    /// [`PipeReader::discard`]. A process that fills a pipe stops until somebody
    /// reads. In a VM, it may only count as exited once all of its output was
    /// read.
    ///
    /// If its VM stops first, this fails, with `HCS_E_TERMINATED` for example.
    /// For the first process of a Linux container, there is
    /// [one more reason](super::LinuxContainer::start).
    ///
    /// Very rarely, Windows loses the exit of a process. This looks for that by
    /// itself, and fails with `HCS_E_PROCESS_INFO_NOT_AVAILABLE` less than a minute
    /// after the exit. If a Windows VM was paused at the moment when the process
    /// ended, only [`kill`](Self::kill) and [`signal`](Self::signal) find out that it
    /// is gone. They succeed, and this fails a second later.
    pub fn wait(&mut self) -> Result<ExitStatus> {
        block_on(self.wait_async())
    }

    /// Waits for the process to exit, but for `timeout` at most: `None`
    /// means it still runs. The standard input stays open. This fails when
    /// [`wait`](Self::wait) does.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now().checked_add(timeout);
        block_on_until(self.exited(), deadline).transpose()
    }

    /// Waits for the process to exit as [`wait`](Self::wait) does.
    pub async fn wait_async(&mut self) -> Result<ExitStatus> {
        self.end_stdin();
        self.exited().await
    }

    fn end_stdin(&mut self) {
        if !self.console {
            self.stdin = None;
        }
    }

    async fn exited(&self) -> Result<ExitStatus> {
        let exit = self.process.exited();
        // With only one host there is only one pattern.
        #[cfg_attr(not(feature = "guest"), allow(clippy::infallible_destructuring_match))]
        let process = match &self.process {
            Running::System(process, _) => process,
            #[cfg(feature = "guest")]
            Running::Guest(_) => return exit.await,
        };
        // If a Windows VM is paused just when one of its processes ends, HCS never
        // gets to know that. Only a signal finds out, since the VM's agent answers
        // it. But the exit may also still be on its way.
        let lost = async {
            let error = self.gone.wait().await;
            self.overdue.get_or_init(in_a_second).wait().await;
            let status = status(process).await;
            status
                .and_then(|status| ended(&status))
                .map_err(|_| error.context("HCS didn't say how the process ended"))
        };
        race(exit, lost).await
    }

    /// Reads the piped output to its end, then waits for the process to
    /// exit, as [`wait`](Self::wait) does.
    ///
    /// The output ends when nobody can write to it any more. A program that the
    /// process started may have the same output and run for longer, so this can
    /// wait for that too. To limit the wait, async code can use
    /// [`Command::kill_on_drop`](super::Command::kill_on_drop). Blocking code can
    /// read [`stdout`](Self::stdout) and [`stderr`](Self::stderr) on threads of
    /// its own, and call [`wait_timeout`](Self::wait_timeout).
    ///
    /// It keeps all of the output in memory, however much that is. Read the output
    /// of a program that isn't trusted yourself, up to a limit.
    pub fn wait_with_output(self) -> Result<Output> {
        block_on(self.wait_with_output_async())
    }

    /// Collects the output as [`wait_with_output`](Self::wait_with_output)
    /// does.
    pub async fn wait_with_output_async(self) -> Result<Output> {
        self.wait_with_last_output(usize::MAX).await
    }

    /// Like [`wait_with_output_async`](Self::wait_with_output_async), but keeps only
    /// the last bytes of each output: `limit`, or up to about twice as many.
    pub(crate) async fn wait_with_last_output(mut self, limit: usize) -> Result<Output> {
        self.end_stdin();
        let mut output = Collect::new(self.stdout.take(), self.stderr.take());
        output.limit = limit;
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
    /// How much to keep of each at least, if there is more.
    limit: usize,
}

impl Collect {
    pub(super) fn new(stdout: Option<PipeReader>, stderr: Option<PipeReader>) -> Self {
        Self {
            readers: [stdout, stderr],
            data: Default::default(),
            limit: usize::MAX,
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
                    Poll::Ready(Ok(len)) => {
                        if data.len() / 2 > self.limit {
                            data.drain(..data.len() - self.limit);
                        }
                        data.extend_from_slice(&buffer[..len]);
                    }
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

/// Is set after a second.
fn in_a_second() -> Promise<()> {
    let over = Promise::new();
    let set = over.clone();
    detach(async move {
        sleep(Duration::from_secs(1)).await;
        set.set(());
    });
    over
}

/// What HCS knows about `process`, also after its exit.
async fn status(process: &Process) -> Result<ProcessStatus> {
    let status = process.properties_async(None).await?;
    from_json(&status, "the state of a process")
}

/// How a process ended.
fn ended(status: &ProcessStatus) -> Result<ExitStatus> {
    // The exit code is 0 in these, as if the process had succeeded.
    if status.last_wait_result != 0 {
        return Err(Error::with_detail(
            from_document(status.last_wait_result),
            "HCS lost the process when its container or VM stopped",
        ));
    }
    if !status.exited {
        return Err(unexpected("the process is still running"));
    }
    Ok(status.exit_code.into())
}

/// What HCS answers if it can't reach the process, which may be just ending. But
/// it runs on while its container is shutting down, and while its VM is paused.
const OUT_OF_REACH: [HResult; 5] = [
    codes::HCS_E_INVALID_STATE,
    // For a request at the moment when its container stops.
    codes::E_ABORT,
    // For the first request after a Windows VM was paused.
    codes::HCS_E_CONNECTION_CLOSED,
    // For one that waited for a paused VM, which was terminated instead.
    codes::HCS_E_TERMINATED,
    codes::ERROR_OPERATION_ABORTED,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_process_is_no_success() {
        let status = |exited: bool, result: i32| {
            let status = format!(
                r#"{{"ProcessId":7,"Exited":{exited},"ExitCode":0,"LastWaitResult":{result}}}"#
            );
            ended(&from_json(&status, "the exit status").unwrap())
        };
        assert!(status(true, 0).unwrap().success());
        // What HCS says when the VM was terminated.
        let error = status(true, -1_070_137_081).unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_TERMINATED);
        let error = status(false, 0).unwrap_err();
        assert_eq!(error.code(), codes::E_UNEXPECTED);
    }
}
