// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! What agents do that a real one doesn't do when a test asks for it, with one
//! that is played here.

use core::pin::pin;
use core::task::{Context, Waker};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::thread::JoinHandle;

use super::bridge::{HEADER_LEN, MAX_LEN, NOTIFICATION, RESPONSE, header, parse_header};
use super::*;
use crate::container::{Signal, Stdio};
use crate::sockets::{NamedPipeListener, NamedPipeStream, vm_id};

/// Longer than anything here ever takes.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(60));

/// The guest's end of a connection.
struct Agent<S = NamedPipeStream>(S);

struct Request {
    kind: u32,
    id: u64,
    body: Value,
}

impl<S: Read + Write> Agent<S> {
    /// The next request, which must be a `call`.
    fn expect(&mut self, call: Call) -> Request {
        let mut header = [0; HEADER_LEN];
        self.0.read_exact(&mut header).unwrap();
        let (kind, len, id) = parse_header(&header).unwrap();
        assert_eq!(kind & !KIND_MASK, call.0);
        let mut body = vec![0; len];
        self.0.read_exact(&mut body).unwrap();
        let body = serde_json::from_slice(&body).unwrap();
        Request { kind, id, body }
    }

    fn send(&mut self, kind: u32, id: u64, body: &Value) {
        self.send_text(kind, id, &body.to_string());
    }

    fn send_text(&mut self, kind: u32, id: u64, body: &str) {
        let mut message = header(kind, body.len(), id).to_vec();
        message.extend_from_slice(body.as_bytes());
        self.0.write_all(&message).unwrap();
    }

    fn answer(&mut self, request: &Request, body: &Value) {
        let kind = request.kind & !KIND_MASK | RESPONSE;
        self.send(kind, request.id, body);
    }

    /// Says that the container `id` exited.
    fn exit(&mut self, id: &str) {
        let kind = NOTIFICATION | Call::CREATE.0;
        self.send(kind, 0, &json!({ "ContainerId": id }));
    }

    /// Starts a process when it is asked to, and says that it exited with 3 once
    /// `run` is done. That gets a connection to the streams that were asked for.
    fn run(&mut self, run: impl FnOnce([Option<HvSocketStream>; 3])) {
        let request = self.expect(Call::EXECUTE);
        let relay = &request.body["Settings"]["VsockStdioRelaySettings"];
        let streams = ["StdIn", "StdOut", "StdErr"].map(|name| {
            let port = relay[name].as_u64()? as u32;
            let addr = HvSocketAddr::vsock(vm_id::LOOPBACK, port);
            Some(HvSocketStream::connect(addr, TIMEOUT).unwrap())
        });
        self.answer(&request, &json!({ "ProcessId": 7 }));
        let request = self.expect(Call::WAIT_FOR_PROCESS);
        run(streams);
        self.answer(&request, &json!({ "ExitCode": 3 }));
    }
}

