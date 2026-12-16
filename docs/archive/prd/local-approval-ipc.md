---
feature: local-approval-ipc
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - Cargo.lock
  - docs/adr/0009-approval-socket-permissions-without-umask.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Local Approval Channel (Unix Socket) and `wasmcp approvals` CLI

## Problem

Destructive and `requires_approval` tools return an `ApprovalRequiredError` with an `approval_id` that a human must decide out of band (requirements §10.2 layer 5). Since #67 the decision is two-sided (confirm or reject), but the only channel is the Admin API, which needs `--admin-port` and a Bearer token. The default deployment, an MCP client spawning `wasmcp serve` over STDIO without any network listener, has no way to approve or reject a call. Every destructive call there can only expire.

ADR 0008 (accepted 2026-12-13), refined by ADR 0009, decides the channel: a user-private Unix domain socket per server process and a local CLI. This PRD implements it.

## Goal

An operator can list, confirm and reject pending approvals of every running `wasmcp serve` process on the machine with `wasmcp approvals list | confirm <id> | reject <id>`, without opening a network port. Only the user who owns the registry can use the channel, and nothing the agent can send reaches it.

## Scope

- `wasmcp serve` (all transports, Unix only) creates `<registry>/run/approvals-<pid>.sock`. `run/` is a verified, non-symlink `0700` directory owned by the registry owner, and the socket gets mode `0600`. On orderly shutdown the socket is removed, and stale sockets in `run/` are removed at startup.
- Every connection's peer UID is checked against the registry owner. A foreign peer is closed without a response.
- A line-based JSON protocol, version 1, as in ADR 0008: `list`, `confirm` and `reject`, with machine-readable error codes. Each line is at most 64 KiB, reads time out after 5 s, and concurrent connections are bounded.
- `wasmcp approvals list [--json]`, `confirm <id>` and `reject <id>` fan out to every live socket, merge the results, and exit non-zero when no server accepted the decision.
- Typed decision errors in `ApprovalStore` (unknown, expired, conflict, unavailable), so the CLI can tell "not my approval" from a real refusal.
- WARN telemetry when the endpoint cannot be created or a foreign peer connects.
- ADR 0009 replaces the umask clause of ADR 0008 decision 1 with a verified `0700` `run/` directory, as the owner decided on 2026-12-14. No `libc` and no `unsafe`.

## Non-Goals

- Windows named pipes. On Windows `wasmcp approvals` says to use the Admin API.
- Signal handling (SIGINT/SIGTERM) for graceful shutdown. A socket left behind after a kill is removed at the next start and skipped by the CLI.
- Interactive prompts, and a push notification to the operator.
- The dry-run HITL waiver (#69) and store size limits (§10.3), which are separate steps.

## Acceptance Criteria

- `AC-1`: `serve` creates `run/` as a `0700` directory and the socket with mode `0600`. When `run/` is a symlink, is not a directory, or belongs to another UID, no endpoint is created and a WARN event is emitted, and the server still runs. A `run/` that is more permissive than `0700` and owned by the registry owner is tightened to `0700`.
- `AC-2`: A peer whose UID differs from the registry owner gets no response and its request has no effect. The check is the function the listener uses, tested directly.
- `AC-3`: Over the socket, `list` returns the pending entries with their state, and `confirm` and `reject` change the store exactly as the Admin API does and emit the same telemetry events. Unknown ids, expired ids, conflicts (confirming a rejected id), unknown ops, malformed JSON, an unsupported `v`, and lines over 64 KiB each get `{"ok":false}` with a distinct `code`. A client that sends nothing is disconnected after the read timeout.
- `AC-4`: At startup, sockets in `run/` that refuse connections are removed, and live ones are kept. On orderly shutdown the server removes its own socket.
- `AC-5`: `wasmcp approvals list` shows the entries of every live server with its pid, and `--json` prints them as JSON. `confirm` and `reject` succeed when one server accepts and exit non-zero, with a clear message, when no server is running, when every server reports the id as unknown, or when the owning server refuses. The client skips socket files that are not sockets, belong to another UID, or are more permissive than `0600`.
- `AC-6`: The IPC handler reaches only `ApprovalStore::{list, decide}`. No MCP, A2A or legacy-bridge request reaches the socket or the store's decision operations.
- `AC-7`: ADR 0009 is added and accepted, requirements §7.1 and §10.2, arc42, README and CHANGELOG are updated, and all quality and SDD gates pass.
