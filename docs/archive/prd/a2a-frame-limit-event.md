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

# PRD — A2A Frame Limits From the Structured Error

## Problem

At discovery, `wasmcp` reported an A2A agent that was skipped because a response exceeded `limits.max_frame_bytes` by searching the error text for `max_frame_bytes`. The error text can hold text of the agent, such as the body of an HTTP 500 answer to `GET /.well-known/agent-card.json`. An agent that sends `max_frame_bytes` in such a body makes `wasmcp` emit a false `resource.limit_reached` warning. Remote MCP servers and Legacy STDIO bridges already report from the structured error (ADR 0018); A2A is the last path that reads the text.

## Goal

`resource.limit_reached` for an A2A agent at discovery comes only from what the host measured, never from text the agent controls.

## Non-goals

- The limits themselves (ADR 0011) do not change.
- Remote MCP servers, Legacy STDIO bridges and A2A calls after discovery do not change.

## Acceptance criteria

- **AC-1:** An A2A agent whose response exceeds `max_frame_bytes` at discovery is skipped, and `resource.limit_reached` names the agent and the limit.
- **AC-2:** An A2A agent that sends `max_frame_bytes` in an error body is skipped with the discovery warning only; no `resource.limit_reached` is emitted.
- **AC-3:** `report_discovery_frame_limit` and its text search are removed.
