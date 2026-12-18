---
feature: mcp-modern-http
status: archived
archive-after:
touches:
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/src/main.rs
  - crates/wasmcp-dispatcher/src/lib.rs
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — MCP 2026-07-28 over Streamable HTTP

Issue #68, step 3 of ADR 0016 (decisions 1 to 7 for HTTP).

## Problem

Over STDIO, `wasmcp` speaks MCP `2026-07-28`. Over Streamable HTTP it does not, so Claude Code and OpenCode fall back to `initialize` and a session.

## Goal

`wasmcp serve --transport http` speaks `2026-07-28` next to all older versions, without configuration.

## Non-Goals

- Connections to other MCP servers (step 4).
- Subscriptions (`subscriptions/listen`), MRTR and trace context in `_meta`.
- Checking or removing invalid `x-mcp-header` annotations in the tool list; the specification gives this duty to the client.

## Acceptance Criteria

- `AC-1`: `server/discover`, `tools/list` and `tools/call` work without `initialize`. `Mcp-Session-Id` is ignored and never returned.
- `AC-2`: `MCP-Protocol-Version`, `Mcp-Method` and, for `tools/call`, `Mcp-Name` must occur once and match the body, also when Base64-encoded. Otherwise the request is refused with HTTP 400 and `-32020`, and no tool runs.
- `AC-3`: Missing `_meta` fields give HTTP 400 and `-32602`, an unsupported version HTTP 400 and `-32022`, an unknown or legacy-only method HTTP 404 and `-32601`. A header with a modern version is enough to make a request modern.
- `AC-4`: `Mcp-Param-*` headers are compared with the arguments that the input schema marks with `x-mcp-header`; a missing or different header gives HTTP 400 and `-32020`.
- `AC-5`: `Origin`, Bearer token and scoped session token are checked before anything else. The session error is `-31002` in modern responses and stays `-32002` in legacy ones. A scoped token fixes the session.
- `AC-6`: With a progress token, a call answers as SSE stream with `X-Accel-Buffering: no`; closing the stream cancels the call.
- `AC-7`: Legacy clients with a session work unchanged next to modern requests.
- `AC-8`: Requirements, arc42, README and changelog describe the behaviour; all quality and SDD gates pass.
