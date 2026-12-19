---
feature: guest-frame-limit-event
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/tests/fixtures/**
  - docs/requirements.md
  - docs/arc42.md
  - CHANGELOG.md
release: v0.7.0
---

# PRD — Frame Limits Only for Remote Peers

## Problem

After a tool call, the dispatcher emitted `resource.limit_reached` for every error with code `FRAME_TOO_LARGE`, unless the tool came from a Legacy STDIO bridge. For local Wasm components and local agents, the runtime passes the error code of the guest through unchanged. A component that returns `FRAME_TOO_LARGE` therefore made `wasmcp` emit a false warning with the value of `max_frame_bytes`. Found in the review of #133.

## Goal

`resource.limit_reached` after a call comes only from a frame limit the host measured.

## Non-goals

- The limits (ADR 0011), the error a client receives and Legacy STDIO bridges do not change.

## Acceptance criteria

- **AC-1:** A remote MCP or A2A response larger than `max_frame_bytes` during a call still fails the call with `FRAME_TOO_LARGE` and emits `resource.limit_reached`.
- **AC-2:** A local Wasm component or local agent that returns an error with code `FRAME_TOO_LARGE` gets its error passed to the client, and no `resource.limit_reached` is emitted.
