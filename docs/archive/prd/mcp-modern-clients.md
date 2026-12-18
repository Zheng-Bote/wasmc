---
feature: mcp-modern-clients
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — MCP 2026-07-28 to Other MCP Servers

Issue #68, step 4 of ADR 0016 (decision 9).

## Problem

`wasmcp` speaks MCP `2026-07-28` to its clients, but only versions up to `2025-11-25` to remote MCP servers (`[remote_mcp.*]`) and Legacy STDIO bridges (`[legacy_stdio.*]`). A server that supports only `2026-07-28` cannot be connected.

## Goal

Both connections detect the version of the server on their own. Servers that work today keep working without a configuration change.

## Non-Goals

- Answering questions of a server (MRTR `input_required`); approvals stay out-of-band (ADR 0016 decision 5).
- Subscriptions, and detecting a changed tool list or a changed protocol version while `wasmcp` runs.
- Further pages of `tools/list` (`nextCursor`); as today, only the first page is read.
- The deprecated HTTP+SSE transport and A2A.

## Acceptance Criteria

- `AC-1`: With a modern HTTP server, discovery and calls work without `initialize` and without a session. Every request carries version, client info and client capabilities in `_meta`, and the headers `MCP-Protocol-Version`, `Mcp-Method` and, for calls, `Mcp-Name`.
- `AC-2`: A legacy HTTP server is used with `initialize` as before, whether it answers the first request with an error, an empty body or not at all. A server that answers with a modern error is never asked with `initialize`, unless it names a legacy version as supported.
- `AC-3`: Arguments that the input schema marks with `x-mcp-header` are sent as `Mcp-Param-*` headers, encoded as the specification demands. Absent and `null` arguments have no header.
- `AC-4`: A tool of a modern HTTP server with an invalid `x-mcp-header` annotation is left out with a warning in the telemetry; the other tools stay available.
- `AC-5`: A STDIO server is asked with `server/discover` first. It is used with `initialize` if it answers with another error, stays silent or exits.
- `AC-6`: Cancelling a call closes the HTTP request to a modern server and sends no notification; over STDIO, `notifications/cancelled` is sent.
- `AC-7`: A result that is not `complete` is an error and never reaches the agent as a result. A JSON-RPC error of a modern server is reported as such, also with HTTP 400 or 404.
- `AC-8`: Requirements, arc42, README and changelog describe the behaviour; all quality and SDD gates pass.
