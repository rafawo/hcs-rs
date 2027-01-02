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
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use common::{linux_guest, temp_dir};
use hcs_rs::codes;
use hcs_rs::computecore::{ComputeSystem, EventKind, EventOptions};
use hcs_rs::computenetwork::{Endpoint, Namespace, Network};
use hcs_rs::container::{
    Child, Command, Container, ContainerBuilder, LinuxContainer, LinuxContainerBuilder, Signal,
    Stdio,
};
use hcs_rs::layers::{LayerStore, linux};
use hcs_rs::netschema::HostComputeEndpoint;
use hcs_rs::schema::containers::resources::IsolationType;
use hcs_rs::schema::layer_management::FileSystemFilterType;
use hcs_rs::schema::processors::ProcessorLimits;
use hcs_rs::schema::responses::system::NotificationType;
use hcs_rs::schema::virtual_machines::resources::storage::{
    VirtualSmbShare, VirtualSmbShareOptions,
};
use hcs_rs::sockets::{NamedPipeOptions, NamedPipeStream};
use hcs_rs::storage;
use hcs_rs::utility_vm::{CpuGroup, DiskSlot, UtilityVm};
#[cfg(feature = "guest")]
use hcs_rs::{guest::GuestConnection, utility_vm::UtilityVmBuilder};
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
    let memory = vm.memory().unwrap();
    println!("{memory:?}");
    let pages = memory.virtual_machine_memory.unwrap().assigned_memory;
    assert_eq!(pages * 4096, 1280 << 20);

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

    let mut read_pipe = |container: &Container| {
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
    };
    read_pipe(&container);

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

    // Another container in the same VM, with the same pipe and network,
    // outlives the first.
    let second_sandbox = top.create_sandbox(&dir.join("second.vhdx")).unwrap();
    let second = Container::builder(&format!("{id}-second"))
        .map_pipe(&pipe, "host")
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
    // A request at the moment of its end could cost the connection to the VM.
    let error = container.processes().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_INVALID_STATE);
    container.wait(Some(TIMEOUT)).unwrap();
    container.close().unwrap();
    let layer = store.commit(&sandbox, &top).unwrap();
    let made = std::fs::read(layer.path().join(r"Files\made.txt")).unwrap();
    assert_eq!(text(&made), "made in a VM");
    let third_sandbox = layer.create_sandbox(&dir.join("third.vhdx")).unwrap();
    // Its disk and a share are where the test wants them.
    let disk = vm.disk(third_sandbox.vhd()).lun(9).guest_path(r"C:\chosen");
    let mut disk = disk.attach().unwrap();
    println!("{:?} {:?}", disk.disk_slot(), disk.guest_path());
    let share = vm.share(&shared).read_only().name("Chosen");
    let mut share = share.attach().unwrap();
    assert!(share.guest_path().unwrap().ends_with(r"\Chosen"));
    // So is one of the layers.
    let mut base = vm.share(&top.path()).image_layer().attach().unwrap();
    // So are a folder and a file for the VM itself.
    let more = dir.join("more");
    std::fs::create_dir(&more).unwrap();
    std::fs::write(more.join("more.txt"), "more from the host").unwrap();
    let folder = vm.share(&more).read_only().guest_path(r"C:\shares\all");
    let file = vm.share(&shared.join("from-host.txt"));
    let mut mapped = [folder, file.guest_path(r"C:\shares\one\")].map(|share| {
        let share = share.attach().unwrap();
        println!("{:?}", share.guest_path());
        share
    });
    let error = vm
        .share(&dir)
        .guest_path(r"c:\Shares")
        .attach()
        .unwrap_err();
    assert!(error.detail().unwrap().contains("shares"), "{error:?}");
    let in_vm = |line: &str| {
        let output = vm.command("cmd").args(["/c", line]).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    // `dir` doesn't take paths that begin with `\\?\`.
    let can_read = |file: &str| in_vm(&format!("type {file}>nul&& echo yes")) == "yes";
    let look = r"type C:\shares\all\more.txt& type C:\shares\one\from-host.txt";
    assert_eq!(in_vm(look), "more from the hostfrom the host");
    // The VM can't change what it may only read.
    for (share, folder, file) in [
        (&mapped[0], &more, "more.txt"),
        (&share, &shared, "from-host.txt"),
        (&base, &top.path(), r"Files\License.txt"),
    ] {
        let guest_path = share.guest_path().unwrap();
        assert!(can_read(&format!(r"{guest_path}\{file}")));
        let write = format!(r"echo written> {guest_path}\written.txt&& echo yes");
        assert_eq!(in_vm(&write), "", "{guest_path}");
        assert!(!folder.join("written.txt").exists());
    }
    for share in &mut mapped {
        share.detach().unwrap();
    }
    assert_eq!(in_vm(look), "");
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
    assert_eq!(in_vm(r"type C:\chosen\made.txt"), "made in a VM");
    // It isn't in the network namespace of the others.
    nat.check_unreachable(&third);
    third.close().unwrap();
    // The container left these to the test.
    let base_in_vm = base.guest_path().unwrap();
    assert!(can_read(&format!(r"{base_in_vm}\Files\License.txt")));
    disk.detach().unwrap();
    share.detach().unwrap();
    base.detach().unwrap();

    // It keeps the VM running.
    drop(vm);
    nat.check(&second);
    read_pipe(&second);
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
    vm.remove_socket_service(socket::SERVICE).unwrap();

    let host_process = start("host-process", &|builder| builder.host_process());
    if common::windows_build() < 26100 {
        // The agent in this image is too old for them.
        let error = host_process.unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_INVALID_JSON);
        vm.close().unwrap();
        listening.close().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }

    // The image's files are in a folder of the VM.
    let host_process = host_process.unwrap();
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
    // It runs until it is closed.
    assert_eq!(host_process.processes().unwrap().len(), 1);
    host_process.close().unwrap();

    // This one ends with its last process, which waits for its input. It writes
    // a prompt, and would end at once if that failed.
    let on_its_own = |container: &mut hcs_rs::schema::Container| {
        container.isolation_type = Some(IsolationType::HostProcess);
        let root = &mut container.storage.privileged_container_root_path;
        *root = Some(r"C:\files".to_owned());
    };
    let elsewhere = start("elsewhere", &|builder| builder.configure(on_its_own)).unwrap();
    let first = elsewhere.command("cmd").stdin(Stdio::Piped);
    let mut first = first.spawn().unwrap();
    let look = r"/c if exist C:\files\Windows\System32\cmd.exe echo files";
    assert_eq!(run(&elsewhere, look), "files");
    // HCS may lose its exit code.
    println!("{:?}", first.wait());
    // This lets it end by itself.
    elsewhere.terminate().unwrap();
    let exit = elsewhere.wait(Some(TIMEOUT)).unwrap();
    assert_eq!(exit.exit_type, NotificationType::GracefulExit);
    elsewhere.close().unwrap();

    // A container stops with its VM, and can still be closed.
    vm.close().unwrap();
    listening.close().unwrap();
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

/// The processor only has what the builder asked for.
#[test]
fn can_run_vms_of_its_own() {
    let Some(guest) = linux_guest() else { return };
    for nested in [false, true] {
        let id = format!("hcs-rs-test-nested-{nested}-{}", std::process::id());
        let mut vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"));
        if nested {
            vm = vm.nested_virtualization();
        }
        let vm = vm.create().unwrap();
        if let Err(error) = vm.start() {
            assert!(nested, "{error:?}");
            println!("skipped: this processor can't do it: {error:#}");
            continue;
        }
        let look = ["-c", "-w", "-E", "vmx|svm", "/proc/cpuinfo"];
        let found = vm.command("grep").args(look).output().unwrap();
        assert_eq!(text(&found.stdout) != "0", nested, "{found:?}");
        vm.close().unwrap();
    }
}

