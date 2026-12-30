// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Runs commands in a real process-isolated Nano Server container.

#![cfg(all(windows, feature = "containers", feature = "layers"))]

mod common;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use common::{nanoserver, temp_dir};
use hcs_rs::computecore::{ComputeSystem, EventKind, EventOptions};
use hcs_rs::container::{Container, ContainerBuilder, Stdio};
use hcs_rs::layers::{LayerStore, StoredLayer};
use hcs_rs::storage::Sandbox;

const TIMEOUT: Duration = Duration::from_secs(60);

/// Nano Server, imported once for all tests.
fn image() -> &'static (LayerStore, StoredLayer) {
    static IMAGE: OnceLock<(LayerStore, StoredLayer)> = OnceLock::new();
    IMAGE.get_or_init(|| {
        let store = LayerStore::open(&temp_dir("container-layers")).unwrap();
        let mut top = None;
        for layer in nanoserver().layers() {
            let diff_id = layer.diff_id().to_string();
            let imported = store.import(&diff_id, top.as_ref(), layer.open().unwrap());
            top = Some(imported.unwrap());
        }
        (store, top.expect("Nano Server has layers"))
    })
}

/// A running container, and what it runs on.
fn start(name: &str, build: impl FnOnce(ContainerBuilder) -> ContainerBuilder) -> Running {
    let (_, top) = image();
    let dir = temp_dir(name);
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&top.layer_data().unwrap()).unwrap();
    let id = format!("hcs-rs-test-{name}-{}", std::process::id());
    let container = build(Container::builder(&id)).create(mounted).unwrap();
    container.start().unwrap();
    Running {
        container,
        sandbox,
        dir,
    }
}

