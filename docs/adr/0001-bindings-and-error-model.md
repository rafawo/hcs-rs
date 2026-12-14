# ADR 0001: Bindings and error model

- Status: Accepted (2026-12-14)
- Date: 2026-12-12
- Applies to: winerror-rs, winutils-rs, hcs-rs, virtdisk-rs, vmsavedstatedump_rs

## Context

Every crate in the family was last changed in 2019 or 2020. They share three problems:

- **Bindings.** hcs-rs, virtdisk-rs and vmsavedstatedump_rs hand-write `extern "system"` declarations on top of `winapi` 0.3, which is no longer maintained. virtdisk-rs and vmsavedstatedump_rs need a `build.rs` that finds a Windows SDK import library; vmsavedstatedump_rs also copies a DLL into the crate folder, so it cannot build anywhere else. Some hand-written signatures are now wrong (see Spike findings).
- **Errors.** Each crate has its own error enum. hcs-rs maps about 1,000 HRESULTs into `ResultCode` with an `UnknownHResult(i32)` catch-all, winutils-rs maps about 3,000 Win32 codes, and vmsavedstatedump_rs has its own `ResultCode`. None implements `std::error::Error`. HCS returns a JSON result document with most failures, and every crate drops it.
- **Baseline.** Edition 2018, no MSRV, no CI.

The value of these crates is the idiomatic Rust API on top of the raw functions. Users should never need to touch raw bindings.

## Decision 1: windows-sys is a private implementation detail

All FFI comes from `windows-sys` 0.101. It ships every function we wrap (HCS 66, HCN 43, HDV 13, VirtDisk 29, saved-state dump 43) and links through `windows-link` raw-dylib, so no crate needs an SDK or a `build.rs`.

- No public signature names a `windows-sys` type. Handles are owned RAII types, strings are `&str`/`String` or `OsStr`, flags are our own `bitflags` or enums.
- The hcs-rs `bindings` feature is removed. Raw declarations are not part of the public API.
- `windows-sys` is pinned by minor version in each crate. Bumping it is a patch release of ours, because it never leaks.

Alternatives considered:

- **The `windows` crate.** It adds safe-ish helpers on top of the same metadata (`windows::core::Result`, `HSTRING`, `PCWSTR`, COM interface wrappers). HCS, HCN, HDV, VirtDisk and the dump provider are flat C APIs with no COM, so those helpers buy little. They would also compete with our own types and tempt us to leak them into the public API, and the crate compiles slower and ships breaking releases more often.
- **Keep hand-written declarations.** No dependency, but the spike showed they drift from the real DLLs (`GetRegisterValue`).

## Decision 2: one public error type, from winerror-rs

winerror-rs 0.1 becomes the family's one error crate. Every crate returns `winerror_rs::Result<T>`.

```rust
#[repr(transparent)]
pub struct HResult(pub i32);           // any HRESULT, never lossy

pub struct Error {
    code: HResult,
    detail: Option<Box<str>>,          // e.g. the HCS ResultError JSON
}
```

- `HResult` keeps every value. Well-known codes are associated constants (`HResult::HCS_E_SYSTEM_NOT_FOUND`), not enum variants, so adding a code is never a breaking change.
- `HResult::from_win32` follows `HRESULT_FROM_WIN32`: values that are already HRESULT-shaped (`<= 0` as `i32`) pass through. This matters for `ERROR_HV_*` and `ERROR_VMCOMPUTE_*`, which windows-sys types as `WIN32_ERROR` but which already carry HRESULT values.
- `Error` implements `std::error::Error`, `Display` with the system message (`FormatMessageW`), and converts to and from `std::io::Error`.
- `detail` carries the API's own explanation. In hcs-rs that is the result document, so a failed `HcsCreateComputeSystem` reports which JSON field was wrong.
- We do not re-export `windows-result::Error`. It works, but its 0.x releases would force breaking releases of ours.

## Decision 3: winutils-rs shrinks to shared helpers

winutils-rs 0.3 keeps the helpers several crates share (wide strings, GUID, owned handles, security descriptors) and drops `windefs` and its 3,000-variant error enum, which winerror-rs replaces. Whatever only one crate uses moves into that crate.

## Baseline for every crate

- Edition 2024, `rust-version = "1.85"` (the windows-sys 0.101 minimum).
- `MIT OR Apache-2.0`, with both license files.
- docs.rs builds for `x86_64-pc-windows-msvc`. Pure-data modules (schema types, error codes) also build and test on Linux.
- CI per repo: tests on Windows (and Linux where it applies), clippy and docs with `-D warnings`, and an MSRV job.

## Spike findings (2026-12-12)

A throwaway slice of each crate was built on windows-sys plus winerror-rs and run on GitHub's `windows-latest` runners. The code is kept in history at commit `c2673ca` (hcs-rs), `32f36c3` (virtdisk-rs) and `a00c33a` (vmsavedstatetodump-rs), on each repo's `claude/project-thread-q83kgu` branch.

- **hcs-rs** ([run 48938251850](https://github.com/rafawo/hcs-rs/actions/runs/48938251850)): the HCS service is present on hosted runners. `HcsGetServiceProperties` and `HcsEnumerateComputeSystems` succeed (`{}` and `[]`), so CI can exercise real calls that don't create systems. A malformed query fails with `0x8037010D`, and `Error::detail` carries the result document `{"Error":-1070137075,"ErrorMessage":"The virtual machine or container JSON document is invalid."}`. Decision 2's `detail` field is what makes that message reachable.
- **virtdisk-rs** ([run 48938253822](https://github.com/rafawo/virtdisk-rs/actions/runs/48938253822)): create, open and query a VHDX with no `build.rs`. A missing path maps to `0x80070003`. Of the old integration tests, 9 of 10 pass; `can_expand_volume` panics at `diskutilities.rs:1011` because `fsutil` output changed.
- **vmsavedstatedump_rs** ([run 48938256279](https://github.com/rafawo/vmsavedstatetodump-rs/actions/runs/48938256279)): the 10.0.26100 SDK DLL loads the 2018 test fixture (4 VPs, x86, `ECX = 4`). The old hand-written binding is ABI-incompatible with that DLL: `GetRegisterValue` gained a register-ID parameter after 2020, so the old tests fail and one crashes with `STATUS_ACCESS_VIOLATION`. Generated bindings remove that class of bug.
- **Per-repo CI against unpublished siblings** works with `cargo --config 'patch.crates-io.winerror-rs.git=…' --config 'patch.crates-io.winerror-rs.branch=…'` (see ADR 0002).

## Consequences

- Every crate's next release is a breaking one (hcs-rs 0.10, virtdisk-rs 3.0, vmsavedstatedump_rs 0.3, winutils-rs 0.3). Changelogs need a migration section.
- Matching on specific failures changes from enum variants to constant comparisons (`if e.code() == HResult::HCS_E_SYSTEM_NOT_FOUND`).
- Builds no longer need the Windows SDK, and docs.rs can build every crate.
- The family depends on windows-sys's release cadence, but only privately.
