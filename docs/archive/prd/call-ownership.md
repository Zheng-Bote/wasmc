---
feature: call-ownership
status: archived
archive-after:
touches:
  - crates/wasmcp-mcp/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/**
  - docs/requirements.md
  - docs/arc42.md
  - docs/adr/0016-mcp-2026-07-28-dual-era.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — Call Ownership

Issue #68, step 1 of ADR 0016 (decisions 4 and 6).

## Problem

Running calls are stored under the JSON-RPC request id alone, and most clients start counting at `1`. With several HTTP clients on one `wasmcp serve`:

- A cancellation from one client can stop the call of another client, and the client's own call keeps running.
- Other MCP servers receive the same request id for calls of different clients.
- A call keeps running, or leaves its entry behind, when its client disconnects.
- A client with a scoped session token can name the session of another token.

On STDIO, a cancellation that directly follows the call is lost.

## Goal

A running call belongs to the client that started it, and ends when that client cancels it or disconnects.

## Non-Goals

- The protocol version `2026-07-28` itself (steps 2 to 4 of ADR 0016).
- Access rules between A2A clients: `tasks/get`, `tasks/list` and `tasks/cancel` behave as before.
- The `session_id` argument of the `memory` tools: a session is a namespace, not a credential.

## Acceptance Criteria

- `AC-1`: `notifications/cancelled` reaches only calls of the same STDIO connection or the same HTTP session, also when request ids are equal. Over HTTP without a session it has no effect.
- `AC-2`: Other MCP servers and A2A agents receive a request id that is unique per call.
- `AC-3`: When an HTTP client disconnects, its running call is cancelled and its entry removed, with and without an SSE response.
- `AC-4`: With a scoped session token, a different `_meta.session_id` is refused with `-32602` and the tool does not run; the `Mcp-Session-Id` of another token is answered with `404` for `POST`, `GET` and `DELETE`.
- `AC-5`: On STDIO, a cancellation directly after the call is not lost.
- `AC-6`: Requirements, arc42 and changelog describe the behaviour; all quality and SDD gates pass.
