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

# PRD — Release v0.4.0

## Problem

The features of v0.4 are merged, but version, changelog, architecture documentation and lockfiles still describe v0.3.1. These places are changed by hand for every release and can disagree without anyone noticing. The finished specs must move to the archive, and the documentation tests that read them must follow.

## Goal

The repository describes one consistent release v0.4.0, and a test reports when version, changelog, architecture documentation and component lockfiles disagree.

## Non-goals

- Production code, WIT contracts, component versions and manifests do not change.
- The tag, the GitHub release and the SBOM are created after the merge by the owner.
- The visibility part of ADR 0006 (decision 2) is not implemented here; the changelog names the gap.

## Acceptance criteria

- **AC-1:** `CHANGELOG.md` has a dated section for the workspace version.
- **AC-2:** The `release:` field of `docs/arc42.md` names the workspace version.
- **AC-3:** Every component lockfile that contains `wasmcp-sdk` or `wasmcp-sdk-macros` pins it to the workspace version.
- **AC-4:** Every archived PRD, tech spec and plan is marked `archived` and names its release.
