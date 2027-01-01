// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes that a guest's agent runs.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use winerror_rs::{Error, Result, codes};

use super::bridge::{Call, VM};
use super::{GuestConnection, Inner};
use crate::computecore::pipe::Connecting;
use crate::computecore::{PipeReader, PipeWriter};
use crate::error::unexpected;
use crate::sockets::{HvSocketAddr, HvSocketListener, vsock_service_id};
use crate::sync::{Promise, Wait, race};
use crate::utility_vm::Guest;

/// A process in a VM. Dropping it doesn't stop it.
pub(crate) struct GuestProcess {
    guest: Arc<Inner>,
    container: String,
    id: u32,
    exit: Promise<Result<Value>>,
}

impl core::fmt::Debug for GuestProcess {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GuestProcess")
            .field("container", &self.container)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub(crate) type Pipes = (Option<PipeWriter>, Option<PipeReader>, Option<PipeReader>);

impl GuestProcess {
    pub(super) fn open(guest: &Arc<Inner>, container: &str, id: u32) -> Result<Self> {
        let request = json!({ "ProcessId": id, "TimeoutInMs": u32::MAX });
        let exit = guest
            .bridge
            .send(Call::WAIT_FOR_PROCESS, container, request)?;
        Ok(Self {
            guest: Arc::clone(guest),
            container: container.to_owned(),
            id,
            exit,
        })
    }

    /// Runs what `document`, a `ProcessParameters` document, describes, with
    /// a pipe for each of `piped`: the standard input, output and error.
    pub(crate) async fn start(
        guest: &GuestConnection,
        container: &str,
        document: &str,
        piped: [bool; 3],
    ) -> Result<(Self, Pipes)> {
        let guest = &guest.inner;
        let mut listeners = [None, None, None];
        let mut relay = json!({});
        for (index, name) in ["StdIn", "StdOut", "StdErr"].into_iter().enumerate() {
            if piped[index] {
                let port = guest.next_port.fetch_add(1, Ordering::Relaxed);
                let addr = HvSocketAddr::vsock(guest.vm_id, port);
                let mut listener = HvSocketListener::bind_lasting(addr)?;
                // Linux's agent connects before it answers, and so before
                // anyone uses the stream.
                listener.prepare()?;
                listeners[index] = Some(listener);
                relay[name] = match guest.os {
                    Guest::Linux => port.into(),
                    Guest::Windows => vsock_service_id(port).to_string().into(),
                };
            }
        }
        let relay_name = match guest.os {
            Guest::Linux => "VsockStdioRelaySettings",
            Guest::Windows => "StdioRelaySettings",
        };
        let mut settings = json!({ "ProcessParameters": document });
        settings[relay_name] = relay;
        let request = json!({ "Settings": settings });
        let response = guest.bridge.call(Call::EXECUTE, container, request).await?;
        let id = response["ProcessId"]
            .as_u64()
            .ok_or_else(|| unexpected("the process has no ID"))?;
        let process = Self::open(guest, container, id as u32)?;
        // A guest whose policy forbids the streams never connects them, and
        // doesn't say so. So each waits when it is first used.
        let [stdin, stdout, stderr] = listeners
            .map(|listener| listener.map(|listener| connected(listener, process.exit.wait())));
        let pipes = (
            stdin.map(PipeWriter::connecting),
            stdout.map(PipeReader::connecting),
            stderr.map(PipeReader::connecting),
        );
        Ok((process, pipes))
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    async fn call(&self, call: Call, mut request: Value) -> Result<()> {
        if self.guest.os == Guest::Linux && self.container == VM {
            // The agent would answer that the container doesn't exist.
            return Err(Error::with_detail(
                codes::ERROR_NOT_SUPPORTED,
                "Linux's guest agent only does this for processes in containers",
            ));
        }
        request["ProcessId"] = self.id.into();
        let bridge = &self.guest.bridge;
        match bridge.call(call, &self.container, request).await {
            // The guest doesn't have the process any more, since it exited.
            Err(error) if error.code() == codes::ERROR_NOT_FOUND => Ok(()),
            result => result.map(drop),
        }
    }

    /// Sends the signal in `options`: `{"Signal": 15}` for Linux, and for Windows
    /// `{"Signal": "CtrlC"}` or the like. Without any, it kills the process.
    pub(crate) async fn signal(&self, options: Option<Value>) -> Result<()> {
        let mut request = json!({});
        if let Some(options) = options {
            request["Options"] = options;
        }
        self.call(Call::SIGNAL_PROCESS, request).await
    }

    pub(crate) async fn kill(&self) -> Result<()> {
        self.signal(None).await
    }

    pub(crate) async fn resize_console(&self, width: u16, height: u16) -> Result<()> {
        let request = json!({ "Width": width, "Height": height });
        self.call(Call::RESIZE_CONSOLE, request).await
    }

    /// Resolves to the exit code.
    pub(crate) async fn exited(&self) -> Result<u32> {
        let response = self.exit.wait().await?;
        response["ExitCode"]
            .as_u64()
            .map(|code| code as u32)
            .ok_or_else(|| unexpected("the exit has no code"))
    }
}

/// Resolves when the guest connects to `listener`, for one of a process's
/// streams. It is `None` if the process ends without that.
fn connected(mut listener: HvSocketListener, exit: Wait<Result<Value>>) -> Connecting {
    Box::pin(async move {
        let accepted = async { Ok(listener.accept_async().await) };
        let exit = match race(accepted, async { Err(exit.await) }).await {
            Ok(stream) => return stream.map(|stream| Some(stream.into_pipe())),
            Err(exit) => exit,
        };
        // The news of a connection that is there can still be on its way, and
        // comes instead of the one that the accept was cancelled.
        listener.cancel();
        match (listener.accept_async().await, exit) {
            (Ok(stream), _) => Ok(Some(stream.into_pipe())),
            (Err(_), Ok(_)) => Ok(None),
            (Err(_), Err(error)) => Err(error.into()),
        }
    })
}
