# ADR 0002: Develop together, release together

- Status: Accepted (2026-12-11)
- Applies to: winerror-rs, winutils-rs, hcs-rs, virtdisk-rs, vmsavedstatedump_rs

## Context

The refresh changes every crate at once, and the crates depend on each other (winerror-rs under all of them, winutils-rs under hcs-rs and virtdisk-rs). We want fast local iteration across all of them, and one coordinated crates.io release once everything is validated. Each repository must stay independent in public: a user cloning hcs-rs should get a normal, self-contained crate.

## Decision

- **Version-only dependencies.** Crate repos depend on each other by crates.io version only. No `path` or `git` dependencies are ever committed to a crate repo.
- **Private family workspace.** A private, never-published repository (`rafawo/hcs-rs-family`) holds a root `Cargo.toml` workspace whose `[patch.crates-io]` points each crate at a local clone under `crates/`. A clone script (`scripts/clone.sh`) fetches the repos; there are no git submodules.
- **Shared branch.** Each crate repo has a `refresh` branch. Work lands there through PRs and merges to the default branch only at release time.
- **Per-repo CI.** A crate's CI tests against unpublished siblings by adding `--config patch.crates-io.<crate>.git=…` and `.branch=refresh` on the cargo command line. Once the siblings are published, the flags are dropped.
- **Release.** `scripts/release.sh` runs `cargo publish -p <crate>` for each crate in dependency order (`scripts/repos.txt`), dry run by default. The owner runs the real publish.

## Alternatives rejected

- **Submodules.** They tie the public repos to a parent and make clones awkward for contributors.
- **`version` + `path` dependencies in each repo.** Publishing works, but a repo no longer builds on its own without its siblings checked out next to it.
- **`cargo publish --workspace`.** It ignores `[patch.crates-io]` while verifying, so it fails for crates whose new dependency versions are not on crates.io yet. Publishing one crate at a time in order avoids this.

## Consequences

- Each repo builds alone against crates.io, but during the refresh its CI needs the patch flags.
- The release is a fixed sequence; a failure part-way leaves earlier crates published. The release script skips versions already on crates.io, so it can be re-run.