/// VMs can use the same files, and leave their access lists as they were.
#[test]
fn gives_back_the_access_to_its_files() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-access");
    let copy = |name: &str| {
        let copy = dir.join(name);
        std::fs::copy(guest.join(name), &copy).unwrap();
        copy
    };
    let (kernel, initrd) = (copy("kernel"), copy("initrd.img"));
    let access = || {
        let list = std::process::Command::new("icacls").arg(&kernel).output();
        let list = text(&list.unwrap().stdout);
        println!("{list}");
        // Windows marks what the file inherited once the list changes.
        list.replace("(I)", "")
    };
    let create = |name: &str| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        UtilityVm::linux(&id, &kernel, &initrd).create().unwrap()
    };
    let before = access();
    let one = create("access-one");
    let two = create("access-two");
    assert_ne!(access(), before);
    one.close().unwrap();
    two.start().unwrap();
    two.close().unwrap();
    assert_eq!(access(), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A kernel that panics is no clean exit, and its log comes with an event. It
/// panics by itself, or because the host wants it to.
#[test]
fn reports_a_crash() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-crash");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let report = |name: &str, crash: fn(&UtilityVm)| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        let vm = start_linux_vm(&id, &guest);
        let (sender, receiver) = mpsc::channel();
        let mut watching = ComputeSystem::open(&id).unwrap();
        watching
            .set_callback(EventOptions::empty(), move |event| {
                let data = event.data().unwrap_or_default();
                let _ = sender.send((event.kind(), data.to_owned()));
            })
            .unwrap();
        let mut disk = vm.disk(&layer).read_only().attach().unwrap();
        crash(&vm);
        let status = vm.wait(Some(TIMEOUT)).unwrap();
        println!("{status:?}");
        assert_eq!(status.exit_type, NotificationType::UnexpectedExit);
        assert!(status.status < 0);
        let (_, report) = std::iter::from_fn(|| receiver.recv_timeout(TIMEOUT).ok())
            .find(|(kind, _)| *kind == EventKind::SystemCrashReport)
            .unwrap();
        drop(watching);
        disk.detach().unwrap();
        vm.close().unwrap();
        report
    };
    let (by_itself, by_the_host) = std::thread::scope(|scope| {
        let by_itself = scope.spawn(|| {
            report("crash", |vm| {
                // The VM stops before the command does, so the command may fail.
                let crash = "echo c > /proc/sysrq-trigger";
                let command = vm.command("sh").args(["-c", crash]).output();
                println!("{command:?}");
                assert!(!command.is_ok_and(|output| output.status.success()));
            })
        });
        let by_the_host = report("crash-by-host", |vm| {
            let allow = "echo 1 > /proc/sys/kernel/panic_on_unrecovered_nmi";
            let allowed = vm.command("sh").args(["-c", allow]).status();
            assert!(allowed.unwrap().success());
            vm.system().crash(None).unwrap();
        });
        (by_itself.join().unwrap(), by_the_host)
    });
    assert!(by_itself.contains("sysrq"), "{by_itself}");
    assert!(by_the_host.contains("NMI"), "{by_the_host}");
    std::fs::remove_dir_all(&dir).unwrap();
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
    // The agent would fail to put these together, and delete the changes.
    let colon = vm.disk(&base).read_only().guest_path("/layers/alpine:3");
    let mut colon = colon.attach().unwrap();
    for layers in [&[][..], &[base.as_path()]] {
        let refused = LinuxContainer::builder(&format!("{id}-refused"));
        let error = refused.create_in(&vm, &scratch, layers).unwrap_err();
        println!("{error:?}");
        assert_eq!(error.code(), codes::E_INVALIDARG);
    }
    colon.detach().unwrap();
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
    // The topmost layer comes first. That list is the same from both ends, and
    // this one isn't.
    let order = start("order", builder("order"), &[&layer, &base]);
    assert_eq!(run(&order, look), "made\n1:2");
    order.close().unwrap();
    // Any program can run one in a container that it finds by its ID.
    let system = ComputeSystem::open(&format!("{id}-three")).unwrap();
    let output = Command::in_linux_container(&system, "sh")
        .args(["-c", "cat /etc/hostname; id -u; pwd"])
        .output()
        .unwrap();
    println!("{output:?}");
    assert!(text(&output.stdout).ends_with("0\n/"));
    drop(system);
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

