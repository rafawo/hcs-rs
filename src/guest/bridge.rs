// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The messages to and from a guest agent: a header of 16 bytes, then JSON.

use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::Poll;
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use winerror_rs::{Error, HResult, Result, codes};
use winutils_rs::guid::Guid;

use crate::computecore::{PipeReader, PipeWriter, block_on};
use crate::error::unexpected;
use crate::sync::{Promise, Wait, lock};

/// The ID that stands for the VM itself.
pub(super) const VM: &str = "00000000-0000-0000-0000-000000000000";

const HEADER_LEN: usize = 16;
/// hcsshim's limit is 64 KiB; the guest doesn't enforce one. This only keeps
/// a broken guest from using up the host's memory.
const MAX_LEN: usize = 16 << 20;

const REQUEST: u32 = 0x1000_0000;
const RESPONSE: u32 = 0x2000_0000;
const NOTIFICATION: u32 = 0x3000_0000;
const KIND_MASK: u32 = 0xf000_0000;

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Call {
    Create = 0x0010_0101,
    Start = 0x0010_0201,
    Shutdown = 0x0010_0301,
    Terminate = 0x0010_0401,
    Execute = 0x0010_0501,
    WaitForProcess = 0x0010_0601,
    SignalProcess = 0x0010_0701,
    ResizeConsole = 0x0010_0801,
    Properties = 0x0010_0901,
    Modify = 0x0010_0a01,
    Negotiate = 0x0010_0b01,
    DumpStacks = 0x0010_0c01,
    DeleteState = 0x0010_0d01,
}

type Reply = Promise<Result<Value>>;

#[derive(Default)]
struct State {
    /// Why nothing can be sent any more.
    closed: Option<Error>,
    /// The requests without a response, by their ID.
    calls: HashMap<u64, Reply>,
    /// The exits of the containers that are waited for.
    containers: HashMap<String, Promise<()>>,
}

pub(super) struct Bridge {
    writer: Mutex<(PipeWriter, u64)>,
    state: Arc<Mutex<State>>,
    /// Set when this is dropped, to stop reading.
    dropped: Promise<()>,
}

fn closed(why: &str) -> Error {
    Error::with_detail(
        codes::HCS_E_CONNECTION_CLOSED,
        format!("the connection to the guest closed: {why}"),
    )
}

/// Fails what waits for the guest, and what it is asked later.
fn close(state: &Mutex<State>, why: &str) -> Error {
    let error = closed(why);
    let (calls, containers) = {
        let mut state = lock(state);
        state.closed.get_or_insert_with(|| error.clone());
        (
            core::mem::take(&mut state.calls),
            core::mem::take(&mut state.containers),
        )
    };
    for call in calls.into_values() {
        call.set(Err(error.clone()));
    }
    // As when a VM stops, its containers are gone.
    for exit in containers.into_values() {
        exit.set(());
    }
    error
}

fn header(kind: u32, len: usize, id: u64) -> [u8; HEADER_LEN] {
    let mut header = [0; HEADER_LEN];
    header[..4].copy_from_slice(&kind.to_le_bytes());
    header[4..8].copy_from_slice(&((len + HEADER_LEN) as u32).to_le_bytes());
    header[8..].copy_from_slice(&id.to_le_bytes());
    header
}

/// The kind, the length of the JSON and the ID.
fn parse_header(header: &[u8; HEADER_LEN]) -> core::result::Result<(u32, usize, u64), String> {
    let (kind, rest) = header.split_at(4);
    let (len, id) = rest.split_at(4);
    let kind = u32::from_le_bytes(kind.try_into().expect("4 bytes"));
    let len = u32::from_le_bytes(len.try_into().expect("4 bytes")) as usize;
    let id = u64::from_le_bytes(id.try_into().expect("8 bytes"));
    match len.checked_sub(HEADER_LEN) {
        Some(len) if len <= MAX_LEN => Ok((kind, len, id)),
        _ => Err(format!("a message has the invalid length {len}")),
    }
}

/// A response's document, or the error in it.
fn parse_response(body: &[u8]) -> Result<Value> {
    let response: Value = serde_json::from_slice(body).map_err(|error| {
        let detail = format!("the guest's response isn't valid: {error}");
        unexpected(detail)
    })?;
    let code = response["Result"].as_i64().unwrap_or_default() as i32;
    if code >= 0 {
        return Ok(response);
    }
    let message = match response["ErrorMessage"].as_str() {
        Some(message) if !message.is_empty() => message,
        _ => "the guest refused the request",
    };
    Err(Error::with_detail(HResult::from(code), message))
}

/// Fills `buffer`, or returns why it can't.
async fn read(
    reader: &mut PipeReader,
    dropped: &mut Wait<()>,
    mut buffer: &mut [u8],
) -> core::result::Result<(), String> {
    while !buffer.is_empty() {
        let len = poll_fn(|context| {
            if Pin::new(&mut *dropped).poll(context).is_ready() {
                return Poll::Ready(Err("it was dropped".to_owned()));
            }
            reader
                .poll_read_into(context, buffer)
                .map_err(|error| error.to_string())
        })
        .await?;
        if len == 0 {
            return Err("the guest ended it".to_owned());
        }
        buffer = &mut buffer[len..];
    }
    Ok(())
}

