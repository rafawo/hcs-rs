// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Runs commands in host-process containers on Nano Server's files.

#![cfg(all(windows, feature = "containers", feature = "layers"))]

mod common;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::{nanoserver, temp_dir};
use hcs_rs::container::{
    Container, HostProcessContainer, HostProcessContainerBuilder, Output, Stdio,
};
use hcs_rs::layers::{LayerStore, StoredLayer};
use hcs_rs::storage::MountedSandbox;
use winerror_rs::codes;

/// Nano Server, imported once for all tests.
fn image() -> &'static StoredLayer {
    static IMAGE: OnceLock<StoredLayer> = OnceLock::new();
    IMAGE.get_or_init(|| {
        let store = LayerStore::open(&temp_dir("host-layers")).unwrap();
        let mut top = None;
        for layer in nanoserver().layers() {
            let diff_id = layer.diff_id().to_string();
            let imported = store.import(&diff_id, top.as_ref(), layer.open().unwrap());
            top = Some(imported.unwrap());
        }
        top.expect("Nano Server has layers")
    })
}

fn mount(name: &str) -> (PathBuf, MountedSandbox) {
    let dir = temp_dir(name);
    let sandbox = image().create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&image().layer_data().unwrap()).unwrap();
    (dir, mounted)
}

fn create(name: &str, builder: HostProcessContainerBuilder) -> (PathBuf, HostProcessContainer) {
    let (dir, mounted) = mount(name);
    (dir, builder.create(mounted).unwrap())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// Runs `line` with cmd.
fn shell(container: &HostProcessContainer, line: &str) -> Output {
    let output = container.command("cmd").raw_arg(line).output().unwrap();
    println!("{line}: {output:?}");
    output
}

#[test]
fn runs_host_processes() {
    let shared = temp_dir("host-shared");
    std::fs::write(shared.join("from-host.txt"), "from the host").unwrap();
    let builder = HostProcessContainer::builder()
        .memory_mb(512)
        .processor_count(1)
        .storage_limits(5000, 0)
        .map_directory(&shared, r"C:\hcs-rs-shared", false)
        .map_directory(&shared, r"C:\hcs-rs-read-only", true);
    let (dir, container) = create("host-process", builder);

    // Sees the image's files, which the host doesn't see there.
    let output = shell(&container, r"/c dir /b C:\hpc");
    assert!(text(&output.stdout).contains("Windows"));
    assert!(!PathBuf::from(r"C:\hpc\Windows").exists());
    // It is on the host, as this program's user.
    let output = container.command("whoami").output().unwrap();
    println!("{output:?}");
    let user = Command::new("whoami").output().unwrap();
    assert_eq!(text(&output.stdout), text(&user.stdout));
    let output = container
        .command("cmd")
        .raw_arg("/c echo %COMPUTERNAME% %GREETING% %CONTAINER_SANDBOX_MOUNT_POINT%")
        .env("GREETING", "hello")
        .output()
        .unwrap();
    let host = std::env::var("COMPUTERNAME").unwrap();
    let expected = format!(r"{host} hello C:\hpc");
    assert_eq!(text(&output.stdout), expected);
    let folder = container.command("cmd").raw_arg("/c cd");
    let output = folder.clone().output().unwrap();
    assert_eq!(text(&output.stdout), r"C:\hpc");
    let output = folder.current_dir(r"C:\hpc\Windows").output().unwrap();
    assert_eq!(text(&output.stdout), r"C:\hpc\Windows");

    // Mapped folders.
    let output = shell(&container, r"/c type C:\hcs-rs-shared\from-host.txt");
    assert_eq!(text(&output.stdout), "from the host");
    let output = shell(&container, r"/c echo hi> C:\hcs-rs-shared\new.txt");
    assert!(output.status.success());
    assert_eq!(std::fs::read(shared.join("new.txt")).unwrap(), b"hi\r\n");
    let output = shell(&container, r"/c echo hi> C:\hcs-rs-read-only\other.txt");
    assert!(!output.status.success());
    assert!(!shared.join("other.txt").exists());

    // Exit codes, both streams, and more than a pipe holds.
    assert_eq!(shell(&container, "/c exit 7").status.code(), 7);
    let output = shell(&container, "/c echo oops 1>&2");
    assert_eq!(text(&output.stderr), "oops");
    let output = container
        .command("cmd")
        .raw_arg("/c for /l %i in (1,1,20000) do @echo 0123456789")
        .output()
        .unwrap();
    assert_eq!(output.stdout.len(), 20_000 * 12);
    let status = container.command("no-such-program").status().unwrap();
    assert!(!status.success());

    // Standard input.
    let mut child = container
        .command("findstr")
        .arg("needle")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    assert!(container.process_ids().unwrap().contains(&child.id()));
    let timeout = Duration::from_millis(200);
    assert!(child.wait_timeout(timeout).unwrap().is_none());
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"hay\r\nneedle\r\nhay\r\n").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert_eq!(text(&output.stdout), "needle");

    let statistics = container.statistics().unwrap();
    println!("{statistics:#?}");
    assert!(statistics.processor.total_runtime100ns > 0);
    assert!(statistics.memory.memory_usage_commit_peak_bytes > 0);
    container.set_memory_mb(256).unwrap();
    container.set_processor_maximum(10_000).unwrap();
    container.set_processor_affinity(&[(0, 1)]).unwrap();
    assert!(shell(&container, "/c ver").status.success());

    // Closing stops what still runs.
    let ping = container.command("ping").args(["-t", "127.0.0.1"]);
    let mut child = ping.spawn().unwrap();
    container.close().unwrap();
    assert!(!child.wait().unwrap().success());
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&shared).unwrap();
}

