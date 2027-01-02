// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! The messages to and from a guest agent: a header of 16 bytes, then JSON.

use core::convert::Infallible;
use core::future::poll_fn;
use core::task::{Poll, Waker};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use winerror_rs::{Error, Result, codes};
use winutils_rs::guid::Guid;

use crate::computecore::{PipeReader, PipeWriter, block_on};
use crate::error::{from_document, unexpected};
use crate::sync::{Promise, Wait, lock, race};

/// The ID that stands for the VM itself.
pub(super) const VM: &str = "00000000-0000-0000-0000-000000000000";

pub(super) const HEADER_LEN: usize = 16;

/// How long the JSON of a message can be. This keeps a guest that is broken, or
/// worse, from using up the host's memory: once it is parsed, a document can take a
/// hundred times as much as its text. hcsshim's limit is 64 KiB, and the guest
/// doesn't have one.
pub(super) const MAX_LEN: usize = 1 << 20;

/// How many exits are remembered, and how long the containers' IDs can be, for
/// the same reason.
const MAX_EXITED: usize = 1024;
const MAX_ID_LEN: usize = 256;

const REQUEST: u32 = 0x1000_0000;
pub(super) const RESPONSE: u32 = 0x2000_0000;
pub(super) const NOTIFICATION: u32 = 0x3000_0000;
pub(super) const KIND_MASK: u32 = 0xf000_0000;

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Call(pub(super) u32);

impl Call {
    pub(super) const CREATE: Self = Self(0x0010_0101);
    pub(super) const START: Self = Self(0x0010_0201);
    pub(super) const SHUTDOWN: Self = Self(0x0010_0301);
    pub(super) const TERMINATE: Self = Self(0x0010_0401);
    pub(super) const EXECUTE: Self = Self(0x0010_0501);
    pub(super) const WAIT_FOR_PROCESS: Self = Self(0x0010_0601);
    pub(super) const SIGNAL_PROCESS: Self = Self(0x0010_0701);
    pub(super) const RESIZE_CONSOLE: Self = Self(0x0010_0801);
    pub(super) const PROPERTIES: Self = Self(0x0010_0901);
    pub(super) const MODIFY: Self = Self(0x0010_0a01);
    pub(super) const NEGOTIATE: Self = Self(0x0010_0b01);
    pub(super) const DUMP_STACKS: Self = Self(0x0010_0c01);
    pub(super) const DELETE_STATE: Self = Self(0x0010_0d01);
}

type Reply = Promise<Result<Value>>;

/// Set when a container exits, or to why nobody will know.
pub(super) type Exit = Promise<Result<()>>;

/// A request without a response.
struct Asked {
    reply: Reply,
    /// The container that it creates.
    creates: Option<String>,
}

#[derive(Default)]
struct State {
    /// Why nothing can be sent any more.
    closed: Option<Error>,
    /// The ID of the next request.
    next: u64,
    /// What is still to be written.
    queue: VecDeque<Vec<u8>>,
    /// Wakes whoever writes it.
    writer: Option<Waker>,
    /// The requests by their ID.
    calls: HashMap<u64, Asked>,
    /// The exits of the containers that are waited for.
    containers: HashMap<String, Exit>,
    /// The containers that exited last, for those who ask later. The guest
    /// only says it once.
    exited: VecDeque<String>,
}

pub(super) struct Bridge {
    state: Arc<Mutex<State>>,
    /// Set to end the connection.
    stop: Promise<()>,
}

fn closed(why: &str) -> Error {
    Error::with_detail(
        codes::HCS_E_CONNECTION_CLOSED,
        format!("the connection to the guest closed: {why}"),
    )
}

/// Fails what waits for the guest, and what it is asked later.
fn close(state: &Mutex<State>, why: &str) {
    let error = closed(why);
    let (calls, containers) = {
        let mut state = lock(state);
        state.closed.get_or_insert_with(|| error.clone());
        state.queue.clear();
        (
            core::mem::take(&mut state.calls),
            core::mem::take(&mut state.containers),
        )
    };
    for call in calls.into_values() {
        call.reply.set(Err(error.clone()));
    }
    for exit in containers.into_values() {
        exit.set(Err(error.clone()));
    }
}

pub(super) fn header(kind: u32, len: usize, id: u64) -> [u8; HEADER_LEN] {
    let mut header = [0; HEADER_LEN];
    header[..4].copy_from_slice(&kind.to_le_bytes());
    header[4..8].copy_from_slice(&((len + HEADER_LEN) as u32).to_le_bytes());
    header[8..].copy_from_slice(&id.to_le_bytes());
    header
}

