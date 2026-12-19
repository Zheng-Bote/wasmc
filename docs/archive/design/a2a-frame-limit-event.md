---
feature: a2a-frame-limit-event
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.7.0
---

# Tech Spec — A2A Frame Limits From the Structured Error

Implements `docs/prd/a2a-frame-limit-event.md` within ADR 0011 decision 4. No new dependency, no WIT change, no ADR needed.

## 1. A2A client

`A2aClient` gets the field `limit_hit: Mutex<Option<(&'static str, usize)>>` and the public method `limit_hit()`, as `RemoteMcpClient` has (ADR 0018). `discover()` clears it first; when reading the Agent Card body fails with `A2aErrorKind::FrameTooLarge`, it records `("max_frame_bytes", max_frame_bytes)`. Calls after discovery do not touch it; their frame errors already become `FRAME_TOO_LARGE` from the error kind.

## 2. Dispatcher

The A2A discovery task in `lib.rs` emits `resource.limit_reached` with source `a2a:<name>` from `client.limit_hit()` when discovery fails, as the remote MCP task does. `report_discovery_frame_limit`, which searched the reason for `max_frame_bytes`, is removed; no caller is left. The peer is skipped with `a2a_discovery_skipped` as before.

## 3. Tests

In `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs`:

- The existing test of an oversized Agent Card still sees one `resource.limit_reached` for `a2a:peer` (AC-1).
- A peer that answers the Agent Card with HTTP 500 and a body that names `max_frame_bytes` is skipped with `a2a_discovery_skipped` and gives no `resource.limit_reached` (AC-2, AC-3).
- The client names the limit after an oversized discovery and none after the HTTP 500 (AC-1).
