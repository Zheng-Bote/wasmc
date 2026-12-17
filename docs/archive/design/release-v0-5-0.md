---
feature: release-v0-5-0
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - components/**
  - crates/wasmcp-mcp/tests/**
  - docs/**
  - README.md
  - CHANGELOG.md
release: v0.5.1
---

# Tech Spec — Release v0.5.0

Implements `docs/prd/release-v0-5-0.md`. No new dependency, no architectural change, no ADR needed.

## 1. Release content

- `[workspace.package] version` and the internal dependency versions are `0.5.0`; the root and component lockfiles follow.
- The version is a minor one with a breaking change: the HTTP `agy-connect` is removed (ADR 0014).
- `sdd archive -release v0.5.0` moves `agy-cli-connect`, `no-profile-notice` and `release-v0-4-0` to `docs/archive/`.

## 2. Consistency test — AC-1, AC-2, AC-3

`crates/wasmcp-mcp/tests/release_consistency_test.rs` also compares the `Release status` line of the README with `CARGO_PKG_VERSION`. The checks of `release-v0-4-0` stay and cover changelog, arc42, lockfiles and archive.

## 3. Archiving this feature

The pre-merge gate needs an active PRD and tech spec on the release branch. These files are therefore archived with the next release.
