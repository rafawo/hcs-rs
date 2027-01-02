// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A Hyper-V socket between a test and a program in its container, which is
//! this test program itself.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use hcs_rs::Guid;
use hcs_rs::container::{Container, Stdio};
use hcs_rs::schema::hvsocket::HvSocketServiceConfig;
use hcs_rs::sockets::{HvSocketAddr, HvSocketListener, HvSocketStream, vm_id};

/// The service that the program in the container listens on.
pub const SERVICE: Guid = Guid::from_u128(0x5d3a1c52_8c0f_4f0e_9d5e_2b7a64c1e0f3);

/// Lets administrators use it.
pub fn config() -> HvSocketServiceConfig {
    let administrators = "D:P(A;;FA;;;SY)(A;;FA;;;BA)".to_owned();
    HvSocketServiceConfig {
        bind_security_descriptor: Some(administrators.clone()),
        connect_security_descriptor: Some(administrators),
        allow_wildcard_binds: true,
        ..HvSocketServiceConfig::default()
    }
}

/// Copies this program into `folder`, with the DLLs it needs that Nano Server
/// doesn't have.
pub fn copy_program(folder: &Path) {
    let system = Path::new(r"C:\Windows\System32");
    for (from, to) in [
        (std::env::current_exe().unwrap(), "test.exe"),
        (system.join("vcruntime140.dll"), "vcruntime140.dll"),
        (system.join("virtdisk.dll"), "virtdisk.dll"),
    ] {
        std::fs::copy(&from, folder.join(to)).unwrap();
    }
}

/// What the host sends before it is gone: more than Windows keeps for a program
/// that doesn't read yet.
fn parting() -> Vec<u8> {
    (0..60_000u32).map(|i| (i % 251) as u8).collect()
}

/// Runs in the container.
#[test]
#[ignore = "for `check`"]
fn serves() {
    let addr = HvSocketAddr::new(vm_id::WILDCARD, SERVICE);
    let mut listener = HvSocketListener::bind(addr).unwrap();
    println!("listening");
    let mut stream = listener.accept(None).unwrap();
    println!("connected by {}", stream.peer_addr());
    let mut text = [0; 5];
    stream.read_exact(&mut text).unwrap();
    stream.write_all(&text.to_ascii_uppercase()).unwrap();
    assert_eq!(stream.read(&mut text).unwrap(), 0);

    let mut stream = listener.accept(None).unwrap();
    let mut request = Vec::new();
    stream.read_to_end(&mut request).unwrap();
    // Each part on its own, and then it closes at once.
    for part in request.chunks(4) {
        stream.write_all(part).unwrap();
    }
    drop(stream);

    let mut stream = listener.accept(None).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let mut data = Vec::new();
    let end = stream.read_to_end(&mut data);
    println!("{} bytes, then {end:?}", data.len());
    assert!(end.is_ok() && data == parting());
    // Nobody reads this any more. A VM still has to stop after it.
    println!("answered: {:?}", stream.write_all(&data));
}

/// Drops a future that waits for data.
#[cfg(feature = "async")]
fn give_up_reading(stream: &mut HvSocketStream) {
    use std::future::Future;
    use std::task::{Context, Waker};

    let mut buffer = [0; 8];
    let read = std::pin::pin!(futures_util::AsyncReadExt::read(stream, &mut buffer));
    let mut context = Context::from_waker(Waker::noop());
    assert!(read.poll(&mut context).is_pending());
}

/// Runs the program, which [`copy_program`] put at `C:\test` in `container`,
/// and connects to it from the host.
pub fn check(container: &Container) {
    let mut child = container
        .command(r"C:\test\test.exe")
        .args(["--exact", "socket::serves", "--ignored", "--nocapture"])
        .user("ContainerAdministrator")
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let listening = output.find(|line| line.as_ref().unwrap().ends_with("listening"));
    let status = listening.is_none().then(|| child.wait().unwrap());
    assert_eq!(status, None, "the program in the container ended");

    let id = container.socket_id().unwrap();
    println!("the container is {id}");
    assert_eq!(container.socket_id().unwrap(), id);
    let addr = HvSocketAddr::new(id, SERVICE);
    let connect = || HvSocketStream::connect(addr, Some(Duration::from_secs(20))).unwrap();
    let mut stream = connect();
    stream.write_all(b"hello").unwrap();
    let mut reply = [0; 5];
    stream.read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"HELLO");
    drop(stream);

    // If something of the reply still waits when the program closes its end, a VM
    // doesn't stop any more.
    let mut stream = connect();
    stream.write_all(b"send this back").unwrap();
    stream.close_write().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    assert_eq!(reply, b"send this back");
    drop(stream);

    #[allow(unused_mut, reason = "without the `async` feature")]
    let mut stream = connect();
    #[cfg(feature = "async")]
    give_up_reading(&mut stream);
    stream.write_all(&parting()).unwrap();
    drop(stream);
    for line in output {
        println!("    {}", line.unwrap());
    }
    assert!(child.wait().unwrap().success());
}
