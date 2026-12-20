---
feature: release-v0-8-0
status: active
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - components/**
  - crates/wasmcp-mcp/tests/**
  - docs/**
  - README.md
  - CHANGELOG.md
---

# Tech Spec — Release v0.8.0

Implements `docs/prd/release-v0-8-0.md`. No new dependency, no architectural change, no ADR needed (the behaviour change is decided in ADR 0019).

## 1. Release content

- `[workspace.package] version` and the internal dependency versions are `0.8.0`; the root and component lockfiles follow.
- Minor version with a breaking change: component manifests refuse unknown keys in every table at `install`, `validate`, `sign` and when an installed component is loaded; an installed component with such a key stops `serve`, `call`, `list`, `info` and `doctor` until it is reinstalled with a corrected manifest or removed (#150, ADR 0019). Manifest parse errors report the line and key names, never values, and `install`, `validate` and `sign` name the manifest file. The tool ABI and the WIT contracts do not change; built-in components keep running without a reinstall.
- `sdd archive` moves `manifest-strictness` with `release: v0.8.0` and `release-v0-7-0` with `release: v0.7.0` to `docs/archive/`.
- `docs/how-to/upgrade.md` turns its "Unreleased" section into "v0.8.0"; `docs/roadmap.md` lists v0.8.0 under Done.

## 2. Consistency test — AC-1, AC-2, AC-3

`crates/wasmcp-mcp/tests/release_consistency_test.rs` keeps its checks of changelog, arc42, README, lockfiles and archive; its tests also name the acceptance criteria of this release. A new test checks AC-2: the changelog section `[0.8.0]` contains a Breaking entry with "component manifests refuse unknown keys" and names `wasmcp doctor`.

## 3. Archiving this feature

The pre-merge gate needs an active PRD and tech spec on the release branch. These files are therefore archived with the next release.
