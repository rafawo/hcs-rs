# hcs-rs refresh plan

Status: in progress (written December 2026).

Done so far:

- Hygiene (day 1): edition 2024, MSRV 1.85, current dependencies, clippy and rustdoc clean, GitHub Actions CI, README with the public docs and a changelog.
- Portable schema (day 2, first half): the schema uses `winutils_rs::guid::Guid` and builds and tests on Linux.
- The `19h1` feature is gone. Schema 2.2 types are always built, and their required fields became `Option`.
- Errors are `winerror_rs::Error`.
- `computecore` uses owned handle types, loads computecore.dll at run time, and wraps every computecore function, including the six that were missing. `computestorage` does the same, and adds `HcsSetupBaseOSVolume`, the seventh.
- `computenetwork` uses owned handle types and run-time loading too, and wraps every computenetwork.dll function, including guest network services, port reservations, endpoint addresses and stats.
- `hypervdevicevirtualization` loads vmdevicehost.dll at run time and wraps all of its functions. Devices implement a safe `PciDevice` trait, the host tears down on drop, and guest memory is read and written as bytes. The legacy `compute` module, the `utilities` feature and the winapi, widestring and winutils-rs 0.2 dependencies are gone.
- The `storage` feature adds the container storage workflows: base image and utility VM image setup, container sandboxes, image removal and VM group access.
- The `layers` feature imports and exports layers as tar archives natively, tested on CI with Nano Server from MCR and layers on top of it. `LayerStore` shares unpacked layers between images. `layers::linux` converts Linux layers to ext4 VHDs and back, on any OS.
- HCS calls and exits can be awaited with any async runtime, and process pipes do blocking and async I/O.
- The `containers` feature runs commands in process-isolated containers, tested on CI with Nano Server.
- The `sockets` feature has named pipes and Hyper-V sockets, tested on CI with a pipe mapped into a container and with Hyper-V socket loopback.
- `netschema` has typed HCN documents, and `computenetwork` takes and returns them, tested on CI with a container on a NAT network.
- `UtilityVm` boots Windows utility VMs, and containers run in them (Hyper-V isolation), tested on CI with Nano Server on GitHub's Windows runners, which can run VMs.
- `UtilityVm` also boots Linux VMs, tested on CI with WSL 2's kernel and an Alpine initrd that `scripts/linux-guest.sh` builds. `LinuxContainer` runs containers in them, and `layers::linux::export_scratch` exports what they changed.
- The `cimfs` feature writes and mounts CimFS images, and keeps Windows layers in them.
- The `guest` feature: the guest agent's protocol, without HCS in between.
- Utility VMs can be paused, saved, restored and cloned (`utility_vm::saved`).
- Host-process containers: `container::HostProcessContainer`, without HCS.
- Live migration of utility VMs (`utility_vm::migration`).
- The `images` feature applies, captures and installs WIM images.
- The `pull` feature pulls images with dkreg and unpacks them, tested on CI with images from MCR.
- CPU groups and the processor limits of running VMs, untested: CI's hypervisor refuses both.
- PCI devices in utility VMs, untested.
- The `confidential` feature: confidential VMs, untested.
- Block, merged and verified CimFS images, untested.
- Linux layers can be attached as virtual persistent memory.
- Callers can choose what is picked otherwise: where disks, shares and adapters go in a VM, and the IDs of what is created.
- The schema covers 2.0 to 2.6. `tests/schema_reference.rs` compares every type, field and name with Microsoft's reference, and `tests/schema_live.rs` uses the types with the real HCS.

Budget: about one week (5 focused days). Each day should end in a mergeable PR.

## Goal

Bring hcs-rs up to date with the current public HCS schema and add test utilities.
Don't try to cover every change since 2020. Prioritize the pieces that matter for VM isolation and testability.

## Where the crate stands today

- Last code change: January 2020, version 0.9.1. Edition 2018. Dependencies date from 2019: winapi 0.3, serde, chrono, base64 0.10 and hex 0.3.
- Schema coverage: versions 2.0 to 2.2. Version 2.2 is gated behind the `19h1` cargo feature.
- API coverage: 54 of the 61 functions in Microsoft's public HCS reference. These are missing:
  - `HcsWaitForComputeSystemExit`
  - `HcsWaitForProcessExit`
  - `HcsCrashComputeSystem`
  - `HcsGrantVmGroupAccess`
  - `HcsRevokeVmGroupAccess`
  - `HcsSetupBaseOSVolume`
  - `HcsGetProcessorCompatibilityFromSavedState`
