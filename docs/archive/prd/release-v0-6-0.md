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

# PRD — Release v0.6.0

## Problem

Since v0.5.1 the migration to MCP `2026-07-28` (ADR 0016), the access levels of tools of other servers (ADR 0017), the STDIO write timeout, the tool-list pages (ADR 0018) and the security update of `wasmtime` to 51.0.2 are merged, but version, changelog, README, architecture documentation and component lockfiles still describe v0.5.1. The features finished since v0.5.0 are not archived.

## Goal

The repository describes one consistent release v0.6.0.

## Non-goals

- Production code, WIT contracts, component versions and manifests do not change.
- The tag, the GitHub release and the SBOM are created after the merge by the owner.

## Acceptance criteria

- **AC-1:** The workspace version, the release status in `README.md`, the changelog section, the `release:` field of `docs/arc42.md` and the component lockfiles name 0.6.0; the release consistency test passes.
- **AC-2:** The changelog section 0.6.0 names the behaviour changes an operator must know before updating.
- **AC-3:** The features finished since v0.5.0 are archived and name their release.
