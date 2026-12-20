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

# PRD — Release v0.7.0

## Problem

Since v0.6.0 the fixes for faked limit events (#133, #136), the refusal of unknown keys in `config.toml`, profiles, topologies and `trusted_keys.toml` (#142) and the documentation refresh (#138, #140, #143, #145, #147) are merged, but version, changelog, README, architecture documentation and component lockfiles still describe v0.6.0. The features finished since v0.6.0 are not archived. Issue #151.

## Goal

The repository describes one consistent release v0.7.0.

## Non-goals

- Production code, WIT contracts, component versions and manifests do not change.
- The tag, the GitHub release and the SBOM are created after the merge by OpenCode, on the owner's go.

## Acceptance criteria

- **AC-1:** The workspace version, the release status in `README.md`, the changelog section, the `release:` field of `docs/arc42.md` and the component lockfiles name 0.7.0; the release consistency test passes.
- **AC-2:** The changelog section 0.7.0 names the behaviour changes an operator must know before updating.
- **AC-3:** The features finished since v0.6.0 are archived and name their release.
