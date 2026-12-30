// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Named pipes and Hyper-V sockets between two ends on this machine.

#![cfg(all(windows, feature = "sockets", feature = "async", feature = "tokio"))]

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

use hcs_rs::sockets::{
    HvSocketAddr, HvSocketListener, HvSocketStream, NamedPipeListener, NamedPipeOptions,
    NamedPipeStream, vm_id,
};
use winutils_rs::guid::Guid;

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
fn pipe_carries_bytes_both_ways() {
    let path = pipe_path("bytes");
    let mut listener = NamedPipeListener::bind(&path).unwrap();
    assert!(
        listener
            .accept_timeout(Duration::from_millis(50))
            .unwrap()
            .is_none()
    );
    // Several clients, one after another.
    for number in 0..3u8 {
        let mut client = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
        let mut server = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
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
    let mut client = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
    client.write_all(b"hi").unwrap();
    drop(client);
    let mut data = String::new();
    let mut server = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
    server.read_to_string(&mut data).unwrap();
    assert_eq!(data, "hi");
}

#[test]
fn message_pipe_ends_one_direction() {
    let path = pipe_path("messages");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)")
        .listen(&path)
        .unwrap();
    let client = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
    let server = listener.accept().unwrap();
    request_and_reply(
        client,
        server,
        |client| client.close_write().unwrap(),
        |server| server.close_write().unwrap(),
    );
}

/// The end isn't lost when it is already there, right behind the data.
#[test]
fn message_pipe_ends_right_after_the_data() {
    let path = pipe_path("queued");
    let mut listener = NamedPipeOptions::new()
        .message_mode(true)
        .listen(&path)
        .unwrap();
    let mut client = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
    let mut server = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
    // Everything is written before the other end reads.
    client.write_all(b"one").unwrap();
    client.write_all(b"two").unwrap();
    client.close_write().unwrap();
    let mut data = String::new();
    server.read_to_string(&mut data).unwrap();
    assert_eq!(data, "onetwo");
    server.write_all(b"three").unwrap();
    server.close_write().unwrap();
    let mut data = String::new();
    client.read_to_string(&mut data).unwrap();
    assert_eq!(data, "three");

    // A message that is longer than one read.
    let long = large()[..200_000].to_vec();
    let sent = long.clone();
    let client = std::thread::spawn(move || {
        let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.write_all(&sent)
    });
    let mut server = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
    let mut data = Vec::new();
    server.read_to_end(&mut data).unwrap();
    assert!(data == long);
    client.join().unwrap().unwrap();
}

#[test]
fn pipe_errors() {
    let path = pipe_path("errors");
    let error = NamedPipeStream::connect(&path, TIMEOUT).unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::NotFound);

    let listener = NamedPipeListener::bind(&path).unwrap();
    let error = NamedPipeListener::bind(&path).unwrap_err();
    println!("{error}");
    // One client waits to be accepted, so the pipe is busy for the next.
    let _client = NamedPipeStream::connect(&path, TIMEOUT).unwrap();
    let error = NamedPipeStream::connect(&path, Duration::from_millis(100)).unwrap_err();
    println!("{error}");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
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

#[test]
fn hyper_v_socket_loopback() {
    let addr = loopback();
    let mut listener = HvSocketListener::bind(addr).unwrap();
    assert!(
        listener
            .accept_timeout(Duration::from_millis(50))
            .unwrap()
            .is_none()
    );
    for _ in 0..2 {
        let client = std::thread::spawn(move || HvSocketStream::connect(addr, TIMEOUT));
        let server = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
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

#[test]
fn hyper_v_socket_that_nobody_listens_on() {
    let error = HvSocketStream::connect(loopback(), Duration::from_secs(2)).unwrap_err();
    println!("{:?}: {error}", error.kind());
}

/// Apart from the others because `std::io::Read` has methods of the same names.
mod asynchronous {
    use super::{TIMEOUT, large, loopback, pipe_path, runtime};
    use hcs_rs::sockets::{HvSocketListener, HvSocketStream, NamedPipeOptions, NamedPipeStream};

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
                let stream = NamedPipeStream::connect_async(&path, TIMEOUT)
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

    #[test]
    fn hyper_v_socket_with_futures_io() {
        use futures_util::io::{AsyncReadExt, AsyncWriteExt};

        let addr = loopback();
        let mut listener = HvSocketListener::bind(addr).unwrap();
        runtime().block_on(async {
            let (client, server) = futures_util::future::join(
                HvSocketStream::connect_async(addr, TIMEOUT),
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
