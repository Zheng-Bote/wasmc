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

# PRD — Release v0.8.0

## Problem

Since v0.7.0 component manifests refuse unknown keys in every table, also when an installed component is loaded, and manifest parse errors no longer echo values (#150, ADR 0019). Version, changelog, README, architecture documentation and component lockfiles still describe v0.7.0. The features finished since v0.6.0 that are not archived yet (`release-v0-7-0`, `manifest-strictness`) are still active. Issue #154.

## Goal

The repository describes one consistent release v0.8.0.

## Non-goals

- Production code, WIT contracts, component versions and manifests do not change.
- The tag, the GitHub release and the SBOM are created after the merge by OpenCode, on the owner's go.

## Acceptance criteria

- **AC-1:** The workspace version, the release status in `README.md`, the changelog section, the `release:` field of `docs/arc42.md` and the component lockfiles name 0.8.0; the release consistency test passes.
- **AC-2:** The changelog section 0.8.0 names the behaviour change an operator must know before updating: component manifests refuse unknown keys, also for installed components, and `wasmcp doctor` names the affected component.
- **AC-3:** `release-v0-7-0` and `manifest-strictness` are archived and name their release.