/// The exit code of a container's first process, unless HCS lost it, which the
/// documentation of `LinuxContainer::start` explains.
fn first_exit(init: &mut Child) -> Option<u32> {
    match init.wait_timeout(TIMEOUT) {
        Ok(status) => Some(status.expect("it goes on").code()),
        Err(error) if error.code() == codes::E_ABORT => {
            println!("its exit code is lost: {error:#}");
            None
        }
        Err(error) => panic!("{error:?}"),
    }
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
        .configure(|spec| {
            spec["process"]["capabilities"] = serde_json::json!({});
            spec["process"]["noNewPrivileges"] = true.into();
        })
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
    assert!(first_exit(&mut init).is_none_or(|code| code == 7));
    container.wait(Some(TIMEOUT)).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(container.close_async()).unwrap();
    let mounts = vm.command("cat").arg("/proc/mounts").output().unwrap();
    for picked in ["/run/hcs-rs", "/run/mounts/scsi", "/run/gcs/c/0"] {
        assert!(!text(&mounts.stdout).contains(picked), "{mounts:?}");
    }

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
        assert!(first_exit(&mut init).is_none_or(|code| code == 5));
        // The container is stopping. This waits until it has.
        assert!(container.processes().unwrap().is_empty());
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
    let mut screen = String::new();
    let mut stdout = init.stdout.take().unwrap();
    stdout.read_to_string(&mut screen).unwrap();
    for part in ["30 100", "xterm", "got this"] {
        assert!(screen.contains(part), "{screen}");
    }
    assert!(first_exit(&mut init).is_none_or(|code| code == 6));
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

    let mut attached_layer = vm
        .disk(&layer)
        .configure(|disk| disk.read_only = true)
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
    let written = in_vm("touch /layers/alpine/new && echo yes");
    assert_eq!(written, "", "the layer isn't read-only");
    // Its place and the file are taken.
    let taken = vm.disk(&scratch).controller(1).lun(5).attach();
    println!("{:?}", taken.unwrap_err());
    let same_layer = dir.join(".").join("ALPINE.vhd");
    println!("{:?}", vm.disk(&same_layer).attach().unwrap_err());
    // So is its folder, and the one that this is in.
    for folder in ["/layers/alpine/", "/layers"] {
        let share = vm.share(&shared).guest_path(folder);
        let error = share.attach().unwrap_err();
        assert!(error.detail().unwrap().contains("alpine"), "{error:?}");
    }
    // Nothing stays attached if this stops waiting.
    let mut attach = Box::pin(vm.disk(&scratch).lun(9).attach_async());
    let mut context = Context::from_waker(Waker::noop());
    assert!(attach.as_mut().poll(&mut context).is_pending());
    drop(attach);
    let mut attached_scratch = vm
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
    // Which of the ways to write to them work, for the root of the VM.
    let write_to = |disk: &str, share: &str| {
        let device = format!("$(grep ' {disk} ' /proc/mounts | cut -d ' ' -f 1)");
        [
            format!("touch {disk}/new"),
            format!("mount -o remount,rw {disk}; touch {disk}/new"),
            // An ext4 file system begins with 1 KiB that nothing uses.
            format!("dd if=/dev/zero of={device} bs=512 count=1 conv=fsync"),
            format!("echo written > {share}/new.txt"),
            format!("mount -o remount,rw {share}; echo written > {share}/new.txt"),
        ]
        .map(|line| in_vm(&format!("{line} && echo yes")))
    };
    let new = shared.join("new.txt");
    assert_eq!(write_to("/scratch", "/from-host"), ["yes"; 5]);
    std::fs::remove_file(&new).unwrap();
    let nat = Nat::new();
    let [adapter, in_vm_only] = [(); 2].map(|()| Guid::new().unwrap());
    let network = vm.network(nat.namespace).guest_namespace(in_vm_only);
    let network = network.adapter(nat.endpoint, adapter).attach().unwrap();
    let name = format!("{id}-container");
    let container = LinuxContainer::builder(&name)
        .command(["sleep", "600"])
        .map_path(&shared, "/shared", true)
        .network_namespace(nat.namespace)
        .root_path("/scratch/one/rootfs")
        .bundle_path("/run/bundle-of-one")
        .create_in(&vm, &scratch, &[&same_layer])
        .unwrap();
    container.start().unwrap();

    let mounts = in_vm("cat /proc/mounts");
    for mount in ["/layers/alpine", "/scratch", "/from-host"] {
        assert!(mounts.contains(&format!(" {mount} ")), "{mount}");
    }
    for picked in ["/run/hcs-rs", "/run/mounts/scsi", "/run/gcs/c/0"] {
        assert!(!mounts.contains(picked), "{picked}");
    }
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
    // No other container can have its changes on the same disk.
    let second = LinuxContainer::builder(&format!("{id}-second"));
    let second = second.root_path("/scratch/second/rootfs");
    let error = second.create_in(&vm, &scratch, &[&layer]).unwrap_err();
    assert!(
        error.detail().unwrap().contains("scratch.vhdx"),
        "{error:?}"
    );

    // The container keeps what it uses.
    attached_layer.detach().unwrap();
    assert_eq!(run("ls /etc/alpine-release"), "/etc/alpine-release");
    container.close().unwrap();
    let mounts = in_vm("cat /proc/mounts");
    assert!(!mounts.contains(" /layers/alpine "));
    assert!(mounts.contains(" /scratch "));
    // While a program uses a disk, it stays, and can be detached later.
    let using = |folder: &str| {
        let sleep = vm.command("sleep").arg("600").current_dir(folder);
        sleep.spawn().unwrap()
    };
    let stop = |mut program: Child| {
        in_vm(&format!("kill {}", program.id()));
        program.wait().unwrap();
    };
    let program = using("/scratch");
    let error = attached_scratch.detach().unwrap_err();
    println!("{error:?}");
    assert!(error.detail().unwrap().contains("stays attached"));
    assert!(in_vm("cat /proc/mounts").contains(" /scratch "));
    assert!(vm.disk(&scratch).attach().is_err());
    stop(program);
    for mut device in [network, share, attached_scratch] {
        device.detach().unwrap();
    }
    assert!(!in_vm("cat /proc/mounts").contains(" /scratch "));
    nat.delete();

    // The host keeps a VM from changing what it may only read.
    let disk = vm.disk(&scratch).read_only().guest_path("/read-only");
    let share = vm.share(&shared).read_only().guest_path("/shared");
    let (mut disk, mut share) = (disk.attach().unwrap(), share.attach().unwrap());
    assert_eq!(write_to("/read-only", "/shared"), [""; 5]);
    assert_eq!(in_vm("cat /shared/from-host.txt"), "from the host");
    assert!(!new.exists());
    for device in [&mut disk, &mut share] {
        device.detach().unwrap();
    }
    // These disks are there, but nothing mounts them.
    let mounts = in_vm("cat /proc/mounts");
    for (controller, name) in [
        (0, "df6d0690-79e5-55b6-a5ec-c1e2f77f580a"),
        (1, "0110f83b-de10-5172-a266-78bca56bf50a"),
    ] {
        let disk = vm.disk(&scratch).controller(controller).lun(11);
        let mut disk = disk.unmounted().attach().unwrap();
        assert_eq!(disk.guest_path(), None);
        let slot = DiskSlot {
            controller,
            lun: 11,
        };
        assert_eq!(disk.disk_slot(), Some(slot));
        let device = format!("/sys/bus/vmbus/devices/{name}/host*/target*/*:11/block");
        let look = format!("for i in $(seq 100); do ls {device} && break; sleep 0.1; done");
        assert!(in_vm(&look).starts_with("sd"), "{name}");
        assert_eq!(in_vm("cat /proc/mounts"), mounts);
        disk.detach().unwrap();
    }

    // So does a container's file system, with its disk, and its layer, which
    // others can use all the same.
    let create = |name: &str| {
        let scratch = dir.join(name).with_extension("vhdx");
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        LinuxContainer::builder(&format!("{id}-{name}"))
            .root_path(&format!("/roots/{name}/rootfs"))
            .create_in(&vm, &scratch, &[&layer])
            .unwrap()
    };
    let folders = "^/(roots|run/mounts/scsi|run/gcs/c)/";
    let mounts = || {
        in_vm(&format!(
            "cut -d ' ' -f 2 /proc/mounts | grep -E '{folders}'"
        ))
    };
    let two = create("two");
    let before = mounts();
    assert!(before.contains("/roots/two/rootfs"));
    let program = using("/roots/two/rootfs");
    let error = two.close().unwrap_err();
    println!("{error:?}");
    assert!(error.detail().unwrap().contains("/roots/two/rootfs"));
    assert_eq!(mounts(), before);
    create("three").close().unwrap();
    assert_eq!(mounts(), before);
    // Its disk was unmounted cleanly, although it was never started. Nothing
    // else is left of the containers either.
    linux::export_scratch(&dir.join("three.vhdx"), &mut Vec::new()).unwrap();
    assert_eq!(in_vm("runc list --quiet"), "");
    stop(program);
    // Once the VM has stopped, nothing has to be taken out of it.
    let four = create("four");
    let mut disk = vm.disk(&scratch).attach().unwrap();
    vm.close().unwrap();
    four.close().unwrap();
    disk.detach().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// If nobody waits for a container any more, it goes away by itself, with all
/// that it added to its VM.
#[test]
fn a_container_that_nobody_waits_for_goes_away() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-cancelled");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let id = format!("hcs-rs-test-cancelled-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);
    let mounts = || {
        let look = "grep -E ' /run/(mounts/scsi|gcs/c)/' /proc/mounts";
        let output = vm.command("sh").args(["-c", look]).output().unwrap();
        text(&output.stdout)
    };
    let layers = [layer];
    for wait in [0, 50, 100, 200, 400, 800].map(Duration::from_millis) {
        let name = format!("{id}-{}", wait.as_millis());
        let scratch = dir.join(&name).with_extension("vhdx");
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let builder = LinuxContainer::builder(&name);
        let mut create = Box::pin(builder.create_in_async(&vm, &scratch, &layers));
        let started = Instant::now();
        let created = loop {
            let mut context = Context::from_waker(Waker::noop());
            match create.as_mut().poll(&mut context) {
                Poll::Ready(container) => break Some(container.unwrap()),
                Poll::Pending if started.elapsed() > wait => break None,
                Poll::Pending => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        println!("created within {wait:?}: {}", created.is_some());
        drop((create, created));
        let dropped = Instant::now();
        while !mounts().is_empty() {
            assert!(dropped.elapsed() < TIMEOUT, "{}", mounts());
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("gone after {:?}", dropped.elapsed());
    }
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A container can't stop while the output of its program fills the pipe. It can
/// as soon as somebody reads the output, or drops it. If nobody does, closing the
/// container fails after a while, and the VM can still be closed.
#[test]
fn closes_containers_whose_output_nobody_reads() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-unread");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let id = format!("hcs-rs-test-unread-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);
    let start = |name: &str| {
        let scratch = dir.join(name).with_extension("vhdx");
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let container = LinuxContainer::builder(&format!("{id}-{name}"))
            .command(["yes"])
            .stdout(Stdio::Piped)
            .create_in(&vm, &scratch, &[&layer])
            .unwrap();
        let init = container.start().unwrap();
        // It fills the pipe.
        std::thread::sleep(Duration::from_secs(1));
        (container, init)
    };

    let (container, init) = start("late");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(1));
            drop(init);
        });
        container.close().unwrap();
    });

    let (container, init) = start("never");
    let error = container.close().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_OPERATION_TIMEOUT);
    vm.close().unwrap();
    drop(init);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Runs `work` on a runtime with one thread, and fails if the thread stood still
