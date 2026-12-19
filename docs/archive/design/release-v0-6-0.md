---
feature: release-v0-6-0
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
release: v0.6.0
---

# Tech Spec — Release v0.6.0

Implements `docs/prd/release-v0-6-0.md`. No new dependency, no architectural change, no ADR needed.

## 1. Release content

- `[workspace.package] version` and the internal dependency versions are `0.6.0`; the root and component lockfiles follow.
- The version is a minor one with behaviour changes: tools of other servers count as `mutating` unless the operator trusts them (ADR 0017), unknown keys in server tables stop the start, and `a2a_send_message` needs the level of the skill. The tool ABI and the WIT contracts do not change; installed components keep running without a reinstall.
- `sdd archive -release v0.6.0` moves `call-ownership`, `mcp-modern-stdio`, `mcp-modern-http`, `mcp-modern-clients`, `remote-access-levels`, `a2a-send-message-level`, `parallel-spawn-hang`, `stdio-write-timeout` and `tools-list-pagination` to `docs/archive/`.

## 2. Consistency test — AC-1, AC-3

`crates/wasmcp-mcp/tests/release_consistency_test.rs` keeps its checks of changelog, arc42, README, lockfiles and archive; its tests also name the acceptance criteria of this release. AC-2 is checked in review.

## 3. Archiving this feature

The pre-merge gate needs an active PRD and tech spec on the release branch. These files are therefore archived with the next release.
