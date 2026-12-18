---
feature: stdio-write-timeout
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/arc42.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — Time Limit for Writes to STDIO Servers

Issue #122.

## Problem

If a Legacy STDIO server (`[legacy_stdio.*]`) stops reading its input, a call can hang forever. `call_tool` writes the request before the time limit starts, and the write blocks once the pipe is full. Neither `call_timeout_ms` nor a cancellation ends the call then. Further calls to the same server wait for the same lock.

After a timeout or a cancellation, `notifications/cancelled` is written without a time limit as well. For remote HTTP servers it is limited to 500 ms.

## Goal

`call_timeout_ms` and cancellation cover the whole call, including the write.

## Non-Goals

- Restarting a server that hangs.

## Acceptance Criteria

- `AC-1`: A call to a server that does not read its input ends after `call_timeout_ms` with a timeout error, also if the request is larger than the pipe buffer.
- `AC-2`: Cancelling such a call ends it at once.
- `AC-3`: Sending `notifications/cancelled` never delays the result by more than 500 ms. It is not sent if the response has already arrived.
- `AC-4`: An interrupted write never leaves half a frame in front of the next request: the bridge is terminated, and later calls fail with a clear error.
- `AC-5`: Changelog and documentation describe the behaviour; all quality and SDD gates pass.