/// The kind, the length of the JSON and the ID.
pub(super) fn parse_header(
    header: &[u8; HEADER_LEN],
) -> core::result::Result<(u32, usize, u64), String> {
    let (kind, rest) = header.split_at(4);
    let (len, id) = rest.split_at(4);
    let kind = u32::from_le_bytes(kind.try_into().expect("4 bytes"));
    let len = u32::from_le_bytes(len.try_into().expect("4 bytes")) as usize;
    let id = u64::from_le_bytes(id.try_into().expect("8 bytes"));
    match len.checked_sub(HEADER_LEN) {
        Some(len) => Ok((kind, len, id)),
        None => Err(format!("a message has the invalid length {len}")),
    }
}

/// A response's document, which is an object, or the error in it.
fn parse_response(body: &[u8]) -> Result<Value> {
    let response: Map<String, Value> = serde_json::from_slice(body).map_err(|error| {
        let detail = format!("the guest's response isn't valid: {error}");
        unexpected(detail)
    })?;
    let response = Value::Object(response);
    let code = response["Result"].as_i64().unwrap_or_default() as i32;
    if code >= 0 {
        return Ok(response);
    }
    let message = match response["ErrorMessage"].as_str() {
        Some(message) if !message.is_empty() => message,
        _ => "the guest refused the request",
    };
    Err(Error::with_detail(from_document(code), message))
}

/// Why a connection ended.
type Ended = core::result::Result<Infallible, String>;

/// Sends and receives messages until the connection ends.
async fn run(
    reader: PipeReader,
    writer: PipeWriter,
    stop: Wait<()>,
    state: &Mutex<State>,
) -> Ended {
    let stopped = async {
        stop.await;
        Err("nobody uses it any more".to_owned())
    };
    // What has arrived still counts if sending fails.
    race(stopped, race(receive(reader, state), send(writer, state))).await
}