async fn receive(
    mut reader: PipeReader,
    mut dropped: Wait<()>,
    state: &Mutex<State>,
) -> core::result::Result<core::convert::Infallible, String> {
    loop {
        let mut header = [0; HEADER_LEN];
        read(&mut reader, &mut dropped, &mut header).await?;
        let (kind, len, id) = parse_header(&header)?;
        let mut body = vec![0; len];
        read(&mut reader, &mut dropped, &mut body).await?;
        match kind & KIND_MASK {
            RESPONSE => {
                // After a live migration, one can be to a request of the
                // connection before this.
                let call = lock(state).calls.remove(&id);
                if let Some(call) = call {
                    call.set(parse_response(&body));
                }
            }
            NOTIFICATION => {
                // The only kind is that a container exited.
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let id = body["ContainerId"].as_str().unwrap_or_default();
                let exit = lock(state).containers.remove(id);
                if let Some(exit) = exit {
                    exit.set(());
                }
            }
            _ => return Err(format!("a message has the unknown type {kind:#x}")),
        }
    }
}

impl Bridge {
    pub(super) fn new(reader: PipeReader, writer: PipeWriter) -> Result<Self> {
        let state = Arc::<Mutex<State>>::default();
        let dropped = Promise::new();
        let (receiving, stop) = (Arc::clone(&state), dropped.wait());
        std::thread::Builder::new()
            .name("hcs-rs guest connection".to_owned())
            .spawn(move || {
                let Err(why) = block_on(receive(reader, stop, &receiving));
                close(&receiving, &why);
            })?;
        // The IDs differ from those of an earlier connection to this guest.
        let first = (Guid::new()?.to_u128() as u64 >> 2) | 1;
        Ok(Self {
            writer: Mutex::new((writer, first)),
            state,
            dropped,
        })
    }

    /// Sends a request about the container `id`, and returns its response,
    /// which comes later.
    pub(super) fn send(&self, call: Call, id: &str, mut request: Value) -> Result<Reply> {
        request["ContainerId"] = id.into();
        request["ActivityId"] = Guid::new()?.to_string().into();
        let body = request.to_string();
        let reply = Reply::new();
        let written = {
            let mut writer = lock(&self.writer);
            let (writer, next) = &mut *writer;
            let id = *next;
            *next += 1;
            {
                let mut state = lock(&self.state);
                if let Some(error) = &state.closed {
                    return Err(error.clone());
                }
                state.calls.insert(id, reply.clone());
            }
            let mut message = header(REQUEST | call as u32, body.len(), id).to_vec();
            message.extend_from_slice(body.as_bytes());
            writer.write_all(&message)
        };
        match written {
            Ok(()) => Ok(reply),
            // The guest may have a part of it, and would take the next
            // message for the rest.
            Err(error) => Err(close(&self.state, &error.to_string())),
        }
    }

    /// Sends a request and waits for the response.
    pub(super) async fn call(&self, call: Call, id: &str, request: Value) -> Result<Value> {
        self.send(call, id, request)?.wait().await
    }

    /// Resolves when the container `id` exits or the connection closes.
    pub(super) fn container_exit(&self, id: &str) -> Result<Promise<()>> {
        let mut state = lock(&self.state);
        if let Some(error) = &state.closed {
            return Err(error.clone());
        }
        let exit = state.containers.entry(id.to_owned());
        Ok(exit.or_insert_with(Promise::new).clone())
    }

    /// Settles the protocol's version, and returns the guest's abilities.
    pub(super) async fn negotiate(&self) -> Result<Value> {
        const VERSION: u32 = 4;
        let request = json!({ "MinimumVersion": VERSION, "MaximumVersion": VERSION });
        let mut response = self.call(Call::Negotiate, VM, request).await?;
        if response["Version"] != VERSION {
            let detail = format!("the guest chose the version {}", response["Version"]);
            return Err(unexpected(detail));
        }
        Ok(response["Capabilities"].take())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.dropped.set(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        let kind = REQUEST | Call::Negotiate as u32;
        let header = header(kind, 2, 7);
        let expected = [1, 0x0b, 0x10, 0x10, 18, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(header, expected);
        assert_eq!(parse_header(&header), Ok((kind, 2, 7)));
        for len in [15u32, u32::MAX] {
            let mut header = header;
            header[4..8].copy_from_slice(&len.to_le_bytes());
            assert!(parse_header(&header).is_err());
        }
    }

    #[test]
    fn responses() {
        let response = parse_response(br#"{"Result":0,"ProcessId":3}"#).unwrap();
        assert_eq!(response["ProcessId"], 3);
        let error = br#"{"Result":-2147023728,"ErrorMessage":"no such process"}"#;
        let error = parse_response(error).unwrap_err();
        assert_eq!(error.code(), HResult::from_win32(1168));
        assert!(
            format!("{error:?}").contains("no such process"),
            "{error:?}"
        );
        assert!(parse_response(b"{").is_err());
    }
}
