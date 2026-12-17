---
feature: no-profile-notice
status: archived
archive-after:
touches:
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.5.0
---

# PRD — No-Profile Notice

Issue #102, ADR 0006 decision 2.

## Problem

Without an active Agent Profile, `wasmcp serve` exposes every installed tool. ADR 0006 keeps this default but requires that it is visible at runtime. Neither the server nor `wasmcp doctor` says so in v0.4.0.

## Goal

Operators see at startup and in `wasmcp doctor` whether a profile limits the tools.

## Non-Goals

- The behaviour without a profile does not change.
- `policy.fallback = "deny"` (ADR 0006 decision 4) stays planned for v1.0.

## Acceptance Criteria

- `AC-1`: `wasmcp serve` without an active profile emits exactly one `INFO` event `policy.no_profile` that names the highest reachable access level.
- `AC-2`: `wasmcp serve` with an active profile does not emit the event.
- `AC-3`: `wasmcp doctor` reports "no profile active" with the highest access level of the installed tools, or the name of the default profile and where it is set.
- `AC-4`: `wasmcp doctor` fails when the default profile does not exist, as `wasmcp serve` does.
- `AC-5`: The documentation describes the event and the doctor line; all quality and SDD gates pass.