/// for long because of it.
#[cfg(any(feature = "guest", feature = "tokio"))]
fn on_one_thread<T>(work: impl Future<Output = T>) -> T {
    use futures_util::future::{Either, select};

    let longest = std::cell::Cell::new(Duration::ZERO);
    let ticks = async {
        loop {
            let before = Instant::now();
            tokio::time::sleep(Duration::from_millis(10)).await;
            longest.set(longest.get().max(before.elapsed()));
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        match select(Box::pin(work), Box::pin(ticks)).await {
            Either::Left((result, _)) => result,
            Either::Right(((), _)) => unreachable!("it never stops"),
        }
    });
    println!("the runtime stood still for {:?}", longest.get());
    assert!(longest.get() < Duration::from_secs(10));
    result
}

/// A runtime with one thread goes on while something else waits for a VM, or for
/// a container whose output this same runtime reads.
#[cfg(feature = "tokio")]
#[test]
fn async_calls_dont_stop_a_runtime() {
    use futures_util::future::join;
    use tokio::time::{sleep, timeout};

    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-runtime");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let id = format!("hcs-rs-test-runtime-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);
    let start = |name: &str, builder: LinuxContainerBuilder| {
        let scratch = dir.join(name).with_extension("vhdx");
        storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
        let container = builder.create_in(&vm, &scratch, &[&layer]).unwrap();
        let init = container.start().unwrap();
        (container, init)
    };

    // HCS only returns from these calls when the VM goes on.
    let builder = LinuxContainer::builder(&format!("{id}-paused"));
    let (container, mut init) = start("paused", builder.command(["sleep", "600"]));
    let code = on_one_thread(async {
        vm.pause_async().await.unwrap();
        let moment = Duration::from_millis(200);
        let started = container.command("true").status_async();
        assert!(timeout(moment, started).await.is_err());
        assert!(timeout(moment, init.kill_async()).await.is_err());
        let resume = async {
            sleep(moment).await;
            vm.resume_async().await.unwrap();
        };
        let (killed, ()) = join(init.kill_async(), resume).await;
        killed.unwrap();
        let exit = init.wait_async().await;
        container.close_async().await.unwrap();
        exit
    });
    println!("killed: {code:?}");

    // The container can't stop while the output of its program fills the pipe.
    let builder = LinuxContainer::builder(&format!("{id}-chatty"));
    let builder = builder.command(["yes"]).stdout(Stdio::Piped);
    let (container, mut init) = start("chatty", builder);
    let mut output = init.stdout.take().unwrap();
    on_one_thread(async {
        let reading = tokio::spawn(async move {
            let read = tokio::io::copy(&mut output, &mut tokio::io::sink()).await;
            println!("read {read:?}");
        });
        // Nobody waits for this any more, so another thread does the rest.
        let closing = Box::pin(container.close_async());
        assert!(
            futures_util::future::poll_immediate(closing)
                .await
                .is_none()
        );
        reading.await.unwrap();
    });
    let look = "grep -E ' /run/(mounts/scsi|gcs/c)/' /proc/mounts";
    let start = Instant::now();
    loop {
        let output = vm.command("sh").args(["-c", look]).output().unwrap();
        if output.stdout.is_empty() {
            break;
        }
        assert!(start.elapsed() < TIMEOUT, "{}", text(&output.stdout));
        std::thread::sleep(Duration::from_millis(50));
    }

    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Two endpoints, which both have a default gateway. The second one is `eth0`.