impl Agent<HvSocketStream> {
    /// Connects as soon as something listens.
    fn dial(addr: HvSocketAddr) -> Self {
        loop {
            match HvSocketStream::connect(addr, TIMEOUT) {
                Ok(stream) => return Self(stream),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Answers the first request of a connection.
    fn negotiate(&mut self) {
        let request = self.expect(Call::NEGOTIATE);
        self.answer(&request, &json!({ "Version": 4, "Capabilities": {} }));
    }
}

/// Sends `data` on a stream of a process, and its end. The socket closes once
/// the host has read them.
fn send(stream: Option<HvSocketStream>, data: &[u8]) {
    let (reader, mut writer) = stream.unwrap().into_split();
    drop(reader);
    writer.write_all(data).unwrap();
    writer.finish().unwrap();
}

/// Runs `agent` on a thread, and returns the connection to it.
fn connect<T: Send + 'static>(
    os: Guest,
    agent: impl FnOnce(Agent) -> T + Send + 'static,
) -> (GuestConnection, JoinHandle<T>) {
    let path = format!(r"\\.\pipe\hcs-rs-agent-{}", Guid::new().unwrap());
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    let theirs = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
    let (reader, writer) = listener.accept(TIMEOUT).unwrap().into_split();
    let guest = GuestConnection {
        inner: Arc::new(Inner {
            bridge: Bridge::new(reader, writer).unwrap(),
            os,
            vm_id: vm_id::LOOPBACK,
            next_port: AtomicU32::new(Guid::new().unwrap().to_u128() as u32),
        }),
        capabilities: Arc::default(),
    };
    (guest, std::thread::spawn(move || agent(Agent(theirs))))
}

/// A policy can forbid a process its streams. The agent doesn't connect them
/// then, and doesn't say so.
#[test]
fn streams_that_never_connect_end_with_the_process() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        let request = agent.expect(Call::EXECUTE);
        agent.answer(&request, &json!({ "ProcessId": 7 }));
        let request = agent.expect(Call::WAIT_FOR_PROCESS);
        std::thread::sleep(Duration::from_millis(100));
        agent.answer(&request, &json!({ "ExitCode": 3 }));
    });
    let mut child = guest
        .command("program")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    assert_eq!(child.id(), 7);
    let mut stdin = child.stdin.take().unwrap();
    assert!(stdin.write_all(b"input").is_err());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), 3);
    assert!(output.stdout.is_empty());
    agent.join().unwrap();
}

/// If the connection breaks, nobody knows whether the streams will come.
#[test]
fn streams_that_never_connect_fail_with_the_connection() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        let request = agent.expect(Call::EXECUTE);
        agent.answer(&request, &json!({ "ProcessId": 7 }));
        agent.expect(Call::WAIT_FOR_PROCESS);
    });
    let command = guest.command("program").stdout(Stdio::Piped);
    let mut child = command.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let error = stdout.read(&mut [0; 8]).unwrap_err();
    let error = Error::from(error);
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED, "{error:?}");
    agent.join().unwrap();
}

/// What a process wrote is there, also if the news of its exit came first.
#[test]
fn streams_are_read_after_the_exit() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        agent.run(|[_, stdout, stderr]| {
            send(stdout, b"output");
            send(stderr, b"error");
        });
    });
    let command = guest.command("program");
    let command = command.stdout(Stdio::Piped).stderr(Stdio::Piped);
    let child = command.spawn().unwrap();
    agent.join().unwrap();
    child
        .wait_timeout(Duration::from_secs(60))
        .unwrap()
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.stdout, b"output");
    assert_eq!(output.stderr, b"error");
}

/// A Linux process without streams fails when it writes, so it gets some, and
/// what it writes goes nowhere.
#[test]
fn output_that_nobody_wants_is_thrown_away() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        for _ in 0..2 {
            agent.run(|[stdin, stdout, stderr]| {
                if let Some(mut stdin) = stdin {
                    assert_eq!(stdin.read(&mut [0; 8]).unwrap(), 0);
                }
                // More than any buffer on the way.
                let much = [0; 1_000_000];
                send(stdout, &much);
                send(stderr, &much);
            });
        }
        agent.run(|streams| assert!(streams.iter().all(Option::is_none)));
        // A console has no end of its input, and no other output.
        agent.run(|[stdin, stdout, stderr]| {
            assert!(stdin.is_some() && stderr.is_none());
            send(stdout, &[0; 1_000_000]);
        });
    });
    let container = guest.open_container("container").unwrap();
    for command in [
        guest.command("program"),
        container.init(),
        container.command("program"),
        container.command("program").console(80, 25),
    ] {
        assert_eq!(command.status().unwrap().code(), 3);
    }
    agent.join().unwrap();
}

