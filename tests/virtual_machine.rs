// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! Virtual machines on the real hypervisor, and containers in them.

#![cfg(all(
    windows,
    feature = "containers",
    feature = "layers",
    feature = "sockets"
))]

mod common;
#[path = "common/nano.rs"]
mod nano;
#[path = "common/nat.rs"]
mod nat;
#[path = "common/socket.rs"]
mod socket;

use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::task::{Context, Waker};
use std::time::Duration;

use common::{linux_guest, temp_dir};
use hcs_rs::codes;
use hcs_rs::computecore::{ComputeSystem, EventKind, EventOptions};
use hcs_rs::container::{
    Container, ContainerBuilder, LinuxContainer, LinuxContainerBuilder, Signal, Stdio,
};
use hcs_rs::layers::{LayerStore, linux};
use hcs_rs::schema::layer_management::FileSystemFilterType;
use hcs_rs::schema::processors::ProcessorLimits;
use hcs_rs::schema::responses::system::NotificationType;
use hcs_rs::sockets::{NamedPipeOptions, NamedPipeStream};
use hcs_rs::storage;
use hcs_rs::utility_vm::{CpuGroup, DiskSlot, UtilityVm};
use nat::Nat;
use winutils_rs::guid::Guid;

const TIMEOUT: Duration = Duration::from_secs(60);

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