- Build: `cargo check --target x86_64-pc-windows-msvc --all-features` passes on Rust 1.97, with 23 warnings and no errors. The warnings are mostly non-snake-case locals in `hypervdevicevirtualization`, plus elided lifetimes and one unread field.
- Tests: only 6 unit tests, all serde checks in `schema/common`, `schema/registry` and `schema/containers/credential_guard`.
- Linux: the crate doesn't build or test on Linux. The schema module's only Windows dependency is the GUID type that `src/schema/utils/mod.rs` takes from `winutils_rs` (`winutils_rs::windefs::Guid` and `parse_guid`). Everything else in `schema` and `netschema` is plain serde.
- No CI. The README still says HCS docs are unreleased; they are public now.
- Related crates: `windows`/`windows-sys` now ship raw `Win32::System::HostCompute*` bindings, and `zlayer-hcs` wraps HCS with hcsshim-derived schema types. Neither ships a fake HCS or a schema coverage report. Those are the gaps hcs-rs can fill.

## What changed in the public schema (2.3 to 2.6)

Sources:
- Microsoft schema reference: https://learn.microsoft.com/virtualization/api/hcs/schemareference. Its markdown lives in `MicrosoftDocs/Virtualization-Documentation` at `virtualization/api/hcs/SchemaReference.md`. Every field in its tables has a `NewInVersion` column.
- hcsshim's generated Go types: `microsoft/hcsshim`, `internal/hcs/schema2/`.

| Version | Windows release | New types | New fields on existing types |
|---|---|---|---|
| 2.3 | Windows 10 2004 (19041) | 44 | 20 |
| 2.4 | Windows Server 2022 (20348) | 19 | 18 |
| 2.5 | Windows Server 2022 (20348) | 22 | 14 |
| 2.6 | Windows 11 21H2 (22000) | 3 | 2 |

### In scope (about 35 types)

- **Exit and failure attribution (2.4).** Types: `SystemExit`, `SystemExitDetail`, `WorkerExit`, `WorkerExitType`, `WorkerExitDetail`, `TripleFault`, `GuestCrash`, `OperationFailure`, `OperationFailureDetail`, `VirtualDeviceFailure`, `AttributionRecord`, `ExitInitiator`. Fields: `ResultError.Attribution`, `ResultError.ErrorEvents` and `SystemExitStatus.Attribution`.
- **Processor isolation controls (2.4 and 2.5).** Types: `ProcessorLimits`, `ProcessorFeatureSet`, `ProcessorFeature`, `ProcessorFeatureSetMode` and `NonArchitecturalCoreSharing`. New `VirtualMachine_Processor` fields: `Reservation`, `MaximumFrequencyMHz`, `DisableSpeculationControls`, `EnablePageShattering`, `EnablePerfmonArchPmu`, `ProcessorFeatureSet` and `CpuGroup`.
- **Memory (2.3 and 2.4).** New `VirtualMachine_Memory` fields: `LowMmioGapInMB`, `HighMmioBaseInMB`, `HighMmioGapInMB`, `FaultClusterSizeShift` and `DirectMapFaultClusterSizeShift`.
- **Lifecycle (2.3, 2.5 and 2.6).** `ShutdownOptions`, `ShutdownType`, `ShutdownMechanism`, `CrashOptions`, `CrashType`, `OperationInfo`, `OperationFailureInfo` and `OperationType`.
- **Properties (2.5).** `ComputeSystemProperties` and `PropertyResponse`, plus the new property query shapes on `System_PropertyQuery`, `Service_PropertyQuery`, `Properties` and `ServiceProperties`.
- **Device assignment (2.3 and 2.4).** Types: `VirtualPciDevice`, `VirtualPciFunction` and `IovSettings`. Fields: `Devices.VirtualPci`, plus `NetworkAdapter.IovSettings`, `NetworkAdapter.InstanceId` and `NetworkAdapter.DisableInterruptBatching`.
- **Small field additions.** `Uefi.ApplySecureBootTemplate`, `Chipset.EnableHibernation`, `VirtualMachine.Version`, `GuestConnection.UseHostTimeZone`, the new `CrashReport` fields, and the `Attachment` flags from 2.3 and 2.6.

### Out of scope

- The container silo namespace family from 2.3, about 30 types: `Job*`, `Registry*Namespace`/`Registry*Key`, `ObjectDirectory*`, `ObjectSymlink*`, `Filesystem*`, `NamedPipe*`, `MountManager*`, `ContainersDef_*`, `DeviceNamespace` and related types. The family is large and adds little value for VM isolation.
- 2.5 integration-component and KVP types (`KvpExchange`, `IntegrationComponentStatus`). Add them later if they're needed.
- HCN (`netschema`) updates.
- Migrating from `winapi` to `windows-sys`. That change also touches `winutils-rs` and `virtdisk-rs`, so it belongs in its own pass.

