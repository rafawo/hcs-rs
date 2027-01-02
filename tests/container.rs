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
#[path = "common/nano.rs"]
mod nano;
#[path = "common/nat.rs"]
mod nat;
#[cfg(feature = "sockets")]
#[path = "common/socket.rs"]
mod socket;
#[cfg(feature = "sockets")]
#[path = "common/writes.rs"]
mod writes;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use common::temp_dir;
use hcs_rs::codes;
use hcs_rs::computecore::{
    ComputeSystem, EventKind, EventOptions, Operation, Process, service_properties,
};
use hcs_rs::container::{Child, Container, ContainerBuilder, Signal, Stdio};
use hcs_rs::schema::containers::resources::Processor;
use hcs_rs::storage::Sandbox;
use nat::Nat;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::core::BOOL;

const TIMEOUT: Duration = Duration::from_secs(60);

/// A running container, and what it runs on.
fn start(name: &str, build: impl FnOnce(ContainerBuilder) -> ContainerBuilder) -> Running {
    let created = create(name, build);
    created.container.start().unwrap();
    created
}

/// What [`start`] starts.
fn create(name: &str, build: impl FnOnce(ContainerBuilder) -> ContainerBuilder) -> Running {
    let (_, top) = nano::image();
    let dir = temp_dir(name);
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&top.layer_data().unwrap()).unwrap();
    let id = format!("hcs-rs-test-{name}-{}", std::process::id());
    let container = build(Container::builder(&id)).create(mounted).unwrap();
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

    // Nothing in the name of a batch file or its arguments may start another
    // command, or change on the way.
    let folder = r"C:\1% & (2)";
    let written = container
        .command("cmd")
        .raw_arg(r#"/c mkdir "%FOLDER%" & cd /d "%FOLDER%" && echo @echo %*> print.cmd"#)
        .env("FOLDER", folder)
        .output()
        .unwrap();
    assert!(written.status.success(), "{written:?}");
    let batch_file = format!(r"{folder}\print.cmd");
    let print = || container.command(&batch_file);
    for (argument, expected) in [
        ("x&echo injected", r#""x&echo injected""#),
        (r#"" & echo injected & ""#, r#"""" & echo injected & """"#),
        ("%PATH%", r#""%PATH%""#),
        ("100%", r#""100%""#),
        ("a^", r#""a^""#),
        ("", r#""""#),
        ("/plain", "/plain"),
    ] {
        let output = print().args([argument, "end"]).output().unwrap();
        assert_eq!(
            text(&output.stdout),
            format!("{expected} end"),
            "{output:?}"
        );
    }
    for command in [
        // Windows ignores what is at the end of this name.
        container.command(&format!("{batch_file}. ")),
        container.command("print.cmd").current_dir(folder),
        container.command("print.cmd").env("PATH", folder),
    ] {
        let output = command.args(["x&echo injected", "end"]).output().unwrap();
        let printed = text(&output.stdout);
        assert_eq!(printed, r#""x&echo injected" end"#, "{output:?}");
    }
    for refused in [
        print().arg("two\nlines"),
        print().arg("a".repeat(8191)),
        container.command(r#"print" & echo injected & ".cmd"#),
    ] {
        let error = refused.output().unwrap_err();
        assert_eq!(error.code(), codes::E_INVALIDARG, "{error:#}");
    }

    // More than the pipe holds.
    let output = container
        .command("cmd")
        .raw_arg("/c for /l %i in (1,1,20000) do @echo 0123456789")
        .output()
        .unwrap();
    assert_eq!(output.stdout.len(), 20_000 * 12);

    let statistics = container.statistics().unwrap();
    println!("{statistics:#?}");
    assert!(statistics.processor.unwrap().total_runtime100ns > 0);
    assert!(statistics.memory.unwrap().memory_usage_commit_bytes > 0);
    let processes = container.processes().unwrap();
    println!("{processes:#?}");
    let started = |name: &str| {
        let mut names = processes.iter().map(|process| &process.image_name);
        names.any(|image| image.eq_ignore_ascii_case(name))
    };
    assert!(started("smss.exe"));
    container.set_memory_mb(768).unwrap();
    container.set_memory_mb(0).unwrap();
    let half = Processor {
        maximum: Some(5000),
        ..Processor::default()
    };
    container.set_processor_limits(&half).unwrap();
    // Only the system account can.
    println!(
        "affinity: {:?}",
        container.set_processor_affinity(&[(0, 1)])
    );
    let output = container.command("cmd").args(["/c", "ver"]).output();
    assert!(output.unwrap().status.success());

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
    let (sender, receiver) = mpsc::channel();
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

/// Windows loses the exits of some commands that end at once, if many start at the
/// same time, but not of those that the crate starts.
#[test]
fn reports_every_exit() {
    let running = start("every-exit", |builder| builder);
    let container = &running.container;
    std::thread::scope(|scope| {
        for code in 1..=12 {
            scope.spawn(move || {
                for _ in 0..50 {
                    let command = container.command("cmd").raw_arg(&format!("/c exit {code}"));
                    assert_eq!(command.status().unwrap().code(), code);
                    let document = format!(r#"{{"CommandLine":"cmd /c exit {code}"}}"#);
                    let (process, _) = container.system().create_process(&document).unwrap();
                    let exit = process.wait_for_exit(Some(TIMEOUT)).unwrap();
                    assert!(exit.contains(&format!(r#""ExitCode":{code},"#)), "{exit}");
                }
            });
        }
    });
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// The calls on a process that commands don't make, or only some of them.
#[test]
fn opens_a_process() {
    let running = start("open-process", |builder| builder);
    let system = running.container.system();
    let document = r#"{"CommandLine":"cmd","CreateStdInPipe":true,"CreateStdOutPipe":true}"#;
    let (process, info) = system.create_process(document).unwrap();
    let opened = system.open_process(info.process_id).unwrap();
    let same = opened.info().unwrap();
    assert_eq!(same.process_id, info.process_id);
    assert!(same.stdin.is_some() && same.stdout.is_some() && same.stderr.is_none());
    drop(same);
    let status = opened.properties(None).unwrap();
    assert!(status.contains(r#""Exited":false"#), "{status}");
    let error = process.wait_for_exit(Some(Duration::ZERO)).unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_OPERATION_TIMEOUT);

    // It reads until its input ends, for which both handles have to close.
    let mut stdin = info.stdin.unwrap();
    stdin.write_all(b"echo hello\r\n").unwrap();
    drop(stdin);
    opened.close_stdin().unwrap();
    let exit = process.wait_for_exit(Some(TIMEOUT)).unwrap();
    assert!(exit.contains(r#""ExitCode":0"#), "{exit}");
    let mut screen = String::new();
    info.stdout.unwrap().read_to_string(&mut screen).unwrap();
    assert!(screen.contains("\r\nhello\r\n"), "{screen}");
    // For a moment after the end, HCS doesn't find it instead.
    let gone = [codes::HCS_E_PROCESS_ALREADY_STOPPED, codes::ERROR_NOT_FOUND];
    for error in [
        opened.info().unwrap_err(),
        opened.close_stdin().unwrap_err(),
    ] {
        assert!(gone.contains(&error.code()), "{error:#}");
    }

    // This one never ends by itself. It writes once it runs.
    let document = r#"{"CommandLine":"ping -t 127.0.0.1","CreateStdOutPipe":true}"#;
    let (process, info) = system.create_process(document).unwrap();
    let mut stdout = info.stdout.unwrap();
    stdout.read_exact(&mut [0; 8]).unwrap();
    let opened = system.open_process(info.process_id).unwrap();
    opened.signal(Some(r#"{"Signal":"CtrlC"}"#)).unwrap();
    process.wait_for_exit(Some(TIMEOUT)).unwrap();
    drop(stdout);

    // HCS hands the pipes of a call out once.
    let operation = Operation::new().unwrap();
    let document = r#"{"CommandLine":"cmd /c exit","CreateStdOutPipe":true}"#;
    let process = system.create_process_with(&operation, document).unwrap();
    assert_eq!(operation.process().unwrap(), Some(process.as_raw()));
    assert_eq!(operation.compute_system().unwrap(), Some(system.as_raw()));
    let (info, _) = operation.wait_with_process_info(Some(TIMEOUT)).unwrap();
    assert!(info.stdout.is_some());
    let error = operation.result_with_process_info().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_PROCESS_INFO_NOT_AVAILABLE);
    process.wait_for_exit(Some(TIMEOUT)).unwrap();

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// What watches a process or a container can also let go of it.
#[test]
fn callbacks_drop_what_they_watch() {
    let running = start("callbacks", |builder| builder);
    let system = running.container.system();
    let (sender, receiver) = mpsc::channel();

    let slot = Arc::new(Mutex::new(None));
    let (mut process, _) = system
        .create_process(r#"{"CommandLine":"cmd /c ping -n 2 127.0.0.1 > nul"}"#)
        .unwrap();
    let (owned, done) = (Arc::clone(&slot), sender.clone());
    process
        .set_callback(EventOptions::empty(), move |event| {
            let process: Option<Process> = owned.lock().unwrap().take();
            assert!(process.is_some());
            drop(process);
            done.send(event.kind()).unwrap();
        })
        .unwrap();
    *slot.lock().unwrap() = Some(process);
    let kind = receiver.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(kind, EventKind::ProcessExited);

    // The exit that a future waited for comes to a later callback too.
    let (mut process, _) = system
        .create_process(r#"{"CommandLine":"cmd /c exit 6"}"#)
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let exit = runtime.block_on(process.wait_for_exit_async()).unwrap();
    assert!(exit.contains(r#""ExitCode":6"#), "{exit}");
    let done = sender.clone();
    process
        .set_callback(EventOptions::empty(), move |event| {
            done.send(event.kind()).unwrap();
        })
        .unwrap();
    let kind = receiver.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(kind, EventKind::ProcessExited);

    let slot = Arc::new(Mutex::new(None));
    let mut other = ComputeSystem::open(running.container.id()).unwrap();
    let owned = Arc::clone(&slot);
    other
        .set_callback(EventOptions::empty(), move |event| {
            if event.kind() == EventKind::SystemExited {
                let system: Option<ComputeSystem> = owned.lock().unwrap().take();
                assert!(system.is_some());
                drop(system);
                sender.send(event.kind()).unwrap();
            }
        })
        .unwrap();
    *slot.lock().unwrap() = Some(other);
    running.container.close().unwrap();
    let kind = receiver.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(kind, EventKind::SystemExited);
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// A call goes on when the thread that made it has ended, as those of a pool
/// do.
#[test]
fn calls_outlive_their_threads() {
    let created = create("threads", |builder| builder);
    let system = created.container.system();
    let call = |call: fn(&ComputeSystem, &Operation) -> hcs_rs::Result<()>| {
        let made = std::thread::scope(|scope| {
            let thread = scope.spawn(|| {
                let operation = Operation::new().unwrap();
                call(system, &operation).unwrap();
                operation
            });
            thread.join().unwrap()
        });
        // HCS has an answer only now.
        println!("{:?} when its thread has ended", made.result());
        made.wait(Some(TIMEOUT)).unwrap();
    };
    call(|system, operation| system.start_with(operation, None));
    let output = created.container.command("cmd").args(["/c", "ver"]);
    assert!(output.output().unwrap().status.success());
    call(|system, operation| system.terminate_with(operation, None));
    created.container.close().unwrap();
    std::fs::remove_dir_all(&created.dir).unwrap();
}

#[test]
fn raw_handles_outlive_their_values() {
    let running = start("raw", |builder| builder);
    let id = running.container.id().to_owned();
    let raw = ComputeSystem::open(&id).unwrap().into_raw();
    {
        // SAFETY: nothing closes the handle before the view is gone.
        let view = unsafe { ComputeSystem::borrow_raw(raw) };
        assert!(view.properties(None).unwrap().contains(&id));
    }
    // SAFETY: nothing else owns the handle, which neither value closed.
    let system = unsafe { ComputeSystem::from_raw(raw) };
    assert_eq!(system.as_raw(), raw);
    let (process, _) = system
        .create_process(r#"{"CommandLine":"cmd /c exit 2"}"#)
        .unwrap();
    let raw = process.into_raw();
    // SAFETY: as above.
    let process = unsafe { Process::from_raw(raw) };
    let exit = process.wait_for_exit(Some(TIMEOUT)).unwrap();
    assert!(exit.contains(r#""ExitCode":2"#), "{exit}");
    drop((process, system));
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// Runs in the container of the next test, and needs more time to end than
/// Windows gives to programs unless told otherwise.
#[test]
#[ignore = "for `shuts_down_in_the_background`"]
fn ends_after_six_seconds() {
    unsafe extern "system" fn end(signal: u32) -> BOOL {
        println!("got the signal {signal}");
        std::thread::sleep(Duration::from_secs(6));
        std::process::exit(7)
    }
    // SAFETY: the handler can run at any time.
    let handles = unsafe { SetConsoleCtrlHandler(Some(end), 1) };
    assert_ne!(handles, 0);
    println!("ready");
    std::thread::sleep(TIMEOUT);
}

/// The container goes on while it shuts down, until its programs are done.
#[test]
#[cfg(feature = "sockets")] // For `copy_program`.
fn shuts_down_in_the_background() {
    use std::io::{BufRead, BufReader};

    use hcs_rs::schema::registry::{RegistryHive, RegistryKey, RegistryValue, RegistryValueType};
    use hcs_rs::schema::responses::system::NotificationType;

    let program = temp_dir("shutdown-program");
    socket::copy_program(&program);
    let running = start("shutdown", |builder| {
        // As the documentation of `shutdown` shows.
        let builder = builder.configure(|container| {
            container.registry_changes.add_values.push(RegistryValue {
                key: RegistryKey {
                    hive: RegistryHive::System,
                    name: r"ControlSet001\Services\cexecsvc".to_owned(),
                    ..RegistryKey::default()
                },
                name: "ProcessShutdownTimeoutSeconds".to_owned(),
                value_type: RegistryValueType::DWord,
                dword_value: Some(60),
                ..RegistryValue::default()
            });
        });
        builder.map_path(&program, r"C:\test", true)
    });
    let container = &running.container;
    let ping = container.command("ping").args(["-t", "127.0.0.1"]);
    let mut ping = ping.spawn().unwrap();
    let slow = container.command(r"C:\test\test.exe").args([
        "--exact",
        "ends_after_six_seconds",
        "--ignored",
        "--nocapture",
    ]);
    let mut slow = slow.stdout(Stdio::Piped).spawn().unwrap();
    let mut output = BufReader::new(slow.stdout.take().unwrap()).lines();
    assert!(output.any(|line| line.unwrap().contains("ready")));

    let start = Instant::now();
    container.shutdown().unwrap();
    println!("asked after {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(5));
    let error = container.wait(Some(Duration::ZERO)).unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_OPERATION_TIMEOUT);
    // HCS leaves a program alone that isn't done yet.
    let error = slow.kill().unwrap_err();
    println!("{error:#}");
    assert_eq!(error.code(), codes::HCS_E_INVALID_STATE);
    assert!(slow.wait_timeout(Duration::ZERO).unwrap().is_none());
    let exit = container.wait(Some(TIMEOUT)).unwrap();
    println!("{exit:?} after {:?}", start.elapsed());
    assert_eq!(exit.exit_type, NotificationType::GracefulExit);
    assert_eq!(slow.wait().unwrap().code(), 7);
    assert_eq!(ping.wait().unwrap().code(), 0xC000_013A);
    // All of this is fine for a container that stopped.
    container.shutdown().unwrap();
    container.terminate().unwrap();
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn talks_to_a_process() {
    let running = start("pipes", |builder| builder.processor_weight(5_000));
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
    let mut child = container.command("cmd").console(100, 30).spawn().unwrap();
    child.resize_console(120, 40).unwrap();
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"echo in-%OS%\r\nexit 3\r\n").unwrap();
    let mut screen = Vec::new();
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_to_end(&mut screen).unwrap();
    println!("{}", text(&screen));
    assert!(text(&screen).contains("in-Windows_NT"));
    assert_eq!(child.wait().unwrap().code(), 3);
    // Also if nobody types anything.
    let command = container.command("cmd").args(["/c", "echo in-%OS%"]);
    let output = command.console(100, 30).output().unwrap();
    println!("{output:?}");
    assert!(output.status.success());
    assert!(text(&output.stdout).contains("in-Windows_NT"));

    // What nobody reads stops nobody.
    let command = container.command("cmd").stdout(Stdio::Piped);
    let command = command.raw_arg("/c for /l %i in (1,1,20000) do @echo 0123456789");
    assert!(command.status().unwrap().success());

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// What the builder limits is limited, and HCS knows the owner.
#[test]
fn limits_a_container() {
    // A share of the time of one processor, as one of all of them.
    let of_one = |share: u64| {
        let processors = std::thread::available_parallelism().unwrap().get();
        share / processors as u64
    };
    let running = start("limits", |builder| {
        builder
            .owner("hcs-rs-test-limits")
            .processor_maximum(of_one(2_500))
    });
    let container = &running.container;
    let owned = ComputeSystem::enumerate(Some(r#"{"Owners":["hcs-rs-test-limits"]}"#));
    assert!(owned.unwrap().contains(container.id()));

    // Without a limit, it uses one processor.
    let endless = container.command("cmd");
    let endless = endless.raw_arg("/c for /l %i in (1,0,2) do @rem");
    let mut endless = endless.spawn().unwrap();
    let used = || {
        let processor = container.statistics().unwrap().processor.unwrap();
        Duration::from_nanos(processor.total_runtime100ns * 100)
    };
    let used_share = || {
        let (before, started) = (used(), Instant::now());
        std::thread::sleep(Duration::from_secs(4));
        let share = (used() - before).as_secs_f64() / started.elapsed().as_secs_f64();
        println!("{share} of a processor");
        share
    };
    let limit = |maximum| {
        let limits = Processor {
            maximum: Some(maximum),
            ..Processor::default()
        };
        container.set_processor_limits(&limits).unwrap();
    };
    assert!(used_share() < 0.5);
    limit(of_one(625));
    assert!(used_share() < 0.125);
    assert_eq!(endless.wait_timeout(Duration::ZERO).unwrap(), None);
    endless.kill().unwrap();
    endless.wait().unwrap();
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
#[cfg(feature = "sockets")] // For `copy_program`.
fn limits_storage() {
    common::run_as_the_system_account("limits_storage_as_the_system_account");
}

/// The limit is there until it is taken away.
#[test]
#[cfg(feature = "sockets")]
#[ignore = "needs the system account: `limits_storage` runs it"]
fn limits_storage_as_the_system_account() {
    let program = temp_dir("storage-program");
    socket::copy_program(&program);
    let running = start("storage", |builder| {
        builder.map_path(&program, r"C:\test", true)
    });
    let container = &running.container;
    let time = || {
        let command = container.command(r"C:\test\test.exe").args(writes::WRITE);
        let output = command.user("ContainerAdministrator").output();
        writes::time(&output.unwrap())
    };
    let before = time();
    container.set_storage_limits(0, 1 << 20).unwrap();
    let limited = time();
    container.set_storage_limits(0, 0).unwrap();
    writes::check(limited, &[before, time()]);
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
    std::fs::remove_dir_all(&program).unwrap();
}

/// Programs that never end by themselves can be asked to end, or are stopped
/// when nobody waits for them any more.
#[test]
fn ends_programs_that_never_end() {
    let running = start("signals", |builder| builder);
    let container = &running.container;
    let ping = || {
        let command = container.command("ping").args(["-t", "127.0.0.1"]);
        command.stdout(Stdio::Piped)
    };
    // It writes once it handles signals.
    let wait_until_ready = |child: &mut Child| {
        let stdout = child.stdout.as_mut().unwrap();
        stdout.read_exact(&mut [0; 8]).unwrap();
    };
    let half_a_second = Duration::from_millis(500);

    for signal in [
        Signal::CtrlC,
        Signal::CtrlClose,
        Signal::CtrlLogOff,
        Signal::CtrlShutdown,
    ] {
        let mut child = ping().spawn().unwrap();
        wait_until_ready(&mut child);
        // It only prints its statistics then.
        child.signal(Signal::CtrlBreak).unwrap();
        child.signal(signal).unwrap();
        let exit = child.wait_timeout(TIMEOUT).unwrap();
        assert_eq!(exit.expect("it goes on").code(), 0xC000_013A);
        // All of this is fine after the exit.
        child.signal(signal).unwrap();
        child.kill().unwrap();
        child.resize_console(80, 25).unwrap();
    }

    // In a console, it has to be typed.
    let mut child = ping().console(100, 30).spawn().unwrap();
    wait_until_ready(&mut child);
    child.signal(Signal::CtrlC).unwrap();
    assert_eq!(child.wait_timeout(half_a_second).unwrap(), None);
    child.stdin.as_mut().unwrap().write_all(b"\x03").unwrap();
    let exit = child.wait_timeout(TIMEOUT).unwrap();
    println!("after Ctrl+C: {}", exit.expect("it goes on"));

    // One that may not have started yet, and one that has.
    let mut task = Context::from_waker(Waker::noop());
    drop(pin!(ping().kill_on_drop(true).spawn_async()).poll(&mut task));
    drop(ping().kill_on_drop(true).spawn().unwrap());
    let deadline = Instant::now() + TIMEOUT;
    loop {
        std::thread::sleep(half_a_second);
        let processes = container.processes().unwrap();
        let mut names = processes.iter().map(|process| &process.image_name);
        if !names.any(|name| name.eq_ignore_ascii_case("ping.exe")) {
            break;
        }
        assert!(Instant::now() < deadline, "{processes:#?}");
    }

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// The input ends with its writer, wherever that is.
#[test]
fn ends_the_input() {
    let running = start("input", |builder| builder);
    let container = &running.container;
    let filter = || {
        let command = container.command("findstr").arg("a");
        let mut child = command
            .stdin(Stdio::Piped)
            .stdout(Stdio::Piped)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        (child, stdin)
    };

    // More than the pipes hold, so one thread has to write while another reads.
    let (child, mut stdin) = filter();
    let writer = std::thread::spawn(move || {
        for _ in 0..20_000 {
            stdin.write_all(b"banana\r\ncherry\r\n").unwrap();
        }
    });
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 20_000 * 8);

    // It doesn't need the child, and says whether it worked.
    let (mut child, mut stdin) = filter();
    let mut stdout = child.stdout.take().unwrap();
    drop(child);
    stdin.write_all(b"banana\r\n").unwrap();
    stdin.finish().unwrap();
    let mut found = String::new();
    stdout.read_to_string(&mut found).unwrap();
    assert_eq!(found, "banana\r\n");

    #[cfg(feature = "tokio")]
    {
        use tokio::io::AsyncWriteExt;

        let (child, mut stdin) = filter();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let output = runtime.block_on(async {
            let write = async {
                let line = b"banana\r\n";
                AsyncWriteExt::write_all(&mut stdin, line).await.unwrap();
                stdin.shutdown().await.unwrap();
                let more = AsyncWriteExt::write_all(&mut stdin, line).await;
                assert!(more.is_err());
            };
            futures_util::future::join(write, child.wait_with_output_async())
                .await
                .1
        });
        assert_eq!(output.unwrap().stdout, b"banana\r\n");
    }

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
    runtime.block_on(running.container.close_async()).unwrap();
    // Nothing has the sandbox open any more.
    std::fs::remove_dir_all(&running.dir).unwrap();
}

#[test]
fn changes_become_a_layer() {
    let dir = temp_dir("mapped");
    let (host, link) = (dir.join("host"), dir.join("link"));
    std::fs::create_dir(&host).unwrap();
    std::fs::write(host.join("from-host.txt"), "from the host").unwrap();
    std::os::windows::fs::symlink_dir(&host, &link).unwrap();
    let file = link.join("from-host.txt");
    let running = start("commit", |builder| {
        builder
            .map_path(&host, r"C:\mapped", true)
            .map_path(&host, r"C:\writable", false)
            .map_path(&file, r"C:\one.txt", true)
    });
    let container = &running.container;

    for path in [r"C:\mapped\from-host.txt", r"C:\one.txt"] {
        let output = container.command("cmd").args(["/c", "type", path]);
        assert_eq!(text(&output.output().unwrap().stdout), "from the host");
    }
    // Not even the administrator can write where it is read-only.
    for (folder, writable) in [("mapped", false), ("writable", true)] {
        let command = container.command("cmd").user("ContainerAdministrator");
        let command = command.raw_arg(&format!(r"/c echo x> C:\{folder}\new.txt"));
        println!("{:?}", command.output().unwrap());
        assert_eq!(host.join("new.txt").exists(), writable);
    }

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

    let (store, top) = nano::image();
    let layer = store.commit(&running.sandbox, top).unwrap();
    let made = std::fs::read(layer.path().join(r"Files\made.txt")).unwrap();
    assert_eq!(text(&made), "made in a container");
    store.remove(&layer).unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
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

/// Windows keeps a network compartment for a container without a namespace until
/// it restarts, and can't create more containers after 4,095 of them.
#[test]
fn leaves_no_network_compartment() {
    let running = start("compartment", |builder| builder);
    let ping = running.container.command("ping");
    let status = ping.args(["-n", "1", "localhost"]).status().unwrap();
    assert!(status.success());
    let id = running.container.id().to_owned();
    running.container.close().unwrap();
    let list = "(Get-NetCompartment).CompartmentDescription";
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", list])
        .output()
        .unwrap();
    let compartments = text(&output.stdout);
    assert!(compartments.contains("Default Compartment"), "{output:?}");
    assert!(!compartments.contains(&id), "{compartments}");
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// Windows takes the credentials of a service account, and forgets them with
/// the container. Using them needs a domain, which this machine isn't in.
#[test]
fn has_credentials_while_it_lives() {
    let domain = serde_json::json!({
        "CmsPlugins": ["ActiveDirectory"],
        "DomainJoinConfig": {
            "Sid": "S-1-5-21-702590844-1001920913-2680819671",
            "MachineAccountName": "webapp01",
            "Guid": "56d9b66c-d746-4f87-bd26-26760cfdca2e",
            "DnsTreeName": "contoso.com",
            "DnsName": "contoso.com",
            "NetBiosName": "CONTOSO",
        },
        "ActiveDirectoryConfig": {
            "GroupManagedServiceAccounts": [
                { "Name": "webapp01", "Scope": "contoso.com" },
                { "Name": "webapp01", "Scope": "CONTOSO" },
            ],
        },
    });
    let running = start("credentials", |builder| {
        builder.credential_spec(&domain.to_string())
    });
    let id = running.container.id().to_owned();
    let known = || {
        let query = r#"{"PropertyTypes":["ContainerCredentialGuard"]}"#;
        service_properties(Some(query)).unwrap().contains(&id)
    };
    assert!(known());
    let output = running.container.command("cmd").args(["/c", "ver"]);
    assert!(output.output().unwrap().status.success());
    running.container.close().unwrap();
    assert!(!known());
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// A program on the host connects to one in a container.
#[test]
#[cfg(feature = "sockets")]
fn answers_on_a_hyper_v_socket() {
    use hcs_rs::schema::hvsocket::HvSocketSystemConfig;

    let host = temp_dir("socket-program");
    socket::copy_program(&host);
    let running = start("socket", |builder| {
        let builder = builder.map_path(&host, r"C:\test", true);
        builder.configure(|container| {
            container.hvsocket.config = Some(HvSocketSystemConfig {
                service_table: [(socket::SERVICE, socket::config())].into(),
                ..HvSocketSystemConfig::default()
            });
        })
    });
    socket::check(&running.container);
    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// A program in a container and one on the host talk over a named pipe.
#[test]
#[cfg(feature = "sockets")]
fn talks_to_the_host_over_a_pipe() {
    use hcs_rs::sockets::NamedPipeOptions;

    let path = format!(r"\\.\pipe\hcs-rs-mapped-{}", std::process::id());
    let mut listener = NamedPipeOptions::new()
        // The container's users are not the host's.
        .security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;WD)")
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
    let stream = listener.accept(Some(TIMEOUT));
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
    let mut stream = listener.accept(Some(TIMEOUT)).unwrap();
    stream.write_all(b"from the host\r\n").unwrap();
    drop(stream);
    let output = child.wait_with_output().unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "from the host");

    running.container.close().unwrap();
    std::fs::remove_dir_all(&running.dir).unwrap();
}

/// A container on a NAT network has its endpoint's address and reaches the
/// host.
#[test]
fn networks_with_the_host() {
    let nat = Nat::new();
    let running = start("network", |builder| {
        builder.network_namespace(nat.namespace)
    });
    nat.check(&running.container);
    nat.check_rules(&running.container);
    running.container.close().unwrap();
    nat.delete();
    std::fs::remove_dir_all(&running.dir).unwrap();
}
