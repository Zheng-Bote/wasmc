---
feature: dry-run-hitl-waiver
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - docs/adr/0010-host-enforced-dry-runs.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Host-Enforced Dry Runs Instead of a Self-Declared HITL Waiver

## Problem

Issue #69: the dispatcher skips the HITL approval of a destructive or `requires_approval` tool when the call is a dry run and the tool claims `supports_dry_run`. For local Wasm components the claim comes from the untrusted component, and the host only passes the flag on. A component that claims dry-run support and ignores the flag runs a destructive call silently, and the agent decides when `dry_run` is set. In addition, an approval challenge does not record whether it was raised for a dry run, so a confirmation meant for a preview also authorizes the real call.

## Goal

A dry run skips the approval only when the host enforces it, as decided in ADR 0010. Dry-run previews of destructive local tools keep working without an approval, because the host runs them with read-only, offline capabilities. Approvals are bound to the execution mode.

## Scope

- Dispatcher step 7: the waiver depends on the tool's backend (ADR 0010 decision 1), not on `supports_dry_run`.
- Runtime: a dry-run invocation of a local tool or agent component gets read-only filesystem preopens (including `/state`), no outbound network (`wasmcp:http` and WASI sockets), and read-only SQLite and PostgreSQL aliases.
- `ApprovalChallenge` gains `dry_run`, `verify_and_consume` checks it, and the Admin API, the local approval channel and `wasmcp approvals list` show it.

## Non-Goals

- No change to the approval mechanics of ADR 0008 and ADR 0009 beyond the mode binding.
- No dry-run implementation inside individual components, and no WIT change.
- Remote MCP and legacy STDIO servers keep their behavior: a dry run of one of their approval-bound tools still needs an approval. Whether `dry_run` should be refused for backends that cannot honor it is a separate question.

## Acceptance Criteria

- `AC-1`: A `dry_run` call to a destructive remote MCP or legacy STDIO tool returns `ApprovalRequiredError`, as a non-dry-run call does, whatever the tool's `supports_dry_run` says. Waiver decisions are made by one host function that is tested per backend.
- `AC-2`: A dry run of a remote A2A skill, of `a2a_send_message` or of `a2a_cancel_task` is answered without an approval and without contacting the peer.
- `AC-3`: A local component that ignores the `dry_run` flag cannot change anything in a dry run: a filesystem write, a `/state` write, an outbound HTTP request, a SQLite `execute` and a PostgreSQL mutation are refused by the host, and the workspace, state and database are unchanged.
- `AC-4`: Existing dry-run previews of destructive and mutating local tools (`execute`, `write_file`, the Ollama, OpenRouter, agent-connector and PostgreSQL write tools) still succeed without an approval.
- `AC-5`: An approval challenge records `dry_run`. An `approval_id` confirmed for a dry run is refused for the real call and the reverse, and it stays unconsumed. `wasmcp approvals list` (table and `--json`), the local channel and the Admin API show the mode.
- `AC-6`: ADR 0010 is added and accepted; requirements §10.2, arc42, README and CHANGELOG (`### Security`) describe host-enforced dry runs and mode-bound approvals, and all quality and SDD gates pass.
