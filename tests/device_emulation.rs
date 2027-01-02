// Copyright (c) 2019-2026 Rafael Alcaraz Mercado. All rights reserved.
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// All files in the project carrying such notice may not be copied, modified, or distributed
// except according to those terms.
// THE SOURCE CODE IS AVAILABLE UNDER THE ABOVE CHOSEN LICENSE "AS IS", WITH NO WARRANTIES.

//! A PCI device that this process emulates, in a Linux VM.

#![cfg(all(windows, feature = "containers"))]

mod common;

use std::collections::BTreeMap;
use std::os::windows::io::AsHandle;
use std::path::Path;
use std::process::Command;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use common::{linux_guest, windows_build};
use hcs_rs::computecore::ComputeSystem;
use hcs_rs::hypervdevicevirtualization::{
    DeviceHost, DeviceHostFlags, DeviceInstance, DoorbellMatch, DoorbellSize, GuestMemoryAperture,
    PciBar, PciDetails, PciDevice, PciPnpId,
};
use hcs_rs::schema::virtual_machines::resources::vpci::{
    FlexibleIoDevice, FlexibleIoDeviceHostingModel,
};
use hcs_rs::utility_vm::UtilityVm;
use hcs_rs::{Guid, Result, codes};
use windows_sys::Win32::System::Com::{
    CoInitializeSecurity, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use winutils_rs::com::{Apartment, ComRuntime};
use winutils_rs::security::SecurityDescriptor;
use winutils_rs::sync::{Event, Wait};

const TIMEOUT: Duration = Duration::from_secs(60);

/// What the config space has at first, by offset. The rest is 0.
///
/// The IDs and the capabilities are those of a virtio device, so that a driver
/// of Linux uses the memory of BAR 0. It finds the common registers there (0x40
/// bytes from 0), the notifications (4 bytes from 0x100) and the interrupts (4
/// bytes from 0x200). Nobody uses this type of device, so the driver only
/// resets it and writes that it has seen it.
const CONFIG_SPACE: [(u32, u32); 11] = [
    (0x04, 0x0010_0000), // There are capabilities.
    (0x34, 0x40),
    (0x40, 0x0110_5009),
    (0x4c, 0x40),
    (0x50, 0x0214_6409),
    (0x58, 0x100),
    (0x5c, 4),
    (0x64, 0x0310_0009),
    (0x6c, 0x200),
    (0x70, 4),
    (REGISTER, 0x600d),
];

/// A register in the part of the config space that is the device's own.
const REGISTER: u32 = 0x80;

const READ_REGISTER: &str = "cat vendor device && od -A n -t x4 -j 128 -N 4 config";

/// Where in BAR 0 the driver writes that it has reset the device (0), and that
/// it has seen it (1). `READ_STATUS` has the driver read it again.
const STATUS: u64 = 0x14;

const READ_STATUS: &str = "for _ in $(seq 30); do \
                               test -e virtio*/status && break; \
                               sleep 1; \
                           done; \
                           cat virtio*/status";

/// Has the driver begin again.
const RESTART_DRIVER: &str = "slot=$(basename $PWD) && cd driver && \
                              echo $slot > unbind && echo $slot > bind";

/// A device with a page of memory. It notes what HDV calls.
struct Card {
    on_read: Box<dyn Fn() + Send + Sync>,
    instance: OnceLock<DeviceInstance>,
    /// What the device reads in its teardown.
    aperture: OnceLock<GuestMemoryAperture>,
    calls: Mutex<Vec<String>>,
    config_space: Mutex<BTreeMap<u32, u32>>,
    memory: Mutex<[u8; 4096]>,
}

impl Card {
    /// `on_read` runs when the guest reads `REGISTER`.
    fn new(on_read: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            on_read: Box::new(on_read),
            instance: OnceLock::new(),
            aperture: OnceLock::new(),
            calls: Mutex::default(),
            config_space: Mutex::new(CONFIG_SPACE.into()),
            memory: Mutex::new([0; 4096]),
        })
    }

    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }
}

impl PciDevice for Card {
    fn initialize(&self, device: &DeviceInstance) -> Result<()> {
        self.note("initialize");
        let _ = self.instance.set(device.clone());
        Ok(())
    }

    fn teardown(&self) {
        self.note("teardown");
        if let Some(memory) = self.aperture.get() {
            let mut copy = [0; 13];
            memory.read(16, &mut copy).unwrap();
            self.note(format!("read {}", String::from_utf8_lossy(&copy)));
        }
    }

