---
feature: release-v0-7-0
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
release: v0.7.0
---

# Tech Spec — Release v0.7.0

Implements `docs/prd/release-v0-7-0.md`. No new dependency, no architectural change, no ADR needed.

## 1. Release content

- `[workspace.package] version` and the internal dependency versions are `0.7.0`; the root and component lockfiles follow.
- Minor version with a breaking change: unknown keys at the top level of `config.toml`, in profiles, topologies and `trusted_keys.toml` stop the commands that read them (#142), and `trusted_keys.toml` is checked by `wasmcp doctor` and before `wasmcp serve` starts. Limit events come only from limits the host measured (#133, #136). README content moved to `docs/` (tutorial, how-to guides, reference, explanation). The tool ABI and the WIT contracts do not change; installed components keep running without a reinstall.
- `sdd archive` moves `a2a-frame-limit-event`, `guest-frame-limit-event`, `docs-slim-readme` and `config-strictness` with `release: v0.7.0`, and `release-v0-6-0` with `release: v0.6.0`, to `docs/archive/`.
- `docs/how-to/upgrade.md` turns its "Unreleased" section into "v0.7.0"; `docs/roadmap.md` lists v0.7.0 under Done.

## 2. Consistency test — AC-1, AC-3

`crates/wasmcp-mcp/tests/release_consistency_test.rs` keeps its checks of changelog, arc42, README, lockfiles and archive; its tests also name the acceptance criteria of this release. A new test checks AC-2: the changelog section `[0.7.0]` contains a Breaking entry that says unknown keys are refused, and names `trusted_keys.toml`.

## 3. Archiving this feature

The pre-merge gate needs an active PRD and tech spec on the release branch. These files are therefore archived with the next release.