### Design change: runtime schema version instead of cargo features

Replace the `19h1` cargo feature with a runtime schema version:

- Cargo features don't scale to four more versions (2.3, 2.4, 2.5 and 2.6).
- The real constraint is the host's OS build, which is only known at run time.

How:

- New fields are `Option<T>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
- `Version` gains constants for 2.0 to 2.6 and implements `Ord`.
- A validation pass (for example `ComputeSystem::validate_for(target: Version)`) rejects documents that set fields newer than the target version.
- `19h1` was removed in 0.10.0 rather than kept as a no-op: the release is breaking anyway.

## Test utilities

These are ordered by value per hour of work.

1. **Fake HCS with a real state machine.**
   - Introduce a `ComputeSystemApi` trait (and a process counterpart) with two implementations: the real `computecore` wrapper and an in-memory fake.
   - The fake enforces the compute system lifecycle (Created, Running, Paused, Saved, Stopped).
   - It models async operations and their completion callbacks.
   - Invalid transitions return the real HRESULTs from `compute::errorcodes`, for example `HCS_E_INVALID_STATE` and `HCS_E_SYSTEM_NOT_FOUND`.
   - Fault injection: a test can trigger a triple fault, a guest crash or a worker exit. The fake then emits the matching 2.4 `SystemExit` attribution document through the system callback.
   - The fake builds and runs on Linux, so orchestration code built on hcs-rs can be unit tested in ordinary CI.
2. **Canonical fixtures and builders.** Typed builders and golden JSON files for the four documents people actually write:
   - a process-isolated Windows container
   - a Hyper-V isolated container (utility VM plus `HostedSystem`)
   - an LCOW utility VM (`LinuxKernelDirect`, Plan9, VPMem, HvSocket)
   - a minimal Gen2 VM (UEFI plus SCSI)
3. **Golden round-trip tests.** For every fixture, and for each sample in Microsoft's `SchemaSample.md`, check that deserialize then serialize gives back the same JSON. This catches rename and `skip_serializing_if` bugs, the most common kind of schema bug.
4. **Schema coverage report.**
   - A small script (for example `xtask` or `tools/schema-coverage`) parses the tables in `SchemaReference.md`.
   - It reports which types and fields hcs-rs covers, grouped by schema version.
   - Check the generated table into the README.
   - CI runs it in `--check` mode so the published coverage stays accurate.
5. **Windows smoke test (stretch).**
   - Run it on a GitHub `windows-latest` runner.
   - It opens the HCS service and calls `HcsGetServiceProperties` and `HcsEnumerateComputeSystems`.
   - Standard runners don't support nested Hyper-V, so tests that create VMs stay `#[ignore]` and run locally.

## Day-by-day plan

| Day | Work | Effort |
|---|---|---|
| 1 | Hygiene. Move to edition 2024. Bump serde, chrono, base64 (the API changed in 0.21+) and hex. Fix the 23 warnings and the clippy findings. Add GitHub Actions: `cargo check` for the Windows target, and schema tests on Linux. Refresh the README and link the public docs. | 0.5 to 1 day |
| 2 | Make the schema portable. Replace the `winutils_rs` GUID in `schema/utils` with `uuid` (or a local newtype with the same serde format), so `schema` builds and tests on Linux. Consider splitting it into an `hcs-schema` crate. Add the golden round-trip tests and the coverage script. | 1 day |
| 3 | Fake HCS: the trait, the in-memory state machine, operations and callbacks, and fault injection. Add tests that cover the full transition matrix. | 1 to 1.5 days |
| 4 | The in-scope 2.3 to 2.6 types and fields, plus the runtime schema version gate that replaces `19h1`. | 1 to 1.5 days |
| 5 | The 7 missing APIs, then the fixtures and builders. Write up the README: coverage table and a short design note. Release 0.10.0. | 1 day |

If time runs short, stop after day 3: that already gives a modern, portable, testable crate with a lifecycle-aware fake. Day 4 is what makes the "updated to the latest schema" claim true.

## Start here

Start with day 2's portability fix:

- The change is small: one GUID type.
- It lets every schema test run on Linux.
- The rest of the plan depends on it.

After that, build the fake HCS.

## Useful commands

```sh
# Windows target type-check (works from Linux once the target is installed)
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc --all-features

# Schema tests, on any OS
cargo test
```
