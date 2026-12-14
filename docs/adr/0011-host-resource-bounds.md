---
status: accepted
date: 2026-12-14
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0003-network-transports-and-authentication.md
  - docs/adr/0004-legacy-stdio-bridge-host-process-execution.md
  - docs/adr/0008-local-approval-channel.md
---

# ADR 0011 — Host Resource Bounds for Stores and Bridged Frames

## Context

Guest components are metered by fuel, memory and epoch deadlines. The host is not bounded in the same way (requirements §10.3, arc42 §11 risk 1):

- **In-memory stores have no entry limit.** This covers pending HITL approvals (`ApprovalStore`), Admin-issued scoped sessions (`SessionStore`), MCP Streamable HTTP sessions, A2A gateway tasks, the A2A client task tracker and the shadow-mode recorder.
- **Two stores never expire anything.**
  - MCP HTTP sessions live until a client sends `DELETE /mcp`.
  - A2A tasks, on both the gateway and the client side, live until the process exits.
- **Expired entries leave only when touched.** Approvals and scoped sessions carry a TTL, but an entry is removed only when someone accesses it. So an agent that keeps raising approvals it never redeems grows the store without limit.
- **Peer frames are read without a length limit.**
  - Legacy STDIO stdout and stderr are read line by line (`lines()`).
  - Remote MCP and A2A responses are read whole (`Response::text()`).
  - The host's own STDIO transport uses `read_line`.
  - A peer, or a client of the STDIO transport, can therefore make the host allocate memory without bound.
- **HTTP request bodies are already limited.** The MCP, A2A and Admin frontends have used a 1 MiB limit since PR #61 (ADR 0003), so they are not part of this decision.

Requirements §10.3 states:
- A full store refuses the new request with a retryable `ResourceLimitError` and never evicts an entry silently.
- Expired entries are swept periodically, not only when accessed.
- An oversized bridged frame terminates that bridge connection and does not crash the host.

This ADR records how wasmcp meets those requirements, which defaults apply, and how operators configure them.

## Decision

1. **A full store refuses new entries.** Every state-holding store has a maximum entry count.
   - Before refusing a new entry, the store removes its expired entries.
   - If the store is still full, it refuses the new entry with the retryable category `ResourceLimitError`, naming the store and its limit. It also emits one `WARN` telemetry event, `resource.limit_reached`.
   - Updating an existing key is always allowed.
   - A pending approval, a live session or a tracked task is never evicted to make room.
   - **Exception: the shadow-mode recorder.** It is an observation log, not state that a later call depends on. It keeps the newest entries in a ring buffer, counts the entries it dropped, and reports the first drop as `resource.limit_reached`.

2. **Retention.**
   - Approvals and scoped sessions keep their existing TTLs. A revoked scoped session is removed at the next sweep.
   - An MCP HTTP session expires after an idle time: no request has named it, and no SSE stream for it is open. A client then gets `404` with `SessionError` and re-initializes, as the MCP specification allows.
   - A2A gateway tasks and client-side tracked tasks are removed after a retention time since their last update. Tasks in a terminal state (`completed`, `failed`, `canceled`, `rejected`) and tasks in any other state have separate retention times.

3. **Periodic sweep.**
   - `wasmcp serve` runs one sweeper task at a fixed interval. It holds only weak references to the stores, so it never keeps a stopped server alive.
   - Each sweep removes expired entries. For approvals it emits the existing `approval.expired` event, so an approval that times out unseen is still reported.

4. **Frame limit for bridged peers and the STDIO transport.** One maximum frame length applies to all of these:
   - each legacy STDIO stdout and stderr line;
   - each remote MCP and A2A HTTP response body, which is read in chunks and abandoned at the limit;
   - each line on the host's own STDIO transport.

   What happens when a frame exceeds the limit:
   - **Legacy STDIO stdout:** the bridge process is terminated. Its pending calls fail with a structured, non-retryable error, and later calls to that bridge fail the same way.
   - **Legacy STDIO stderr:** the line is truncated for the log, and the rest of the line is discarded.
   - **Remote MCP and A2A responses:** that call fails with a structured, non-retryable error, and the response is dropped.
   - **Host STDIO transport:** the host answers with JSON-RPC `-32700`, discards the rest of the line and keeps serving.
   - In every case the host emits `resource.limit_reached` and does not crash.

5. **Configuration: host only, validated.**
   - The limits live in a new `[limits]` table in `~/.wasmcp/config.toml`. Every key has a default.
   - A workspace `.wasmcp.toml` cannot change these limits; this follows the least-privilege merge of requirements §7.5.
   - Unknown keys, zero and values above an upper bound are configuration errors at startup.
   - Defaults:

     | Key | Default | Upper bound |
     |---|---|---|
     | `max_pending_approvals` | 1024 | 1 000 000 |
     | `max_scoped_sessions` | 1024 | 1 000 000 |
     | `max_mcp_http_sessions` | 1024 | 1 000 000 |
     | `mcp_http_session_idle_secs` | 3600 | 604 800 (7 days) |
     | `max_a2a_tasks` | 1024 (gateway and tracker each) | 1 000 000 |
     | `a2a_terminal_task_retention_secs` | 3600 | 604 800 |
     | `a2a_active_task_retention_secs` | 86 400 | 604 800 |
     | `max_shadow_records` | 10 000 | 1 000 000 |
     | `max_frame_bytes` | 4 MiB | 64 MiB (lower bound 64 KiB) |
     | `sweep_interval_secs` | 60 | 3600 |

## Consequences

- **Bounded memory.** Host memory for approvals, sessions, tasks and peer frames stays bounded no matter what agents or peers send. An agent that floods approvals hits a retryable error, and the approvals already waiting for the operator stay intact.
- **Behavior change: MCP HTTP sessions expire.** A client that is idle longer than `mcp_http_session_idle_secs`, with no SSE stream open, must re-initialize. Clients that follow the MCP specification already handle the `404`.
- **Behavior change: A2A tasks disappear.** Tasks are no longer listed after their retention time.
- **Peers that send larger frames break.** A legacy server or remote peer that legitimately sends frames above 4 MiB needs a larger `max_frame_bytes`. Tool output is still truncated separately by `max_output_bytes`.
- **No new dependency and no WIT change.** Reading responses in chunks uses `reqwest::Response::chunk`, which is already available.
- **Still out of scope (v1.0 checklist §2):**
  - the size of outbound request bodies from guests;
  - rotation of the JSONL audit log;
  - telemetry buffers.
