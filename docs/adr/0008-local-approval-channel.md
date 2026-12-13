---
status: proposed
date: 2026-12-13
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0003-network-transports-and-authentication.md
---

# ADR 0008 — Local Out-of-Band Approval Channel (Unix Domain Socket)

## Context

Tools tagged `destructive` or `requires_approval` return an `ApprovalRequiredError` with a single-use `approval_id` that a human must confirm out of band (requirements §10.2 layer 5). Today the only way to confirm is the Admin API, which needs `--admin-port` and a Bearer token. The default deployment — an MCP client spawning `wasmcp serve` over STDIO, without any network listener — therefore has no way to approve a call at all, and no way to reject one.

Requirements §10.2 layer 5 asks for an out-of-band channel in every transport: a local CLI `wasmcp approvals list | confirm <id> | reject <id>` that talks to the running server over a user-private IPC endpoint. This is a new control-plane protocol and a security boundary, so it needs a decision.

Constraints:

- The agent's own channel (MCP over STDIO or HTTP, A2A) must never be able to confirm.
- Several `wasmcp serve` processes commonly run at the same time (one per MCP client session), each with its own in-memory approval store.
- No new dependency (`tokio` already provides Unix sockets).

## Decision

1. **Endpoint:** each `wasmcp serve` process listens on `<registry>/run/approvals-<pid>.sock`. `run/` is created with `0700`, the socket with `0600` (bound under a `0077` umask, then `chmod`, so there is no window with looser permissions). The socket is removed on orderly shutdown; at startup, sockets in `run/` that refuse connections (stale, process gone) are removed.
2. **Peer check:** every accepted connection is checked with `peer_cred()`; the peer UID must equal the UID that owns the registry root. Other peers are closed without a response. Together with `0700`/`0600` this is defense in depth against a misconfigured registry root.
3. **Protocol:** one request and one response per connection, each a single line of compact JSON (≤ 64 KiB, 5 s read timeout):
   - `{"op":"list"}` → `{"ok":true,"pending":[{approval_id, tool, agent_profile, canonical_input_json, expires_at_unix, reason, state}]}`
   - `{"op":"confirm","approval_id":"…"}` / `{"op":"reject","approval_id":"…"}` → `{"ok":true}` or `{"ok":false,"error":"…"}`
   - Unknown ops or malformed lines → `{"ok":false,"error":"…"}`; versioned by a `"v":1` field (absent = 1).
4. **CLI:** `wasmcp approvals list` queries every live socket in `run/` and merges the results (each entry names the server pid). `confirm` / `reject` are sent to all live sockets; exactly one server owns an `approval_id`, the others answer "unknown". Exit code non-zero if no server accepted the decision.
5. **Separation:** the IPC handler only calls `ApprovalStore::{list, confirm, reject}`. Nothing in the MCP, A2A or legacy-bridge request paths can reach these operations; this stays tested.
6. **Platforms:** Unix only. On Windows the endpoint is not created and `wasmcp approvals` reports that the Admin API must be used (named pipe in a later ADR).

## Consequences

- **Positive:** HITL works in the default STDIO deployment without opening a network port; decisions are two-sided in every transport; the trust boundary is the user account, the same as for `~/.wasmcp/`.
- **Negative / Trade-offs:** another long-lived task per server; stale socket files after a crash (cleaned up at the next start); the CLI fans out to all running servers. Any process running as the same user can approve — the same trust level as editing `~/.wasmcp/` directly, and documented as such.
- **Constitutional Impact:** None to the rule text. Implements requirements §10.2 layer 5 (out-of-band confirmation that the LLM cannot forge) for STDIO deployments.
