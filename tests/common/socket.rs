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

/// Runs in the container.
#[test]
#[ignore = "for `reaches`"]
fn echoes() {
    let addr = HvSocketAddr::new(vm_id::WILDCARD, SERVICE);
    let mut listener = HvSocketListener::bind(addr).unwrap();
    println!("listening");
    let mut stream = listener.accept(None).unwrap();
    println!("connected by {}", stream.peer_addr());
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    stream.write_all(text.to_uppercase().as_bytes()).unwrap();
    stream.close_write().unwrap();
}

/// Runs the program, which [`copy_program`] put at `C:\test` in `container`,
/// and connects to it from the host.
pub fn check(container: &Container) {
    let mut child = container
        .command(r"C:\test\test.exe")
        .args(["--exact", "socket::echoes", "--ignored", "--nocapture"])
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
    let mut stream = HvSocketStream::connect(addr, Some(Duration::from_secs(20))).unwrap();
    stream.write_all(b"hello").unwrap();
    stream.close_write().unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert_eq!(reply, "HELLO");
    assert!(child.wait().unwrap().success());
}