/// A process in a Linux container starts as the first one did, but for what its
/// command changes.
#[test]
fn later_processes_start_as_the_first_one() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        let request = agent.expect(Call::CREATE);
        agent.answer(&request, &json!({}));
        [(); 2].map(|()| {
            let request = agent.expect(Call::EXECUTE);
            agent.answer(&request, &json!({ "ProcessId": 7 }));
            agent.expect(Call::WAIT_FOR_PROCESS);
            let parameters = &request.body["Settings"]["ProcessParameters"];
            let mut parameters: Value = serde_json::from_str(parameters.as_str().unwrap()).unwrap();
            parameters["OciProcess"].take()
        })
    });
    let first = json!({
        "args": ["server", "--all"],
        "cwd": "/srv",
        "env": ["A=1", "B=2"],
        "user": { "uid": 7, "gid": 8, "additionalGids": [9] },
        "capabilities": {},
        "noNewPrivileges": true,
    });
    let document = json!({ "OciSpecification": { "process": first } });
    let container = guest.create_container("container", &document).unwrap();
    assert!(!format!("{container:?}").contains("A=1"));
    let command = container.command("sh").args(["-c", "exit"]);
    command.spawn().unwrap();
    let command = container.command("id").env("A", "3").user("nobody");
    let command = command
        .current_dir("/")
        .configure_oci(|process| process["noNewPrivileges"] = false.into());
    command.spawn().unwrap();

    let [same, changed] = agent.join().unwrap();
    let mut expected = first;
    expected["terminal"] = false.into();
    expected["args"] = json!(["sh", "-c", "exit"]);
    assert_eq!(same, expected);
    expected["args"] = json!(["id"]);
    expected["cwd"] = json!("/");
    expected["env"] = json!(["B=2", "A=3"]);
    expected["user"] = json!({ "username": "nobody" });
    expected["noNewPrivileges"] = false.into();
    assert_eq!(changed, expected);
}

/// A Linux process whose output nobody wants any more would stop, and its exit
/// would never be reported.
#[test]
fn dropped_output_is_read_to_the_end() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        for _ in 0..3 {
            agent.run(|[_, stdout, stderr]| {
                // More than any buffer on the way.
                let much = [1; 1_000_000];
                send(stdout, &much);
                send(stderr, &much);
            });
        }
    });
    for read in [0, 10, 100_000] {
        let command = guest.command("program").stdout(Stdio::Piped);
        let mut child = command.stderr(Stdio::Piped).spawn().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        stdout.read_exact(&mut vec![0; read]).unwrap();
        drop((stdout, child.stderr.take()));
        assert_eq!(child.wait().unwrap().code(), 3);
    }
    agent.join().unwrap();
}

/// How a process exited is known, also if it left without reading its input.
#[test]
fn a_process_can_exit_without_reading_its_input() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| agent.run(drop));
    let command = guest.command("program").stdin(Stdio::Piped);
    let mut child = command.spawn().unwrap();
    agent.join().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(child.wait().unwrap().code(), 3);
}

/// The guest says only once that a container exited, whoever waits for it then.
#[test]
fn an_exit_is_known_to_those_who_ask_later() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        agent.exit("container");
        let request = agent.expect(Call::DUMP_STACKS);
        agent.answer(&request, &json!({}));
        for result in [-1, 0] {
            let request = agent.expect(Call::CREATE);
            agent.answer(&request, &json!({ "Result": result }));
        }
        let request = agent.expect(Call::DUMP_STACKS);
        agent.exit("container");
        agent.answer(&request, &json!({}));
    });
    // What the agent said before its answer has arrived with it.
    guest.dump_stacks().unwrap();
    let container = guest.open_container("container").unwrap();
    container.wait(TIMEOUT).unwrap();
    // It is still the same one if no other could be created.
    guest.create_container("container", &json!({})).unwrap_err();
    let container = guest.open_container("container").unwrap();
    container.wait(TIMEOUT).unwrap();

    let container = guest.create_container("container", &json!({})).unwrap();
    let error = container.wait(Some(Duration::ZERO)).unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_OPERATION_TIMEOUT);
    guest.dump_stacks().unwrap();
    container.wait(TIMEOUT).unwrap();
    agent.join().unwrap();
}

/// A container may run on when the connection breaks.
#[test]
fn a_lost_connection_is_no_exit() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        agent.expect(Call::DUMP_STACKS);
    });
    let container = guest.open_container("container").unwrap();
    guest.dump_stacks().unwrap_err();
    for error in [
        container.wait(TIMEOUT).unwrap_err(),
        container.terminate().unwrap_err(),
        guest.open_container("container").unwrap_err(),
    ] {
        assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED, "{error:?}");
    }
    agent.join().unwrap();
}

