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

# Tech Spec — Call Ownership

Implements `docs/prd/call-ownership.md` and ADR 0016 decisions 4 and 6. No new dependency, no new ADR.

## 1. Who stores running calls — AC-1, AC-5

The dispatcher no longer keeps a map of running calls, and `Dispatcher::cancel_request` is removed. `Dispatcher::invoke_with_cancel(request, cancel)` takes the `CancellationHandle` from the caller; `invoke` stays for callers that never cancel.

`RunningCalls` (`crates/wasmcp-mcp/src/calls.rs`) holds the calls of one owner under a key that it makes itself. The owners are the STDIO connection (one `serve` run), the `HttpSession` and the A2A gateway (by task id). A request id of another owner cannot be found, so no check can be forgotten. An entry lives as long as its guard, so it is also removed when a call is dropped. If one client reuses an id for two running calls, a cancellation reaches both.

STDIO registers the call in the read loop, before it reads the next frame. `CancellationHandle::cancelled` creates its waiter before it checks the flag; otherwise a signal between check and wait would be lost.

## 2. Request ids to other servers — AC-2

Remote MCP and A2A requests use the random `span_id` of the call as request id. The id of our client stays in telemetry as `correlation_id`. The Legacy STDIO bridge already counts its own ids.

## 3. Disconnect — AC-3

The HTTP call runs in its own task. The response, or the SSE stream, holds a guard that cancels the call when it is dropped. The task therefore survives the disconnect for as long as it needs to send the cancellation to the other server, write telemetry and release the circuit breaker. If the task fails unexpectedly, the client gets `-32603`.

Calls of the A2A gateway do not end on disconnect: an A2A task outlives its connection.

## 4. Session of a scoped token — AC-4

With a validated scoped token, its session is always used. `_meta.session_id` may repeat it; another value is refused with `-32602`. An `Mcp-Session-Id` that is not the session of the token is answered like an unknown session (`404`); otherwise a client could still cancel the calls of another token or end its session. Without a scoped token the order stays: `_meta.session_id`, then the session of the transport.

## 5. Documentation — AC-6

Requirements §7.1, arc42 §8 and §9, and the changelog.
