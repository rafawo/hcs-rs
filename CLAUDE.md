# hcs-rs

Rust wrapper of the Windows Host Compute Service (HCS) APIs.

- Current work: follow `docs/REFRESH_PLAN.md` (schema 2.3 to 2.6, portable schema, fake HCS, CI). Keep it up to date as items land.
- Type-check from any OS: `cargo check --target x86_64-pc-windows-msvc --all-features`. Schema tests run anywhere: `cargo test`.
- Schema JSON field names follow Microsoft's schema reference exactly (PascalCase via `#[serde(rename = ...)]`). Cite the schema version a field was added in a doc comment.
- Don't add new cargo features per Windows release; new schema fields are `Option` and gated at runtime by schema version (see the plan).