struct Running {
    container: Container,
    sandbox: Sandbox,
    dir: PathBuf,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

#[test]
fn runs_commands() {
    let running = start("commands", |builder| {
        builder.hostname("hcs-test").memory_mb(1024)
    });
    let container = &running.container;

    let output = container
        .command("cmd")
        .args(["/c", "ver"])
        .output()
        .unwrap();
    println!("{output:?}");
    assert!(output.status.success());
    assert!(text(&output.stdout).contains("Microsoft Windows"));
    assert!(output.stderr.is_empty());

    let status = container
        .command("cmd")
        .raw_arg("/c exit 7")
        .status()
        .unwrap();
    assert_eq!(status.code(), 7);

    let output = container
        .command("cmd")
        .raw_arg("/c echo %COMPUTERNAME% %GREETING% %CD%& echo oops 1>&2")
        .env("GREETING", "hello")
        .current_dir(r"C:\Windows")
        .output()
        .unwrap();
    println!("{output:?}");
    let stdout = text(&output.stdout).to_lowercase();
    assert_eq!(stdout, r"hcs-test hello c:\windows");
    assert_eq!(text(&output.stderr), "oops");

    // More than the pipe holds.
    let output = container
        .command("cmd")
        .raw_arg("/c for /l %i in (1,1,20000) do @echo 0123456789")
        .output()
        .unwrap();
    assert_eq!(output.stdout.len(), 20_000 * 12);

    let error = container.command("no-such-program").spawn().unwrap_err();
    println!("{error:#}");

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// The exit can be asked for in every way, even if nothing listened for it
/// when it happened.
#[test]
fn exits_without_a_listener() {
    let running = start("exits", |builder| builder);
    let system = running.container.system();
    let document = r#"{"CommandLine": "cmd /c echo done& exit 5", "CreateStdOutPipe": true}"#;
    let exited = || {
        let (process, info) = system.create_process(document).unwrap();
        assert!(info.stdin.is_none() && info.stderr.is_none());
        let mut text = String::new();
        info.stdout.unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "done\r\n");
        std::thread::sleep(Duration::from_millis(500));
        process
    };
    let code = r#""ExitCode":5"#;

    let document = exited().wait_for_exit(Some(TIMEOUT)).unwrap();
    assert!(document.contains(code), "{document}");

    let process = exited();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let document = runtime.block_on(process.wait_for_exit_async()).unwrap();
    assert!(document.contains(code), "{document}");

    let mut process = exited();
    let (sender, receiver) = std::sync::mpsc::channel();
    process
        .set_callback(EventOptions::empty(), move |event| {
            let _ = sender.send((event.kind(), event.data().map(str::to_owned)));
        })
        .unwrap();
    let (kind, document) = receiver.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(kind, EventKind::ProcessExited);
    assert!(document.unwrap().contains(code));

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn talks_to_a_process() {
    let running = start("pipes", |builder| builder);
    let container = &running.container;

    // It reads until its input ends.
    let mut child = container
        .command("findstr")
        .arg("a")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    println!("process {}", child.id());
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"banana\r\ncherry\r\napple\r\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "banana\r\napple");

    // A process that would never exit.
    let mut child = container
        .command("cmd")
        .stdin(Stdio::Piped)
        .spawn()
        .unwrap();
    let running_still = child.wait_timeout(Duration::from_millis(500)).unwrap();
    assert_eq!(running_still, None);
    child.kill().unwrap();
    let status = child.wait_timeout(TIMEOUT).unwrap().expect("it was killed");
    println!("killed: {status}");
    assert!(!status.success());
    // Both are fine after the exit.
    child.kill().unwrap();
    assert_eq!(child.wait().unwrap(), status);

    // An interactive session.
    let mut child = container
        .command("cmd")
        .console(100, 30)
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    child.resize_console(120, 40).unwrap();
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"echo in-%OS%\r\nexit 3\r\n").unwrap();
    let mut screen = Vec::new();
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_to_end(&mut screen).unwrap();
    println!("{}", text(&screen));
    assert!(text(&screen).contains("in-Windows_NT"));
    assert_eq!(child.wait().unwrap().code(), 3);

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn awaits_a_container() {
    let running = start("async", |builder| builder.processor_count(1));
    let container = &running.container;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let echo = |word| {
            let command = container.command("cmd").args(["/c", "echo", word]);
            command.output_async()
        };
        let (one, two) = futures_util::future::join(echo("one"), echo("two")).await;
        assert_eq!(text(&one.unwrap().stdout), "one");
        assert_eq!(text(&two.unwrap().stdout), "two");

        let (exit, stop) =
            futures_util::future::join(container.wait_async(), container.terminate_async()).await;
        stop.unwrap();
        println!("{:?}", exit.unwrap());
    });
    // Stopping it again is fine, and so is waiting.
    container.terminate().unwrap();
    container.wait(Some(TIMEOUT)).unwrap();
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn changes_become_a_layer() {
    let host = temp_dir("mapped");
    std::fs::write(host.join("from-host.txt"), "from the host").unwrap();
    let running = start("commit", |builder| {
        builder.map_directory(&host, r"C:\mapped", true)
    });
    let container = &running.container;

    let output = container
        .command("cmd")
        .raw_arg(r"/c type C:\mapped\from-host.txt")
        .output()
        .unwrap();
    assert_eq!(text(&output.stdout), "from the host");
    let output = container
        .command("cmd")
        .raw_arg(r"/c echo x> C:\mapped\new.txt")
        .output()
        .unwrap();
    println!("{output:?}");
    assert!(!host.join("new.txt").exists());

    let status = container
        .command("cmd")
        .raw_arg(r"/c echo made in a container> C:\made.txt")
        .user("ContainerAdministrator")
        .status()
        .unwrap();
    assert!(status.success());

    // Shut down cleanly, so the changes are all on disk.
    container.shutdown().unwrap();
    let exit = container.wait(Some(TIMEOUT)).unwrap();
    println!("{exit:?}");
    let id = container.id().to_owned();
    running.container.close().unwrap();
    assert!(ComputeSystem::open(&id).is_err());

    let (store, top) = image();
    let layer = store.commit(&running.sandbox, top).unwrap();
    let made = std::fs::read(layer.path().join(r"Files\made.txt")).unwrap();
    assert_eq!(text(&made), "made in a container");
    store.remove(&layer).unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn dropping_a_container_stops_it() {
    let running = start("drop", |builder| builder);
    let id = running.container.id().to_owned();
    ComputeSystem::open(&id).unwrap();
    drop(running.container);
    assert!(ComputeSystem::open(&id).is_err());
    // Nothing has the sandbox open any more.
    std::fs::remove_file(running.sandbox.vhd()).unwrap();
}

/// A program in a container and one on the host talk over a named pipe.
#[test]
#[cfg(feature = "sockets")]
fn talks_to_the_host_over_a_pipe() {
    use hcs_rs::sockets::NamedPipeOptions;

    let path = format!(r"\\.\pipe\hcs-rs-mapped-{}", std::process::id());
    let mut listener = NamedPipeOptions::new()
        // The container's users are not the host's.
        .security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;WD)")
        .listen(&path)
        .unwrap();
    let running = start("mapped-pipe", |builder| builder.map_pipe(&path, "host"));
    let container = &running.container;

    let child = container
        .command("cmd")
        .raw_arg(r"/c echo from the container> \\.\pipe\host")
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .spawn()
        .unwrap();
    let stream = listener.accept_timeout(TIMEOUT).unwrap();
    let output = child.wait_with_output().unwrap();
    println!("{output:?}");
    let mut received = String::new();
    stream.unwrap().read_to_string(&mut received).unwrap();
    assert_eq!(received.trim(), "from the container");

    let child = container
        .command("cmd")
        .raw_arg(r"/c findstr host < \\.\pipe\host")
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut stream = listener.accept_timeout(TIMEOUT).unwrap().unwrap();
    stream.write_all(b"from the host\r\n").unwrap();
    drop(stream);
    let output = child.wait_with_output().unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "from the host");

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// Lets the containers in a subnet connect to this computer, whose firewall
/// drops that otherwise. The rule is removed on drop.
struct FirewallRule(String);

impl FirewallRule {
    fn new(name: &str, subnet: &str) -> Self {
        let rule = format!("name={name}");
        netsh(&["show", "allprofiles", "state"]);
        netsh(&[
            "firewall",
            "add",
            "rule",
            &rule,
            "dir=in",
            "action=allow",
            "protocol=TCP",
            &format!("remoteip={subnet}"),
        ]);
        Self(rule)
    }
}

impl Drop for FirewallRule {
    fn drop(&mut self) {
        netsh(&["firewall", "delete", "rule", &self.0]);
    }
}

fn netsh(args: &[&str]) {
    let output = std::process::Command::new("netsh")
        .arg("advfirewall")
        .args(args)
        .output()
        .unwrap();
    println!("netsh {args:?}: {}", text(&output.stdout));
}

/// A container on a NAT network has its endpoint's address and reaches the
/// host.
#[test]
fn networks_with_the_host() {
    use hcs_rs::computenetwork::{Endpoint, Namespace, Network};
    use hcs_rs::netschema::{HostComputeEndpoint, HostComputeNamespace, HostComputeNetwork};
    use std::net::TcpListener;

    let name = format!("hcs-rs-nat-{}", std::process::id());
    let network = HostComputeNetwork::nat(&name, "172.29.77.0/24", "172.29.77.1");
    let network = Network::create_from(&network).unwrap();
    let endpoint = network
        .add_endpoint(&HostComputeEndpoint::new(&name))
        .unwrap();
    let document = endpoint.document().unwrap();
    println!("{document:#?}");
    let address = &document.ip_configurations[0].ip_address;
    assert!(address.starts_with("172.29.77."), "{address}");
    let namespace = Namespace::create_from(&HostComputeNamespace::default()).unwrap();
    let (endpoint_id, namespace_id) = (document.id.unwrap(), namespace.id().unwrap());
    namespace.add_endpoint(&endpoint_id).unwrap();

    let running = start("network", |builder| builder.network_namespace(namespace_id));
    let output = running.container.command("ipconfig").output().unwrap();
    println!("{}", text(&output.stdout));
    assert!(text(&output.stdout).contains(address.as_str()));

    let _rule = FirewallRule::new(&name, "172.29.77.0/24");
    let listener = TcpListener::bind("172.29.77.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let len = stream.read(&mut request).unwrap();
        println!("{}", text(&request[..len]));
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
        stream.write_all(reply).unwrap();
    });
    let output = running
        .container
        .command("curl")
        .args(["--silent", "--show-error", "--max-time", "20", &url])
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "hello");
    server.join().unwrap();

    running.container.close().unwrap();
    Namespace::delete(&namespace_id).unwrap();
    Endpoint::delete(&endpoint_id).unwrap();
    Network::delete(&network.id().unwrap()).unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}
