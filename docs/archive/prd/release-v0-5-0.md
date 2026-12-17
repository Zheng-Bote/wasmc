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

# PRD — Release v0.5.0

## Problem

The no-profile notice and the operator-configured programs with the CLI `agy-connect` are merged, but version, changelog, README, architecture documentation and lockfiles still describe v0.4.0. The release consistency test does not check the README, so its release status can go stale unnoticed.

## Goal

The repository describes one consistent release v0.5.0, and the consistency test also covers the release status in the README.

## Non-goals

- Production code, WIT contracts, component versions and manifests do not change.
- The tag, the GitHub release and the SBOM are created after the merge by the owner.

## Acceptance criteria

- **AC-1:** The release status in `README.md` names the workspace version.
- **AC-2:** The changelog, the `release:` field of `docs/arc42.md` and the component lockfiles name the workspace version.
- **AC-3:** The features finished since v0.4.0 are archived and name their release.