/// Writes what is in the queue.
async fn send(mut writer: PipeWriter, state: &Mutex<State>) -> Ended {
    loop {
        let message = poll_fn(|context| {
            let mut state = lock(state);
            match state.queue.pop_front() {
                Some(message) => Poll::Ready(message),
                None => {
                    state.writer = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        });
        let written = writer.write_all_async(&message.await).await;
        written.map_err(|error| error.to_string())?;
    }
}

/// Fills `buffer`, or returns why it can't.
async fn read(reader: &mut PipeReader, mut buffer: &mut [u8]) -> core::result::Result<(), String> {
    while !buffer.is_empty() {
        let len = poll_fn(|context| reader.poll_read_into(context, buffer))
            .await
            .map_err(|error| error.to_string())?;
        if len == 0 {
            return Err("the guest ended it".to_owned());
        }
        buffer = &mut buffer[len..];
    }
    Ok(())
}

/// Reads `len` bytes that nobody needs, or returns why it can't.
async fn skip(reader: &mut PipeReader, mut len: usize) -> core::result::Result<(), String> {
    let mut buffer = [0; 1024];
    while len > 0 {
        let piece = len.min(buffer.len());
        read(reader, &mut buffer[..piece]).await?;
        len -= piece;
    }
    Ok(())
}

/// What the guest says when a container exited.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Notification {
    #[serde(rename = "ContainerId")]
    container: String,
}

async fn receive(mut reader: PipeReader, state: &Mutex<State>) -> Ended {
    loop {
        let mut header = [0; HEADER_LEN];
        read(&mut reader, &mut header).await?;
        let (kind, len, id) = parse_header(&header)?;
        match kind & KIND_MASK {
            RESPONSE => {
                // Nobody has to have asked for it. Such a response costs nothing.
                let is_expected = lock(state).calls.contains_key(&id);
                let response = if is_expected && len <= MAX_LEN {
                    let mut body = vec![0; len];
                    read(&mut reader, &mut body).await?;
                    parse_response(&body)
                } else {
                    skip(&mut reader, len).await?;
                    let detail = format!("the guest's response is too long: {len} bytes");
                    Err(unexpected(detail))
                };
                let call = lock(state).finish_call(id, response.is_ok());
                if let Some(call) = call {
                    call.set(response);
                }
            }
            // The only kind is that a container exited.
            NOTIFICATION if len <= MAX_LEN => {
                let mut body = vec![0; len];
                read(&mut reader, &mut body).await?;
                let body: Notification = serde_json::from_slice(&body).unwrap_or_default();
                let exit = lock(state).finish_container(&body.container);
                if let Some(exit) = exit {
                    exit.set(Ok(()));
                }
            }
            NOTIFICATION => return Err(format!("a message is too long: {len} bytes")),
            _ => return Err(format!("a message has the unknown type {kind:#x}")),
        }
    }
}

impl State {
    /// Who waits for the response to the request `id`. After a live migration,
    /// one can be to a request of the connection before this.
    fn finish_call(&mut self, id: u64, succeeded: bool) -> Option<Reply> {
        let call = self.calls.remove(&id)?;
        if let (Some(container), true) = (call.creates, succeeded) {
            // The one that exited was another with the same ID.
            self.exited.retain(|exited| *exited != container);
        }
        Some(call.reply)
    }

    /// Who waits for the container `id`, which exited.
    fn finish_container(&mut self, id: &str) -> Option<Exit> {
        if id.len() <= MAX_ID_LEN {
            if self.exited.len() == MAX_EXITED {
                self.exited.pop_front();
            }
            self.exited.push_back(id.to_owned());
        }
        self.containers.remove(id)
    }
}

impl Bridge {
    pub(super) fn new(reader: PipeReader, writer: PipeWriter) -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            // The IDs differ from those of an earlier connection to this guest.
            next: (Guid::new()?.to_u128() as u64 >> 2) | 1,
            ..State::default()
        }));
        let stop = Promise::new();
        let (shared, stopped) = (Arc::clone(&state), stop.wait());
        std::thread::Builder::new()
            .name("hcs-rs guest connection".to_owned())
            .spawn(move || {
                let Err(why) = block_on(run(reader, writer, stopped, &shared));
                close(&shared, &why);
            })?;
        Ok(Self { state, stop })
    }

    /// Fails everything that waits, and ends the connection.
    pub(super) fn close(&self) {
        close(&self.state, "this program closed it");
        self.stop.set(());
    }

    /// Fails if the connection has closed.
    pub(super) fn check(&self) -> Result<()> {
        lock(&self.state).closed.clone().map_or(Ok(()), Err)
    }

    /// Sends a request about the container `id`, and returns its response,
    /// which comes later. This never blocks.
    pub(super) fn send(&self, call: Call, id: &str, mut request: Value) -> Result<Reply> {
        request["ContainerId"] = id.into();
        request["ActivityId"] = Guid::new()?.to_string().into();
        let body = request.to_string();
        let reply = Reply::new();
        let writer = {
            let mut state = lock(&self.state);
            if let Some(error) = &state.closed {
                return Err(error.clone());
            }
            let number = state.next;
            state.next += 1;
            let asked = Asked {
                reply: reply.clone(),
                creates: (call == Call::CREATE).then(|| id.to_owned()),
            };
            state.calls.insert(number, asked);
            let mut message = header(REQUEST | call.0, body.len(), number).to_vec();
            message.extend_from_slice(body.as_bytes());
            state.queue.push_back(message);
            state.writer.take()
        };
        if let Some(writer) = writer {
            writer.wake();
        }
        Ok(reply)
    }

    /// Sends a request and waits for the response.
    pub(super) async fn call(&self, call: Call, id: &str, request: Value) -> Result<Value> {
        self.send(call, id, request)?.wait().await
    }

    /// The exit of the container `id`, which may already be over.
    pub(super) fn container_exit(&self, id: &str) -> Result<Exit> {
        let mut state = lock(&self.state);
        if let Some(error) = &state.closed {
            return Err(error.clone());
        }
        if state.exited.iter().any(|exited| exited == id) {
            let exit = Exit::new();
            exit.set(Ok(()));
            return Ok(exit);
        }
        let exit = state.containers.entry(id.to_owned());
        Ok(exit.or_insert_with(Promise::new).clone())
    }

    /// Settles the protocol's version, and returns the guest's abilities.
    pub(super) async fn negotiate(&self) -> Result<Value> {
        const VERSION: u32 = 4;
        let request = json!({ "MinimumVersion": VERSION, "MaximumVersion": VERSION });
        let mut response = self.call(Call::NEGOTIATE, VM, request).await?;
        if response["Version"] != VERSION {
            let detail = format!("the guest chose the version {}", response["Version"]);
            return Err(unexpected(detail));
        }
        Ok(response["Capabilities"].take())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.set(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        let kind = REQUEST | Call::NEGOTIATE.0;
        let mut header = header(kind, 2, 7);
        let expected = [1, 0x0b, 0x10, 0x10, 18, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(header, expected);
        assert_eq!(parse_header(&header), Ok((kind, 2, 7)));
        // The length is the header's too.
        header[4..8].copy_from_slice(&15u32.to_le_bytes());
        assert!(parse_header(&header).is_err());
    }

    #[test]
    fn responses() {
        let response = parse_response(br#"{"Result":0,"ProcessId":3}"#).unwrap();
        assert_eq!(response["ProcessId"], 3);
        let error = br#"{"Result":-2147023728,"ErrorMessage":"no such process"}"#;
        let error = parse_response(error).unwrap_err();
        assert_eq!(error.code(), codes::ERROR_NOT_FOUND);
        assert!(
            format!("{error:?}").contains("no such process"),
            "{error:?}"
        );
        // The code of an error that HCS has too is the one that HCS gives it.
        let error = parse_response(br#"{"Result":-1070137074}"#).unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_SYSTEM_NOT_FOUND);
        for invalid in ["{", "", "null", "true", "1", "\"x\"", "[]"] {
            let error = parse_response(invalid.as_bytes()).unwrap_err();
            assert_eq!(error.code(), codes::E_UNEXPECTED, "{invalid}");
        }
    }
}
