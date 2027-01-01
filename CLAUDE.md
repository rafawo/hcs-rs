# hcs-rs

Rust crate for the Windows Host Compute Service (HCS): wrappers of its APIs, their documents, and containers, VMs and image layers on top.

- Read `docs/ARCHITECTURE.md` first: the layers, the conventions, and how to test. Keep it true when you change them.
- From any OS: `cargo test --all-features`, and `cargo clippy --target x86_64-pc-windows-msvc --all-features --all-targets -- -D warnings`. The tests with containers and VMs only run in CI's two `Test (windows-…)` jobs, on Windows Server 2022 and 2025.
- Shared helpers are in `src/{ffi,error,json,sync,dll}.rs`. Use them instead of writing another one.
- Schema field names follow Microsoft's schema reference exactly (`#[serde(rename = ...)]`). Say in the documentation which schema version added a field ("Added in schema 2.4."), or "Not in Microsoft's reference.", and add it to `tests/schema_reference.json`: the test compares both. New flags and numbers are `Option`. Every struct has `#[serde(default)]`, and every enum ends with `#[serde(untagged)] Other(String)`.
- Don't add cargo features for versions of Windows.
- Every public item has documentation (`missing_docs` is on). Code that was never run for real says "**Not tested**", and the README's "What is tested" lists it.
- Changes that users see go into the changelog, in both `README.md` and `CHANGELOG.md`.