/// The smallest virtual machine there is: firmware with nothing to boot.
#[test]
fn starts_a_machine_without_disks() {
    let configuration = r#"{
        "Owner": "hcs-rs",
        "SchemaVersion": { "Major": 2, "Minor": 1 },
        "ShouldTerminateOnLastHandleClosed": true,
        "VirtualMachine": {
            "Chipset": { "Uefi": {} },
            "ComputeTopology": {
                "Memory": { "SizeInMB": 512, "AllowOvercommit": true },
                "Processor": { "Count": 1 }
            },
            "Devices": {}
        }
    }"#;
    let id = format!("hcs-rs-vm-{}", std::process::id());
    let system = ComputeSystem::create(&id, configuration).unwrap();
    println!("created: {}", system.properties(None).unwrap());
    system.start(None).unwrap();
    let properties = system.properties(None).unwrap();
    println!("started: {properties}");
    assert!(properties.contains(r#""State":"Running""#), "{properties}");
    system.terminate(None).unwrap();
}

#[test]
fn limits_vms_to_a_cpu_group() {
    println!("groups: {:?}", CpuGroup::list());
    let group = match CpuGroup::create(&[0]) {
        Ok(group) => group,
        // The hypervisor's scheduler doesn't have them.
        Err(error) => return println!("skipped: {error:?}"),
    };
    let groups = CpuGroup::list().unwrap();
    println!("groups: {groups:?}");
    assert!(
        groups
            .iter()
            .any(|found| found.group_id == Some(group.id()))
    );
    println!("capacity: {:?}", group.set_capacity(32_768));
    group.delete().unwrap();
}

/// A Windows utility VM from Nano Server, and a container in it.
#[test]
fn runs_a_hyper_v_isolated_container() {
    let dir = temp_dir("utility-vm");
    let store = LayerStore::open(&dir.join("layers")).unwrap();
    let top = nano::import(&store);
    let files = top.utility_vm().expect("Nano Server has a utility VM");
    let scratch = dir.join("vm.vhdx");
    hcs_rs::storage::create_utility_vm_scratch(&scratch, &files).unwrap();
    let id = format!("hcs-rs-test-vm-{}", std::process::id());
    let vm = UtilityVm::windows(&id, &files, &scratch).create().unwrap();
    let started = std::time::Instant::now();
    vm.start().unwrap();
    println!("the VM started in {:?}", started.elapsed());

    let output = vm.command("cmd").args(["/c", "ver"]).output().unwrap();
    println!("in the VM: {output:?}");
    assert!(text(&output.stdout).contains("Microsoft Windows"));

    let statistics = vm.statistics().unwrap();
    println!("{statistics:#?}");
    assert!(statistics.processor.unwrap().total_runtime100ns > 0);
    // Hypervisors differ in what they allow.
    let half = ProcessorLimits {
        limit: Some(5000),
        ..ProcessorLimits::default()
    };
    println!("limits: {:?}", vm.set_processor_limits(&half));
    println!("no group: {:?}", vm.set_cpu_group(None));
    vm.set_memory_mb(1280).unwrap();
    let properties = vm
        .system()
        .properties(Some(r#"{"PropertyTypes":["Memory"]}"#));
    println!("{}", properties.unwrap());

    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("from-host.txt"), "from the host").unwrap();
    let pipe = format!(r"\\.\pipe\hcs-rs-vm-{}", std::process::id());
    let mut listener = NamedPipeOptions::new()
        // The VM's and the container's users are not the host's.
        .security_descriptor("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;WD)")
        .listen(&pipe)
        .unwrap();

    let nat = Nat::new();
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let mut mounted_image = top.layer_data().unwrap();
    mounted_image.filter_type = Some(FileSystemFilterType::UnionFS);
    let refused = Container::builder(&format!("{id}-refused"));
    let error = refused.create_in(&vm, &sandbox, &mounted_image);
    assert!(format!("{:#}", error.unwrap_err()).contains("CimFS"));
    let container = Container::builder(&format!("{id}-container"))
        .hostname("in-a-vm")
        .map_path(&shared, r"C:\shared", false)
        .map_path(&shared.join("from-host.txt"), r"C:\one.txt", true)
        .map_pipe(&pipe, "host")
        .network_namespace(nat.namespace)
        .create_in(&vm, &sandbox, &top.layer_data().unwrap())
        .unwrap();
    container.start().unwrap();
    let run = |line: &str| {
        let output = container.command("cmd").raw_arg(line).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    assert_eq!(run("/c echo %COMPUTERNAME%").to_lowercase(), "in-a-vm");
    assert_eq!(run(r"/c type C:\shared\from-host.txt"), "from the host");
    assert_eq!(run(r"/c type C:\one.txt"), "from the host");
    run(r"/c echo from the container> C:\shared\new.txt");
    let new = std::fs::read(shared.join("new.txt")).unwrap();
    assert_eq!(text(&new), "from the container");
    run(r"/c echo from the container> C:\one.txt");
    assert_eq!(run(r"/c type C:\one.txt"), "from the host");

    let child = container
        .command("cmd")
        .raw_arg(r"/c findstr host < \\.\pipe\host")
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut stream = listener.accept(Some(TIMEOUT)).unwrap();
    stream.write_all(b"from the host\r\n").unwrap();
    drop(stream);
    let mut line = String::new();
    child.stdout.unwrap().read_to_string(&mut line).unwrap();
    assert_eq!(line.trim(), "from the host");

    nat.check(&container);

    // Programs end, and say how, if nobody reads what they write any more, which
    // is more than a pipe holds.
    let writes = "/c for /l %i in (1,1,20000) do @echo something";
    for command in [vm.command("cmd"), container.command("cmd")] {
        let command = command.raw_arg(writes).stdout(Stdio::Piped);
        let mut child = command.spawn().unwrap();
        drop(child.stdout.take());
        let exit = child.wait_timeout(TIMEOUT).unwrap();
        assert!(exit.expect("it doesn't end").success());
    }

    // Another container in the same VM and network outlives the first.
    let second_sandbox = top.create_sandbox(&dir.join("second.vhdx")).unwrap();
    let second = Container::builder(&format!("{id}-second"))
        .network_namespace(nat.namespace)
        .create_in(&vm, &second_sandbox, &top.layer_data().unwrap())
        .unwrap();
    second.start().unwrap();

    // What the first one changed becomes a layer, which another container in
    // the VM runs on.
    let status = container
        .command("cmd")
        .raw_arg(r"/c echo made in a VM> C:\made.txt")
        .user("ContainerAdministrator")
        .status()
        .unwrap();
    assert!(status.success());
    // Shut down cleanly, so the changes are all on disk.
    container.shutdown().unwrap();
    container.wait(Some(TIMEOUT)).unwrap();
    container.close().unwrap();
    let layer = store.commit(&sandbox, &top).unwrap();
    let made = std::fs::read(layer.path().join(r"Files\made.txt")).unwrap();
    assert_eq!(text(&made), "made in a VM");
    let third_sandbox = layer.create_sandbox(&dir.join("third.vhdx")).unwrap();
    // Its disk and a share are where the test wants them.
    let disk = vm.disk(third_sandbox.vhd()).lun(9).guest_path(r"C:\chosen");
    let disk = disk.attach().unwrap();
    println!("{:?} {:?}", disk.disk_slot(), disk.guest_path());
    let share = vm.share(&shared).read_only().name("Chosen");
    let share = share.attach().unwrap();
    assert!(share.guest_path().unwrap().ends_with(r"\Chosen"));
    let third = Container::builder(&format!("{id}-third"))
        .map_path(&shared, r"C:\shared", true)
        .create_in(&vm, &third_sandbox, &layer.layer_data().unwrap())
        .unwrap();
    third.start().unwrap();
    let output = third
        .command("cmd")
        .raw_arg(r"/c type C:\made.txt & type C:\shared\new.txt & if exist C:\Windows\System32\cmd.exe echo base")
        .output()
        .unwrap();
    println!("on the new layer: {output:?}");
    let output = text(&output.stdout);
    assert!(output.starts_with("made in a VM"), "{output}");
    assert!(output.contains("from the container"), "{output}");
    assert!(output.ends_with("base"), "{output}");
    let output = vm.command("cmd").args(["/c", r"type C:\chosen\made.txt"]);
    let output = output.output().unwrap();
    assert_eq!(text(&output.stdout), "made in a VM", "{output:?}");
    // It isn't in the network namespace of the others.
    nat.check_unreachable(&third);
    third.close().unwrap();
    disk.detach().unwrap();
    share.detach().unwrap();

    // It keeps the VM running.
    drop(vm);
    nat.check(&second);
    second.close().unwrap();
    nat.delete();
    assert!(ComputeSystem::open(&id).is_err());
    store.remove(&layer).unwrap();
    store.remove(&top).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Containers in a Windows VM that aren't as separate from it, or from the
/// host, as usual.
#[test]
fn runs_host_processes_and_sockets_in_a_vm() {
    let dir = temp_dir("windows-vm");
    let (_, top) = nano::image();
    let scratch = dir.join("vm.vhdx");
    storage::create_utility_vm_scratch(&scratch, &top.utility_vm().unwrap()).unwrap();
    let id = format!("hcs-rs-test-wvm-{}", std::process::id());
    let vm = UtilityVm::windows(&id, &top.utility_vm().unwrap(), &scratch);
    let vm = vm.create().unwrap();
    vm.start().unwrap();
    type Build<'a> = &'a dyn Fn(ContainerBuilder) -> ContainerBuilder;
    let start = |name: &str, build: Build| -> hcs_rs::Result<Container> {
        let sandbox = top.create_sandbox(&dir.join(name).with_extension("vhdx"));
        let builder = build(Container::builder(&format!("{id}-{name}")));
        let layers = top.layer_data().unwrap();
        let container = builder.create_in(&vm, &sandbox.unwrap(), &layers)?;
        container.start()?;
        Ok(container)
    };

    // A program on the host connects to one in the container.
    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    socket::copy_program(&shared);
    vm.set_socket_service(socket::SERVICE, &socket::config())
        .unwrap();
    let listening = start("socket", &|builder| {
        builder.map_path(&shared, r"C:\test", true)
    });
    let listening = listening.unwrap();
    socket::check(&listening);
    listening.close().unwrap();
    vm.remove_socket_service(socket::SERVICE).unwrap();

    let host_process = start("host-process", &|builder| builder.host_process());
    if common::windows_build() < 26100 {
        // The agent in this image is too old for them.
        let error = host_process.unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_INVALID_JSON);
        vm.close().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }

    // The image's files are in a folder of the VM. The container runs for as
    // long as this process does, which waits for its input. It writes a prompt,
    // and would end at once if that failed.
    let host_process = host_process.unwrap();
    let first = host_process.command("cmd").stdin(Stdio::Piped);
    let mut first = first.spawn().unwrap();
    let run = |container: &Container, line: &str| {
        let output = container.command("cmd").raw_arg(line).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    run(&host_process, r"/c echo from the container> C:\new.txt");
    let output = vm.command("cmd").args(["/c", r"type C:\new.txt"]);
    assert_eq!(text(&output.output().unwrap().stdout), "from the container");
    let look = r"/c if exist C:\hpc\Windows\System32\cmd.exe echo files";
    assert_eq!(run(&host_process, look), "files");
    let hidden = host_process.command("cmd").args(["/c", "ver"]);
    assert!(hidden.status().unwrap().success());
    // Only the image has this program, not the VM.
    let ping = "-n 1 127.0.0.1";
    let in_image = host_process.command(r"Windows\System32\ping.exe");
    let in_image = in_image.raw_arg(ping).output().unwrap();
    println!("{in_image:?}");
    assert!(text(&in_image.stdout).contains("127.0.0.1"));
    let in_vm = format!(r"/c C:\hpc\Windows\System32\ping.exe {ping}");
    assert!(run(&host_process, &in_vm).contains("127.0.0.1"));
    // A container without a network has a network compartment in the VM, and
    // leaves none behind.
    let compartments = || {
        let line = r"/c C:\hpc\Windows\System32\ipconfig.exe /allcompartments";
        run(&host_process, line).matches("ompartment").count()
    };
    let before = compartments();
    let short = start("short", &|builder| builder).unwrap();
    assert_eq!(compartments(), before + 1);
    short.close().unwrap();
    assert_eq!(compartments(), before);
    println!("{:?}", first.wait().unwrap());
    let exit = host_process.wait(Some(TIMEOUT)).unwrap();
    assert_eq!(exit.exit_type, NotificationType::GracefulExit);
    host_process.close().unwrap();
    let elsewhere = start("elsewhere", &|builder| {
        builder.host_process().configure(|container| {
            let root = &mut container.storage.privileged_container_root_path;
            *root = Some(r"C:\files".to_owned());
        })
    });
    let elsewhere = elsewhere.unwrap();
    let look = r"/c if exist C:\files\Windows\System32\cmd.exe echo files";
    assert_eq!(run(&elsewhere, look), "files");
    elsewhere.close().unwrap();

    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Boots a Linux VM, and prints its boot messages, in case it doesn't start.
fn start_linux_vm(id: &str, guest: &Path) -> UtilityVm {
    let pipe = format!(r"\\.\pipe\{id}");
    let vm = UtilityVm::linux(id, &guest.join("kernel"), &guest.join("initrd.img"))
        .console_pipe(&pipe)
        .create()
        .unwrap();
    std::thread::spawn(move || {
        let mut stream = match NamedPipeStream::connect(&pipe, Some(TIMEOUT)) {
            Ok(stream) => stream,
            Err(error) => return println!("no console: {error}"),
        };
        let mut buffer = [0; 4096];
        while let Ok(len @ 1..) = stream.read(&mut buffer) {
            print!("{}", String::from_utf8_lossy(&buffer[..len]));
        }
    });
    let started = std::time::Instant::now();
    vm.start().unwrap();
    println!("the VM started in {:?}", started.elapsed());
    vm
}

/// Output that nobody asked for goes nowhere. It neither fails, nor stops the
/// program, nor ends up in a file that the program opens.
const HIDES_OUTPUT: &str = "exec 3>/run/file; echo hidden; echo hidden >&2; echo kept >&3; \
                            head -c 1000000 /dev/zero; test \"$(cat /run/file)\" = kept";

#[test]
fn runs_commands_in_a_linux_vm() {
    let Some(guest) = linux_guest() else { return };
    let id = format!("hcs-rs-test-linux-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);

    let output = vm.command("uname").arg("-a").output().unwrap();
    println!("{output:?}");
    assert!(text(&output.stdout).starts_with("Linux "));

    let output = vm
        .command("sh")
        .args(["-c", "echo \"$GREETING from $PWD\"; echo oops >&2; exit 7"])
        .env("GREETING", "hello")
        .current_dir("/tmp")
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "hello from /tmp");
    assert_eq!(text(&output.stderr), "oops");
    assert_eq!(output.status.code(), 7);

    let mut child = vm
        .command("sort")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"two\none\n").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert_eq!(text(&output.stdout), "one\ntwo");

    let hidden = vm.command("sh").args(["-e", "-c", HIDES_OUTPUT]);
    assert!(hidden.status().unwrap().success());
    let output = vm
        .command("sh")
        .args(["-c", "test -t 0 && echo $TERM"])
        .console(100, 30)
        .output()
        .unwrap();
    assert_eq!(text(&output.stdout), "xterm", "{output:?}");

    // The agent can't stop a process outside a container, but `kill` can.
    let sleep = vm.command("sleep").arg("1000").spawn().unwrap();
    let error = sleep.kill().unwrap_err();
    assert_eq!(error.code(), codes::ERROR_NOT_SUPPORTED);
    let pid = sleep.id().to_string();
    let killed = vm.command("kill").arg("-9").arg(&pid).status().unwrap();
    assert!(killed.success());
    assert!(!sleep.wait_timeout(TIMEOUT).unwrap().unwrap().success());

    // Without a network adapter it reaches nothing, but still answers.
    let script = "ls -d /sys/class/net/*/device; ip route; wget -T 5 -O - http://1.1.1.1";
    let output = vm.command("sh").args(["-c", script]).output().unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "");
    assert!(text(&output.stderr).contains("unreachable"));

    // Nobody knows how a process would have ended if the VM stops first.
    let mut sleep = vm.command("sleep").arg("1000").spawn().unwrap();
    vm.terminate().unwrap();
    let error = sleep.wait().unwrap_err();
    println!("{error:?}");
    assert_eq!(error.code(), codes::HCS_E_TERMINATED);
    vm.close().unwrap();
}

/// A kernel that panics is no clean exit, and its log comes with an event.
#[test]
fn reports_a_crash() {
    let Some(guest) = linux_guest() else { return };
    let id = format!("hcs-rs-test-crash-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);
    let (sender, receiver) = mpsc::channel();
    let mut watching = ComputeSystem::open(&id).unwrap();
    watching
        .set_callback(EventOptions::empty(), move |event| {
            let data = event.data().unwrap_or_default();
            let _ = sender.send((event.kind(), data.to_owned()));
        })
        .unwrap();
    // The VM stops before the command does, so the command may fail.
    let crash = "echo c > /proc/sysrq-trigger";
    let command = vm.command("sh").args(["-c", crash]).output();
    println!("{command:?}");
    assert!(!command.is_ok_and(|output| output.status.success()));
    let status = vm.wait(Some(TIMEOUT)).unwrap();
    println!("{status:?}");
    assert_eq!(status.exit_type, NotificationType::UnexpectedExit);
    assert!(status.status < 0);
    let (_, report) = std::iter::from_fn(|| receiver.recv_timeout(TIMEOUT).ok())
        .find(|(kind, _)| *kind == EventKind::SystemCrashReport)
        .unwrap();
    assert!(report.contains("sysrq"), "{report}");
    drop(watching);
    vm.close().unwrap();
}

/// A small image of one layer.
fn linux_layer(guest: &Path) -> Vec<u8> {
    std::fs::read(guest.join("alpine.tar.gz")).unwrap()
}

#[test]
fn runs_linux_containers() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-containers");
    let base = dir.join("alpine.vhd");
    let imported = linux::import_layer(&base, linux_layer(&guest).as_slice()).unwrap();
    println!("{imported:?}");

    let id = format!("hcs-rs-test-lcow-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);

    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("from-host.txt"), "from the host").unwrap();
    let nat = Nat::new();
    let scratch = dir.join("one.vhdx");
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let one = LinuxContainer::builder(&format!("{id}-one"))
        .hostname("one")
        .command([
            "sh",
            "-c",
            "line=$(cat); echo \"init got $line\"; exec sleep 600",
        ])
        .env("GREETING", "hello")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .memory_mb(256)
        .map_path(&shared, "/shared", false)
        .map_path(&shared.join("from-host.txt"), "/one.txt", true)
        .network_namespace(nat.namespace)
        .create_in(&vm, &scratch, &[&base])
        .unwrap();
    let mut init = one.start().unwrap();
    init.stdin.take().unwrap().write_all(b"this\n").unwrap();
    let mut line = [0; 14];
    init.stdout.as_mut().unwrap().read_exact(&mut line).unwrap();
    assert_eq!(&line, b"init got this\n");

    // Who pulls an image can read the disks that it has, also while a VM does.
    let error = linux::root_hash(&base).unwrap_err();
    assert!(format!("{error:#}").contains("dm-verity"), "{error:#}");

    let run = |container: &LinuxContainer, line: &str| {
        let output = container.command("sh").args(["-c", line]).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    assert_eq!(
        run(&one, "echo $GREETING from $(hostname)"),
        "hello from one"
    );
    assert_eq!(run(&one, "cat /etc/alpine-release | cut -c1-2"), "3.");
    assert_eq!(run(&one, "cat /shared/from-host.txt"), "from the host");
    assert_eq!(run(&one, "cat /one.txt"), "from the host");
    run(&one, "echo from the container > /shared/new.txt");
    let new = std::fs::read(shared.join("new.txt")).unwrap();
    assert_eq!(text(&new), "from the container");
    run(&one, "echo from the container > /one.txt");
    assert_eq!(run(&one, "cat /one.txt"), "from the host");
    let output = one.command("id").arg("-u").user("nobody").output().unwrap();
    assert_eq!(text(&output.stdout), "65534");
    let output = one
        .command("sh")
        .args(["-c", "test -t 0 && stty size"])
        .console(100, 30)
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "30 100");
    for (size, limit) in [(128, "134217728"), (0, "max")] {
        one.set_memory_mb(size).unwrap();
        assert_eq!(run(&one, "cat /sys/fs/cgroup/memory.max"), limit);
    }
    let processes = one.processes().unwrap();
    println!("{processes:?}");
    assert!(processes.iter().any(|process| process.process_id > 1));
    nat.check_with(|url| run(&one, &format!("ip address; wget -T 20 -qO- {url}")));

    // What it changes becomes a layer.
    run(
        &one,
        "echo made > /made.txt; chown 1:2 /made.txt; rm /etc/motd; rm -r /srv; sync",
    );
    one.close().unwrap();
    let mut archive = Vec::new();
    let exported = linux::export_scratch(&scratch, &mut archive).unwrap();
    println!("{exported:?}");
    assert!(exported.deleted >= 2, "{exported:?}");
    let layer = dir.join("changes.vhd");
    linux::import_layer(&layer, archive.as_slice()).unwrap();
    // The VM's agent takes each ID once.
    let again = LinuxContainer::builder(&format!("{id}-one"));
    let error = again.create_in(&vm, &scratch, &[&base]).unwrap_err();
    println!("{error:?}");
    assert_eq!(error.code(), codes::HCS_E_SYSTEM_ALREADY_EXISTS);

    // Two containers, which share the base layer. The second one is created
    // while the first one attaches it, and has the network that `one` had.
    let builder = |name: &str| {
        let id = format!("{id}-{name}");
        LinuxContainer::builder(&id).command(["sleep", "600"])
    };
    let start = |name: &str, builder: LinuxContainerBuilder, layers: &[&Path]| {
        let scratch = dir.join(format!("{name}.vhdx"));
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let container = builder.create_in(&vm, &scratch, layers).unwrap();
        container.start().unwrap();
        container
    };
    let (two, three) = std::thread::scope(|scope| {
        // An image can have the same layer twice. The upper one counts.
        let two = scope.spawn(|| start("two", builder("two"), &[&layer, &base, &layer]));
        let three = builder("three").network_namespace(nat.namespace);
        let three = start("three", three, &[&base]);
        (two.join().unwrap(), three)
    });
    let look = "cat /made.txt; stat -c %u:%g /made.txt; ls -d /etc/motd /srv";
    assert_eq!(run(&two, look), "made\n1:2");
    assert_eq!(run(&three, look), "/etc/motd\n/srv");
    two.close().unwrap();
    assert_eq!(run(&three, "ls /etc/alpine-release"), "/etc/alpine-release");
    nat.check_with(|url| run(&three, &format!("ip address; wget -T 20 -qO- {url}")));
    // It is the only one that can have it now.
    let other = builder("other").network_namespace(nat.namespace);
    let other = other.create_in(&vm, &dir.join("two.vhdx"), &[&base]);
    println!("{:?}", other.unwrap_err());

    // The container ends with its first process.
    three.terminate().unwrap();
    three.wait(Some(TIMEOUT)).unwrap();
    three.close().unwrap();
    nat.delete();
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What the builder says about the first process also holds for later ones,
/// unless their command says something else.
#[test]
fn sets_up_linux_processes() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-processes");
    let base = dir.join("alpine.vhd");
    linux::import_layer(&base, linux_layer(&guest).as_slice()).unwrap();
    let scratch = dir.join("scratch.vhdx");
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let id = format!("hcs-rs-test-processes-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);

    let script = "echo $GREETING from $(id -u):$(id -g) in $PWD; \
                  grep -E 'CapBnd|NoNewPrivs' /proc/self/status";
    // It goes on after `first`, until it gets SIGTERM.
    let serve = |first: &str, code: u32| {
        format!("trap 'exit {code}' TERM; {first}; while true; do sleep 0.1; done")
    };
    let first = serve(&format!("{script}; echo oops >&2"), 7);
    let name = format!("{id}-container");
    let container = LinuxContainer::builder(&name)
        .owner("hcs-rs-test-owner")
        .command(["sh", "-c", &first])
        .env("GREETING", "hello")
        .user(65534, 65533)
        .current_dir("/tmp")
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .processor_count(1)
        .configure(|spec| spec["process"]["capabilities"] = serde_json::json!({}))
        .create_in(&vm, &scratch, &[&base])
        .unwrap();
    let owned = ComputeSystem::enumerate(Some(r#"{"Owners":["hcs-rs-test-owner"]}"#));
    assert!(owned.unwrap().contains(&name));
    let mut init = container.start().unwrap();
    let expected = "hello from 65534:65533 in /tmp\n\
                    CapBnd:\t0000000000000000\n\
                    NoNewPrivs:\t1\n";
    let mut found = vec![0; expected.len()];
    let mut stdout = init.stdout.take().unwrap();
    stdout.read_exact(&mut found).unwrap();
    assert_eq!(String::from_utf8_lossy(&found), expected);
    let mut error = [0; 5];
    let mut stderr = init.stderr.take().unwrap();
    stderr.read_exact(&mut error).unwrap();
    assert_eq!(&error, b"oops\n");
    // The exit may only be reported once all output was read.
    drop((stdout, stderr));

    let command = container.command("sh").args(["-c", script]);
    let output = command.clone().output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    let changed = command
        .env("GREETING", "bye")
        .user("root")
        .current_dir("/")
        .configure_oci(|process| {
            process["capabilities"]["bounding"] = serde_json::json!(["CAP_KILL"]);
            process["noNewPrivileges"] = false.into();
        });
    let output = changed.output().unwrap();
    let expected = "bye from 0:0 in /\nCapBnd:\t0000000000000020\nNoNewPrivs:\t0\n";
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    // The time in each period, both in microseconds.
    let limit = || {
        let limit = container.command("cat").arg("/sys/fs/cgroup/cpu.max");
        text(&limit.output().unwrap().stdout)
    };
    assert_eq!(limit(), "100000 100000");
    let half = serde_json::json!({ "cpu": { "period": 100_000, "quota": 50_000 } });
    container.set_limits(half).unwrap();
    assert_eq!(limit(), "50000 100000");

    // One that doesn't handle SIGTERM, and one that does.
    for (script, code) in [
        ("echo ready; exec sleep 600", 143),
        (&*serve("echo ready", 3), 3),
    ] {
        let command = container.command("sh").args(["-c", script]);
        let mut child = command.stdout(Stdio::Piped).spawn().unwrap();
        let stdout = child.stdout.as_mut().unwrap();
        stdout.read_exact(&mut [0; 6]).unwrap();
        child.signal(Signal::Linux(15)).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), code);
    }

    container.shutdown().unwrap();
    let exit = init.wait_timeout(TIMEOUT).unwrap();
    assert_eq!(exit.expect("it goes on").code(), 7);
    container.wait(Some(TIMEOUT)).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(container.close_async()).unwrap();
    let mounts = vm.command("cat").arg("/proc/mounts").output().unwrap();
    assert!(!text(&mounts.stdout).contains("/run/hcs-rs"), "{mounts:?}");

    // What a first process writes goes nowhere if nobody wants it, also if
    // somebody did before. It doesn't stop the process.
    let script = "echo ready; head -c 1000000 /dev/zero; echo oops >&2; exit 5";
    let first = |name: &str| {
        let scratch = dir.join(format!("{name}.vhdx"));
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let builder = LinuxContainer::builder(&format!("{id}-{name}"));
        (scratch, builder.command(["sh", "-e", "-c", script]))
    };
    for (name, stdout) in [("hidden", Stdio::Null), ("dropped", Stdio::Piped)] {
        let (scratch, builder) = first(name);
        let builder = builder.stdout(stdout);
        let container = builder.create_in(&vm, &scratch, &[&base]).unwrap();
        let mut init = container.start().unwrap();
        if let Some(mut stdout) = init.stdout.take() {
            stdout.read_exact(&mut [0; 6]).unwrap();
        }
        let exit = init.wait_timeout(TIMEOUT).unwrap();
        assert_eq!(exit.expect("it is stuck").code(), 5);
        container.wait(Some(TIMEOUT)).unwrap();
        container.close().unwrap();
    }

    // One with a terminal.
    let (scratch, builder) = first("terminal");
    let script = "stty size; echo $TERM; read line; echo \"got $line\"; exit 6";
    let builder = builder.command(["sh", "-c", script]).console(100, 30);
    let container = builder.create_in(&vm, &scratch, &[&base]).unwrap();
    let mut init = container.start().unwrap();
    init.stdin.as_mut().unwrap().write_all(b"this\n").unwrap();
    let output = init.wait_with_output().unwrap();
    println!("{output:?}");
    assert_eq!(output.status.code(), 6);
    let screen = text(&output.stdout);
    for part in ["30 100", "xterm", "got this"] {
        assert!(screen.contains(part), "{screen}");
    }
    container.close().unwrap();

    runtime.block_on(vm.close_async()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A container on disks, a share and an adapter that are where the test chose.
#[test]
fn uses_what_was_attached() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-attached");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let scratch = dir.join("scratch.vhdx");
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::write(shared.join("from-host.txt"), "from the host").unwrap();

    let id = format!("hcs-rs-test-attached-{}", std::process::id());
    let vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"))
        .scsi_controllers(2)
        .create()
        .unwrap();
    vm.start().unwrap();
    let in_vm = |line: &str| {
        let output = vm.command("sh").args(["-c", line]).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };

    let attached_layer = vm
        .disk(&layer)
        .read_only()
        .controller(1)
        .lun(5)
        .guest_path("/layers/alpine")
        .attach()
        .unwrap();
    let slot = DiskSlot {
        controller: 1,
        lun: 5,
    };
    assert_eq!(attached_layer.disk_slot(), Some(slot));
    assert_eq!(attached_layer.guest_path(), Some("/layers/alpine"));
    // Its place and the file are taken.
    let taken = vm.disk(&scratch).controller(1).lun(5).attach();
    println!("{:?}", taken.unwrap_err());
    let same_layer = dir.join(".").join("ALPINE.vhd");
    println!("{:?}", vm.disk(&same_layer).attach().unwrap_err());
    // Nothing stays attached if this stops waiting.
    let mut attach = Box::pin(vm.disk(&scratch).lun(9).attach_async());
    let mut context = Context::from_waker(Waker::noop());
    assert!(attach.as_mut().poll(&mut context).is_pending());
    drop(attach);
    let attached_scratch = vm
        .disk(&scratch)
        .format()
        .lun(9)
        .guest_path("/scratch")
        .attach()
        .unwrap();
    let share = vm
        .share(&shared)
        .name("Chosen")
        .guest_path("/from-host")
        .attach()
        .unwrap();
    let nat = Nat::new();
    let [adapter, in_vm_only] = [(); 2].map(|()| Guid::new().unwrap());
    let network = vm.network(nat.namespace).guest_namespace(in_vm_only);
    let network = network.adapter(nat.endpoint, adapter).attach().unwrap();
    let name = format!("{id}-container");
    let container = LinuxContainer::builder(&name)
        .command(["sleep", "600"])
        .map_path(&shared, "/shared", true)
        .network_namespace(nat.namespace)
        .root_path("/scratch/root-of-one")
        .bundle_path("/run/bundle-of-one")
        .create_in(&vm, &scratch, &[&same_layer])
        .unwrap();
    container.start().unwrap();

    let mounts = in_vm("cat /proc/mounts");
    for mount in ["/layers/alpine", "/scratch", "/from-host"] {
        assert!(mounts.contains(&format!(" {mount} ")), "{mount}");
    }
    assert!(!mounts.contains("/run/hcs-rs"), "something was picked");
    let bundle = in_vm("test -e /run/bundle-of-one/config.json && echo yes");
    assert_eq!(bundle, "yes");
    let found = in_vm(&format!(
        "test -d /sys/bus/vmbus/devices/{adapter} && echo yes"
    ));
    assert_eq!(found, "yes");
    let run = |line: &str| {
        let output = container.command("sh").args(["-c", line]).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    assert_eq!(run("cat /shared/from-host.txt"), "from the host");
    nat.check_with(|url| run(&format!("ip address; wget -T 20 -qO- {url}")));

    // The container keeps what it uses.
    attached_layer.detach().unwrap();
    assert_eq!(run("ls /etc/alpine-release"), "/etc/alpine-release");
    container.close().unwrap();
    let mounts = in_vm("cat /proc/mounts");
    assert!(!mounts.contains(" /layers/alpine "));
    assert!(mounts.contains(" /scratch "));
    for device in [network, share, attached_scratch] {
        device.detach().unwrap();
    }
    assert!(!in_vm("cat /proc/mounts").contains(" /scratch "));
    nat.delete();
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Layers as persistent memory, and as a disk once there is no room.
#[test]
fn attaches_linux_layers_as_memory() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-pmem");
    let id = format!("hcs-rs-test-pmem-{}", std::process::id());
    let vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"))
        .virtual_pmem(1, 1 << 30)
        .create()
        .unwrap();
    vm.start().unwrap();
    // Built into other kernels, but a module of this one.
    let driver = vm.command("insmod").arg("/nfit.ko").output().unwrap();
    assert!(driver.status.success(), "{driver:?}");
    let mounts = || {
        let output = vm.command("cat").arg("/proc/mounts").output().unwrap();
        let mounts = text(&output.stdout);
        println!("{mounts}");
        mounts
    };
    let start = |name: &str| {
        let base = dir.join(format!("{name}.vhd"));
        linux::import_layer(&base, linux_layer(&guest).as_slice()).unwrap();
        let scratch = dir.join(format!("{name}.vhdx"));
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let container = LinuxContainer::builder(&format!("{id}-{name}"))
            .command(["sleep", "600"])
            .create_in(&vm, &scratch, &[&base])
            .unwrap();
        container.start().unwrap();
        let output = container.command("ls").arg("/etc/alpine-release");
        let output = output.output().unwrap();
        assert_eq!(text(&output.stdout), "/etc/alpine-release");
        container
    };
    let one = start("one");
    assert!(mounts().contains("/dev/pmem0 "));
    let two = start("two");
    assert_eq!(mounts().matches("/dev/pmem").count(), 1);
    one.close().unwrap();
    assert!(!mounts().contains("/dev/pmem"));
    // The device is free again.
    let three = start("three");
    assert!(mounts().contains("/dev/pmem0 "));
    three.close().unwrap();
    two.close().unwrap();
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Commands and a container through the agent's own protocol.
#[cfg(feature = "guest")]
#[test]
fn talks_to_the_agent_without_hcs() {
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::requests::system::PropertyType;

    let Some(folder) = linux_guest() else { return };
    let id = format!("hcs-rs-test-agent-{}", std::process::id());
    let vm = UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
        .external_guest_connection()
        .create()
        .unwrap();
    // Its agent wasn't told to send a log.
    let error = GuestListener::bind_with_log(&vm, std::io::sink()).unwrap_err();
    assert_eq!(error.code(), codes::E_INVALIDARG);
    let mut listener = GuestListener::bind(&vm).unwrap();
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    println!("{guest:?}");

    let output = guest
        .command("sh")
        .args(["-c", "echo \"$GREETING from $PWD\"; echo oops >&2; exit 7"])
        .env("GREETING", "hello")
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(output.status.code(), 7);
    assert_eq!(text(&output.stdout), "hello from /");
    assert_eq!(text(&output.stderr), "oops");

    let mut child = guest
        .command("cat")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"through cat").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert_eq!(text(&output.stdout), "through cat");

    // All of the input arrives, also what is only read after its end was
    // sent, whether or not it fits into the buffers on the way.
    for size in [10_000, 100_000, 16 << 20] {
        let command = guest.command("sh").args(["-c", "sleep 1; wc -c"]);
        let command = command.stdin(Stdio::Piped).stdout(Stdio::Piped);
        let mut child = command.spawn().unwrap();
        let input = vec![b'x'; size];
        child.stdin.as_mut().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(text(&output.stdout), size.to_string());
    }

    let hidden = guest.command("sh").args(["-e", "-c", HIDES_OUTPUT]);
    assert!(hidden.status().unwrap().success());

    let output = guest
        .command("sh")
        .args(["-c", "test -t 0 && echo a terminal"])
        .console(100, 30)
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(text(&output.stdout), "a terminal");

    let sleep = guest.command("sleep").arg("1000").spawn().unwrap();
    let again = guest.open_process(sleep.id()).unwrap();
    let short = Duration::from_millis(200);
    assert!(again.wait_timeout(short).unwrap().is_none());
    // Its agent can't stop a process outside a container.
    assert!(sleep.kill().is_err());
    let id = sleep.id().to_string();
    let killed = guest.command("kill").arg("-9").arg(&id).status().unwrap();
    assert!(killed.success());
    assert!(!again.wait_timeout(TIMEOUT).unwrap().unwrap().success());

    // A container whose files are a copy of the VM's programs. Programs and
    // devices don't work on /run itself.
    let copy = "mkdir /run/root && mount -t tmpfs tmpfs /run/root \
                && mkdir /run/root/proc && cp -a /bin /lib /usr /etc /run/root";
    let copied = guest.command("sh").args(["-c", copy]).output().unwrap();
    assert!(copied.status.success(), "{copied:?}");
    let create = |name: &str, script: &str| {
        let namespaces = ["pid", "ipc", "uts", "mount", "network"];
        let network = hcs_rs::Guid::new().unwrap().to_string();
        // Both containers have the same root, where runc makes links in /dev
        // that only work the first time.
        let options = ["nosuid", "strictatime", "mode=755", "size=65536k"];
        let document = serde_json::json!({
            "SchemaVersion": { "Major": 2, "Minor": 1 },
            "OciBundlePath": format!("/run/gcs/c/{name}"),
            "OciSpecification": {
                "ociVersion": "1.0.2",
                "hostname": "inside",
                "process": {
                    "args": ["sh", "-c", script],
                    "cwd": "/",
                    "env": ["PATH=/bin:/usr/bin"],
                    "user": { "uid": 0, "gid": 0 },
                },
                "root": { "path": "/run/root" },
                "mounts": [
                    { "destination": "/proc", "type": "proc", "source": "proc" },
                    { "destination": "/dev", "type": "tmpfs", "source": "tmpfs", "options": options },
                ],
                "linux": {
                    "resources": { "memory": { "limit": 64 << 20 } },
                    "namespaces": namespaces.map(|kind| serde_json::json!({ "type": kind })),
                },
                "windows": { "network": { "networkNamespace": network } },
            },
        });
        let container = guest.create_container(name, &document).unwrap();
        container.start().unwrap();
        container
    };
    // Its first process can print, too, although nobody asked for it.
    let name = format!("{id}-hidden");
    let container = create(&name, "head -c 1000000 /dev/zero && exit 5");
    assert_eq!(container.init().status().unwrap().code(), 5);
    container.wait(Some(TIMEOUT)).unwrap();
    // It also goes on when nobody wants the output any more.
    let name = format!("{id}-dropped");
    let script = "echo ready; sleep 0.5; head -c 1000000 /dev/zero; exit 4";
    let container = create(&name, script);
    let mut init = container.init().stdout(Stdio::Piped).spawn().unwrap();
    let mut stdout = init.stdout.take().unwrap();
    stdout.read_exact(&mut [0; 6]).unwrap();
    drop(stdout);
    container.wait(Some(TIMEOUT)).unwrap();
    assert_eq!(init.wait().unwrap().code(), 4);
    // Whoever opens it now knows that too, and can still clean up.
    let container = guest.open_container(&name).unwrap();
    container.wait(Some(TIMEOUT)).unwrap();
    container.terminate().unwrap();
    guest.delete_container_state(&name).unwrap();
    container.terminate().unwrap();

    let name = format!("{id}-container");
    let script = "line=$(cat); echo \"init got $line\"; exec sleep 600";
    let container = create(&name, script);
    let mut init = container
        .init()
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    init.stdin.take().unwrap().write_all(b"this\n").unwrap();
    let mut line = [0; 14];
    init.stdout.as_mut().unwrap().read_exact(&mut line).unwrap();
    assert_eq!(&line, b"init got this\n");
    let hostname = container.command("/bin/hostname").output().unwrap();
    assert_eq!(text(&hostname.stdout), "inside");
    let used = container.properties(&[PropertyType::Statistics]).unwrap();
    println!("{used:?}");
    let used = used.lcow_metrics.unwrap();
    assert_eq!(used.pids.current, 1);
    assert!(used.cpu.usage.total > 0);
    assert!(used.memory.usage.usage > 0);
    assert_eq!(used.memory.usage.limit, 64 << 20);
    let list = container.properties(&[PropertyType::ProcessList]).unwrap();
    assert_eq!(list.process_list.len(), 1, "{list:?}");
    container.terminate().unwrap();
    // The agent waits until this is read to the end.
    let mut rest = Vec::new();
    init.stdout
        .as_mut()
        .unwrap()
        .read_to_end(&mut rest)
        .unwrap();
    assert!(rest.is_empty());
    container.wait(Some(TIMEOUT)).unwrap();
    assert!(!init.wait_timeout(TIMEOUT).unwrap().unwrap().success());
    guest.delete_container_state(&name).unwrap();

    let error = guest.command("no-such-program").spawn().unwrap_err();
    println!("{error:?}");
    let missing = guest.open_container("missing").unwrap();
    let error = missing.properties(&[PropertyType::Statistics]).unwrap_err();
    println!("{error:?}");
    println!("{} bytes of stacks", guest.dump_stacks().unwrap().len());

    // The agent connects again if it has to.
    guest.close();
    assert!(guest.command("true").spawn().is_err());
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();

    // Without the VM, everything that waits ends.
    let sleep = guest.command("sleep").arg("1000").spawn().unwrap();
    std::thread::scope(|scope| {
        let accepting = scope.spawn(|| listener.accept_again(Some(TIMEOUT)).unwrap_err());
        std::thread::sleep(short);
        vm.close().unwrap();
        let error = accepting.join().unwrap();
        println!("{error:?}");
        assert_eq!(error.code(), codes::HCS_E_SYSTEM_ALREADY_STOPPED);
    });
    let error = sleep.wait_timeout(TIMEOUT).unwrap_err();
    println!("{error:?}");
    assert!(guest.command("true").spawn().is_err());
}

/// The same with a Windows VM.
#[cfg(feature = "guest")]
#[test]
fn talks_to_a_windows_agent_without_hcs() {
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::virtual_machines::resources::TimeZoneInformation;
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = temp_dir("agent-vm");
    let (_, top) = nano::image();
    let files = top.utility_vm().unwrap();
    let scratch = dir.join("vm.vhdx");
    hcs_rs::storage::create_utility_vm_scratch(&scratch, &files).unwrap();
    let id = format!("hcs-rs-test-wagent-{}", std::process::id());
    let vm = UtilityVm::windows(&id, &files, &scratch)
        .external_guest_connection()
        .create()
        .unwrap();
    let mut listener = GuestListener::bind(&vm).unwrap();
    // The host is in UTC.
    let behind = TimeZoneInformation {
        bias: 5 * 60,
        standard_name: "Five hours behind".to_owned(),
        daylight_name: "Five hours behind".to_owned(),
        ..TimeZoneInformation::default()
    };
    listener.set_time_zone(behind);
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    println!("{guest:?}");
    let output = guest.command("cmd").raw_arg("/c echo %TIME%").output();
    let time = text(&output.unwrap().stdout);
    let hour = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        % 24;
    println!("{time} in the guest, and hour {hour} here");
    let guest_hour: u64 = time.split(':').next().unwrap().parse().unwrap();
    // The next hour may have started in between.
    assert!([5, 6].contains(&((hour + 24 - guest_hour) % 24)));
    let output = guest
        .command("cmd")
        .raw_arg("/c echo hello& echo oops 1>&2& exit 7")
        .output()
        .unwrap();
    println!("{output:?}");
    assert_eq!(output.status.code(), 7);
    assert_eq!(text(&output.stdout), "hello");
    assert_eq!(text(&output.stderr), "oops");

    // The agent connects again if it has to.
    guest.close();
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
    let output = guest.command("cmd").raw_arg("/c echo again").output();
    assert_eq!(text(&output.unwrap().stdout), "again");
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What an agent logs. The first write fails, which must not stop the agent.
#[cfg(feature = "guest")]
#[derive(Clone, Default)]
struct Log {
    text: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    failed: bool,
}

#[cfg(feature = "guest")]
impl Log {
    fn print(&self) {
        let text = self.text.lock().unwrap();
        assert!(!text.is_empty());
        println!("{}", String::from_utf8_lossy(&text));
    }
}

#[cfg(feature = "guest")]
impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if !std::mem::replace(&mut self.failed, true) {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.text.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What a confidential VM's agent is told, with an ordinary VM: this machine
/// can't run a confidential one.
#[cfg(feature = "confidential")]
#[test]
fn gives_the_agent_a_security_policy() {
    use hcs_rs::guest::GuestListener;
    use hcs_rs::utility_vm::confidential::SecurityPolicy;

    let Some(folder) = linux_guest() else { return };
    let id = format!("hcs-rs-test-policy-{}", std::process::id());
    let vm = UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
        .external_guest_connection()
        .guest_log()
        .create()
        .unwrap();
    let log = Log::default();
    let mut listener = GuestListener::bind_with_log(&vm, log.clone()).unwrap();
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();

    // hcsshim's agent only knows Rego if it is built with it.
    let rego = SecurityPolicy::new(b"package policy").unwrap();
    println!("Rego: {:?}", guest.set_security_policy(&rego));
    let unknown = SecurityPolicy::new(b"").unwrap().enforcer("no-such-one");
    let error = guest.set_security_policy(&unknown).unwrap_err();
    println!("{error:?}");
    assert!(format!("{error:?}").contains("no-such-one"));
    let open = SecurityPolicy::new(b"").unwrap().enforcer("open_door");
    guest.set_security_policy(&open).unwrap();
    let error = guest.set_security_policy(&open).unwrap_err();
    assert!(format!("{error:?}").contains("already"), "{error:?}");
    assert!(guest.command("true").status().unwrap().success());

    vm.close().unwrap();
    log.print();
}

#[cfg(feature = "confidential")]
#[test]
fn marks_the_scratch_disk_of_a_confidential_vm() {
    let dir = temp_dir("confidential");
    let path = dir.join("scratch.vhdx");
    hcs_rs::utility_vm::confidential::create_windows_scratch(&path, 1 << 30).unwrap();
    let disk = virtdisk_rs::VirtualDisk::open(&path).open().unwrap();
    assert_eq!(
        disk.virtual_disk_id().unwrap().to_string(),
        "a7b3c5d1-4e2f-4a8b-9c6d-1e3f5a7b9c2d"
    );
    drop(disk);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A program that counts in the VM, to see whether it kept running.
#[cfg(feature = "guest")]
const COUNTER: &str =
    "echo was here > /marker; i=0; while true; do i=$((i+1)); echo $i > /count; sleep 0.1; done";

#[cfg(feature = "guest")]
fn count(guest: &hcs_rs::guest::GuestConnection) -> u64 {
    // The file is empty for a moment.
    let script = "while ! grep . /count; do :; done";
    let output = guest.command("sh").args(["-c", script]).output().unwrap();
    text(&output.stdout).parse().unwrap()
}

/// Pauses a Linux VM, saves it to a file, and starts it again from there.
#[cfg(feature = "guest")]
#[test]
fn saves_and_restores_a_linux_vm() {
    use hcs_rs::computecore::processor_compatibility_from_saved_state;
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::processors::VmProcessorRequirements;

    let Some(folder) = linux_guest() else { return };
    let dir = temp_dir("saved-vm");
    let state = dir.join("state.vmrs");
    let describe = |name: &str| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
            .memory_mb(512)
            .external_guest_connection()
            .guest_log()
            .savable()
    };
    let booting = std::time::Instant::now();
    let vm = describe("saved").create().unwrap();
    let mut listener = GuestListener::bind(&vm).unwrap();
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    println!("booted in {:?}", booting.elapsed());
    let counter = guest.command("sh").args(["-c", COUNTER]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));

    // The connection and the streams of processes outlast a pause.
    let mut cat = guest
        .command("cat")
        .stdin(Stdio::Piped)
        .stdout(Stdio::Piped)
        .spawn()
        .unwrap();
    let before = count(&guest);
    vm.pause().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    vm.resume().unwrap();
    println!("after the pause: {:?}", guest.command("true").status());
    let after = count(&guest);
    println!("paused: {before} to {after}");
    // It would have counted to 30 more.
    assert!((before..before + 20).contains(&after));
    cat.stdin
        .as_mut()
        .unwrap()
        .write_all(b"still here")
        .unwrap();
    let output = cat.wait_with_output().unwrap();
    assert_eq!(text(&output.stdout), "still here");

    let before = count(&guest);
    let saving = std::time::Instant::now();
    vm.save(&state).unwrap();
    println!(
        "saved {} bytes in {:?}",
        std::fs::metadata(&state).unwrap().len(),
        saving.elapsed()
    );
    drop((counter, guest));
    vm.close().unwrap();
    let needs = processor_compatibility_from_saved_state(&state).unwrap();
    println!("the processor needs {needs}");
    let needs: VmProcessorRequirements = serde_json::from_str(&needs).unwrap();
    assert!(!needs.processor_features.is_empty(), "{needs:?}");

    // Twice from the same file.
    for name in ["restored-1", "restored-2"] {
        let restoring = std::time::Instant::now();
        let vm = describe(name).restored_from(&state).create().unwrap();
        let log = Log::default();
        let mut listener = GuestListener::bind_with_log(&vm, log.clone()).unwrap();
        vm.start().unwrap();
        println!("{name} runs after {:?}", restoring.elapsed());
        let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
        println!("{name} answers after {:?}", restoring.elapsed());
        let marker = guest.command("cat").arg("/marker").output().unwrap();
        assert_eq!(text(&marker.stdout), "was here");
        let now = count(&guest);
        println!("{name}: {before} to {now}");
        assert!((before..before + 200).contains(&now));
        std::thread::sleep(Duration::from_secs(1));
        assert!(count(&guest) > now);
        vm.close().unwrap();
        log.print();
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Clones of one Linux VM, which run at the same time.
#[cfg(feature = "guest")]
#[test]
fn clones_a_linux_vm() {
    use hcs_rs::guest::GuestListener;

    let Some(folder) = linux_guest() else { return };
    let describe = |name: &str| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
            .memory_mb(512)
            .external_guest_connection()
            .savable()
    };
    let template = describe("template").create().unwrap();
    let mut listener = GuestListener::bind(&template).unwrap();
    template.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    let counter = guest.command("sh").args(["-c", COUNTER]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let before = count(&guest);
    let saving = std::time::Instant::now();
    template.save_as_template().unwrap();
    println!("a template after {:?}", saving.elapsed());
    drop((counter, guest));

    let clones: Vec<_> = ["clone-1", "clone-2", "clone-3"]
        .into_iter()
        .map(|name| {
            let cloning = std::time::Instant::now();
            let vm = describe(name).cloned_from(&template).create().unwrap();
            let mut listener = GuestListener::bind(&vm).unwrap();
            vm.start().unwrap();
            println!("{name} runs after {:?}", cloning.elapsed());
            let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
            println!("{name} answers after {:?}", cloning.elapsed());
            (name, vm, guest)
        })
        .collect();
    // The clones keep it.
    drop(template);
    let run = |guest: &hcs_rs::guest::GuestConnection, script: &str| {
        let output = guest.command("sh").args(["-c", script]).output().unwrap();
        text(&output.stdout)
    };
    for (name, _, guest) in &clones {
        assert!(count(guest) >= before);
        assert_eq!(run(guest, "cat /marker"), "was here");
        run(guest, &format!("echo {name} > /marker"));
    }
    // What one changes, the others don't see.
    for (name, vm, guest) in clones {
        assert_eq!(run(&guest, "cat /marker"), name);
        println!("{name}: {:?}", vm.statistics().unwrap().memory);
        vm.close().unwrap();
    }
}

/// The same with a Windows VM, whose agent HCS talks to.
#[test]
fn saves_and_restores_a_windows_vm() {
    let dir = temp_dir("saved-windows-vm");
    let (_, top) = nano::image();
    let files = top.utility_vm().unwrap();
    let scratch = dir.join("vm.vhdx");
    storage::create_utility_vm_scratch(&scratch, &files).unwrap();
    let describe = |name: &str, scratch: &Path| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        UtilityVm::windows(&id, &files, scratch).savable()
    };
    let booting = std::time::Instant::now();
    let vm = describe("wsaved", &scratch).create().unwrap();
    vm.start().unwrap();
    println!("booted in {:?}", booting.elapsed());
    let run = |vm: &UtilityVm, script: &str| {
        let output = vm.command("cmd").args(["/c", script]).output().unwrap();
        text(&output.stdout)
    };
    run(&vm, r"echo was here> C:\marker.txt");
    vm.pause().unwrap();
    vm.resume().unwrap();
    assert_eq!(run(&vm, r"type C:\marker.txt"), "was here");

    let state = dir.join("state.vmrs");
    vm.save(&state).unwrap();
    println!("saved {} bytes", std::fs::metadata(&state).unwrap().len());
    vm.close().unwrap();
    let copy = dir.join("copy.vhdx");
    std::fs::copy(&scratch, &copy).unwrap();
    let restoring = std::time::Instant::now();
    let vm = describe("wrestored", &copy)
        .restored_from(&state)
        .create()
        .unwrap();
    vm.start().unwrap();
    println!("runs after {:?}", restoring.elapsed());
    assert_eq!(run(&vm, r"type C:\marker.txt"), "was here");
    println!("answered after {:?}", restoring.elapsed());

    // And as a template.
    vm.save_as_template().unwrap();
    let second = dir.join("clone.vhdx");
    std::fs::copy(&copy, &second).unwrap();
    let cloning = std::time::Instant::now();
    let clone = describe("wclone", &second)
        .cloned_from(&vm)
        .create()
        .unwrap();
    clone.start().unwrap();
    println!("a clone runs after {:?}", cloning.elapsed());
    assert_eq!(run(&clone, r"type C:\marker.txt"), "was here");
    println!("a clone answered after {:?}", cloning.elapsed());
    clone.close().unwrap();
    drop(vm);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Moves a Linux VM to another one, on the same host. Windows Server 2022
/// can't.
#[cfg(feature = "guest")]
#[test]
fn migrates_a_running_vm() {
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::migration::MigrationFinalOperation;
    use std::net::{TcpListener, TcpStream};

    let Some(folder) = linux_guest() else { return };
    let describe = |side: &str| {
        let id = format!("hcs-rs-test-{side}-{}", std::process::id());
        UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
            .memory_mb(512)
            .external_guest_connection()
            .migratable()
    };
    let source = describe("source").create().unwrap();
    let mut listener = GuestListener::bind(&source).unwrap();
    source.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    let counter = guest.command("sh").args(["-c", COUNTER]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let before = count(&guest);

    // On another host, this and the connection would go over the network.
    let info = source.prepare_migration();
    if common::windows_build() < 26100 {
        assert_eq!(info.unwrap_err().code(), codes::ERROR_PROC_NOT_FOUND);
        source.close().unwrap();
        return;
    }
    let info = info.unwrap();
    let info = serde_json::from_str(&serde_json::to_string(&info).unwrap()).unwrap();
    let destination = describe("destination")
        .migrated_from(info)
        .create()
        .unwrap();
    let mut listener = GuestListener::bind(&destination).unwrap();
    let network = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(network.local_addr().unwrap()).unwrap();
    let (far, _) = network.accept().unwrap();
    let started = std::time::Instant::now();
    std::thread::scope(|scope| {
        let receiving = scope.spawn(|| destination.receive(&far));
        source.send(&near).unwrap();
        receiving.join().unwrap().unwrap();
    });
    source
        .finish_migration(MigrationFinalOperation::Stop)
        .unwrap();
    destination
        .finish_migration(MigrationFinalOperation::Resume)
        .unwrap();
    println!("moved in {:?}", started.elapsed());
    source.close().unwrap();

    // The same programs still run.
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
    let output = guest.command("cat").arg("/marker").output().unwrap();
    assert_eq!(text(&output.stdout), "was here");
    let after = count(&guest);
    println!("counted to {before}, then {after}");
    assert!(after >= before);
    std::thread::sleep(Duration::from_secs(1));
    assert!(count(&guest) > after);
    let counter = guest.open_process(counter.id()).unwrap();
    let short = Duration::from_millis(200);
    assert!(counter.wait_timeout(short).unwrap().is_none());
    let id = counter.id().to_string();
    guest.command("kill").arg("-9").arg(&id).status().unwrap();
    assert!(counter.wait_timeout(TIMEOUT).unwrap().is_some());
    destination.close().unwrap();
}