#[test]
fn stopping_a_container_that_exited_succeeds() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        let failed = codes::E_FAIL.0;
        for result in [0xc037_010e_u32 as i32, 0xc037_0110_u32 as i32, failed] {
            let request = agent.expect(Call::TERMINATE);
            agent.answer(&request, &json!({ "Result": result }));
        }
        let request = agent.expect(Call::SHUTDOWN);
        agent.exit("container");
        agent.answer(&request, &json!({ "Result": failed }));
    });
    let container = guest.open_container("container").unwrap();
    // The guest doesn't have it any more, or says that it stopped.
    container.terminate().unwrap();
    container.terminate().unwrap();
    let error = container.terminate().unwrap_err();
    assert_eq!(error.code(), codes::E_FAIL);
    // Now it is known that it exited, whatever the guest says.
    container.shutdown().unwrap();
    agent.join().unwrap();
}

/// Requests wait for a guest that is busy, but their threads don't.
#[test]
fn sending_blocks_no_thread() {
    let (sent, waiting) = mpsc::channel();
    let (guest, agent) = connect(Guest::Linux, move |mut agent| {
        let sent = waiting.recv_timeout(Duration::from_secs(10)).is_ok();
        for _ in 0..3 {
            let request = agent.expect(Call::MODIFY);
            agent.answer(&request, &json!({}));
        }
        sent
    });
    // More than any buffer on the way.
    let request = json!({ "Settings": "x".repeat(1_000_000) });
    let mut calls = [0; 3].map(|_| Box::pin(guest.modify_async(&request)));
    let mut context = Context::from_waker(Waker::noop());
    for call in &mut calls {
        assert!(call.as_mut().poll(&mut context).is_pending());
    }
    sent.send(()).unwrap();
    for call in calls {
        block_on(call).unwrap();
    }
    assert!(agent.join().unwrap(), "the calls were stuck");
}

/// The host needs up to a hundred times as much memory for a document as its text
/// has bytes. Only one that somebody waits for is worth that, up to a limit.
#[test]
fn what_is_too_long_fails_alone() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        let request = agent.expect(Call::PROPERTIES);
        let kind = request.kind & !KIND_MASK | RESPONSE;
        // An answer to nobody, whatever it is.
        agent.send_text(kind, request.id ^ 1, &"{".repeat(3 * MAX_LEN));
        let body = |len: usize| {
            let text = json!({ "Properties": "" }).to_string();
            text.replace("\"\"", &format!("\"{}\"", "x".repeat(len - text.len())))
        };
        agent.send_text(kind, request.id, &body(MAX_LEN + 1));
        let request = agent.expect(Call::PROPERTIES);
        agent.send_text(kind, request.id, &body(MAX_LEN));
        // What is no answer can't be skipped: somebody may wait for it.
        let request = agent.expect(Call::PROPERTIES);
        let kind = NOTIFICATION | Call::CREATE.0;
        agent.0.write_all(&header(kind, MAX_LEN + 1, 0)).unwrap();
        drop(request);
        agent
    });
    let ask = || guest.request(Call::PROPERTIES.0, None, &json!({}));
    let error = ask().unwrap_err();
    assert_eq!(error.code(), codes::E_UNEXPECTED);
    assert!(format!("{error:#}").contains("1048577 bytes"), "{error:#}");
    let properties = ask().unwrap();
    assert!(properties["Properties"].as_str().unwrap().len() > MAX_LEN / 2);
    let error = ask().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED);
    assert!(format!("{error:#}").contains("too long"), "{error:#}");
    drop(agent.join().unwrap());
}

#[test]
fn close_ends_the_connection_for_everyone() {
    let (asked, waiting) = mpsc::channel();
    let (guest, agent) = connect(Guest::Linux, move |mut agent| {
        agent.expect(Call::DUMP_STACKS);
        asked.send(()).unwrap();
        // The end comes although the host's clones of the connection live.
        agent.0.read(&mut [0]).unwrap()
    });
    let other = guest.clone();
    let call = std::thread::spawn(move || other.dump_stacks());
    waiting.recv().unwrap();
    guest.close();
    let error = call.join().unwrap().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED, "{error:?}");
    let error = guest.dump_stacks().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED, "{error:?}");
    assert_eq!(agent.join().unwrap(), 0);
}

