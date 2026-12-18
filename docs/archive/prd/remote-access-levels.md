---
feature: remote-access-levels
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/tests/**
  - docs/adr/0017-access-levels-of-other-servers.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# PRD — The Operator Decides the Access Level of Tools of Other Servers

Issue #121, ADR 0017.

## Problem

For tools of other servers, `wasmcp` takes the access level from what the server says about itself. A server that marks a deleting tool as read-only passes the read-only kill switch, `max_access_level` and approvals.

## Goal

A server can raise the access level of its tools, never lower it. The operator can trust a server or set single tools.

## Non-Goals

- Detecting what a tool of another server really does.
- Access levels of our own WASM components.
- Approvals for `mutating` tools by default.
- A command that edits these settings.

## Acceptance Criteria

- `AC-1`: Without further configuration, no tool of a remote MCP server, Legacy STDIO bridge or A2A agent is `read_only`. A tool that the server marks as destructive is `destructive`, whatever else it says.
- `AC-2`: With `trust_annotations = true`, the statements of this server count as before.
- `AC-3`: An entry in `access_levels` decides alone, in both directions and regardless of `trust_annotations`.
- `AC-4`: Read-only mode, `max_access_level` of the connection, profiles, approval and the annotations in our `tools/list` use the resulting level.
- `AC-5`: At startup, the telemetry names the tools whose claim to be read-only was not accepted, and the entries in `access_levels` that match no tool. Neither stops the start.
- `AC-6`: Both settings are refused in `.wasmcp.toml`.
- `AC-7`: Requirements, arc42, README and changelog describe the rule and how to restore the old behaviour; all quality and SDD gates pass.
