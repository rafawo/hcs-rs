# hcs-rs

[![crates.io](https://img.shields.io/crates/v/hcs-rs.svg)](https://crates.io/crates/hcs-rs)
[![docs.rs](https://docs.rs/hcs-rs/badge.svg)](https://docs.rs/hcs-rs)
[![CI](https://github.com/rafawo/hcs-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/rafawo/hcs-rs/actions/workflows/ci.yml)

Windows containers and Hyper-V utility VMs from Rust: idiomatic wrappers of the Windows [Host Compute Service](https://learn.microsoft.com/virtualization/api/hcs/overview) (HCS) and [Host Compute Network](https://learn.microsoft.com/windows-server/networking/technologies/hcn/hcn-top) (HCN) APIs, typed models of their JSON documents, and, behind features, all it takes to run a container from an image in a registry.

## Examples

Pull an image and run a command in a container, with the features `containers` and `pull`:

```rust,no_run
use std::path::Path;

use hcs_rs::container::Container;
use hcs_rs::layers::LayerStore;

let store = LayerStore::open(Path::new(r"C:\layers"))?;
// On Windows Server 2022, take `ltsc2022`.
let image = store.pull("mcr.microsoft.com/windows/nanoserver:ltsc2025")?;

// What the container writes goes into this file.
let vhd = Path::new(r"C:\containers\one.vhdx");
let sandbox = image.layer.create_sandbox(vhd)?;
let container = Container::builder("one")
    .memory_mb(512)
    .create(sandbox.mount(&image.layer.layer_data()?)?)?;
container.start()?;

let output = container.command("cmd").args(["/c", "ver"]).output()?;
println!("{}", String::from_utf8_lossy(&output.stdout));
container.close()?;
std::fs::remove_file(vhd)?;
# Ok::<(), hcs_rs::Error>(())
```

Or call HCS directly, which needs no feature. This watches for a container to stop:

```rust,no_run
use hcs_rs::computecore::{ComputeSystem, EventKind, EventOptions};

let mut system = ComputeSystem::open("my-container")?;
system.set_callback(EventOptions::empty(), |event| {
    if event.kind() == EventKind::SystemExited {
        println!("exited: {:?}", event.data());
    }
})?;
system.shutdown(None)?;
system.wait_for_exit(None)?;
# Ok::<(), hcs_rs::Error>(())
```

The [documentation](https://docs.rs/hcs-rs) of each module has more.

## Modules

These wrap a Windows API. The first four have a Rust counterpart for every function of their DLL, except for three of computecore.dll that closures replace. The C declarations are private to the crate.

| Module | Windows API | DLL |
| --- | --- | --- |
| `computecore` | [Compute systems and processes](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview) | computecore.dll |
| `computenetwork` | [Host Compute Network](https://learn.microsoft.com/windows-server/networking/technologies/hcn/hcn-top) | computenetwork.dll |
| `computestorage` | [Container layers and storage](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview#layer-storage-apis) | computestorage.dll |
| `hypervdevicevirtualization` | [Hyper-V device emulation](https://learn.microsoft.com/virtualization/api/hcs/reference/hdv/devicevirtualization) | vmdevicehost.dll |
| `cimfs` | [Composite image file system](https://learn.microsoft.com/windows/win32/api/_cimfs/) | cimfs.dll |
| `wim` | [Windows imaging](https://learn.microsoft.com/previous-versions/msdn10/dd851933%28v=msdn.10%29) | wimgapi.dll |
| `sockets` | Named pipes and [Hyper-V sockets](https://learn.microsoft.com/virtualization/hyper-v-on-windows/user-guide/make-integration-service) | |

These have the documents that the calls take and return, and work on any OS.

| Module | Documents |
| --- | --- |
| `schema` | The [HCS schema](https://learn.microsoft.com/virtualization/api/hcs/schemareference), versions 2.0 to 2.6 |
| `netschema` | The [HCN schema](https://learn.microsoft.com/virtualization/api/hcn/hns_schema), version 2 |

These are built on the others.

| Module | What it does |
| --- | --- |
| `container` | Runs Windows containers, process isolated or in a VM, Linux containers in a VM, and host-process containers, and commands in them |
| `utility_vm` | Runs Windows and Linux VMs for containers: devices, saving, cloning, live migration, CPU groups, confidential VMs |
| `layers` | Imports and exports image layers, keeps them in a store, and pulls images |
| `storage` | Sets up base images, and the disks that containers write to |
| `guest` | Talks with the agent in a VM without HCS in between |

## Features

Only `schema` is on by default. All but `schema`, and the Linux part of `layers`, `pull` and `dkreg`, are for Windows only.

| Feature | What it adds | Turns on | New dependencies |
| --- | --- | --- | --- |
| `schema` | `schema` and `netschema`, and typed calls in `computenetwork` | | serde, serde_json, chrono, base64, hex |
| `storage` | `storage` | `schema` | virtdisk-rs |
| `layers` | `layers`, and `layers::linux` on any OS | `storage` | tar, flate2 |
| `cimfs` | `cimfs`, and `layers::cim`. Needs Windows Server 2022, with an update since October 2023. | `layers` | |
| `pull` | `LayerStore::pull`, and `layers::pull_linux` on any OS, with the system's TLS | `dkreg` | |
| `dkreg` | What `pull` has, without a TLS library. For rustls, the program also depends on dkreg with the feature `rustls`. | `layers` | dkreg |
| `containers` | `container` and `utility_vm` | `storage` | |
| `images` | `wim` | `storage` | |
| `sockets` | `sockets` | | |
| `guest` | `guest` | `containers`, `sockets` | |
| `confidential` | `utility_vm::confidential` | `guest` | |
| `async` | futures-io's `AsyncRead` and `AsyncWrite` for pipes and sockets | | futures-io |
| `tokio` | tokio's `AsyncRead` and `AsyncWrite` for pipes and sockets | | tokio |

Awaiting calls needs neither `async` nor `tokio`: what HCS answers later, such as starting a container or a process, or waiting for its exit, has an `*_async` form, which works with any runtime and doesn't block its threads. Calls for layers, storage and networks only block, as in Windows.

## Good to know

- **Handles** close on drop. Those of HCS, HCN and device hosts can also be given up (`into_raw`), taken over (`from_raw`), lent (`as_raw`), or be `Borrowed` views of handles that someone else owns (`borrow_raw`).
- **Errors** are [`hcs_rs::Error`](https://docs.rs/winerror-rs), with the `HRESULT`, its message, and the document in which HCS or HCN says what was wrong. `{error}` prints the message, and `{error:#}` all of it.
- **The DLLs** are loaded at run time, so a program that uses hcs-rs starts on any Windows. A function that the running Windows doesn't have fails with `ERROR_PROC_NOT_FOUND`.
- **What the crate picks** for you, such as the place of a disk in a VM or the ID of a volume, you can choose instead.
- **Rights:** nearly every call needs an administrator, or a member of the Hyper-V Administrators group for what only concerns VMs.

## Requirements

- Windows Server 2019 or Windows 10 1809 (build 17763) or newer, x86_64. What needs a newer one says so in its documentation.
- The Containers feature of Windows, and the Hyper-V feature for VMs.
- Rust 1.85 or newer.

## What is tested

CI runs the crate on Windows Server 2022 and 2025, with real containers, Windows and Linux VMs, networks, and images from registries. Older versions of Windows aren't tested. Neither are images with several Windows layers, as the usual ones are too large for CI, except for a small one that the tests make from Nano Server.

A few features need hardware, a Windows version or a domain that CI doesn't have. They do what [hcsshim](https://github.com/microsoft/hcsshim) does (version 0.16.0-rc.1, which the rest of the crate was compared with too), and only the documents they write are checked:

- CPU groups (`CpuGroup`), and changing the processor limits of a running VM.
- PCI devices in VMs (`UtilityVm::assign_device`).
- Confidential VMs (`utility_vm::confidential`) with their encrypted disks (`DiskBuilder::encrypted`), and the dm-verity hashes that `LinuxLayerImport` adds to layers for them. A test compares the hashes with those of hcsshim.
- Physical disks of the host in a VM, and disks that a driver on the host makes (`DiskBuilder::configure`).
- Cancelling a live migration (`UtilityVm::cancel_migration`), which Windows Server 2025 can't do yet, and moving a Windows VM.
- Block, merged and verified CimFS images (`cimfs::BlockImage`).
- Logging on with the service account of a container (`ContainerBuilder::credential_spec`).
- Networks other than NAT and private ones, most policies of networks and endpoints, load balancers (`computenetwork::LoadBalancer`) and routes (`computenetwork::SdnRoute`).
- Saving a VM that has containers in it (`UtilityVm::save`).
- Booting a VM from a disk (`UefiBootEntry`), and binary values in a container definition (`RegistryMakeValue::data_binary`).
- Extended attributes in WIM files (`WimFlags::SUPPORT_EA`).

These wrap functions of Windows that no test calls:

- `Operation::add_resource` and `submit_wer_report`.
- `computenetwork::GuestNetworkService`, whose settings Microsoft doesn't describe.
- `computestorage::setup_base_os_volume`, `export_legacy_writable_layer` and `initialize_legacy_writable_layer`.
- For emulated devices: `deliver_guest_interrupt`, MMIO ranges backed by a section, and device hosts in another process (`initialize_for_proxy`, `proxy_device_host`).

[docs/ARCHITECTURE.md](https://github.com/rafawo/hcs-rs/blob/master/docs/ARCHITECTURE.md) says how the crate is built and tested, and [what hcsshim has besides](https://github.com/rafawo/hcs-rs/blob/master/docs/ARCHITECTURE.md#not-there).

## Status

Version 0.10.0 is in development, and isn't on crates.io yet. The changelog has what is new in it.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

## Changelog

### 0.10.0 - Unreleased

The crate is rewritten: safe types instead of thin wrappers, current dependencies, and containers, VMs and image layers on top.

Breaking changes:

- Edition 2024. The minimum Rust version is 1.85.
- Errors are `hcs_rs::Error`, which has the `HRESULT`, its message, and the error document that HCS or HCN returned. `hcs_rs::Result` replaces `HcsResult`. `ResultCode`, `computenetwork::ErrorResult` and the `compute` module are gone; the codes are in `hcs_rs::codes`.
- The features `19h1`, `vb`, `bindings` and `utilities` are gone, and `schema` is on by default. Schema 2.2 is always there, and its fields that were required are `Option`. The C declarations are private.
- `computecore` has owned types, closures for callbacks, and `&str`, `Path` and `String` for parameters and results.

  | 0.9 | 0.10 |
  | --- | --- |
  | `HcsSystem`, `HcsProcess`, `HcsOperation` | `ComputeSystem`, `Process`, `Operation` |
  | a function with an operation | `system.start(None)`, or `system.start_with(&operation, None)` |
  | `get_result`, `wait_for_result(ms)` | `result`, `wait(Some(duration))` |
  | `set_handle_policy(Ignore)` | `into_raw` |
  | `wrap_handle` | `from_raw`, or `borrow_raw` for a handle that someone else owns |

- `computenetwork` has the owned types `Network`, `Endpoint`, `Namespace`, `LoadBalancer`, `SdnRoute` and `GuestNetworkService`. IDs are `Guid`.
- `computestorage` takes `&Path` and `BorrowedHandle`, and options can be left out. `get_layer_vhd_mount_path` is `layer_vhd_mount_path`, and the path ends with a backslash.
- `hypervdevicevirtualization` has a safe `PciDevice` trait to implement, a `DeviceHost` that tears itself down, and a `DeviceInstance` that reads and writes guest memory as bytes. `register_doorbell` and `unregister_doorbell` replace two functions that Windows doesn't export.
- Schema names that HCS doesn't know are fixed: `ChassisAssetTag`, `PauseOptions`' `SuspensionLevel`, `SignalProcessOptions`' `Signal`, and `RegistryChanges`' `DeleteKeys`, which is a list of keys. `Container::assigned_devices` is a list.
- IDs in the schema are `hcs_rs::Guid`. `GuidSerde` and the rest of `schema::utils` are gone.
- The schema's enums have `Other(String)`, for names that this version doesn't know, and are `#[non_exhaustive]`. Its structs have more fields: end a literal with `..Default::default()`.
- Renamed in the schema: `QoSCapabilities::processor_qo_s_supported` is `processor_qos_supported`, `SaveOptions::saved_state_filepath` is `save_state_file_path`, `OsLayerOptions::oslayer_type` is `os_layer_type`, `WindowsCrashReporting::dump_filename` is `dump_file_name`, and `VirtualPMemDevice::rean_only` is `read_only`.
- What an answer of HCS can lack is an `Option`: `state`, `runtime_id`, `memory` and `statistics` of `Properties`, and the parts of `Statistics`. So are the two IDs of a `NetworkAdapter`, because older versions of Windows refuse a document with an `InstanceId`.
- `RegistryValue` has a field for each kind of data, such as `dword_value`, instead of `RegistryValueData`.
- `CcgOperationRequest` is an enum of the operations with their details. `CcgModifyOperation` and `CcgModifyOperationType` are gone.
- The schema's maps are `BTreeMap`s, so the same document always has the same text.
- `EventData::value` is any JSON, `NetworkModifySettingRequest::adapter_id` is a `String`, and `DebugOptions::bugcheck_saved_state_file_name` is an `Option`.
- `LaunchOptions`, `ProcessDump` and the module `guest_state` are gone from the schema. Nothing took them.

The wrappers:

- Every function of computecore.dll, computenetwork.dll, computestorage.dll and vmdevicehost.dll is wrapped, also those for live migration and SDN routes, which Microsoft's reference doesn't have. Closures replace the three functions that set an operation's callback and context.
- The DLLs are loaded at run time, so a program starts on any Windows. Calling a function that isn't there is an error.
- Every call that HCS answers later can be awaited (`*_async`), with any runtime, and without blocking its threads. So can the exit of a compute system or process.
- Now and then, Windows loses the exit of a process that ends at once. The crate starts processes in a way that avoids it, and no wait for one lasts forever. Neither does closing a handle at the moment when its system or process ends, which hangs in Windows now and then.
- A text or a path with a NUL character in it is an error. Windows would use only the part before it.
- Callbacks and guest memory are sound now. In 0.9, safe code could damage the program's memory with them: `set_callback` freed the previous closure while it could still run, closures didn't have to be `Send`, and `read_guest_memory` filled a value of any type with the guest's bytes.
- `PipeReader` and `PipeWriter`, for a process's standard streams, do blocking and async I/O. The features `async` and `tokio` add their traits. `PipeReader::discard` throws the rest away in the background, for a process that says more than matters.
- New feature `sockets`: named pipes and Hyper-V sockets, with types like `std::net`'s. Unless you say otherwise, a named pipe is only for its creator, administrators and the system.

The documents:

- The schema covers versions 2.0 to 2.6 and builds on every OS. A test compares every type, field, name and version with Microsoft's reference. Newer flags and numbers are `Option`s, so that a zero or `false` that you set is written.
- The documentation of each call links to the types of its documents, and finds the types by Microsoft's names too.
- Reading a document no longer fails when a field is missing, or when it has a name that only a newer Windows knows.
- `netschema` has HCN's documents: networks, endpoints, namespaces, load balancers, routes and policies.

Containers and VMs (feature `containers`):

- `Container` runs Windows containers, process isolated or in a VM. Its commands work like `std::process::Command`, with pipes or a console.
- `UtilityVm` runs Windows VMs from an image's files, and Linux VMs from a kernel and an initrd. Commands run in the VM itself too.
- `LinuxContainer` runs Linux containers in a Linux VM.
- `HostProcessContainer` runs programs of an image on the host, in a job object with limits. Needs Windows Server 2022. `ContainerBuilder::host_process` does the same in a VM with Windows Server 2025.
- Limits on memory, processors and storage, some of which can change while the container or VM runs, and statistics. Containers list their processes.
- VMs can be paused, saved to a file and restored, cloned from a template, and moved to another host while they run.
- Disks, persistent memory, shares and network adapters can be attached to a running VM by hand, with `UtilityVm::disk`, `pmem`, `share` and `network`. Containers use what is there, and attach the rest.
- Programs on the host reach those in a VM or a Windows container over Hyper-V sockets: `socket_id` has the address, and `UtilityVm::set_socket_service` says who can use a service.
- Windows containers can act as a group managed service account, with `ContainerBuilder::credential_spec`.
- CPU groups, and PCI devices of the host in VMs. Not tested, see [What is tested](#what-is-tested).
- New feature `guest`: runs commands and containers through the agent in a VM, without HCS in between. It also has the statistics of Linux containers, which HCS doesn't pass on. It can collect the agent's log (`UtilityVmBuilder::guest_log`), and the connection stays while the VM is paused.
- New feature `confidential`: confidential VMs (AMD SEV-SNP) and their security policies. Not tested either.

Images and layers:

- New feature `layers`: imports and exports Windows image layers as tar archives, without other tools. Metadata, links and streams are kept, and an archive can't write outside the layer's folder. `LayerStore` shares unpacked layers between images.
- `layers::linux` turns Linux image layers into ext4 disks for a VM, and back, on any OS. `LinuxLayerImport` limits how large such a disk gets, and adds the dm-verity hashes that confidential VMs need.
- New feature `pull`: pulls Windows and Linux images from registries, with their configuration, and checks what is in their layers against the images' digests. The feature `dkreg` does the same without a TLS library, for programs that bring their own.
- New feature `storage`: sets up base images, and the disks that containers and VMs write to. Only administrators have access to the folders that the crate creates for images, disks and saved VMs.
- New feature `cimfs`: writes and mounts CimFS images, and keeps Windows layers in them. Images in one file, merged images and verified ones aren't tested.
- New feature `images`: reads, applies and captures WIM files, names the images in them, and installs one as a utility VM's image.

Project:

- Tests run on Linux, and on Windows Server 2022 and 2025 with real containers and VMs. CI also checks formatting, clippy, the documentation and the minimum Rust version.
- Dependencies are current. winapi and widestring are gone.
- MIT OR Apache-2.0 in the manifest, as the license files say.

### 0.9.1 - Jan 6, 2020

- Fixed readme's crates.io version notes dates
- Fixed documentation for `HdvPciDevice`

### 0.9.0 - Jan 5, 2020

- Breaking changes
  - `HdvPciDeviceBase::hook_device_interface_callbacks` now expects parameter `device` to be a immutable reference instead of it being moved. This to ensure callers do not mistakenly drop the only reference to the `device` instance they might have
- Added convenient `HdvHost::hook_device_interface_callbacks`

### 0.8.0 - Jan 4, 2020

- Breaking changes
  - `set_callback` functions are no longer `unsafe`
  - `HdvPciDeviceBase::hook_device_interface_callbacks` now expects parameter `device` to be moved instead of a mutable reference
- Refactored callbacks to make them safe to use even if the object is moved (by using a `Box` member)
- Updated code to catch panic stack unwind on C-style callbacks on an attempt to make them safer

### 0.7.0 - Dec 31, 2019

- Breaking changes
  - Removed `HdvPciDevice` callback trait functions `unsafe` attribute. Even though it assumes it should not panic, it lead to confusion when the whole function was marked as `unsafe`
  - Reworked the way callbacks are done in the computecore utilities to make it simpler, and do not require a trait object of the closure

### 0.6.0 - Dec 17, 2019

- Breaking changes
  - Mark `HdvPciDevice` callback trait functions as `unsafe`, due to its assumption that they should not panic

### 0.5.1 - Dec 16, 2019

- Added `#[derive(Clone)]` to `HdvPciDeviceBase` and `HdvPciDeviceBaseWrapper`.

### 0.5.0 - Dec 12, 2019

- Breaking changes
  - Added `unsafe` to the functions that expect a callback or some kind of assumption that the provided reference outlives the internal details. It used to not be marked as unsafe, but after seeing several bugs due to getting wrong the lifetime (and Rust compiler not being able to understand it correctly)
- Fixed wrong schema name for `vmbfs_root_path`

### 0.4.0 - Dec 12, 2019

- Fixed documentation of utilities
- Added a few more utilities to hypervdevicevirtualization
- Breaking changes
  - Fixed up callback on utilities to expect a reference to a closure's trait object
  - Renamed `get_handle` to `handle` and `get_handle_policy` to `handle_policy`

### 0.3.0 - Dec 11, 2019

- Breaking changes
  - hypervdevicevirtualization safe wrappers for reading and writing guest memory now use slices instead of vectors directly
    - In particular, read used to return a newly allocated buffer with the read memory. Now, it reads it directly into the supplied byte slice
  - Introduction of feature `utilities` to separate all the higher abstract Rust abstraction on top of the basic safe wrappers
  - Safe wrapper `enumerate_compute_systems` now supports an optional query parameter
- Added utilities around `hypervdevicevirtualization` APIs

### 0.2.2 - Dec 10, 2019

- Removes unnecessary ispresent bindings
- Gets a functional schema JSON object model finalized
- Proper use of features for conditionally compiling support for different windows releases (as of now, only 19h1)
- Guard schema model behind a `schema` feature
- Enable feature `bindings` that exposes the raw bindings to the APIs (by default they are private to the crate)
- Updated dependency to `winutils_rs` to get a fix for WideString CoTaskMemFree/LocalFree wrappers
- This is the "oldest" version with a somewhat stable state, as well as cleaned up from unnecessary stuff

### 0.2.1 - Dec 10, 2019

- Use extern "system" instead of extern "C"
- Make sure function pointers are wrapped on an Option, to allow for null function pointers
- SCHEMA NOT COMPLETELY TESTED/FUNCTIONAL
- YANKED, INCOMPLETE/WRONG IMPLEMENTATION; NOT ADVISED TO USE

### 0.2.0 - Dec 9, 2019

- Second version, with basic safe wrappers on top of computecore
- HCS schema model implementation
- Updated hypervdevicevirtualization to include newer changes
- SCHEMA NOT COMPLETELY TESTED/FUNCTIONAL
- YANKED, INCOMPLETE/WRONG IMPLEMENTATION; NOT ADVISED TO USE
- Hardcoded dependency to Windows 10 SDK version 10.0.18362.0
  - Make the strict build-time lookup of exports library files opt-in through an environment variable

### 0.1.0 - Jan 8, 2019

- First version, with very limited functionality
- Bindings to the C APIs exposed as thin safe wrappers
- Lacking a lot of safe abstractions
- Hardcoded dependency to Windows 10 SDK version 10.0.17763.0
- YANKED, INCOMPLETE/WRONG IMPLEMENTATION; NOT ADVISED TO USE