#[test]
fn sends_requests_that_have_no_method() {
    const MODIFY_SERVICE: u32 = 0x0020_0101;
    let (guest, agent) = connect(Guest::Windows, |mut agent| {
        for container in [VM, "container"] {
            let request = agent.expect(Call(MODIFY_SERVICE));
            assert_eq!(request.body["ContainerId"], container);
            assert_eq!(request.body["PropertyType"], "LogForwardService");
            agent.answer(&request, &json!({ "Answer": container }));
        }
    });
    let body = json!({ "PropertyType": "LogForwardService" });
    for (call, body) in [(RESPONSE | MODIFY_SERVICE, &body), (1, &json!([]))] {
        let error = guest.request(call, None, body).unwrap_err();
        assert_eq!(error.code(), codes::E_INVALIDARG);
    }
    let response = guest.request(MODIFY_SERVICE, None, &body).unwrap();
    assert_eq!(response["Answer"], VM);
    let response = guest.request(MODIFY_SERVICE, Some("container"), &body);
    assert_eq!(response.unwrap()["Answer"], "container");
    agent.join().unwrap();
}

#[test]
fn signals_a_process() {
    let signals = [json!({ "Signal": 15 }), Value::Null];
    let (guest, agent) = connect(Guest::Linux, move |mut agent| {
        let wait = agent.expect(Call::WAIT_FOR_PROCESS);
        for options in signals {
            let request = agent.expect(Call::SIGNAL_PROCESS);
            assert_eq!(request.body["ContainerId"], "container");
            assert_eq!(request.body["ProcessId"], 7);
            assert_eq!(request.body["Options"], options);
            agent.answer(&request, &json!({}));
        }
        // It exits at the same moment.
        let request = agent.expect(Call::SIGNAL_PROCESS);
        let not_found = codes::ERROR_NOT_FOUND.0;
        agent.answer(&request, &json!({ "Result": not_found }));
        agent.answer(&wait, &json!({ "ExitCode": 3 }));
        // Nothing else comes.
        assert_eq!(agent.0.read(&mut [0]).unwrap(), 0);
    });
    let container = guest.open_container("container").unwrap();
    let mut process = container.open_process(7).unwrap();
    for wrong in [Signal::CtrlC, Signal::Linux(0)] {
        let error = process.signal(wrong).unwrap_err();
        assert_eq!(error.code(), codes::E_INVALIDARG, "{wrong:?}");
    }
    process.signal(Signal::Linux(15)).unwrap();
    process.kill().unwrap();
    process.kill().unwrap();
    assert_eq!(process.wait().unwrap().code(), 3);
    // Another process may have the ID by now.
    process.kill().unwrap();
    process.signal(Signal::Linux(1)).unwrap();
    process.resize_console(80, 25).unwrap();
    drop((container, process, guest));
    agent.join().unwrap();
}

/// A process that nobody waits for any more is stopped, also if it has only just
/// started.
#[test]
fn a_dropped_process_is_killed() {
    let (guest, agent) = connect(Guest::Linux, |mut agent| {
        for _ in 0..3 {
            let request = agent.expect(Call::EXECUTE);
            agent.answer(&request, &json!({ "ProcessId": 7 }));
            agent.expect(Call::WAIT_FOR_PROCESS);
            let request = agent.expect(Call::SIGNAL_PROCESS);
            assert!(request.body["Options"].is_null());
            agent.answer(&request, &json!({}));
        }
    });
    let container = guest.open_container("container").unwrap();
    let command = || container.command("program").kill_on_drop(true);
    drop(command().spawn().unwrap());
    let soon = Some(Duration::from_secs(1));
    wait_for(command().status_async(), soon, "it still runs").unwrap_err();
    let mut task = Context::from_waker(Waker::noop());
    assert!(pin!(command().spawn_async()).poll(&mut task).is_pending());
    // Also if the connection isn't needed for anything else.
    drop((container, guest));
    agent.join().unwrap();
}

