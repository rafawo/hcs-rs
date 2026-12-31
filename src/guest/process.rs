// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Processes that a guest's agent runs.

use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::Poll;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use winerror_rs::{Error, HResult, Result};

use super::bridge::{Call, VM};
use super::{GuestConnection, Inner};
use crate::computecore::{PipeReader, PipeWriter};
use crate::error::unexpected;
use crate::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream, vsock_service_id};
use crate::sync::Promise;
use crate::utility_vm::Guest;

/// The guest doesn't have the process, since it exited.
const NOT_FOUND: HResult = HResult::from_win32(1168);

/// `ERROR_NOT_SUPPORTED`.
const NOT_SUPPORTED: u32 = 50;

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
            .send(Call::WaitForProcess, container, request)?;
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
                listeners[index] = Some(HvSocketListener::bind(addr)?);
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
        let reply = guest.bridge.send(Call::Execute, container, request)?;
        let mut reply = reply.wait();

        // The guest connects before or after it answers. A process that
        // doesn't start may leave some unconnected, so a failure ends this.
        let [stdin, stdout, stderr] = &mut listeners;
        let mut stdin = pin!(accept(stdin));
        let mut stdout = pin!(accept(stdout));
        let mut stderr = pin!(accept(stderr));
        let mut streams = [None, None, None];
        let mut response = None;
        poll_fn(|context| {
            if response.is_none() {
                if let Poll::Ready(reply) = Pin::new(&mut reply).poll(context) {
                    response = Some(reply?);
                }
            }
            for (index, accepting) in [stdin.as_mut(), stdout.as_mut(), stderr.as_mut()]
                .into_iter()
                .enumerate()
            {
                if streams[index].is_none() {
                    if let Poll::Ready(stream) = accepting.poll(context) {
                        streams[index] = Some(stream?);
                    }
                }
            }
            if response.is_some() && streams.iter().all(Option::is_some) {
                return Poll::Ready(Ok(()));
            }
            Poll::<Result<()>>::Pending
        })
        .await?;
        let id = response
            .and_then(|response| response["ProcessId"].as_u64())
            .ok_or_else(|| unexpected("the process has no ID"))?;
        let [stdin, stdout, stderr] = streams.map(Option::flatten);
        let reader = |stream: HvSocketStream| stream.into_split().0;
        let pipes = (
            stdin.map(|stream| stream.into_split().1),
            stdout.map(reader),
            stderr.map(reader),
        );
        Ok((Self::open(guest, container, id as u32)?, pipes))
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    async fn call(&self, call: Call, mut request: Value) -> Result<()> {
        if self.guest.os == Guest::Linux && self.container == VM {
            // The agent would answer that the container doesn't exist.
            return Err(Error::with_detail(
                HResult::from_win32(NOT_SUPPORTED),
                "Linux's guest agent only does this for processes in containers",
            ));
        }
        request["ProcessId"] = self.id.into();
        let bridge = &self.guest.bridge;
        match bridge.call(call, &self.container, request).await {
            Err(error) if error.code() == NOT_FOUND => Ok(()),
            result => result.map(drop),
        }
    }

    pub(crate) async fn kill(&self) -> Result<()> {
        self.call(Call::SignalProcess, json!({})).await
    }

    pub(crate) async fn resize_console(&self, width: u16, height: u16) -> Result<()> {
        let request = json!({ "Width": width, "Height": height });
        self.call(Call::ResizeConsole, request).await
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

/// The connection to `listener`, or `None` without one.
async fn accept(listener: &mut Option<HvSocketListener>) -> Result<Option<HvSocketStream>> {
    match listener {
        Some(listener) => Ok(Some(listener.accept_async().await?)),
        None => Ok(None),
    }
}
