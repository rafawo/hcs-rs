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
#[path = "common/nano.rs"]
mod nano;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::temp_dir;
use hcs_rs::container::{
    Container, HostProcessContainer, HostProcessContainerBuilder, Output, Stdio,
};
use hcs_rs::storage::MountedSandbox;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
use winerror_rs::codes;

fn mount(name: &str) -> (PathBuf, MountedSandbox) {
    let (_, image) = nano::image();
    let dir = temp_dir(name);
    let sandbox = image.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mounted = sandbox.mount(&image.layer_data().unwrap()).unwrap();
    (dir, mounted)
}

/// A sandbox with this program in its root, as `print.exe`.
fn mount_with_print(name: &str) -> (PathBuf, MountedSandbox) {
    let (dir, mounted) = mount(name);
    let program = std::env::current_exe().unwrap();
    std::fs::copy(program, mounted.path().join("print.exe")).unwrap();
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
    let (dir, container) = create("host-process", HostProcessContainer::builder());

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
    assert!(statistics.processor.unwrap().total_runtime100ns > 0);
    assert!(statistics.memory.unwrap().memory_usage_commit_peak_bytes > 0);

    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn shows_files_where_the_host_has_none() {
    let shared = temp_dir("host-shared");
    let file = shared.join("from-host.txt");
    std::fs::write(&file, "from the host").unwrap();
    let (dir, mounted) = mount("host-files");
    // The sandbox's volume has no drive letter.
    let folder = mounted.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("file.txt"), "from a volume").unwrap();
    let builder = HostProcessContainer::builder()
        .root(r"C:\hcs-rs-root\")
        .map_directory(mounted.path(), r"C:\hcs-rs-volume", true)
        .map_directory(&folder, r"C:\hcs-rs-folder", true)
        .map_directory(&file, r"C:\hcs-rs-file.txt", true)
        .map_directory(&shared, r"C:\hcs-rs-shared\", false)
        .map_directory(&shared, r"C:\hcs-rs-read-only", true);
    let container = builder.create(mounted).unwrap();
    for (path, expected) in [
        (r"C:\hcs-rs-root\folder\file.txt", "from a volume"),
        (r"C:\hcs-rs-volume\folder\file.txt", "from a volume"),
        (r"C:\hcs-rs-folder\file.txt", "from a volume"),
        (r"C:\hcs-rs-file.txt", "from the host"),
        (r"C:\hcs-rs-shared\from-host.txt", "from the host"),
    ] {
        let output = shell(&container, &format!("/c type {path}"));
        assert_eq!(text(&output.stdout), expected, "{path}");
        assert!(!Path::new(path).exists());
    }
    let output = shell(&container, r"/c echo hi> C:\hcs-rs-shared\new.txt");
    assert!(output.status.success());
    assert_eq!(std::fs::read(shared.join("new.txt")).unwrap(), b"hi\r\n");
    let output = shell(&container, r"/c echo hi> C:\hcs-rs-read-only\other.txt");
    assert!(!output.status.success());
    assert!(!shared.join("other.txt").exists());
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    // A file is where the folder would have to be.
    let (dir, mounted) = mount("host-files");
    let below = file.join(r"sub\folder");
    let builder = HostProcessContainer::builder();
    let builder = builder.map_directory(&shared, below.to_str().unwrap(), false);
    let error = builder.create(mounted).unwrap_err();
    let parent = below.parent().unwrap().to_str().unwrap();
    assert!(error.detail().unwrap().contains(parent), "{error:?}");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&shared).unwrap();
}

/// Makes a copy of this program run the test below.
const PRINT: [&str; 5] = [
    "--exact",
    "prints_what_it_gets",
    "--ignored",
    "--nocapture",
    "--",
];

#[test]
#[ignore = "other tests run it in a container"]
fn prints_what_it_gets() {
    println!();
    println!("folder {:?}", std::env::current_dir().unwrap());
    let (mut processors, mut all) = (0, 0);
    // SAFETY: the pseudo handle needs no closing, and the outputs are valid.
    unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut processors, &mut all) };
    println!("processors {processors:#b}");
    // A limit counts memory from when it is allocated, used or not.
    let mut memory = Vec::<u8>::new();
    println!("256 MiB {:?}", memory.try_reserve_exact(256 << 20).is_ok());
    std::hint::black_box(&memory);
    for argument in std::env::args() {
        println!("argument {argument:?}");
    }
}

/// The arguments that it got after [`PRINT`].
fn printed(output: &Output) -> Vec<String> {
    println!("{output:?}");
    assert!(output.status.success());
    let arguments = text(&output.stdout);
    let arguments = arguments
        .lines()
        .filter_map(|line| line.strip_prefix("argument "));
    // The first is the program's name.
    arguments.skip(1 + PRINT.len()).map(str::to_owned).collect()
}

