use super::*;

const FUNCTIONS: [&str; 15] = [
    "HdvCreateDeviceInstance",
    "HdvCreateGuestMemoryAperture",
    "HdvCreateSectionBackedMmioRange",
    "HdvDeliverGuestInterrupt",
    "HdvDestroyGuestMemoryAperture",
    "HdvDestroySectionBackedMmioRange",
    "HdvInitializeDeviceHost",
    "HdvInitializeDeviceHostEx",
    "HdvInitializeDeviceHostForProxy",
    "HdvProxyDeviceHost",
    "HdvReadGuestMemory",
    "HdvRegisterDoorbell",
    "HdvTeardownDeviceHost",
    "HdvUnregisterDoorbell",
    "HdvWriteGuestMemory",
];

/// Lists which functions this Windows exports, and requires the ones every
/// supported version has.
#[test]
fn vmdevicehost_exports() {
    let exported: Vec<_> = match FUNCTIONS
        .iter()
        .map(|name| VMDEVICEHOST.exports(name).map(|found| (*name, found)))
        .collect::<Result<_>>()
    {
        Ok(exported) => exported,
        Err(error) => {
            println!("skipped: {error}");
            return;
        }
    };
    for (name, found) in &exported {
        println!("{name}: {}", if *found { "exported" } else { "missing" });
    }
    for required in [
        "HdvCreateDeviceInstance",
        "HdvInitializeDeviceHost",
        "HdvTeardownDeviceHost",
        "HdvReadGuestMemory",
        "HdvWriteGuestMemory",
        "HdvDeliverGuestInterrupt",
    ] {
        assert!(
            exported.contains(&(required, true)),
            "{required} is not exported"
        );
    }
}

#[test]
fn calls_fail_once_the_host_is_torn_down() {
    let state = Arc::new(instance::HostState::default());
    // The handle is never passed to HDV: the host is torn down first.
    let device = DeviceInstance::new(core::ptr::dangling_mut(), state.clone());
    state.close();
    let mut buffer = [0u8; 4];
    let error = device.read_guest_memory(0, &mut buffer).unwrap_err();
    assert_eq!(error.code(), winerror_rs::codes::E_HANDLE);
    let error = device.deliver_guest_interrupt(0, 0).unwrap_err();
    assert_eq!(error.code(), winerror_rs::codes::E_HANDLE);
}

#[test]
fn doorbell_flags() {
    let any = DoorbellMatch::default();
    assert_eq!(any.to_raw(), (0, 0x8000_0000));
    let exact = DoorbellMatch {
        size: DoorbellSize::Dword,
        value: Some(7),
    };
    assert_eq!(exact.to_raw(), (7, 3));
}