    fn set_configuration(&self, values: &[String]) -> Result<()> {
        self.note(format!("configuration {values:?}"));
        Ok(())
    }

    fn details(&self) -> Result<PciDetails> {
        self.note("details");
        Ok(PciDetails {
            pnp_id: PciPnpId {
                vendor_id: 0x1af4,
                device_id: 0x107f,
                base_class: 0xff,
                ..PciPnpId::default()
            },
            probed_bars: [0xffff_f000, 0, 0, 0, 0, 0],
        })
    }

    fn start(&self) -> Result<()> {
        self.note("start");
        Ok(())
    }

    fn stop(&self) {
        self.note("stop");
    }

    fn read_config_space(&self, offset: u32) -> Result<u32> {
        self.note(format!("read config {offset:#x}"));
        if offset == REGISTER {
            (self.on_read)();
        }
        let config_space = self.config_space.lock().unwrap();
        Ok(config_space.get(&offset).copied().unwrap_or(0))
    }

    fn write_config_space(&self, offset: u32, value: u32) -> Result<()> {
        self.note(format!("write config {offset:#x}: {value:#x}"));
        let mut config_space = self.config_space.lock().unwrap();
        match offset {
            // The command register. What is above it can't be written.
            0x04 => {
                let command = config_space.entry(offset).or_default();
                *command = *command & 0xffff_0000 | value & 0xffff;
            }
            // Where BAR 0 is. Its size is in what can't be written.
            0x10 => drop(config_space.insert(offset, value & 0xffff_f000)),
            _ => {}
        }
        Ok(())
    }

    fn read_intercepted_memory(&self, bar: PciBar, offset: u64, data: &mut [u8]) -> Result<()> {
        let memory = self.memory.lock().unwrap();
        data.copy_from_slice(&memory[offset as usize..][..data.len()]);
        self.note(format!("read {bar:?} {offset:#x}: {data:x?}"));
        Ok(())
    }

    fn write_intercepted_memory(&self, bar: PciBar, offset: u64, data: &[u8]) -> Result<()> {
        self.note(format!("write {bar:?} {offset:#x}: {data:x?}"));
        self.memory.lock().unwrap()[offset as usize..][..data.len()].copy_from_slice(data);
        Ok(())
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        println!("{:?}", self.calls);
    }
}

/// Starts a Linux VM with `card` in it. The VM has to go before the host.
fn start(
    name: &str,
    guest: &Path,
    initialize: impl FnOnce(&ComputeSystem) -> Result<DeviceHost>,
    card: Arc<Card>,
) -> (DeviceHost, UtilityVm) {
    let (class_id, instance_id) = (Guid::new().unwrap(), Guid::new().unwrap());
    let device = FlexibleIoDevice {
        emulator_id: class_id,
        hosting_model: FlexibleIoDeviceHostingModel::External,
        configuration: vec!["some text".to_owned()],
    };
    let id = format!("hcs-rs-test-{name}-{}", std::process::id());
    let host;
    let vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"))
        .configure(|machine| {
            let devices = &mut machine.devices.flexible_iov;
            devices.insert(instance_id.to_string(), device);
            let kernel = machine.chipset.linux_kernel_direct.as_mut().unwrap();
            kernel.kernel_cmd_line = kernel.kernel_cmd_line.replace(" pci=off ", " ");
        })
        .create()
        .unwrap();
    host = initialize(vm.system()).unwrap();
    host.create_pci_device(class_id, instance_id, card).unwrap();
    vm.start().unwrap();
    (host, vm)
}

