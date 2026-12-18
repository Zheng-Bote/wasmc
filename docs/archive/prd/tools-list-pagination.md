---
feature: tools-list-pagination
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — Read All Pages of tools/list from Other MCP Servers

Issue #119. Decision: ADR 0018.

## Problem

A remote MCP server (`[remote_mcp.*]`) or Legacy STDIO bridge (`[legacy_stdio.*]`) may split its tool list into pages. `wasmcp` reads only the first page and ignores `nextCursor`. All tools on later pages are missing, without an error or a message in the telemetry. This concerns MCP `2025-11-25` and `2026-07-28`.

## Goal

Both connections read all pages of `tools/list` at startup, bounded because the server is not trusted.

## Non-Goals

- Sending our own tool list to clients in pages.
- Reading the tool list again while `wasmcp` runs.

## Acceptance Criteria

- `AC-1`: With a server that answers in several pages, the tools of all pages are in the catalog, over HTTP and STDIO and in both protocol versions.
- `AC-2`: The cursor is sent back unchanged. An empty string is a valid cursor; only a missing or `null` `nextCursor` ends the list.
- `AC-3`: A cursor that repeats, too many pages or too many tools end the reading. The telemetry names the server and the limit.
- `AC-4`: All pages together have to arrive within `discovery_timeout_ms`.
- `AC-5`: Access level limits, profiles, name collisions and the check of `x-mcp-header` apply to tools of every page.
- `AC-6`: Requirements, arc42 and changelog describe the behaviour; all quality and SDD gates pass.