/// Nothing in them may start another command, or change on the way.
#[test]
fn passes_arguments_as_they_are() {
    let (dir, mounted) = mount_with_print("host-arguments");
    let batch_file = format!("@\"%~dp0print.exe\" {} %*\r\n", PRINT.join(" "));
    std::fs::write(mounted.path().join("print.cmd"), batch_file).unwrap();
    let container = HostProcessContainer::builder().create(mounted).unwrap();
    let folder = dir.join("a & b %PATH% ^");
    std::fs::create_dir(&folder).unwrap();
    let program = std::env::current_exe().unwrap();
    std::fs::copy(program, folder.join("print (1).exe")).unwrap();
    let folder = folder.canonicalize().unwrap();

    let arguments = [
        r#"x" & echo injected & "y"#,
        r#"say "a&b" | more > nul < nul"#,
        "%PATH%",
        "%PATH:a=b%",
        "%PATH:a=b^%",
        "%%PATH%%",
        "%cd:~,%",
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
        "\u{b}\u{c}\u{a0}",
        "*",
        "/plain",
    ];
    let expected = arguments.map(|argument| format!("{argument:?}"));
    let command = |program| {
        let command = container.command(program);
        // No variable's name may matter either.
        let command = command.env("^PATH^", r#"" & echo injected & ""#);
        command.current_dir(folder.to_str().unwrap())
    };
    let print = || command(r".\print (1).exe").args(PRINT);
    for command in [print(), command("print.cmd")] {
        let output = command.args(arguments).output().unwrap();
        assert_eq!(printed(&output), expected);
        assert!(output.stderr.is_empty());
        let started_in = text(&output.stdout);
        let started_in = started_in
            .lines()
            .find_map(|line| line.strip_prefix("folder "));
        let last = format!("{:?}", folder.file_name().unwrap());
        assert!(started_in.unwrap().ends_with(&last[1..]));
    }

    // The longest one that isn't refused.
    let (longest, output) = (1..9000)
        .rev()
        .map(|length| "a".repeat(length))
        .find_map(|argument| match print().arg(&argument).output() {
            Err(error) if error.code() == codes::E_INVALIDARG => None,
            output => Some((argument, output.unwrap())),
        })
        .unwrap();
    println!("{} characters", longest.len());
    assert_eq!(printed(&output), [format!("{longest:?}")]);

    // What can't be passed on.
    for refused in [
        print().arg("two\nlines"),
        print().raw_arg("nul\0"),
        print().current_dir("a\" & echo b"),
        print().current_dir(r"\\localhost\C$"),
        command("a\" & echo b"),
        print().env("", "value"),
        print().env("A=B", "value"),
        print().env("A", "nul\0"),
        print().env("cd", ""),
    ] {
        assert_eq!(refused.status().unwrap_err().code(), codes::E_INVALIDARG);
    }
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Not one of the current folder, of the host, or of `cmd.exe`.
#[test]
fn runs_the_program_of_the_image() {
    let (dir, mounted) = mount("host-programs");
    std::fs::create_dir(mounted.path().join("sub")).unwrap();
    for name in ["whoami.exe", "date.exe", r"sub\print.exe"] {
        let program = std::env::current_exe().unwrap();
        std::fs::copy(program, mounted.path().join(name)).unwrap();
        // This one can't run.
        let same = Path::new(name).file_name().unwrap();
        std::fs::write(dir.join(same), "not a program").unwrap();
    }
    let container = HostProcessContainer::builder().create(mounted).unwrap();
    let command = |program| container.command(program).args(PRINT).arg("x");
    for program in ["whoami", "date", "date.exe", "C:/hpc/sub/print.exe"] {
        let output = command(program).current_dir(dir.to_str().unwrap()).output();
        assert_eq!(printed(&output.unwrap()), [r#""x""#], "{program}");
    }
    // Both paths start at the image's root.
    for command in [command("sub/print"), command(r".\print").current_dir("sub")] {
        assert_eq!(printed(&command.output().unwrap()), [r#""x""#]);
    }

    // A batch file that runs another one of its folder.
    std::fs::write(dir.join("one.cmd"), "@call two.cmd\r\n").unwrap();
    std::fs::write(dir.join("two.cmd"), "@echo two\r\n").unwrap();
    let one = container.command(r".\one.cmd");
    let one = one.current_dir(dir.to_str().unwrap());
    let output = one.clone().output().unwrap();
    assert_eq!(text(&output.stdout), "");
    let variable = "NoDefaultCurrentDirectoryInExePath";
    let output = one.env_remove(variable).output().unwrap();
    assert_eq!(text(&output.stdout), "two");

    let cmd = container.command(r"C:\Windows\System32\cmd.exe");
    let echo = cmd.raw_arg("/c echo %PATH%");
    let output = echo.clone().output().unwrap();
    assert!(text(&output.stdout).starts_with(r"C:\hpc\;"));
    let output = echo.env("Path", r"C:\other").output().unwrap();
    assert_eq!(text(&output.stdout), r"C:\other");

    let missing = container.command("cmd").raw_arg("/c ver");
    let missing = missing.current_dir(r"C:\no\such\folder").status();
    assert_eq!(missing.unwrap_err().code(), codes::ERROR_DIRECTORY);
    container.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn limits_what_runs() {
    let (dir, mounted) = mount_with_print("host-limits");
    let builder = HostProcessContainer::builder()
        .memory_mb(200)
        .processor_count(1)
        .processor_affinity(&[(0, 0b1)])
        .storage_limits(5000, 0);
    let container = builder.create(mounted).unwrap();
    let assert_gets = |processors: &str, memory: bool| {
        let output = container.command("print").args(PRINT).output().unwrap();
        println!("{output:?}");
        let output = text(&output.stdout);
        let expected = format!("processors {processors}\n256 MiB {memory}");
        assert!(output.contains(&expected), "{expected}");
    };
    assert_gets("0b1", false);
    container.set_memory_mb(0).unwrap();
    assert_gets("0b1", true);
    container.set_memory_mb(200).unwrap();
    container.set_processor_affinity(&[(0, 0b10)]).unwrap();
    container.set_processor_maximum(0).unwrap();
    assert_gets("0b10", false);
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
fn closing_stops_what_still_runs() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for asynchronous in [false, true] {
        let (dir, container) = create("host-close", HostProcessContainer::builder());
        let ping = container.command("ping").args(["-t", "127.0.0.1"]);
        let mut ping = ping.spawn().unwrap();
        // This one starts others all the time.
        let starts = container.command("cmd");
        let starts = starts.raw_arg("/c for /l %i in (1,0,2) do @start /b cmd /c ver");
        let mut starts = starts.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while container.process_ids().unwrap().len() < 5 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        if asynchronous {
            runtime.block_on(container.close_async()).unwrap();
        } else {
            container.close().unwrap();
        }
        assert!(!ping.wait().unwrap().success());
        assert!(!starts.wait().unwrap().success());
        // Nothing uses the sandbox any more.
        std::fs::remove_dir_all(&dir).unwrap();
    }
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

    // The output also ends if the program never ran.
    let missing = container.command("cmd").current_dir(r"C:\no\such\folder");
    let mut child = missing.console(80, 25).spawn().unwrap();
    assert_eq!(child.wait().unwrap_err().code(), codes::ERROR_DIRECTORY);
    let mut stdout = child.stdout.take().unwrap();
    let _ = stdout.read_to_end(&mut Vec::new());

    // More than a pipe holds, for nobody.
    let writes = container.command("cmd");
    let writes = writes.raw_arg("/c for /l %i in (1,1,20000) do @echo 0123456789");
    for writes in [writes.clone().console(80, 25), writes.stdout(Stdio::Piped)] {
        assert!(writes.status().unwrap().success());
    }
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

    // A user that exists as long as the container, with all of its rights.
    let group = HostProcessContainer::builder().user("Administrators");
    let (dir, container) = create("host-group", group);
    let output = container.command("whoami").output().unwrap();
    println!("{output:?}");
    let name = text(&output.stdout);
    let user = name.split('\\').next_back().unwrap();
    assert!(user.starts_with("hcs-rs-"), "{name}");
    let account = || Command::new("net").args(["user", user]).output().unwrap();
    assert!(text(&account().stdout).contains("host-process container"));
    let output = container.command("whoami").arg("/groups").output().unwrap();
    // High integrity. User Account Control first gives an administrator less.
    let groups = text(&output.stdout);
    assert!(groups.contains("S-1-16-12288"), "{groups}");
    let console = container.command("whoami").console(80, 25);
    let output = console.output().unwrap();
    assert!(text(&output.stdout).contains(user), "{output:?}");
    container.close().unwrap();
    assert!(!account().status.success());
    std::fs::remove_dir_all(&dir).unwrap();

    let (dir, mounted) = mount("host-nobody");
    let nobody = HostProcessContainer::builder().user("nobody");
    let error = nobody.create(mounted).unwrap_err();
    assert!(error.detail().unwrap().contains("nobody"), "{error:?}");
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
