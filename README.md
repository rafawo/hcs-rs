# hcs-rs

[![crates.io](https://img.shields.io/crates/v/hcs-rs.svg)](https://crates.io/crates/hcs-rs)
[![docs.rs](https://docs.rs/hcs-rs/badge.svg)](https://docs.rs/hcs-rs)
[![CI](https://github.com/rafawo/hcs-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/rafawo/hcs-rs/actions/workflows/ci.yml)

Rust wrappers of the Windows [Host Compute Service](https://learn.microsoft.com/virtualization/api/hcs/overview) (HCS) API, which Windows containers and Hyper-V utility VMs are built on, together with typed [serde](https://serde.rs) models of its JSON schema.

## What it wraps

| Module | Windows API | DLL |
| --- | --- | --- |
| `computecore` | [Compute systems and processes](https://learn.microsoft.com/virtualization/api/hcs/reference/apioverview) (computecore.h) | computecore.dll |
| `computenetwork` | [Host Compute Network](https://learn.microsoft.com/windows-server/networking/technologies/hcn/hcn-top) (computenetwork.h) | computenetwork.dll |
| `computestorage` | Container layers and storage (computestorage.h) | computestorage.dll |
| `cimfs` | [Composite image file system](https://learn.microsoft.com/windows/win32/api/_cimfs/) (cimfs.h) | cimfs.dll |
| `wim` | [Windows imaging](https://learn.microsoft.com/previous-versions/msdn10/dd851933%28v=msdn.10%29) (wimgapi.h) | wimgapi.dll |
| `hypervdevicevirtualization` | [Hyper-V device emulation](https://learn.microsoft.com/virtualization/api/hcs/reference/hdv/devicevirtualization) (vmdevicehost.h) | vmdevicehost.dll |
| `schema`, `netschema` | The [HCS schema](https://learn.microsoft.com/virtualization/api/hcs/schemareference) and HCN documents | |

All of them are served by the Host Compute Service (vmcompute.exe). The C declarations are private to the crate: the public API takes and returns Rust types.

## Features

| Feature | Default | What it adds |
| --- | --- | --- |
| `schema` | yes | The HCS schema types, version 2.0 to 2.6, and the HCN documents. Builds on every target. |
| `storage` | no | Container storage workflows: base image and utility VM image setup, container sandboxes, VM group access. Windows only; adds virtdisk-rs. |
| `layers` | no | Native import of Windows image layers from their tar or tar.gz archives, export back to tar, and a store of unpacked layers (Windows only). Linux image layers to and from ext4 disks, on any OS. Adds tar and flate2, and turns on `storage`. |
| `cimfs` | no | CimFS images (cimfs.dll), and Windows image layers in them. Windows only; turns on `layers`. |
| `containers` | no | Windows containers, process isolated or in utility VMs (Hyper-V isolation), Linux containers in Linux VMs, and the commands run in them. Windows only; turns on `storage`. |
| `guest` | no | The protocol of the agent in a utility VM, to run commands and containers in it without HCS in between, as hcsshim does. Windows only; turns on `containers` and `sockets`. |
| `confidential` | no | Confidential VMs, Linux and Windows, and the security policy of their agent. Not tested on real hardware. Windows only; turns on `guest`. |
| `images` | no | WIM images: reading, applying and capturing them, and installing one as a utility VM image. Windows only; turns on `storage`. |
| `pull` | no | Pulling Windows and Linux images from registries and unpacking them. Adds dkreg, and turns on `layers`. |
| `sockets` | no | Named pipes and Hyper-V sockets, to talk with programs in containers and VMs. Windows only; adds no dependency. |
| `async` | no | futures-io's `AsyncRead` and `AsyncWrite` for process pipes and sockets. Awaiting HCS calls needs no feature. Windows only. |
| `tokio` | no | tokio's `AsyncRead` and `AsyncWrite` for process pipes and sockets. Windows only. |

## Example

```rust,no_run
use hcs_rs::computecore::{self, ComputeSystem, EventKind, EventOptions};

println!("{}", computecore::service_properties(None)?);

// Open a running container and watch for it to stop.
let mut system = ComputeSystem::open("my-container")?;
system.set_callback(EventOptions::empty(), |event| {
    if event.kind() == EventKind::SystemExited {
        println!("exited: {:?}", event.data());
    }
})?;
system.shutdown(None)?;
# Ok::<(), winerror_rs::Error>(())
```

Handles close on drop. Each handle type can also give up its handle (`into_raw`), take over one (`from_raw`), lend it (`as_raw`), or be a `Borrowed` view of a handle someone else owns (`borrow_raw`).

The HCS DLLs are loaded at run time, so a program using hcs-rs starts on any Windows build. A function the running Windows lacks returns `ERROR_PROC_NOT_FOUND`.

## Requirements

- Windows Server 2019 or Windows 10 1809 (build 17763) or later, x86_64, for the API modules.
- Rust 1.85 or later.

The `schema` module builds anywhere, so code that writes HCS documents can be tested on Linux.

## What is tested

CI runs the crate on Windows Server 2025, with real containers, Windows and Linux VMs, networks and images from registries. A few features need hardware or a Windows version that CI doesn't have. They do what [hcsshim](https://github.com/microsoft/hcsshim) does (version 0.16.0-rc.1, which the rest of the crate was compared with too), and are checked only as far as the documents they write:

- CPU groups (`utility_vm::cpu_group`), and changing the processor limits of a running VM.
- PCI devices in VMs (`utility_vm::pci`).
- Confidential VMs (`utility_vm::confidential`).
- Block, merged and verified CimFS images (`cimfs::BlockImage`).

## Status

Version 0.10.0 is in development. It moves the crate to edition 2024, windows-sys and the shared `winerror-rs` error type, and brings the schema up to version 2.6. The changelog below lists what has landed so far.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

## Changelog

### 0.10.0 - Unreleased

Breaking changes:

- Edition 2024; the minimum Rust version is 1.85.
- Errors are [`winerror_rs::Error`](https://docs.rs/winerror-rs), which carries the `HRESULT`, its system message and, for HCS and HCN calls, the error document the service returned. `HcsResult<T>` and `HcnResult<T>` are aliases of `winerror_rs::Result<T>`. `ResultCode` and `computenetwork::ErrorResult` are gone, and the `compute` module is gone: the HCS, HCN, Hyper-V and VM codes are in `winerror_rs::codes`.
- The schema uses `winutils_rs::guid::Guid`, re-exported as `schema::utils::Guid`. `GuidSerde` is a deprecated alias. The JSON format is unchanged.
- The `19h1` feature is gone. Schema 2.2 types are always available, and the 2.2 fields that were required are now `Option`: `Device::device_type`, `Device::location_path`, `Memory::pin_backing_pages` and `Memory::forbid_small_backing_pages`.
- The `bindings` feature is gone; the C declarations are private.
- `computecore` is rewritten around owned types. `ComputeSystem`, `Process` and `Operation` close their handles on drop, take and return `&str` and `Path`, and return the HCS result document as a `String`, or as the error's detail on failure. Every call has a blocking form, such as `system.start(None)`, and a `*_with` form that takes an `Operation` to wait on later, cancel, or be called back on. A new process's pipes are `PipeWriter` and `PipeReader`; `into_handle` returns the handle. The free functions taking raw handles, `HcsSafeHandle`, `HcsWrappedHandleDropPolicy` and `computecore::utilities` are gone. In 0.9 terms: `HcsSystem`, `HcsProcess` and `HcsOperation` become `ComputeSystem`, `Process` and `Operation`; `set_handle_policy(Ignore)` becomes `into_raw`; `wrap_handle` becomes the unsafe `from_raw`, or `borrow_raw` for a handle someone else owns; `get_result` becomes `result`, and `wait_for_result(ms)` becomes `wait(Some(duration))`.
- Callbacks are closures. `Operation::with_completion` runs once when the call completes; `ComputeSystem::set_callback` and `Process::set_callback` receive an `Event` with its `EventKind` and JSON data. A panic in a callback is caught.
- `hypervdevicevirtualization` is rewritten, and the `utilities` feature is gone. A `DeviceHost` is initialized for a `ComputeSystem` and tears itself down on drop. Devices implement the `PciDevice` trait, whose methods take `&self` and Rust types (`PciBar`, `PciDetails`, `&[u8]`, `&[String]`), and are added with `host.create_pci_device`. A device reaches its VM through the `DeviceInstance` it gets in `initialize`: guest memory is read and written as bytes (the 0.9 `read_guest_memory<T>`, which could fill any type with arbitrary bytes, is gone), guest memory apertures unmap on drop, and calls after the host is torn down fail with `E_HANDLE` instead of using a stale handle. `HdvRegisterDoorbellPage` and `HdvUnregisterDoorbellPage`, which Windows doesn't export, are replaced by `register_doorbell` and `unregister_doorbell` with a `DoorbellMatch`. `HdvHost`, `HdvPciDeviceBase`, `HdvPciDeviceBaseWrapper` and the `defs` module are gone.
- `computenetwork` is rewritten around owned types: `Network`, `Endpoint`, `Namespace`, `LoadBalancer` and `GuestNetworkService` close on drop and have `create`, `open`, `enumerate`, `modify`, `properties` and `delete`. An endpoint is created with `network.create_endpoint`. IDs are `Guid`, a `None` query means the default `HostComputeQuery`, and the HCN error record is the error's detail. Notification callbacks are closures that unregister when their `NotificationCallback` is dropped. The free functions, `computenetwork::defs` and the `*Handle` aliases are gone.
- `computestorage` takes `&Path` for every path and `BorrowedHandle` for VHD handles, takes optional options documents as `Option<&str>`, and returns `layer_vhd_mount_path` (was `get_layer_vhd_mount_path`) as a `PathBuf`. `setup_base_os_layer` takes the VHD as `Option<BorrowedHandle>`: `None` for a container layer, the attached VHD for a utility VM layer.

Other changes:

- The `schema` feature (on by default) builds and tests on every target, not only Windows. The API modules are Windows only.
- Dependencies updated: base64 0.22, hex 0.4, chrono 0.4 without default features.
- GitHub Actions CI: tests on Linux and Windows, clippy, rustdoc and the minimum Rust version.
- Licensed MIT OR Apache-2.0 in the manifest, matching the license files.
- computecore.dll is loaded, and its functions looked up, at run time. A program using hcs-rs starts on any Windows build; a function that build lacks fails with `ERROR_PROC_NOT_FOUND`, and a host without the DLL fails with `ERROR_MOD_NOT_FOUND`, each with a detail naming what is missing.
- New in `computenetwork`: `Endpoint::addresses` and `Endpoint::stats`, guest network services with port reservations, and `guest_network_port_reservations`.
- computenetwork.dll and computestorage.dll are loaded at run time too, and `computestorage::setup_base_os_volume` is new.
- vmdevicehost.dll is loaded at run time, and `hypervdevicevirtualization` wraps every function in it: new are `DeviceHost::initialize_with` (`HdvInitializeDeviceHostEx`), section-backed MMIO ranges, and the out-of-process host functions `DeviceHost::initialize_for_proxy` and `proxy_device_host`. A panic in a device callback is caught and returned to HDV as `E_FAIL`.
- The winapi, widestring and winutils-rs 0.2 dependencies are gone.
- New `storage` feature (Windows): `prepare_container_base_image` and `prepare_utility_vm_image` set up an imported base layer's VHDs, `Sandbox` creates a container's writable layer and mounts it over its parent layers until the `MountedSandbox` is dropped, `remove_image` deletes a layer, and `grant_vm_group_access` / `revoke_vm_group_access` edit a file's or folder's ACL for the Virtual Machines group on every supported Windows. It uses virtdisk-rs.
- New `layers` feature (Windows): Windows image layers are imported from their tar or tar.gz archives, and exported to tar, natively, with no expandlayer.exe or other tool. `layers::import_base_layer` imports a base layer and sets up its VHDs, and `BaseLayerImport` sets the VHD sizes or skips that setup. `import_layer` adds a layer on top of others, with its deleted files, its hard links into the layers below and its utility VM changes. `export_layer` writes a layer back to a tar, and `export_sandbox` does so for what a container changed, so it can become a new layer. `layer_data` describes layers for `Sandbox::mount`, with the same `layer_id` HCS gives them. `LayerStore` keeps unpacked layers in one folder by their OCI chain ID, so images share them: it checks each layer's digest, never shows a half-imported layer, can be used by several processes at once, and `commit` stores a container's changes as a new layer. Security descriptors, attributes, times, extended attributes, alternate data streams, hard links and symbolic links are kept. Every path is opened relative to the layer folder without following links, so an archive can't write outside it. It uses tar and flate2.
- New `layers::linux` module, on every OS: `import_layer` turns a Linux image layer's tar or tar.gz into a fixed VHD with an ext4 file system, ready to attach to a Linux utility VM, and `export_layer` writes a folder of an ext4 disk back to a tar, such as what a container changed. Deleted files are translated between the tar's whiteouts and the ones overlayfs uses. Owners, modes, times, extended attributes, hard links and device files are kept. It writes and reads ext4 itself, without mkfs.ext4 or mounting anything.
- New `container::LinuxContainer` (Windows, `containers` feature): Linux containers in a Linux utility VM, from ext4 layer disks that containers in the VM share. The first process has its own streams or terminal, and `command` runs more. Folders and files of the host are shared over Plan 9, HCN endpoints work as for Windows containers, and memory and processors can be limited. `storage::create_linux_scratch` makes the disk a container writes to, and `layers::linux::export_scratch` turns what it changed into a layer.
- New `cimfs` feature (Windows): `cimfs::ImageWriter` writes composite file system images, from nothing or on top of another image, and `MountedImage` mounts one as a read-only volume. `layers::cim::import_layer` imports Windows image layers into them, and `Sandbox::mount` runs containers from one through the union file system filter.
- New `guest` feature (Windows): talks with the agent in a utility VM over Hyper-V sockets, as hcsshim does, instead of through HCS. `UtilityVmBuilder::external_guest_connection` and `guest::GuestListener` make a `GuestConnection`, which runs commands in the VM, changes it, and creates containers from documents.
- Pausing, saving and cloning utility VMs: `UtilityVm::pause`, `resume`, `save` and `save_as_template`. `UtilityVmBuilder::restored_from` starts a VM from a saved state instead of booting it, and `cloned_from` starts any number of VMs that share a template's memory.
- New `container::HostProcessContainer`: runs programs from an image on the host itself, in a job object with memory, processor and storage limits, mapped folders, other users, and pipes or a console. Needs Windows Server 2022.
- Live migration of utility VMs: `UtilityVm::prepare_migration`, `send`, `receive` and `finish_migration` move a running VM to another host over TCP, and its programs keep running. Tested with Linux VMs on Windows Server 2025.
- New `images` feature (Windows): `wim::WimFile` reads, applies and captures the images of a WIM file through wimgapi.dll, without Dism.exe, reports progress and can be stopped. `WimFile::install` makes an image of a Windows installation bootable as a utility VM.
- New `pull` feature: `LayerStore::pull("mcr.microsoft.com/windows/nanoserver:ltsc2025")` downloads an image from a registry and unpacks the layers that the store doesn't have, and `layers::pull_linux` does so for Linux images, on any OS. `pull_with` and `pull_linux_with` take credentials, a platform and a progress report. It uses dkreg.
- New functions that windows-sys and Microsoft's reference don't have yet, with the types hcsshim gives them: live migration (`ComputeSystem::initialize_live_migration_on_source`, `start_live_migration_on_source`, `start_live_migration_transfer`, `finalize_live_migration` and `cancel_live_migration`, `Operation::add_socket`, `EventOptions::LIVE_MIGRATION`, and the documents in `schema::migration`), `Operation::properties`, and `computestorage::attach_overlay_filter` and `detach_overlay_filter`. They return an error on Windows versions without them.
- New in the `containers` feature: `statistics` of containers and VMs, changing the memory of running ones, and the processor limits of running containers. `ContainerBuilder::storage_limits` limits disk operations and bandwidth, `Container::set_processor_affinity` keeps a container on some processors, and `UtilityVmBuilder::nested_virtualization` lets a VM run VMs.
- New in `computecore`: `ComputeSystem::wait_for_exit`, `Process::wait_for_exit`, `crash`, `grant_vm_group_access`, `revoke_vm_group_access`, `processor_compatibility_from_saved_state`, the `*_in_namespace` calls, `Operation::add_resource` and `Operation::with_notifications`.
- Async: every `computecore` call that takes time has an `*_async` form, such as `system.start_async(None).await`, and `wait_for_exit_async` resolves when a compute system or process exits, also on Windows Server 2019. `OperationFuture` awaits any other call that takes an `Operation`. HCS wakes the task itself, so any async runtime works. Several tasks can wait for the same exit, alongside a callback.
- New `PipeReader` and `PipeWriter`, for a process's standard pipes: `std::io::Read` and `Write` by default, the futures-io traits with the `async` feature, and tokio's with the `tokio` feature. I/O goes through the Windows thread pool, and dropping a reader, writer or future at any point is safe.
- New `containers` feature (Windows): `Container::builder` sets a process-isolated container's memory, processors, network namespace, and mapped folders and pipes, and creates it on a mounted `Sandbox`. `container.command("cmd").args(["/c", "ver"]).output()` runs a process in it, with an API like `std::process::Command`: exit codes, piped input and output, environment, user, and consoles that can be resized. Every call that waits also has an `*_async` form. Dropping a container stops it and unmounts its sandbox.
- New in the `containers` feature: Hyper-V isolation. `UtilityVm::windows` boots a small VM from an image's utility VM files, on a disk from `storage::create_utility_vm_scratch`, and `ContainerBuilder::create_in` creates a container in it. Mapped folders, files and pipes, network namespaces and commands work as in process-isolated containers, and `UtilityVm::command` runs one in the VM itself. The VM stops once it and its containers are dropped. `StoredLayer::utility_vm` finds the image's files in a `LayerStore`. The schema's `ModifyResourceType` gained `Network`.
- New in the `containers` feature: Linux VMs. `UtilityVm::linux` boots a Linux kernel and an initrd with Microsoft's guest agent, and `UtilityVm::command` runs commands in it. `UtilityVmBuilder::console_pipe` connects a named pipe to a VM's serial port, for its boot messages.
- New `sockets` feature (Windows): `NamedPipeListener` and `NamedPipeStream` for named pipes, which can be mapped into a container, and `HvSocketListener` and `HvSocketStream` for Hyper-V sockets between a host and its VMs, including `AF_VSOCK` ports of Linux guests. They work like `std::net`'s types, block or are awaited with any async runtime, and split into two halves. Accepting can time out and never loses a client. `NamedPipeOptions` sets who may connect and message mode, which lets one end stop writing and still read.
- The schema covers versions 2.3 to 2.6, the newest that Microsoft documents: the container definition's namespaces (`schema::container_definition`), processor features, topology and CPU groups (`schema::processors`), integration services (`virtual_machines::services`), why a system stopped or a call failed (`responses::attribution`), crash and shutdown options, and the new fields of the types that were there. New fields are `Option`, so a zero or `false` that you set is written. A few fields that Microsoft's reference lacks but hcsshim uses are there too, such as NUMA settings, Plan 9 flags and the security settings of confidential VMs, and say so. A test compares every type, field and name with the reference.
- Fixed names that HCS doesn't know: `ChassisAssetTag` (was `ChassisAsetTag`), `PauseOptions`' `SuspensionLevel` (was `PauseSuspensionLevel`), `SignalProcessOptions`' `Signal` (was `ProcessSignal`), and `RegistryChanges`' `DeleteKeys`, a list of keys (`delete_keys`, was `delete_values`, a list of values).
- Reading HCS's answers no longer fails when it leaves a field out. `OsType` and `State` have `Unknown`, which is `OsType`'s default, and `CacheMode` has `Unspecified`, its default. `TimeZoneInformation`'s fields are public.
- `netschema` has the HCN documents: networks, endpoints, namespaces, load balancers, their policies, queries and changes. With the `schema` feature, `computenetwork`'s types take and return them: `create_from`, `list`, `find`, `document`, `Network::add_endpoint`, `Namespace::add_endpoint` and `change_policies`. `HostComputeNetwork::nat` describes a NAT network in one call, and a container joins one with `ContainerBuilder::network_namespace`. Policies and values this crate doesn't know are kept as they are.
- New `utility_vm::cpu_group`: `CpuGroup` creates, lists, changes and deletes the hypervisor's CPU groups, and `UtilityVmBuilder::cpu_group` and `UtilityVm::set_cpu_group` put VMs in them. `UtilityVm::set_processor_limits` changes the limits of a running VM. Not tested on a host that allows them.
- New `utility_vm::pci`: `UtilityVmBuilder::pci_devices` and `UtilityVm::assign_device` give a VM devices of the host, `UtilityVm::install_drivers` installs their drivers, and `LinuxContainerBuilder::device` passes one on to a container. Not tested with a device.
- New `confidential` feature (Windows): `UtilityVm::confidential_linux` and `confidential_windows` describe confidential VMs, whose memory the host can't read, and `SecurityPolicy` says what their agent allows. Not tested on a host with the hardware.
- New `cimfs::BlockImage`, for CimFS images in a single file or on a disk: merging images that were written on their own, and verifying what is read from one with its root hash. `layers::cim::import_block_layer` and `import_verified_block_layer` import Windows layers into them. Needs a newer Windows than Windows Server 2025, and isn't tested on one.
- `UtilityVmBuilder::virtual_pmem` attaches the layers of Linux containers as virtual persistent memory instead of SCSI disks. The schema's `VirtualPMemDevice::read_only` was misspelled `rean_only`.
- Whatever the crate picks can be chosen instead. `UtilityVm::disk`, `pmem`, `share` and `network` attach disks, layers, folders and network adapters to a VM with the controller, number, name, ID and path in the guest that you give them, and containers use what is already attached. `UtilityVmBuilder::scsi_controllers` makes room for more disks. `MountedImage::mount_with_id`, `CpuGroup::create_with_id` and `UtilityVm::assign_device_with_id` take IDs, and `LinuxContainerBuilder::root_path` and `bundle_path` take folders.
- Schema fixes: `Container::assigned_devices` is a list, and `Processor::maximum` and `RegistryFlushState::enabled` are public.
- Tests of the read-only HCS calls run on GitHub's Windows runners.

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
