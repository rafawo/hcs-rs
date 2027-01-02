// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Named pipes and Hyper-V sockets between two ends on this machine.

#![cfg(all(windows, feature = "sockets", feature = "async", feature = "tokio"))]

use std::fs::File;
use std::future::Future;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::pin::pin;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use hcs_rs::sockets::{
    HvSocketAddr, HvSocketListener, HvSocketStream, NamedPipeListener, NamedPipeOptions,
    NamedPipeStream, vm_id,
};
use hcs_rs::{HResult, codes};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, DisconnectNamedPipe, PIPE_TYPE_MESSAGE};
use winutils_rs::guid::Guid;
use winutils_rs::security::SecurityDescriptor;

const TIMEOUT: Duration = Duration::from_secs(30);

fn pipe_path(name: &str) -> String {
    format!(r"\\.\pipe\hcs-rs-sockets-{name}-{}", std::process::id())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

/// More than any buffer on the way.
fn large() -> Vec<u8> {
    (0..1_000_000u32).map(|i| (i % 251) as u8).collect()
}

/// Sends a request, ends it, and reads the reply, while the other end does
/// the opposite.
fn request_and_reply<C, S>(
    mut client: C,
    mut server: S,
    end_client: fn(&mut C),
    end_server: fn(&mut S),
) where
    C: Read + Write + Send + 'static,
    S: Read + Write,
{
    let client = std::thread::spawn(move || {
        client.write_all(&large()).unwrap();
        end_client(&mut client);
        let mut reply = String::new();
        client.read_to_string(&mut reply).unwrap();
        // The end stays the end.
        assert_eq!(client.read(&mut [0; 8]).unwrap(), 0);
        reply
    });
    let mut request = Vec::new();
    server.read_to_end(&mut request).unwrap();
    assert!(request == large());
    server.write_all(b"done").unwrap();
    end_server(&mut server);
    assert_eq!(client.join().unwrap(), "done");
}

#[test]
fn threads_can_share_them() {
    fn check<T: Send + Sync>() {}
    check::<NamedPipeListener>();
    check::<NamedPipeStream>();
    check::<HvSocketListener>();
    check::<HvSocketStream>();
}

#[test]
fn pipe_carries_bytes_both_ways() {
    let path = pipe_path("bytes");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    let error = listener
        .accept(Some(Duration::from_millis(50)))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    // Several clients, one after another.
    for number in 0..3u8 {
        let mut client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
        let mut server = listener.accept(Some(TIMEOUT)).unwrap();
        client.write_all(&[number; 3]).unwrap();
        let mut data = [0; 3];
        server.read_exact(&mut data).unwrap();
        assert_eq!(data, [number; 3]);
        server.write_all(b"bye").unwrap();
        assert_eq!(
            server.close_write().unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        // What was written is still read after the other end is gone.
        drop(server);
        let mut data = String::new();
        client.read_to_string(&mut data).unwrap();
        assert_eq!(data, "bye");
    }
}

#[test]
fn pipe_client_that_leaves_early_is_still_read() {
    let path = pipe_path("early");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    let mut client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    client.write_all(b"hi").unwrap();
    drop(client);
    let mut data = String::new();
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    server.read_to_string(&mut data).unwrap();
    assert_eq!(data, "hi");
}

/// The pipe's access list, in SDDL.
fn access(stream: &NamedPipeStream) -> String {
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    let mut descriptor = null_mut();
    // SAFETY: the handle is open, and `descriptor` receives a descriptor that
    // `LocalFree` frees. The rest is optional.
    let descriptor = unsafe {
        let result = GetSecurityInfo(
            stream.as_raw_handle(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        assert_eq!(result, 0);
        SecurityDescriptor::from_raw(descriptor).unwrap()
    };
    descriptor.to_sddl().unwrap()
}

/// Windows' own default lets everyone read, also who isn't signed in.
#[test]
fn others_cant_use_a_pipe_by_default() {
    let path = pipe_path("default");
    let _listener = NamedPipeListener::bind(&path).unwrap();
    let access = access(&NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap());
    println!("{access}");
    assert_eq!(access.matches("(A;").count(), 3, "{access}");
    assert!(access.contains(";;;BA)"), "{access}");
    assert!(!access.contains(";;;WD)"), "{access}");
    assert!(!access.contains(";;;AN)"), "{access}");
}

/// Whoever can connect with the rights that the documentation gives other
/// users can't listen on the pipe too.
#[test]
fn pipe_clients_cant_take_the_servers_place() {
    let path = pipe_path("rights");
    // This program is such a client itself, so it can't go on listening.
    let mut listener = NamedPipeOptions::new()
        .security_descriptor("D:P(A;;0x12019b;;;WD)")
        .listen(&path)
        .unwrap();
    let mut client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    client.write_all(b"hi").unwrap();
    server.write_all(b"hi").unwrap();
    client.read_exact(&mut [0; 2]).unwrap();
    server.read_exact(&mut [0; 2]).unwrap();
    let error = listener.accept(Some(TIMEOUT)).unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

/// A server can act as its client, with all rights of its user, unless the client
/// forbids that.
#[test]
fn pipe_servers_cant_act_as_their_clients() {
    use windows_sys::Win32::Foundation::ERROR_CANT_OPEN_ANONYMOUS;
    use windows_sys::Win32::Security::{RevertToSelf, TOKEN_QUERY};
    use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

    let path = pipe_path("clients-rights");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    // Whether the server gets the token of its client, which has sent something.
    let mut impersonate = |mut client: Box<dyn Write>| {
        let mut server = listener.accept(Some(TIMEOUT)).unwrap();
        client.write_all(b"x").unwrap();
        server.read_exact(&mut [0]).unwrap();
        let mut token = null_mut();
        // SAFETY: the pipe is open, the other handle means this thread, and `token`
        // receives a handle that nobody else owns.
        unsafe {
            assert_ne!(ImpersonateNamedPipeClient(server.as_raw_handle()), 0);
            let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token);
            let error = std::io::Error::last_os_error();
            assert_ne!(RevertToSelf(), 0);
            (opened != 0)
                .then(|| OwnedHandle::from_raw_handle(token))
                .ok_or(error)
        }
    };
    impersonate(Box::new(plain_client(&path))).unwrap();
    let client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    let error = impersonate(Box::new(client)).unwrap_err();
    let forbidden = ERROR_CANT_OPEN_ANONYMOUS as i32;
    assert_eq!(error.raw_os_error(), Some(forbidden), "{error}");
}

#[test]
fn other_machines_cant_connect_to_a_pipe() {
    // File sharing connects then, as it does for other machines.
    let connect = |path: &str| {
        let path = path.replace(r"\\.\", r"\\localhost\");
        File::options().read(true).write(true).open(path)
    };
    let path = pipe_path("open-to-others");
    let _server = plain_server(&path);
    connect(&path).unwrap();

    let path = pipe_path("only-here");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    println!("{}", connect(&path).unwrap_err());
    let _client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    listener.accept(Some(TIMEOUT)).unwrap();
}

#[test]
fn message_pipe_ends_one_direction() {
    let path = pipe_path("messages");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)")
        .listen(&path)
        .unwrap();
    let client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    let server = listener.accept(Some(TIMEOUT)).unwrap();
    request_and_reply(
        client,
        server,
        |client| client.close_write().unwrap(),
        |server| server.close_write().unwrap(),
    );
}

/// The client's end of a pipe, as most programs open it: it reads bytes, also
/// across messages.
fn plain_client(path: &str) -> File {
    let mut options = File::options();
    options.read(true).write(true).open(path).unwrap()
}

/// The server's end of a pipe in message mode, which writes at once and waits
/// for nobody.
fn plain_server(path: &str) -> File {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: the path is NUL-terminated, and the handle is checked and owned
    // by nobody else.
    unsafe {
        let handle = CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_MESSAGE,
            1,
            4096,
            4096,
            0,
            null(),
        );
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        File::from_raw_handle(handle)
    }
}

/// Reads to the end on another thread, as a test shouldn't hang if there is no
/// end.
fn read_all(mut stream: impl Read + Send + 'static) -> String {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut data = String::new();
        let result = stream.read_to_string(&mut data);
        sender.send(result.map(|_| data))
    });
    receiver.recv_timeout(TIMEOUT).unwrap().unwrap()
}

/// The end isn't lost when it is already there, right behind the data.
#[test]
fn message_pipe_ends_right_after_the_data() {
    let path = pipe_path("queued");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    // These write everything before the other end reads.
    let write = |file: &mut File| {
        file.write_all(b"one").unwrap();
        file.write_all(b"two").unwrap();
        assert_eq!(file.write(b"").unwrap(), 0);
    };
    let mut client = plain_client(&path);
    let server = listener.accept(Some(TIMEOUT)).unwrap();
    write(&mut client);
    assert_eq!(read_all(server), "onetwo");

    let path = pipe_path("queued-by-the-server");
    let mut server = plain_server(&path);
    let client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    write(&mut server);
    assert_eq!(read_all(client), "onetwo");
}

/// A message that is longer than one read.
#[test]
fn message_pipe_takes_long_messages() {
    let path = pipe_path("long");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let client = std::thread::spawn(move || {
        let mut file = File::options().write(true).open(path)?;
        file.write_all(&large()[..200_000])
    });
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    let mut data = Vec::new();
    server.read_to_end(&mut data).unwrap();
    assert!(data == large()[..200_000]);
    client.join().unwrap().unwrap();
    // It is gone, so it can't read an end.
    let error = server.close_write().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
}

/// Who reads bytes, as most programs do, sees the end too, also if it comes
/// late to read the data before it.
#[test]
fn message_pipe_ends_for_a_reader_of_bytes() {
    let path = pipe_path("bytes-of-messages");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let client = plain_client(&path);
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    let writer = std::thread::spawn(move || {
        server.write_all(b"one")?;
        server.close_write()?;
        // The connection is still open.
        let error = server.write(b"two").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        std::io::Result::Ok(server)
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!writer.is_finished(), "the client read nothing yet");
    assert_eq!(read_all(client), "one");
    writer.join().unwrap().unwrap();
}

/// A future that is dropped while it waits for the other end to read leaves
/// the stream as one that doesn't write any more.
#[test]
fn message_pipe_ends_after_a_dropped_future() {
    let path = pipe_path("dropped");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let client = plain_client(&path);
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    server.write_all(b"one").unwrap();
    {
        let close = pin!(server.close_write_async());
        let mut context = Context::from_waker(Waker::noop());
        assert!(close.poll(&mut context).is_pending());
    }
    let error = server.write(b"two").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    let ended = std::thread::spawn(move || server.close_write().map(|()| server));
    assert_eq!(read_all(client), "one");
    ended.join().unwrap().unwrap();
}

/// A stream can be dropped while it waits for the other end to read, which
/// still gets everything.
#[test]
fn message_pipe_that_is_dropped_while_it_ends() {
    let path = pipe_path("dropped-stream");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let client = plain_client(&path);
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    server.write_all(b"one").unwrap();
    {
        let close = pin!(server.close_write_async());
        let mut context = Context::from_waker(Waker::noop());
        assert!(close.poll(&mut context).is_pending());
    }
    drop(server);
    assert_eq!(read_all(client), "one");
}

/// Half of a pipe in byte mode can't say that it is done.
#[test]
fn half_of_a_byte_pipe_has_no_end() {
    let path = pipe_path("half");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    let _client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    let server = listener.accept(Some(TIMEOUT)).unwrap();
    let (_reader, mut writer) = server.into_split();
    writer.write_all(b"one").unwrap();
    let error = writer.finish().unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

/// Some servers disconnect a client that they are done with. It can't read
/// what was left then, but this one has read everything.
#[test]
fn pipe_that_the_server_disconnects_has_an_end() {
    let path = pipe_path("disconnected");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    let mut client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    let mut server = listener.accept(Some(TIMEOUT)).unwrap();
    server.write_all(b"bye").unwrap();
    client.read_exact(&mut [0; 3]).unwrap();
    // SAFETY: the handle is open.
    assert_ne!(unsafe { DisconnectNamedPipe(server.as_raw_handle()) }, 0);
    assert_eq!(client.read(&mut [0; 8]).unwrap(), 0);
}

/// A program that needs more than `connect` offers opens the pipe itself.
#[test]
fn pipe_from_a_handle() {
    let path = pipe_path("handle");
    let open = |flags| {
        let mut options = File::options();
        let options = options.read(true).write(true).custom_flags(flags);
        OwnedHandle::from(options.open(&path).unwrap())
    };
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let handle = open(FILE_FLAG_OVERLAPPED);
    let raw = handle.as_raw_handle();
    let client = NamedPipeStream::try_from(handle).unwrap();
    assert_eq!(client.as_handle().as_raw_handle(), raw);
    request_and_reply(
        client,
        listener.accept(Some(TIMEOUT)).unwrap(),
        |client| client.close_write().unwrap(),
        |server| server.close_write().unwrap(),
    );

    // One that isn't for overlapped I/O, and one that isn't a pipe.
    let error = NamedPipeStream::try_from(open(0)).unwrap_err();
    println!("{error}");
    let file = File::open(std::env::current_exe().unwrap()).unwrap();
    let error = NamedPipeStream::try_from(OwnedHandle::from(file)).unwrap_err();
    println!("{error}");
}

/// Checks an error's kind, its code, and that it says where it happened.
fn check_error(error: std::io::Error, kind: ErrorKind, code: HResult, place: &str) {
    println!("{error:#}");
    assert_eq!(error.kind(), kind);
    assert!(format!("{error:#}").contains(place));
    assert_eq!(hcs_rs::Error::from(error).code(), code);
}

#[test]
fn pipe_errors() {
    let path = pipe_path("errors");
    check_error(
        NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap_err(),
        ErrorKind::NotFound,
        codes::ERROR_FILE_NOT_FOUND,
        &path,
    );

    let listener = NamedPipeListener::bind(&path).unwrap();
    check_error(
        NamedPipeListener::bind(&path).unwrap_err(),
        ErrorKind::PermissionDenied,
        codes::ERROR_ACCESS_DENIED,
        &path,
    );
    // One client waits to be accepted, so the pipe is busy for the next.
    let _client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    check_error(
        NamedPipeStream::connect(&path, Some(Duration::from_millis(100))).unwrap_err(),
        ErrorKind::TimedOut,
        codes::ERROR_TIMEOUT,
        &path,
    );
    drop(listener);

    let error = NamedPipeOptions::new()
        .security_descriptor("nonsense")
        .listen(&path)
        .unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(
        NamedPipeListener::bind("\\\\.\\pipe\\a\0b")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
}

fn loopback() -> HvSocketAddr {
    HvSocketAddr::new(vm_id::LOOPBACK, Guid::new().unwrap())
}

/// Tests with Hyper-V sockets take turns. If one closes only half of a connection
/// while others are open, Windows Server 2022 can freeze.
fn alone() -> MutexGuard<'static, ()> {
    static ONLY: Mutex<()> = Mutex::new(());
    ONLY.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn hyper_v_socket_loopback() {
    let _alone = alone();
    let addr = loopback();
    let mut listener = HvSocketListener::bind(addr).unwrap();
    let error = listener
        .accept(Some(Duration::from_millis(50)))
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    for _ in 0..2 {
        let client = std::thread::spawn(move || HvSocketStream::connect(addr, Some(TIMEOUT)));
        let server = listener.accept(Some(TIMEOUT)).unwrap();
        let client = client.join().unwrap().unwrap();
        println!(
            "client {}, server {}",
            client.peer_addr(),
            server.peer_addr()
        );
        assert_eq!(client.peer_addr(), addr);
        request_and_reply(
            client,
            server,
            |client| client.close_write().unwrap(),
            |server| server.close_write().unwrap(),
        );
    }
}

/// Many VMs can connect at the same moment.
#[test]
fn hyper_v_sockets_wait_until_they_are_accepted() {
    const CLIENTS: usize = 50;
    let _alone = alone();
    let addr = loopback();
    let mut listener = HvSocketListener::bind(addr).unwrap();
    let clients: Vec<_> = (0..CLIENTS)
        .map(|_| {
            std::thread::spawn(move || {
                let mut stream = HvSocketStream::connect(addr, Some(TIMEOUT))?;
                let mut answer = [0];
                stream.read_exact(&mut answer).map(|()| answer)
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(500));
    let accepted = (0..CLIENTS).map(|_| {
        let mut stream = listener.accept(Some(TIMEOUT)).unwrap();
        stream.write_all(&[7]).unwrap();
        stream
    });
    let accepted: Vec<_> = accepted.collect();
    for client in clients {
        assert_eq!(client.join().unwrap().unwrap(), [7]);
    }
    drop(accepted);
}

/// The other end can be late to read, also if the half that reads here is
/// gone.
#[test]
fn hyper_v_socket_half_that_finishes_loses_nothing() {
    let _alone = alone();
    for len in [10_000, 1_000_000] {
        let addr = loopback();
        let mut listener = HvSocketListener::bind(addr).unwrap();
        let client = std::thread::spawn(move || {
            let stream = HvSocketStream::connect(addr, Some(TIMEOUT)).unwrap();
            let (_, mut writer) = stream.into_split();
            writer.write_all(&large()[..len]).unwrap();
            writer.finish().unwrap();
        });
        let mut server = listener.accept(Some(TIMEOUT)).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let mut data = Vec::new();
        server.read_to_end(&mut data).unwrap();
        assert!(data == large()[..len]);
        client.join().unwrap();
    }
}

/// The reply can be longer than what is read ahead, and its reader can be the one
/// that waits, or not.
#[test]
fn hyper_v_socket_half_reads_on_after_the_other_finished() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Reader {
        /// It reads before the other half finishes.
        Waits,
        Follows,
        /// What came first has filled everything by then.
        Late,
    }
    let _alone = alone();
    for when in [Reader::Waits, Reader::Follows, Reader::Late] {
        let addr = loopback();
        let mut listener = HvSocketListener::bind(addr).unwrap();
        let client = std::thread::spawn(move || {
            let stream = HvSocketStream::connect(addr, Some(TIMEOUT)).unwrap();
            let (mut reader, mut writer) = stream.into_split();
            let (finished, go_on) = std::sync::mpsc::channel();
            let reply = std::thread::spawn(move || {
                if when != Reader::Waits {
                    go_on.recv().unwrap();
                }
                if when == Reader::Late {
                    std::thread::sleep(Duration::from_millis(500));
                }
                let mut reply = Vec::new();
                reader.read_to_end(&mut reply).unwrap();
                reply
            });
            std::thread::sleep(Duration::from_millis(200));
            writer.write_all(b"request").unwrap();
            writer.finish().unwrap();
            let _ = finished.send(());
            reply.join().unwrap()
        });
        let mut server = listener.accept(Some(TIMEOUT)).unwrap();
        let mut request = Vec::new();
        server.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"request");
        for part in large().chunks(150_000) {
            server.write_all(part).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(server);
        assert!(client.join().unwrap() == large());
    }
}

/// Windows ends the whole connection if a read is cancelled, or if the socket
/// closes meanwhile. Then the other end doesn't get what it hasn't read yet,
/// but for the last 16 KiB.
#[test]
fn hyper_v_socket_that_reads_no_more_loses_nothing() {
    #[derive(Debug, Clone, Copy)]
    enum Read {
        Nothing,
        /// It waits for data when it is dropped.
        Waiting,
        /// There is data that it never got.
        Unread,
    }
    type End = fn(HvSocketStream);
    let ends: [(&str, End); 5] = [
        ("at once", drop),
        ("the reader first", |stream| {
            let (reader, writer) = stream.into_split();
            drop(reader);
            drop(writer);
        }),
        ("the writer first", |stream| {
            let (reader, writer) = stream.into_split();
            drop(writer);
            drop(reader);
        }),
        ("the reader, then finish", |stream| {
            let (reader, writer) = stream.into_split();
            drop(reader);
            writer.finish().unwrap();
        }),
        ("finish, then the reader", |stream| {
            let (reader, writer) = stream.into_split();
            writer.finish().unwrap();
            drop(reader);
        }),
    ];
    let _alone = alone();
    let len = 60_000;
    for (how, end) in ends {
        for read in [Read::Nothing, Read::Waiting, Read::Unread] {
            let addr = loopback();
            let mut listener = HvSocketListener::bind(addr).unwrap();
            let client = std::thread::spawn(move || HvSocketStream::connect(addr, Some(TIMEOUT)));
            let mut server = listener.accept(Some(TIMEOUT)).unwrap();
            let mut client = client.join().unwrap().unwrap();
            match read {
                Read::Nothing => {}
                Read::Waiting => asynchronous::give_up_reading(&mut client),
                Read::Unread => server.write_all(b"unread").unwrap(),
            }
            let thread = std::thread::spawn(move || {
                client.write_all(&large()[..len]).unwrap();
                end(client);
            });
            std::thread::sleep(Duration::from_millis(100));
            let mut data = Vec::new();
            let result = server.read_to_end(&mut data);
            println!("{how}, {read:?}: {} bytes, {result:?}", data.len());
            assert!(data == large()[..len]);
            assert!(result.is_ok());
            thread.join().unwrap();
        }
    }
}

/// Windows cancels what a thread has started when it ends, but not if it is
/// started in the way that this crate does it.
#[test]
fn threads_can_end_after_they_waited_for_a_client() {
    fn wait_elsewhere<L: Send + 'static, S: 'static>(
        mut listener: L,
        accept: fn(&mut L, Option<Duration>) -> std::io::Result<S>,
    ) -> L {
        let moment = Duration::from_millis(50);
        let waited = std::thread::spawn(move || {
            let result = accept(&mut listener, Some(moment)).map(drop);
            assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
            listener
        });
        let listener = waited.join().unwrap();
        std::thread::sleep(moment);
        listener
    }

    let addr = loopback();
    let listener = HvSocketListener::bind(addr).unwrap();
    let mut listener = wait_elsewhere(listener, HvSocketListener::accept);
    let client = std::thread::spawn(move || HvSocketStream::connect(addr, Some(TIMEOUT)));
    listener.accept(Some(TIMEOUT)).unwrap();
    client.join().unwrap().unwrap();

    let path = pipe_path("elsewhere");
    let listener = NamedPipeListener::bind(&path).unwrap();
    let mut listener = wait_elsewhere(listener, NamedPipeListener::accept);
    let _client = NamedPipeStream::connect(&path, Some(TIMEOUT)).unwrap();
    listener.accept(Some(TIMEOUT)).unwrap();
}

#[test]
fn hyper_v_socket_that_nobody_listens_on() {
    let addr = loopback();
    let start = Instant::now();
    let error = HvSocketStream::connect(addr, Some(TIMEOUT)).unwrap_err();
    println!("after {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(1));
    check_error(
        error,
        ErrorKind::ConnectionRefused,
        codes::WSAECONNREFUSED,
        &addr.to_string(),
    );
}

/// Apart from the others because `std::io::Read` has methods of the same names.
mod asynchronous {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Waker};

    use super::{TIMEOUT, alone, large, loopback, pipe_path, runtime};
    use hcs_rs::sockets::{
        HvSocketListener, HvSocketStream, NamedPipeListener, NamedPipeOptions, NamedPipeStream,
    };

    /// Drops a future that waits for data.
    pub fn give_up_reading(stream: &mut HvSocketStream) {
        let mut buffer = [0; 8];
        let read = pin!(futures_util::AsyncReadExt::read(stream, &mut buffer));
        let mut context = Context::from_waker(Waker::noop());
        assert!(read.poll(&mut context).is_pending());
    }

    #[test]
    fn pipe_with_tokio() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let path = pipe_path("tokio");
        let mut listener = NamedPipeOptions::new()
            .message_mode(true)
            .listen(&path)
            .unwrap();
        runtime().block_on(async {
            let client = async {
                let stream = NamedPipeStream::connect_async(&path, Some(TIMEOUT))
                    .await
                    .unwrap();
                // Both directions at once, on one connection.
                let (mut reader, mut writer) = stream.into_split();
                let write = async {
                    writer.write_all(&large()).await.unwrap();
                    writer.shutdown().await.unwrap();
                };
                let mut echo = Vec::new();
                let (_, read) =
                    futures_util::future::join(write, reader.read_to_end(&mut echo)).await;
                read.unwrap();
                assert!(echo == large());
            };
            let server = async {
                let mut stream = listener.accept_async().await.unwrap();
                let mut buffer = [0; 5000];
                loop {
                    let len = stream.read(&mut buffer).await.unwrap();
                    if len == 0 {
                        break;
                    }
                    stream.write_all(&buffer[..len]).await.unwrap();
                }
                stream.shutdown().await.unwrap();
            };
            futures_util::future::join(client, server).await;
        });
    }

    /// Code that writes to anything, such as `tokio::io::copy_bidirectional`,
    /// goes on reading when it has nothing more to write.
    #[test]
    fn byte_pipe_shuts_down_without_an_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let path = pipe_path("shutdown");
        let mut listener = NamedPipeListener::bind(&path).unwrap();
        runtime().block_on(async {
            let mut client = NamedPipeStream::connect_async(&path, Some(TIMEOUT))
                .await
                .unwrap();
            let mut server = listener.accept_async().await.unwrap();
            client.write_all(b"one").await.unwrap();
            client.shutdown().await.unwrap();
            assert!(client.write(b"two").await.is_err());
            server.read_exact(&mut [0; 3]).await.unwrap();
            server.write_all(b"three").await.unwrap();
            drop(server);
            let mut reply = String::new();
            client.read_to_string(&mut reply).await.unwrap();
            assert_eq!(reply, "three");
        });
    }

    #[test]
    fn hyper_v_socket_with_futures_io() {
        use futures_util::io::{AsyncReadExt, AsyncWriteExt};

        let _alone = alone();
        let addr = loopback();
        let mut listener = HvSocketListener::bind(addr).unwrap();
        runtime().block_on(async {
            let (client, server) = futures_util::future::join(
                HvSocketStream::connect_async(addr, Some(TIMEOUT)),
                listener.accept_async(),
            )
            .await;
            let (mut client, mut server) = (client.unwrap(), server.unwrap());
            let sent = async {
                client.write_all(&large()).await.unwrap();
                client.close().await.unwrap();
            };
            let mut data = Vec::new();
            let (_, read) = futures_util::future::join(sent, server.read_to_end(&mut data)).await;
            read.unwrap();
            assert!(data == large());
        });
    }
}
