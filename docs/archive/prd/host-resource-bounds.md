---
feature: host-resource-bounds
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - docs/adr/0011-host-resource-bounds.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Host Resource Bounds for Stores and Bridged Frames

## Problem

Requirements §10.3 says that neither an agent nor a remote peer can exhaust host memory. Today that is not true:

- **Stores without a limit:** pending approvals, scoped sessions, MCP HTTP sessions, A2A gateway tasks, the A2A client task tracker and the shadow recorder. None of them has an entry limit.
- **Stores that never expire anything:** MCP HTTP sessions and A2A tasks.
- **Expiry only on access:** approvals and scoped sessions expire only when someone touches them.
- **Frames without a limit:** legacy STDIO lines, remote MCP and A2A response bodies, and the host's own STDIO transport are read without a length limit.

This is risk 1 in arc42 §11.

## Goal

Implement ADR 0011:

- every store is bounded, refuses new entries when full and never evicts silently;
- expired entries are swept periodically;
- every frame read from a bridged peer or from the STDIO transport is length-limited;
- the limits are set by the host in `[limits]` of `~/.wasmcp/config.toml`.

## Scope

- A `HostLimits` configuration with defaults and validation.
- Entry limits and sweeping for `ApprovalStore`, `SessionStore`, the MCP HTTP session map, the A2A gateway task map and `A2aTaskTracker`.
- A ring buffer for `ShadowRecorder`.
- Idle expiry for MCP HTTP sessions and retention for A2A tasks.
- One periodic sweeper in `wasmcp serve`.
- A frame limit for legacy STDIO stdout and stderr, remote MCP and A2A response bodies, and the host STDIO transport.
- The telemetry event `resource.limit_reached`.

## Non-Goals

- HTTP request body limits for the MCP, A2A and Admin frontends. They have existed since PR #61; this feature only adds regression tests.
- The size of outbound request bodies from guests, audit log rotation and telemetry buffers (v1.0 checklist §2).
- Per-agent quotas or fairness between agents.
- Any WIT change or new dependency.

## Acceptance Criteria

- `AC-1`: Approval store: when it already holds `max_pending_approvals` live approvals, a new approval-bound call fails with a retryable `ResourceLimitError` that names the store and its limit, and every existing approval can still be confirmed and redeemed. Expired approvals do not count toward the limit, and a sweep removes them and emits `approval.expired` for each.
- `AC-2`: Session stores: the Admin API refuses `POST /sessions` with `503` and `ResourceLimitError` once `max_scoped_sessions` live sessions exist, and a sweep removes expired and revoked sessions. MCP Streamable HTTP refuses `initialize` with `503` and `ResourceLimitError` once `max_mcp_http_sessions` sessions exist. An MCP HTTP session idle longer than `mcp_http_session_idle_secs`, with no SSE stream open, is removed by a sweep and then answers `404` with `SessionError`.
- `AC-3`: A2A task stores: the A2A gateway refuses a new task with a JSON-RPC error carrying `ResourceLimitError` once `max_a2a_tasks` tasks are held. `a2a_send_message` is refused with a retryable `ResourceLimitError`, without contacting the peer, once the client tracker is full. Terminal tasks are removed after `a2a_terminal_task_retention_secs`, and tasks in any other state after `a2a_active_task_retention_secs`.
- `AC-4`: Shadow recorder: it keeps at most `max_shadow_records` records (the newest ones), counts the records it dropped, and emits `resource.limit_reached` on the first drop.
- `AC-5`: Frame limits: a legacy STDIO stdout line longer than `max_frame_bytes` terminates that bridge, pending and later calls to it fail with a structured, non-retryable error, and the host keeps serving other tools. An oversized stderr line is truncated in the log. A remote MCP or A2A response body longer than `max_frame_bytes` fails that call with a structured, non-retryable error. A host STDIO line longer than `max_frame_bytes` is answered with JSON-RPC `-32700`, and the next line is served normally. Each case emits `resource.limit_reached`.
- `AC-6`: Configuration and request bodies: `[limits]` in `~/.wasmcp/config.toml` accepts the keys of ADR 0011 decision 5; unknown keys, zero and out-of-range values are rejected with a message naming the key, and missing keys take the defaults. Request bodies over 1 MiB are refused with `413` by the MCP, A2A and Admin frontends.
- `AC-7`: Documentation and gates: ADR 0011 is accepted; requirements §10.3, arc42 (§8, §11), README and CHANGELOG (`### Security`) describe the limits; all quality and SDD gates pass.
