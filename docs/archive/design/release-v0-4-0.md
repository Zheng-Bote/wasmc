---
feature: release-v0-4-0
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - components/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-policy/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - crates/wasmcp-runtime/tests/**
  - docs/**
  - README.md
  - CHANGELOG.md
release: v0.5.0
---

# Tech Spec — Release v0.4.0

Implements `docs/prd/release-v0-4-0.md`. No new dependency, no architectural change, no ADR needed.

## 1. Release content

- `[workspace.package] version` and the internal dependency versions are `0.4.0`; the root and component lockfiles follow.
- `sdd archive -release v0.4.0` moves the 17 finished features to `docs/archive/`. Tests and comments that name these files use the new paths.
- Documentation tests that read the Unreleased section or the `v0.4` wording read the `0.4.0` section and wording.

## 2. Consistency test — AC-1, AC-2, AC-3, AC-4

`crates/wasmcp-mcp/tests/release_consistency_test.rs` compares the files with `CARGO_PKG_VERSION`. It names no fixed version, so it also holds for later releases: a version change without changelog section, arc42 field or refreshed lockfiles fails. It also checks the frontmatter of all archived specs.

## 3. Archiving this feature

The pre-merge gate needs an active PRD and tech spec on the release branch. These files are therefore archived with the next release.