/// Runs `script` in the guest, in the device's folder, and returns the words
/// that it prints.
fn in_guest(vm: &UtilityVm, script: &str) -> Result<Vec<String>> {
    // The kernel may not have found the device yet.
    let find = "for _ in $(seq 30); do \
                    device=$(grep -ls 0x107f /sys/bus/pci/devices/*/device) && break; \
                    sleep 1; \
                done; \
                test -n \"$device\" || { dmesg | grep -i pci; exit 1; }; \
                cd ${device%/device}";
    let script = format!("{find} && {script}");
    let output = vm.command("sh").args(["-c", &script]).output()?;
    println!("{script}: {output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.split_whitespace().map(str::to_owned).collect())
}

/// HDV itself can't start several hosts at the same time.
#[test]
fn hosts_start_at_the_same_time() {
    let Some(guest) = linux_guest() else { return };
    let barrier = Barrier::new(4);
    std::thread::scope(|scope| {
        for number in 0..4 {
            let (guest, barrier) = (&guest, &barrier);
            scope.spawn(move || {
                let id = format!("hcs-rs-test-hdv-host-{number}-{}", std::process::id());
                let vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"));
                let vm = vm.create();
                barrier.wait();
                let vm = vm.unwrap();
                DeviceHost::initialize(vm.system())
                    .unwrap()
                    .close()
                    .unwrap();
                // The VM doesn't take another.
                println!("{}", DeviceHost::initialize(vm.system()).unwrap_err());
            });
        }
    });
}

#[test]
fn a_linux_guest_finds_an_emulated_device() {
    let Some(guest) = linux_guest() else { return };
    let card = Card::new(|| {});
    let (host, vm) = start("hdv", &guest, DeviceHost::initialize, Arc::clone(&card));
    let words = in_guest(&vm, READ_REGISTER).unwrap();
    assert_eq!(words, ["0x1af4", "0x107f", "0000600d"]);
    vm.close().unwrap();
    host.close().unwrap();
    let calls = card.calls.lock().unwrap();
    assert!(calls.contains(&r#"configuration ["some text"]"#.to_owned()));
}

#[test]
fn a_linux_guest_uses_the_memory_of_a_device() {
    let Some(guest) = linux_guest() else { return };
    let card = Card::new(|| {});
    let (host, vm) = start(
        "hdv-memory",
        &guest,
        DeviceHost::initialize,
        Arc::clone(&card),
    );
    assert_eq!(in_guest(&vm, READ_STATUS).unwrap(), ["0x00000001"]);
    card.memory.lock().unwrap()[STATUS as usize] = 0x42;
    assert_eq!(in_guest(&vm, READ_STATUS).unwrap(), ["0x00000042"]);

    // The event gets the driver's 1, and the device only the 0 before it.
    let device = card.instance.get().unwrap();
    let event = Event::new(false, false).unwrap();
    let seen = DoorbellMatch {
        size: DoorbellSize::Byte,
        value: Some(1),
    };
    device
        .register_doorbell(PciBar::Bar0, STATUS, seen, event.as_handle())
        .unwrap();
    in_guest(&vm, RESTART_DRIVER).unwrap();
    assert_eq!(event.wait(Some(TIMEOUT)).unwrap(), Wait::Signaled);
    assert_eq!(in_guest(&vm, READ_STATUS).unwrap(), ["0x00000000"]);
    device
        .unregister_doorbell(PciBar::Bar0, STATUS, seen)
        .unwrap();
    in_guest(&vm, RESTART_DRIVER).unwrap();
    assert_eq!(in_guest(&vm, READ_STATUS).unwrap(), ["0x00000001"]);

    vm.close().unwrap();
    host.close().unwrap();
}

#[test]
fn a_device_uses_the_memory_of_its_vm() {
    let Some(guest) = linux_guest() else { return };
    let card = Card::new(|| {});
    let (host, vm) = start("hdv-ram", &guest, DeviceHost::initialize, Arc::clone(&card));
    let device = card.instance.get().unwrap();
    // Linux leaves the first megabyte alone.
    let address = 0x8000;
    let map = |read_only| device.create_guest_memory_aperture(address, 4096, read_only);
    let aperture = card.aperture.get_or_init(|| map(false).unwrap());
    let mut copy = [0; 13];
    aperture.write(16, b"from the host").unwrap();
    device.read_guest_memory(address + 16, &mut copy).unwrap();
    assert_eq!(&copy, b"from the host");
    device
        .write_guest_memory(address + 16, b"and once more")
        .unwrap();
    aperture.read(16, &mut copy).unwrap();
    assert_eq!(&copy, b"and once more");
    map(false).unwrap().close().unwrap();

    // Windows removes the mappings when the VM stops. So a thread that copies
    // meanwhile gets an error, and the device can copy in its teardown.
    let read_only = map(true).unwrap();
    std::thread::scope(|scope| {
        let copies = scope.spawn(|| {
            let mut copy = [0; 13];
            while read_only.read(16, &mut copy).is_ok() {
                assert_eq!(&copy, b"and once more");
            }
        });
        vm.close().unwrap();
        copies.join().unwrap();
    });
    let calls = card.calls.lock().unwrap().clone();
    assert!(calls.ends_with(&["teardown".to_owned(), "read and once more".to_owned()]));
    for aperture in [aperture, &read_only] {
        let error = aperture.read(16, &mut copy).unwrap_err();
        assert_eq!(error.code(), codes::E_HANDLE);
    }
    read_only.close().unwrap();
    host.close().unwrap();
}

/// Microsoft doesn't say whether the teardown of a host waits for a call into
/// a device. The device has to stay until that call returns either way.
#[test]
fn a_device_outlives_the_call_that_runs() {
    let Some(guest) = linux_guest() else { return };
    let (entered, was_entered) = mpsc::channel();
    let (leave, may_leave) = mpsc::channel();
    let may_leave = Mutex::new(may_leave);
    let returned = Arc::new(AtomicBool::new(false));
    let returns = Arc::clone(&returned);
    let card = Card::new(move || {
        let _ = entered.send(());
        // A timeout, so that the VM can stop if this test fails.
        let _ = may_leave.lock().unwrap().recv_timeout(TIMEOUT / 2);
        returns.store(true, Ordering::SeqCst);
    });
    let device = Arc::downgrade(&card);
    let initialize = |system: &ComputeSystem| {
        // Windows Server 2022 has only the other function.
        if windows_build() < 26100 {
            return DeviceHost::initialize(system);
        }
        DeviceHost::initialize_with(system, DeviceHostFlags::INITIALIZE_COM_SECURITY)
    };
    let (host, vm) = start("hdv-slow", &guest, initialize, card);

    std::thread::scope(|scope| {
        // It ends with the VM, so it may fail.
        scope.spawn(|| in_guest(&vm, READ_REGISTER).is_ok());
        was_entered.recv_timeout(TIMEOUT).unwrap();
        vm.terminate().unwrap();
        scope.spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            leave.send(())
        });
        let began = Instant::now();
        host.close().unwrap();
        println!("the teardown took {:?}", began.elapsed());
        let there = device.strong_count() > 0;
        assert!(there || returned.load(Ordering::SeqCst));
    });

    let began = Instant::now();
    while device.strong_count() > 0 {
        assert!(began.elapsed() < TIMEOUT, "the device was never dropped");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Who may call a process through COM is set once in its life, so each case
/// gets a process of its own.
#[test]
fn com_has_to_let_vms_in() {
    if linux_guest().is_none() {
        return;
    }
    for vms in ["in", "out"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--ignored", "--nocapture", "sets_up_com"])
            .env("HCS_RS_TEST_VMS", vms)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        println!("{text}{}", String::from_utf8_lossy(&output.stderr));
        assert!(text.contains("ok. 1 passed"));
    }
}

#[test]
#[ignore = "runs in a process of its own"]
fn sets_up_com() {
    let guest = linux_guest().unwrap();
    let let_vms_in = std::env::var("HCS_RS_TEST_VMS").unwrap() == "in";
    // The system, administrators, and maybe the group of all VMs.
    let vms = if let_vms_in {
        "(A;;0x3;;;S-1-5-83-0)"
    } else {
        ""
    };
    let access = format!("O:BAG:BAD:(A;;0x3;;;SY)(A;;0x3;;;BA){vms}");
    let access = SecurityDescriptor::from_sddl(&access).unwrap();
    let access = access.to_absolute().unwrap();
    // SAFETY: no COM object outlives this.
    let _com = unsafe { ComRuntime::new(Apartment::MultiThreaded) }.unwrap();
    // SAFETY: `access` is valid, and COM copies it.
    let result = unsafe {
        CoInitializeSecurity(
            access.as_ptr(),
            -1,
            null(),
            null(),
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            null(),
            EOAC_NONE as u32,
            null(),
        )
    };
    assert_eq!(result, 0);

    let id = format!("hcs-rs-test-hdv-com-{}", std::process::id());
    let vm = UtilityVm::linux(&id, &guest.join("kernel"), &guest.join("initrd.img"));
    let vm = vm.create().unwrap();
    if !let_vms_in {
        let error = DeviceHost::initialize(vm.system()).unwrap_err();
        assert_eq!(error.code(), codes::E_ACCESSDENIED);
        println!("{error}");
        return;
    }
    // Windows Server 2022 has only the other function.
    let host = if windows_build() < 26100 {
        DeviceHost::initialize(vm.system())
    } else {
        DeviceHost::initialize_with(vm.system(), DeviceHostFlags::empty())
    };
    host.unwrap().close().unwrap();
}
