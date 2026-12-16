---
feature: hitl-two-sided-decisions
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-cli/**
  - Cargo.lock
  - docs/adr/0008-local-approval-channel.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Two-Sided HITL Decisions and Fail-Closed Approval Challenges

## Problem

The HITL approval store (`crates/wasmcp-policy/src/hitl.rs`) has four gaps against requirements §10.2 layer 5:

- If the OS CSPRNG fails, the error is ignored and a challenge with an all-zero nonce is issued.
- If the store lock is poisoned, `issue` returns a challenge that was never stored.
- An operator can only confirm. There is no reject, so a pending destructive call can only be left to expire, and rejection and expiry are not recorded as separate outcomes.
- The Admin API offers only `POST /approvals/{id}/confirm`. The documented `GET /approvals` and `POST /approvals/{id}/reject` endpoints do not exist, so an operator cannot even see what is pending.

The out-of-band channel for STDIO deployments (`wasmcp approvals` over a Unix socket) is decided in ADR 0008. It follows in a separate PR once that ADR is accepted.

## Goal

Approval challenges fail closed, and decisions are two-sided: confirm, reject, or expire. Each decision is a distinct, observable outcome. Operators can list, confirm and reject through the Admin API.

## Scope

- `ApprovalStore::issue` returns `Result`. It fails closed when the CSPRNG or the lock fails, and uses a 256-bit nonce.
- Approval states are Pending, Confirmed and Rejected. Operations: `list`, `confirm` and `reject`. Expiry is detected on every access.
- A rejected challenge is consumed on the agent's next call, which gets a non-retryable `PermissionError` that says the operator rejected it.
- Telemetry events `approval.confirmed`, `approval.rejected` and `approval.expired` are emitted by the store, so every channel (Admin API now, the IPC endpoint later) reports them the same way.
- Admin API `GET /approvals` and `POST /approvals/{id}/reject`.
- ADR 0008 for the local IPC channel (accepted by the owner on 2026-12-13).

## Non-Goals

- Unix socket and `wasmcp approvals` CLI (follow-up PR after ADR 0008 is accepted).
- Store size limits and periodic sweeping (§10.3, step 5).

## Acceptance Criteria

- `AC-1`: When the CSPRNG fails, `issue` returns an error, nothing is stored, and the dispatcher refuses the call (fail closed). Every nonce is 32 random bytes, and two challenges for identical input differ.
- `AC-2`: `reject(id)` on a pending or confirmed challenge marks it rejected. The agent's next call with that `approval_id` fails with a non-retryable `PermissionError` whose message says the operator rejected it, and the challenge is then gone, so a further call reports it as unknown. Confirming a rejected challenge fails.
- `AC-3`: An expired challenge is reported as expired on confirm, reject or verify, and then removed. Expiry, rejection and confirmation each emit their own telemetry event (`approval.expired`, `approval.rejected`, `approval.confirmed`) carrying the tool and the `approval_id`.
- `AC-4`: `list()` returns the non-expired challenges with their state. The Admin API serves `GET /approvals` and `POST /approvals/{id}/reject` behind the existing Origin and Bearer checks.
- `AC-5`: No MCP or A2A request can confirm or reject an approval. The tools exposed to agents contain no approval operation.
- `AC-6`: requirements §7.1 and §10.2, arc42, README and CHANGELOG are updated, ADR 0008 is added (accepted), and all quality and SDD gates pass.