/// An agent can crash if it loses its connection, and its VM with it.
#[test]
fn a_vm_keeps_its_connection_open() {
    let (dropped, go_on) = mpsc::channel();
    let (guest, agent) = connect(Guest::Linux, move |mut agent| {
        agent.run(|_| go_on.recv().unwrap());
        let request = agent.expect(Call::DUMP_STACKS);
        agent.answer(&request, &json!({}));
        agent.0.read(&mut [0]).unwrap()
    });
    let mut listener = GuestListener {
        agent: incoming(),
        entropy: None,
        // The VM has stopped, so this waits for no other agent.
        system: Weak::new(),
        last: Arc::default(),
        time_zone: None,
    };
    listener.last.set(&guest);
    drop(guest.command("program").spawn().unwrap());
    drop(guest);
    dropped.send(()).unwrap();
    let guest = listener.accept_again(None).unwrap();
    guest.dump_stacks().unwrap();

    guest.close();
    assert_eq!(agent.join().unwrap(), 0);
    let error = listener.accept_again(None).unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_SYSTEM_ALREADY_STOPPED);
}

fn incoming() -> Incoming {
    let port = Guid::new().unwrap().to_u128() as u32;
    Incoming::new(HvSocketAddr::vsock(vm_id::LOOPBACK, port), Guest::Linux).unwrap()
}

/// A connection can end while it waits to be accepted, such as when the VM is
/// paused. While an agent is connected, nothing else can connect.
#[test]
fn only_an_agent_is_accepted() {
    let mut incoming = incoming();
    let addr = incoming.addr;
    for _ in 0..2 {
        let agent = std::thread::spawn(move || {
            drop(Agent::dial(addr));
            let mut agent = Agent::dial(addr);
            agent.negotiate();
            agent
        });
        let guest = wait_for(incoming.connected(None), TIMEOUT, "it didn't connect").unwrap();
        let error = HvSocketStream::connect(addr, TIMEOUT).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused, "{error:?}");
        drop((guest, agent.join().unwrap()));
    }
}

/// Some agents connect only once.
#[test]
fn giving_up_loses_no_connection() {
    let mut incoming = incoming();
    let addr = incoming.addr;
    let (asked, was_asked) = mpsc::channel();
    let (gave_up, go_on) = mpsc::channel();
    let agent = std::thread::spawn(move || {
        let mut agent = Agent::dial(addr);
        let request = agent.expect(Call::NEGOTIATE);
        asked.send(()).unwrap();
        go_on.recv().unwrap();
        agent.answer(&request, &json!({ "Version": 4, "Capabilities": {} }));
        let request = agent.expect(Call::DUMP_STACKS);
        agent.answer(&request, &json!({}));
    });
    let short = Some(Duration::from_millis(10));
    let started = Instant::now();
    while was_asked.try_recv().is_err() {
        assert!(started.elapsed() < Duration::from_secs(60));
        let error = wait_for(incoming.connected(None), short, "").unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_OPERATION_TIMEOUT, "{error:?}");
    }
    gave_up.send(()).unwrap();
    let guest = wait_for(incoming.connected(None), TIMEOUT, "it was lost").unwrap();
    guest.dump_stacks().unwrap();
    agent.join().unwrap();
}

#[test]
fn capabilities_keep_what_the_guest_sent() {
    let sent = json!({
        "SendHostCreateMessage": true,
        "SendHostStartMessage": true,
        "HvSocketConfigOnStartup": true,
        "SendLifecycleNotifications": true,
        "ModifyServiceSettingsSupported": true,
        "SupportedSchemaVersions": [{ "Major": 2, "Minor": 1 }],
        "RuntimeOsType": "Linux",
        "GuestDefinedCapabilities": { "DumpStacksSupported": true },
    });
    let capabilities: GuestCapabilities = serde_json::from_value(sent.clone()).unwrap();
    assert_eq!(to_value(&capabilities), sent);
}