#[test]
#[ignore = "another test runs it in a container"]
fn prints_its_arguments() {
    println!();
    println!("folder {:?}", std::env::current_dir().unwrap());
    for argument in std::env::args() {
        println!("argument {argument:?}");
    }
}

/// Nothing in them may start another command, or change on the way.
#[test]
fn passes_arguments_as_they_are() {
    let (dir, container) = create("host-arguments", HostProcessContainer::builder());
    let folder = dir.join("a & b %PATH% ^");
    std::fs::create_dir(&folder).unwrap();
    let program = folder.join("print (1).exe");
    std::fs::copy(std::env::current_exe().unwrap(), program).unwrap();
    let arguments = [
        r#"x" & echo injected & "y"#,
        r#"say "a&b" | more > nul < nul"#,
        "%PATH%",
        "%PATH:a=b%",
        "%PATH:a=b^%",
        "%%PATH%%",
        "100%",
        "^",
        "a^",
        "!PATH!",
        "( ) , ; = @ + ` ~ '",
        "",
        "two  words",
        r"ends in\",
        r#"\"\"#,
        "ñ\t漢字",
        "*",
    ];
    let command = || {
        let command = container.command("print (1).exe");
        command.current_dir(folder.to_str().unwrap())
    };
    let run = [
        "--exact",
        "prints_its_arguments",
        "--ignored",
        "--nocapture",
    ];
    let print = command().args(run).arg("--").args(arguments);
    let output = print.output().unwrap();
    println!("{output:?}");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let output = text(&output.stdout);
    let found = |name| {
        output
            .lines()
            .filter_map(move |line| line.strip_prefix(name))
    };
    let expected = arguments.map(|argument| format!("{argument:?}"));
    // After the program's name, the four of `run` and `--`.
    let printed: Vec<_> = found("argument ").skip(6).collect();
    assert_eq!(printed, expected);
    let last = format!("{:?}", folder.file_name().unwrap());
    let last = last.trim_start_matches('"');
    assert!(found("folder ").all(|folder| folder.ends_with(last)));

    // What can't be passed on.
    for refused in [
        command().arg("two\nlines"),
        command().raw_arg("nul\0"),
        command().current_dir("a\" & echo b"),
        container.command("a\" & echo b"),
        command().env("", "value"),
        command().env("A=B", "value"),
        command().env("A", "nul\0"),
    ] {
        assert_eq!(refused.status().unwrap_err().code(), codes::E_INVALIDARG);
    }
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn kills_a_command_with_what_it_started() {
    let (dir, container) = create("host-kill", HostProcessContainer::builder());
    let ping = || {
        let command = container.command("ping").args(["-t", "127.0.0.1"]);
        let mut child = command.stdout(Stdio::Piped).spawn().unwrap();
        // The cmd has started it once it writes something.
        let stdout = child.stdout.as_mut().unwrap();
        stdout.read_exact(&mut [0; 8]).unwrap();
        child
    };
    let wait_until_gone = |ids: &[u32]| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let runs = || container.process_ids().unwrap();
        while runs().iter().any(|id| ids.contains(id)) {
            assert!(Instant::now() < deadline, "{ids:?} still run");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut killed = ping();
    let processes = container.process_ids().unwrap();
    assert!(processes.len() >= 2, "{processes:?}");
    let other = ping();
    killed.kill().unwrap();
    assert!(!killed.wait().unwrap().success());
    wait_until_gone(&processes);
    assert!(other.wait_timeout(Duration::ZERO).unwrap().is_none());

    let processes = container.process_ids().unwrap();
    other.kill().unwrap();
    wait_until_gone(&processes);
    // Nothing is left to stop.
    other.kill().unwrap();
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn gives_a_console() {
    let (dir, container) = create("host-console", HostProcessContainer::builder());
    let mut child = container.command("cmd").console(80, 25).spawn().unwrap();
    child.resize_console(100, 30).unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = stdout.read_to_end(&mut all);
        all
    });
    stdin.write_all(b"echo con^sole\r\nexit 3\r\n").unwrap();
    let status = child.wait_timeout(Duration::from_secs(60)).unwrap();
    println!("{status:?}");
    child.kill().unwrap();
    // Ends the output, too.
    child.wait().unwrap();
    let output = reader.join().unwrap();
    println!("{}", String::from_utf8_lossy(&output));
    assert_eq!(status.expect("it exits").code(), 3);
    assert!(String::from_utf8_lossy(&output).contains("console"));
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Runs the test below as the system account, through a scheduled task.
#[test]
fn does_what_needs_the_system_account() {
    let dir = temp_dir("host-system");
    let (script, log, done) = (dir.join("run.cmd"), dir.join("log"), dir.join("done"));
    let folder = std::env::current_dir().unwrap();
    let program = std::env::current_exe().unwrap();
    let lines = format!(
        "@echo off\r\n\
         cd /d \"{}\"\r\n\
         \"{}\" --exact as_the_system_account --ignored --nocapture > \"{}\" 2>&1\r\n\
         > \"{done}.tmp\" echo %errorlevel%\r\n\
         move \"{done}.tmp\" \"{done}\"\r\n",
        folder.display(),
        program.display(),
        log.display(),
        done = done.display()
    );
    std::fs::write(&script, lines).unwrap();
    let task = format!("hcs-rs-test-{}", std::process::id());
    let schtasks = |args: &[&str]| {
        let output = Command::new("schtasks").args(args).output().unwrap();
        println!("schtasks {args:?}: {output:?}");
        output.status.success()
    };
    let run = format!("\"{}\"", script.display());
    assert!(schtasks(&[
        "/create", "/f", "/tn", &task, "/ru", "SYSTEM", "/sc", "once", "/st", "00:00", "/tr", &run,
    ]));
    let started = schtasks(&["/run", "/tn", &task]);
    let deadline = Instant::now() + Duration::from_secs(300);
    while started && !done.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    let code = std::fs::read_to_string(&done);
    println!("{}", text(&std::fs::read(&log).unwrap_or_default()));
    schtasks(&["/delete", "/f", "/tn", &task]);
    assert_eq!(code.unwrap().trim(), "0");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
#[ignore = "needs the system account: another test runs it"]
fn as_the_system_account() {
    let service = HostProcessContainer::builder().user(r"NT AUTHORITY\LOCAL SERVICE");
    let (dir, container) = create("host-service", service);
    let output = container.command("whoami").output().unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), r"nt authority\local service");
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    // A user that exists as long as the container.
    let group = HostProcessContainer::builder().user("Administrators");
    let (dir, container) = create("host-group", group);
    let output = container.command("whoami").output().unwrap();
    println!("{output:?}");
    let name = text(&output.stdout);
    let user = name.split('\\').next_back().unwrap();
    assert!(user.starts_with("hcs-rs-"), "{name}");
    let exists = || {
        let output = Command::new("net").args(["user", user]).output();
        output.unwrap().status.success()
    };
    assert!(exists());
    container.close().unwrap();
    assert!(!exists());
    std::fs::remove_dir_all(&dir).unwrap();

    // The processors of a process-isolated container.
    let (dir, mounted) = mount("affinity");
    let id = format!("hcs-rs-test-affinity-{}", std::process::id());
    let container = Container::builder(&id).create(mounted).unwrap();
    container.start().unwrap();
    container.set_processor_affinity(&[(0, 1)]).unwrap();
    let output = container.command("cmd").args(["/c", "ver"]).output();
    assert!(output.unwrap().status.success());
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
