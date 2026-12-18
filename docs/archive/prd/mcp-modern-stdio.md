---
feature: mcp-modern-stdio
status: archived
archive-after:
touches:
  - crates/wasmcp-mcp/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — MCP 2026-07-28 over STDIO

Issue #68, step 2 of ADR 0016 (decisions 1, 2, 4, 5, 7 and 8 for STDIO).

## Problem

Claude Code and OpenCode ask for MCP `2026-07-28` first. `wasmcp` does not know this version, so both fall back to the older handshake. They work only as long as they keep the fallback.

## Goal

`wasmcp serve` over STDIO speaks `2026-07-28` next to all older versions, without configuration.

## Non-Goals

- Streamable HTTP (step 3) and connections to other MCP servers (step 4).
- Subscriptions (`subscriptions/listen`), MRTR and trace context in `_meta`.
- Shutdown: when STDIN closes, the server still finishes running calls in both eras.

## Acceptance Criteria

- `AC-1`: `server/discover` returns the supported version, the capabilities and the server name and version.
- `AC-2`: The era is decided per request. A modern request without the required `_meta` fields is refused with `-32602`, with an unsupported version with `-32022`, and an unknown or legacy-only method with `-32601`.
- `AC-3`: Both eras work on one connection. Modern results carry `resultType` and `serverInfo`, and `tools/list` also `ttlMs` and `cacheScope`; legacy results do not change.
- `AC-4`: A call that needs approval returns `ApprovalRequiredError` as a complete result; `inputResponses` and `requestState` never count as an approval.
- `AC-5`: After a cancellation, nothing more is sent for a modern request.
- `AC-6`: `notifications/tools/list_changed` is sent only to a client that used `initialize`.
- `AC-7`: Requirements, arc42, README and changelog describe the behaviour; all quality and SDD gates pass.