#[test]
fn connects_a_container_to_two_endpoints() {
    let Some(guest) = linux_guest() else { return };
    let dir = temp_dir("linux-networks");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&guest).as_slice()).unwrap();
    let scratch = dir.join("scratch.vhdx");
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let id = format!("hcs-rs-test-networks-{}", std::process::id());
    let vm = start_linux_vm(&id, &guest);

    let nat = Nat::new();
    let network = Network::open(nat.network).unwrap();
    let second = HostComputeEndpoint::new(&id);
    let second = network.add_endpoint(&second).unwrap();
    let second = second.document().unwrap();
    println!("{second:#?}");
    let second_id = second.id.unwrap();
    let namespace = Namespace::open(nat.namespace).unwrap();
    namespace.add_endpoint(second_id).unwrap();
    let adapters = vm.network(nat.namespace);
    let adapters = adapters.adapter(second_id, Guid::new().unwrap());
    let mut adapters = adapters.attach().unwrap();

    let create = |name: &str, program: &str| {
        LinuxContainer::builder(&format!("{id}-{name}"))
            .command([program, "600"])
            .network_namespace(nat.namespace)
            .create_in(&vm, &scratch, &[&layer])
    };
    // One that can't be created leaves nothing, and the adapters for the next.
    println!("{:?}", create("wrong", "no-such-program").unwrap_err());
    let output = vm.command("runc").arg("list").output().unwrap();
    let list = text(&output.stdout);
    println!("{list}");
    assert!(output.status.success() && !list.contains(&id), "{output:?}");
    let container = create("container", "sleep").unwrap();
    container.start().unwrap();
    let run = |line: &str| {
        let output = container.command("sh").args(["-c", line]).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    let address = &second.ip_configurations[0].ip_address;
    assert!(run("ip address show dev eth0").contains(address));
    assert_eq!(run("ip route | grep -c ^default"), "2");
    nat.check_with(|url| run(&format!("ip address; wget -T 20 -qO- {url}")));

    container.close().unwrap();
    adapters.detach().unwrap();
    vm.close().unwrap();
    namespace.remove_endpoint(second_id).unwrap();
    Endpoint::delete(second_id).unwrap();
    nat.delete();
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
    let base = |name: &str| {
        let base = dir.join(format!("{name}.vhd"));
        linux::import_layer(&base, linux_layer(&guest).as_slice()).unwrap();
        base
    };
    let start = |name: &str| {
        let base = base(name);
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
    // One that the test puts where it wants it.
    let four = base("four");
    let memory = vm.pmem(&four).device(0).guest_path("/layers/four");
    let mut memory = memory.attach().unwrap();
    assert_eq!(memory.pmem_device(), Some(0));
    assert_eq!(memory.guest_path(), Some("/layers/four"));
    assert!(mounts().contains("/dev/pmem0 /layers/four "));
    let error = vm.pmem(&base("five")).device(0).attach().unwrap_err();
    println!("{error:?}");
    memory.detach().unwrap();
    assert!(!mounts().contains("/dev/pmem"));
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
    // Nothing is attached that only the agent could mount.
    let dir = temp_dir("agent-disks");
    let layer = dir.join("alpine.vhd");
    linux::import_layer(&layer, linux_layer(&folder).as_slice()).unwrap();
    let error = vm.disk(&layer).attach().unwrap_err();
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED);
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    println!("{guest:?}");

    // The VM keeps the connection open. Without it, the agent would crash when
    // this program ends, and the VM with it.
    drop(guest.command("sleep").arg("1").spawn().unwrap());
    drop(guest);
    std::thread::sleep(Duration::from_secs(2));
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();

    let disk = vm.disk(&layer).read_only().guest_path("/layer");
    let mut disk = disk.attach().unwrap();
    let share = vm.share(&dir).guest_path("/from-host");
    let mut share = share.attach().unwrap();
    let look = ["/layer/etc/alpine-release", "/from-host/alpine.vhd"];
    assert!(guest.command("ls").args(look).status().unwrap().success());
    share.detach().unwrap();
    assert!(!guest.command("ls").args(look).status().unwrap().success());
    // The guest is asked to encrypt a disk, but has no program for it.
    let scratch = dir.join("scratch.vhdx");
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let error = vm.disk(&scratch).encrypted().attach().unwrap_err();
    println!("{error:?}");
    assert!(format!("{error:?}").contains("cryptsetup"));
    // HCS can't create a container here.
    let container = LinuxContainer::builder("one");
    let error = container.create_in(&vm, &layer, &[&layer]).unwrap_err();
    println!("{error:?}");
    assert!(error.detail().unwrap().contains("create_container"));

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

    // The agent connects again if it has to. Meanwhile, the disk stays.
    guest.close();
    assert!(guest.command("true").spawn().is_err());
    let error = disk.detach().unwrap_err();
    println!("{error:?}");
    assert_eq!(error.code(), codes::HCS_E_CONNECTION_CLOSED);
    assert!(vm.share(&dir).attach().is_err());
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
    disk.detach().unwrap();
    let mounts = guest.command("cat").arg("/proc/mounts").output().unwrap();
    assert!(!text(&mounts.stdout).contains(" /layer "), "{mounts:?}");

    // Without the VM, everything that waits ends.
    let sleep = guest.command("sleep").arg("1000").spawn().unwrap();
    std::thread::scope(|scope| {
        // The agent makes no second connection while it has this one.
        let accepting = scope.spawn(|| listener.accept(Some(TIMEOUT)).unwrap_err());
        std::thread::sleep(short);
        vm.close().unwrap();
        let error = accepting.join().unwrap();
        println!("{error:?}");
        assert_eq!(error.code(), codes::HCS_E_SYSTEM_ALREADY_STOPPED);
    });
    let error = sleep.wait_timeout(TIMEOUT).unwrap_err();
    println!("{error:?}");
    assert!(guest.command("true").spawn().is_err());
    std::fs::remove_dir_all(&dir).unwrap();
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
        // This machine has none to assign, but the VM starts.
        .pci_devices()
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

    // It mounts a disk, and lets go of it.
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let disk = vm.disk(sandbox.vhd()).guest_path(r"C:\disk");
    let mut disk = disk.attach().unwrap();
    let run = |line: &str| {
        let output = guest.command("cmd").raw_arg(line).output().unwrap();
        println!("{line}: {output:?}");
        text(&output.stdout)
    };
    let write = r"/c echo kept> C:\disk\new.txt& type C:\disk\new.txt";
    assert_eq!(run(write), "kept");
    disk.detach().unwrap();
    assert_eq!(run(r"/c if exist C:\disk\new.txt echo still"), "");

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
    use serde_json::json;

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

    // A container as `confidential`'s documentation sets it up. Only its disk
    // isn't encrypted, since this guest has no program for that.
    let dir = temp_dir("policy");
    let (layer, scratch) = (dir.join("layer.vhd"), dir.join("scratch.vhdx"));
    let import = linux::LinuxLayerImport::new().dm_verity(true);
    let import = import.import(&layer, linux_layer(&folder).as_slice());
    assert!(import.unwrap().root_hash.is_some());
    storage::create_linux_scratch(&scratch, 1 << 30).unwrap();
    let id = format!("{:064x}", std::process::id());
    let bundle = format!("/run/gcs/c/{id}");
    let root = format!("{bundle}/rootfs");
    let changes = format!("{bundle}/scratch/{id}");
    let mut layer = vm.disk(&layer).read_only().attach().unwrap();
    let scratch = vm.disk(&scratch).format().guest_path(&bundle).attach();
    let mut scratch = scratch.unwrap();
    let change_root = |request: &str| {
        guest.modify(&json!({
            "ResourceType": "CombinedLayers",
            "RequestType": request,
            "Settings": {
                "ContainerID": id,
                "Layers": [{ "Path": layer.guest_path() }],
                "ScratchPath": changes,
                "ContainerRootPath": root,
            },
        }))
    };
    change_root("Add").unwrap();
    let namespaces = ["pid", "ipc", "uts", "mount", "network"];
    let document = json!({
        "SchemaVersion": { "Major": 2, "Minor": 1 },
        "OciBundlePath": bundle,
        "OciSpecification": {
            "ociVersion": "1.0.2",
            "process": {
                "args": ["sh", "-c", "touch /new && test -e /etc/alpine-release && exit 7"],
                "cwd": "/",
                "env": ["PATH=/bin"],
                "user": { "uid": 0, "gid": 0 },
            },
            "root": { "path": root },
            "mounts": [{ "destination": "/proc", "type": "proc", "source": "proc" }],
            "annotations": {
                "io.kubernetes.cri.container-type": "sandbox",
                "io.microsoft.cri.skip-pod-networking": "true",
            },
            "linux": { "namespaces": namespaces.map(|kind| json!({ "type": kind })) },
        },
        "ScratchDirPath": changes,
    });
    let container = guest.create_container(&id, &document).unwrap();
    container.start().unwrap();
    assert_eq!(container.init().status().unwrap().code(), 7);
    container.wait(Some(TIMEOUT)).unwrap();
    change_root("Remove").unwrap();
    // It can't delete the folder where the disk is.
    println!("{:?}", guest.delete_container_state(&id).unwrap_err());
    scratch.detach().unwrap();
    layer.detach().unwrap();
    let mounts = guest.command("cat").arg("/proc/mounts").output().unwrap();
    let mounts = text(&mounts.stdout);
    assert!(!mounts.contains(&bundle), "{mounts}");
    assert!(!mounts.contains("/run/mounts/scsi"), "{mounts}");

    vm.close().unwrap();
    log.print();
    std::fs::remove_dir_all(&dir).unwrap();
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
fn count(guest: &GuestConnection) -> u64 {
    // The file is empty for a moment.
    let script = "while ! grep . /count; do :; done";
    let output = guest.command("sh").args(["-c", script]).output().unwrap();
    text(&output.stdout).parse().unwrap()
}

#[cfg(feature = "guest")]
fn run(guest: &GuestConnection, script: &str) -> String {
    let output = guest.command("sh").args(["-c", script]).output().unwrap();
    text(&output.stdout)
}

/// Describes a VM with the disk that another one got at the LUN 5 while it ran.
#[cfg(feature = "guest")]
fn with_disk(vm: UtilityVmBuilder, disk: &Path) -> UtilityVmBuilder {
    use hcs_rs::schema::virtual_machines::resources::storage::Attachment;

    let data = Attachment {
        path: disk.to_string_lossy().into_owned(),
        ..Attachment::default()
    };
    vm.configure(|vm| {
        for controller in vm.devices.scsi.values_mut() {
            controller.attachments.insert(5, data.clone());
        }
    })
}

/// Writes to a file on a disk, and reads it from there.
#[cfg(feature = "guest")]
const APPEND: &str = "echo after >> /data/file && sync && \
                      echo 3 > /proc/sys/vm/drop_caches && cat /data/file";

/// Pauses a Linux VM, saves it to a file, and starts it again from there.
#[cfg(feature = "guest")]
#[test]
fn saves_and_restores_a_linux_vm() {
    use hcs_rs::computecore::{grant_vm_access, processor_compatibility_from_saved_state};
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::processors::VmProcessorRequirements;

    let Some(folder) = linux_guest() else { return };
    let dir = temp_dir("saved-vm");
    let state = dir.join("state.vmrs");
    let id = |name: &str| format!("hcs-rs-test-{name}-{}", std::process::id());
    let describe = |name: &str| {
        let (kernel, initrd) = (folder.join("kernel"), folder.join("initrd.img"));
        UtilityVm::linux(&id(name), &kernel, &initrd)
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
    // A disk that it gets while it runs.
    let disk = dir.join("data.vhdx");
    storage::create_linux_scratch(&disk, 1 << 30).unwrap();
    let data = vm.disk(&disk).format().lun(5).guest_path("/data");
    let data = data.attach().unwrap();
    run(&guest, "echo before > /data/file");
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
    drop(data);
    let needs = processor_compatibility_from_saved_state(&state).unwrap();
    println!("the processor needs {needs}");
    let needs: VmProcessorRequirements = serde_json::from_str(&needs).unwrap();
    assert!(!needs.processor_features.is_empty(), "{needs:?}");

    // Twice from the same file.
    for name in ["restored-1", "restored-2"] {
        let copy = dir.join(format!("{name}.vhdx"));
        std::fs::copy(&disk, &copy).unwrap();
        grant_vm_access(&id(name), &copy).unwrap();
        let restoring = std::time::Instant::now();
        let vm = with_disk(describe(name), &copy).restored_from(&state);
        let vm = vm.create().unwrap();
        let log = Log::default();
        let mut listener = GuestListener::bind_with_log(&vm, log.clone()).unwrap();
        vm.start().unwrap();
        println!("{name} runs after {:?}", restoring.elapsed());
        let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
        println!("{name} answers after {:?}", restoring.elapsed());
        assert_eq!(run(&guest, "cat /marker"), "was here");
        assert_eq!(run(&guest, APPEND), "before\nafter");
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
    for (name, _, guest) in &clones {
        assert!(count(guest) >= before);
        assert_eq!(run(guest, "cat /marker"), "was here");
        run(guest, &format!("echo {name} > /marker"));
    }
    // What one changes, the others don't see.
    for (name, vm, guest) in clones {
        assert_eq!(run(&guest, "cat /marker"), name);
        println!("{name}: {:?}", vm.memory().unwrap());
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
    let describe = |name: &str, scratch: &Path, shares: &[VirtualSmbShare]| {
        let id = format!("hcs-rs-test-{name}-{}", std::process::id());
        let vm = UtilityVm::windows(&id, &files, scratch).configure(|vm| {
            let smb = vm.devices.virtual_smb.as_mut().unwrap();
            smb.shares.extend_from_slice(shares);
        });
        vm.savable()
    };
    let booting = std::time::Instant::now();
    let vm = describe("wsaved", &scratch, &[]).create().unwrap();
    vm.start().unwrap();
    println!("booted in {:?}", booting.elapsed());
    let run = |vm: &UtilityVm, script: &str| {
        let output = vm.command("cmd").args(["/c", script]).output().unwrap();
        text(&output.stdout)
    };
    run(&vm, r"echo was here> C:\marker.txt");
    // It can also be paused with a container, and with shares that it got later.
    let sandbox = top.create_sandbox(&dir.join("sandbox.vhdx")).unwrap();
    let container = Container::builder(&format!("hcs-rs-test-paused-{}", std::process::id()))
        .create_in(&vm, &sandbox, &top.layer_data().unwrap())
        .unwrap();
    container.start().unwrap();
    let shares = [vm.share(&dir), vm.share(&files).read_only()];
    let shares = shares.map(|share| share.attach().unwrap());
    let waiting = |command: Command| {
        let command = command.arg("/q").stdin(Stdio::Piped);
        command.stdout(Stdio::Piped).spawn().unwrap()
    };
    let stays = waiting(vm.command("cmd"));
    let mut ends = [vm.command("cmd"), container.command("cmd")].map(waiting);
    vm.pause().unwrap();
    // HCS can't reach the programs meanwhile.
    for _ in 0..2 {
        let error = stays.kill().unwrap_err();
        println!("{error:#}");
        assert!(format!("{error:#}").contains("still runs"));
    }
    for child in &mut ends {
        drop(child.stdin.take());
    }
    std::thread::sleep(Duration::from_secs(1));
    vm.resume().unwrap();
    // But it tells these the end of their input as soon as it can.
    for child in &ends {
        assert!(child.wait_timeout(TIMEOUT).unwrap().is_some());
    }
    assert!(stays.wait_timeout(Duration::ZERO).unwrap().is_none());
    stays.kill().unwrap();
    assert!(stays.wait_timeout(TIMEOUT).unwrap().is_some());
    container.close().unwrap();
    drop(shares);
    assert_eq!(run(&vm, r"type C:\marker.txt"), "was here");

    // A share with other options keeps it from being paused.
    let state = dir.join("state.vmrs");
    let share = vm
        .share(&dir)
        .smb_options(VirtualSmbShareOptions::default());
    let mut share = share.attach().unwrap();
    println!("{:?}", vm.save(&state).unwrap_err());
    assert!(!state.exists());
    share.detach().unwrap();
    assert_eq!(run(&vm, r"type C:\marker.txt"), "was here");

    // The guest can also use one that it can write to, before and after. And it
    // can be paused before it is saved.
    let shared = dir.join("shared");
    std::fs::create_dir(&shared).unwrap();
    let data = vm.share(&shared).name("data").attach().unwrap();
    let file = format!(r"{}\file.txt", data.guest_path().unwrap());
    run(&vm, &format!("echo from the first> {file}"));
    vm.pause().unwrap();
    vm.save(&state).unwrap();
    println!("saved {} bytes", std::fs::metadata(&state).unwrap().len());
    vm.close().unwrap();
    let data = [VirtualSmbShare {
        name: "data".to_owned(),
        path: shared.display().to_string(),
        ..VirtualSmbShare::default()
    }];
    let copy = dir.join("copy.vhdx");
    std::fs::copy(&scratch, &copy).unwrap();
    let restoring = std::time::Instant::now();
    let vm = describe("wrestored", &copy, &data)
        .restored_from(&state)
        .create()
        .unwrap();
    vm.start().unwrap();
    println!("runs after {:?}", restoring.elapsed());
    std::fs::remove_file(&state).unwrap();
    assert_eq!(run(&vm, r"type C:\marker.txt"), "was here");
    println!("answered after {:?}", restoring.elapsed());
    assert_eq!(run(&vm, &format!("type {file}")), "from the first");
    run(&vm, &format!("echo from the second> {file}"));

    // And as a template.
    vm.save_as_template().unwrap();
    let second = dir.join("clone.vhdx");
    std::fs::copy(&copy, &second).unwrap();
    let cloning = std::time::Instant::now();
    let clone = describe("wclone", &second, &data)
        .cloned_from(&vm)
        .create()
        .unwrap();
    clone.start().unwrap();
    println!("a clone runs after {:?}", cloning.elapsed());
    assert_eq!(run(&clone, r"type C:\marker.txt"), "was here");
    println!("a clone answered after {:?}", cloning.elapsed());
    assert_eq!(run(&clone, &format!("type {file}")), "from the second");
    // It doesn't need the template any more.
    vm.close().unwrap();
    assert_eq!(run(&clone, r"type C:\marker.txt"), "was here");
    clone.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Moves a Linux VM to another one, on the same host, and on from there.
/// Windows Server 2022 can't.
#[cfg(feature = "guest")]
#[test]
fn migrates_a_running_vm() {
    use hcs_rs::computecore::grant_vm_access;
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::migration::{
        MigrationCompressionSettings, MigrationEvent, MigrationFinalOperation,
        MigrationInitializeOptions, MigrationResult, OperationSystemMigrationNotificationInfo,
    };
    use hcs_rs::utility_vm::MigrationInfo;

    let Some(folder) = linux_guest() else { return };
    // What is reported of a VM's migration, for as long as the first value lives.
    let watch = |vm: &UtilityVm| {
        let (seen, events) = mpsc::channel();
        let mut system = ComputeSystem::open(vm.id()).unwrap();
        let options = EventOptions::LIVE_MIGRATION;
        let set = system.set_callback(options, move |event| {
            if let (EventKind::LiveMigration, Some(data)) = (event.kind(), event.data()) {
                println!("{data}");
                let info: OperationSystemMigrationNotificationInfo =
                    serde_json::from_str(data).unwrap();
                let _ = seen.send((info.event, info.result));
            }
        });
        set.unwrap();
        (system, events)
    };
    let (mut vm, mut guest, counter) = start_counting(migratable("source", &folder));
    if common::windows_build() < 26100 {
        let error = vm.prepare_migration().unwrap_err();
        assert_eq!(error.code(), codes::ERROR_PROC_NOT_FOUND);
        vm.close().unwrap();
        return;
    }
    // A disk that it gets while it runs, and that both hosts reach.
    let dir = temp_dir("migrated-vm");
    let disk = dir.join("data.vhdx");
    storage::create_linux_scratch(&disk, 1 << 30).unwrap();
    let data = vm.disk(&disk).format().lun(5).guest_path("/data");
    let mut data = Some(data.attach().unwrap());
    run(&guest, "echo before > /data/file");
    let mut written = "before".to_owned();

    for name in ["destination", "next-destination"] {
        let before = count(&guest);
        let started = std::time::Instant::now();
        // Both sides have to compress, or nothing is sent.
        let compression = MigrationCompressionSettings {
            throttle_worker_count: Some(1),
        };
        let options = MigrationInitializeOptions {
            compression_settings: (name == "destination").then_some(compression),
            ..MigrationInitializeOptions::default()
        };
        let info = vm.prepare_migration_with(&options).unwrap();
        // On another host, this and the connection would go over the network.
        let info = serde_json::to_string(&info).unwrap();
        let info: MigrationInfo = serde_json::from_str(&info).unwrap();
        let destination = with_disk(migratable(name, &folder), &disk).migrated_from(&info);
        let destination = destination.create().unwrap();
        grant_vm_access(destination.id(), &disk).unwrap();
        let watches = [watch(&vm), watch(&destination)];
        let mut listener = GuestListener::bind(&destination).unwrap();
        let (near, far) = connected();
        std::thread::scope(|scope| {
            let receiving = scope.spawn(|| destination.receive(&far, &info));
            let sent = vm.send(&near, &info);
            if sent.is_err() {
                // It doesn't notice, and would wait for five minutes.
                destination.terminate().unwrap();
            }
            let received = receiving.join().unwrap();
            println!("sent: {sent:?}, received: {received:?}");
            sent.and(received).unwrap();
        });
        let done = (
            Some(MigrationEvent::MigrationDone),
            Some(MigrationResult::Success),
        );
        for (_, events) in &watches {
            while events.recv_timeout(TIMEOUT).unwrap() != done {}
        }
        destination
            .finish_migration(MigrationFinalOperation::Resume)
            .unwrap();
        vm.finish_migration(MigrationFinalOperation::Stop).unwrap();
        println!("moved in {:?}", started.elapsed());
        vm.close().unwrap();
        drop(data.take());

        // The same programs still run.
        vm = destination;
        guest = listener.accept_again(Some(TIMEOUT)).unwrap();
        assert_eq!(run(&guest, "cat /marker"), "was here");
        written += "\nafter";
        assert_eq!(run(&guest, APPEND), written);
        let after = count(&guest);
        println!("counted to {before}, then {after}");
        assert!(after >= before);
        std::thread::sleep(Duration::from_secs(1));
        assert!(count(&guest) > after);
    }

    let counter = guest.open_process(counter.id()).unwrap();
    let short = Duration::from_millis(200);
    assert!(counter.wait_timeout(short).unwrap().is_none());
    let id = counter.id().to_string();
    guest.command("kill").arg("-9").arg(&id).status().unwrap();
    assert!(counter.wait_timeout(TIMEOUT).unwrap().is_some());
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A Linux VM that can move to another host.
#[cfg(feature = "guest")]
fn migratable(name: &str, folder: &Path) -> UtilityVmBuilder {
    let id = format!("hcs-rs-test-{name}-{}", std::process::id());
    UtilityVm::linux(&id, &folder.join("kernel"), &folder.join("initrd.img"))
        .memory_mb(512)
        .external_guest_connection()
        .migratable()
}

/// Starts a Linux VM with a [`COUNTER`].
#[cfg(feature = "guest")]
fn start_counting(vm: UtilityVmBuilder) -> (UtilityVm, GuestConnection, Child) {
    let vm = vm.create().unwrap();
    let mut listener = hcs_rs::guest::GuestListener::bind(&vm).unwrap();
    vm.start().unwrap();
    let guest = listener.accept(Some(TIMEOUT)).unwrap();
    let counter = guest.command("sh").args(["-c", COUNTER]).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    (vm, guest, counter)
}

/// Both ends of a connection, as if they were on two hosts.
#[cfg(feature = "guest")]
fn connected() -> (std::net::TcpStream, std::net::TcpStream) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let near = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (near, listener.accept().unwrap().0)
}

/// A running Linux VM with a [`COUNTER`] that couldn't be sent to another host.
/// It must not have moved before: if its migration fails then, the Host Compute
/// Service crashes when it ends.
#[cfg(feature = "guest")]
fn fail_to_send(name: &str, folder: &Path) -> (UtilityVm, GuestConnection) {
    let (vm, guest, _) = start_counting(migratable(name, folder));
    let info = vm.prepare_migration().unwrap();
    let (near, _) = connected();
    near.shutdown(std::net::Shutdown::Both).unwrap();
    println!("not sent: {:#}", vm.send(&near, &info).unwrap_err());
    (vm, guest)
}

/// If a VM can't be sent, its programs go on, but Windows can only end it.
#[cfg(feature = "guest")]
#[test]
fn a_vm_that_was_not_sent_can_only_be_closed() {
    use hcs_rs::schema::migration::MigrationFinalOperation;

    let Some(folder) = linux_guest() else { return };
    if common::windows_build() < 26100 {
        return;
    }
    let (vm, guest) = fail_to_send("not-sent", &folder);
    for refused in [
        vm.finish_migration(MigrationFinalOperation::Resume),
        vm.pause(),
        vm.resume(),
        vm.save_as_template(),
        vm.prepare_migration().map(drop),
    ] {
        assert_eq!(refused.unwrap_err().code(), codes::HCS_E_INVALID_STATE);
    }
    let canceled = vm.cancel_migration().unwrap_err();
    assert_eq!(canceled.code(), codes::ERROR_PROC_NOT_FOUND);
    let before = count(&guest);
    std::thread::sleep(Duration::from_secs(1));
    assert!(count(&guest) > before);
    vm.close().unwrap();
}

/// If the destination fails once it has everything, Windows can't go on with the VM.
/// But it can be saved, and its programs go on in a VM that starts from there.
#[cfg(feature = "guest")]
#[test]
fn saves_a_vm_whose_move_failed_at_the_end() {
    use hcs_rs::guest::GuestListener;
    use hcs_rs::schema::migration::MigrationFinalOperation;

    let Some(folder) = linux_guest() else { return };
    if common::windows_build() < 26100 {
        return;
    }
    let dir = temp_dir("stranded");
    let state = dir.join("state.vmrs");
    let (vm, guest, _) = start_counting(migratable("stranded", &folder));
    let before = count(&guest);
    let info = vm.prepare_migration().unwrap();
    std::fs::write(&state, "older").unwrap();
    assert_eq!(
        vm.save(&state).unwrap_err().code(),
        codes::HCS_E_INVALID_STATE
    );
    assert_eq!(std::fs::read(&state).unwrap(), b"older");
    // Windows Server 2025 can't do this, and only says so at the end.
    let destination = migratable("stranded-destination", &folder)
        .migrated_from(&info)
        .configure(|vm| {
            let options = vm.migration_options.as_mut().unwrap();
            options.checksum_verification = Some(true);
        })
        .create()
        .unwrap();
    let (near, far) = connected();
    let sent = std::thread::scope(|scope| {
        let receiving = scope.spawn(|| destination.receive(&far, &info));
        let sent = vm.send(&near, &info);
        // It doesn't notice, and would wait for five minutes.
        destination.terminate().unwrap();
        println!("received: {:?}", receiving.join().unwrap());
        sent
    });
    destination.close().unwrap();
    let Err(error) = sent else {
        println!("this version of Windows has checksums");
        return;
    };
    println!("not sent: {error:#}");
    assert_eq!(error.code(), codes::E_FAIL);
    for refused in [
        vm.finish_migration(MigrationFinalOperation::Resume),
        vm.resume(),
    ] {
        let error = refused.unwrap_err();
        assert_eq!(error.code(), codes::HCS_E_INVALID_STATE);
        assert!(error.detail().unwrap().contains("save the VM"), "{error:?}");
    }
    let saving = std::time::Instant::now();
    vm.save(&state).unwrap();
    vm.close().unwrap();

    let vm = migratable("stranded-restored", &folder).restored_from(&state);
    let vm = vm.create().unwrap();
    let mut listener = GuestListener::bind(&vm).unwrap();
    vm.start().unwrap();
    let guest = listener.accept_again(Some(TIMEOUT)).unwrap();
    println!("it runs again after {:?}", saving.elapsed());
    let after = count(&guest);
    println!("counted to {before}, then {after}");
    assert!(after >= before);
    std::thread::sleep(Duration::from_secs(1));
    assert!(count(&guest) > after);
    vm.close().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// If the Host Compute Service ends, containers on the host end with it, and VMs
/// run on. All of them can still be closed.
#[cfg(feature = "guest")]
#[test]
#[ignore = "it ends the containers of other programs too"]
fn closes_what_outlives_the_service() {
    let Some(folder) = linux_guest() else { return };
    // Only its service is known to crash.
    if common::windows_build() < 26100 {
        return;
    }
    let dir = temp_dir("service");
    let id = |name: &str| format!("hcs-rs-test-service-{name}-{}", std::process::id());
    let (_, top) = nano::image();
    let nat = Nat::new();
    let namespaces = || {
        let ids = Namespace::enumerate(None).unwrap();
        serde_json::from_str::<std::collections::BTreeSet<String>>(&ids).unwrap()
    };
    let known = namespaces();
    let containers = ["closed", "dropped", "networked"].map(|name| {
        let sandbox = top.create_sandbox(&dir.join(name).with_extension("vhdx"));
        let mounted = sandbox.unwrap().mount(&top.layer_data().unwrap()).unwrap();
        let mut builder = Container::builder(&id(&format!("{name}-container")));
        if name == "networked" {
            builder = builder.network_namespace(nat.namespace);
        }
        let container = builder.create(mounted).unwrap();
        container.start().unwrap();
        container
    });
    let ping = containers[0].command("ping").args(["-t", "127.0.0.1"]);
    let ping = ping.spawn().unwrap();
    let vms = ["closed", "dropped"].map(|name| start_linux_vm(&id(name), &folder));
    let (not_sent, guest) = fail_to_send("service-not-sent", &folder);

    // `finish_migration` doesn't make this call, as the service crashes. With
    // "Stop", this VM would end.
    let options = r#"{"Origin":"Source","FinalizedOperation":"Resume"}"#;
    let finalized = not_sent.system().finalize_live_migration(Some(options));
    println!("finalized: {:#}", finalized.unwrap_err());
    println!("the program: {:#}", ping.wait_timeout(TIMEOUT).unwrap_err());
    println!(
        "its container: {:#}",
        containers[0].wait(Some(TIMEOUT)).unwrap_err()
    );
    println!("a VM: {:#}", vms[0].wait(Some(TIMEOUT)).unwrap_err());
    let before = count(&guest);
    std::thread::sleep(Duration::from_secs(1));
    assert!(count(&guest) > before);
    let systems = ComputeSystem::enumerate(None).unwrap();
    for name in ["closed", "dropped", "not-sent"] {
        assert!(systems.contains(&id(name)), "{name}: {systems}");
    }

    let [closed, dropped, networked] = containers;
    closed.close().unwrap();
    drop(dropped);
    networked.close().unwrap();
    assert_eq!(namespaces(), known);
    nat.delete();
    let [closed, dropped] = vms;
    closed.close().unwrap();
    drop(dropped);
    on_one_thread(not_sent.close_async()).unwrap();
    let systems = ComputeSystem::enumerate(None).unwrap();
    assert!(!systems.contains("hcs-rs-test-service"), "{systems}");
    // Nothing uses the sandboxes any more.
    std::fs::remove_dir_all(&dir).unwrap();

    // The service works again.
    let vm = start_linux_vm(&id("closed"), &folder);
    assert!(vm.command("true").status().unwrap().success());
    vm.close().unwrap();
}
