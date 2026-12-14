---
status: accepted
date: 2026-12-14
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0002-sandbox-and-capability-isolation.md
  - docs/adr/0008-local-approval-channel.md
---

# ADR 0010 — Host-Enforced Dry Runs and Mode-Bound Approvals

## Context

The dispatcher skips the HITL approval of a `destructive` or `requires_approval` tool when the call is a dry run and the tool's metadata says `supports_dry_run` (issue #69). For local Wasm components, that flag comes from the component itself, and the host only forwards `dry_run` in the invocation context. A component that declares dry-run support and ignores the flag runs a destructive call with no operator approval. The agent controls `dry_run`, because it is a request parameter, and a profile with `default_dry_run` sets it for every call. Constitution Architecture §3 treats guest components as untrusted, and requirements §10.2 says destructive operations never execute silently.

The issue assumed that remote A2A skills have the same gap. They do not: for a dry run of an A2A skill, and for `a2a_send_message`, the dispatcher builds the preview itself and never contacts the peer.

The approval challenge binds tool, canonical arguments and profile, but not the execution mode. An operator who confirms a challenge that was raised for a dry run therefore also authorizes the real call with the same arguments.

The owner chose on 2026-12-14 to keep dry runs of destructive tools approval-free, provided the host enforces them (option 2 of #69), instead of requiring an approval for every dry run.

## Decision

1. **The waiver needs host enforcement.** A dry run skips the approval only when the host itself guarantees that the call has no external effect. A tool's own `supports_dry_run` grants nothing. It stays in the metadata and in tool listings as a hint for agents.
   - Local Wasm tool and agent components: enforced by decision 2. A dry run is always waived.
   - Remote A2A skills: enforced, because the dispatcher answers with a preview and does not contact the peer.
   - Host A2A lifecycle tools: enforced only where the host's own metadata says `supports_dry_run` (today `a2a_send_message` and `a2a_cancel_task`, which are previewed locally).
   - Remote MCP servers and legacy STDIO servers: never enforced, so never waived.
2. **Enforced dry runs of local components run with reduced capabilities.** Every invocation of a local component with `dry_run` set (waived or approved) gets a fresh store in which:
   - every filesystem preopen is read-only; `/state` is mounted read-only if it exists, and a dry run never creates it;
   - outbound network is denied: the `wasmcp:http` import refuses every request, and the WASI socket check denies every address;
   - every SQLite and PostgreSQL alias is read-only (`query_only`, no `execute`; `READ ONLY` transactions, no mutation call).
   Config, secrets, logging, limits and the redactor are unchanged. A component that ignores the flag fails on its first write instead of changing anything.
3. **Approvals are bound to the execution mode.** The approval challenge records `dry_run`, and `verify_and_consume` refuses an `approval_id` whose mode differs from the call's. A confirmation given for a dry run never authorizes the real call, and the reverse. The mode is shown wherever challenges are listed (Admin API, local approval channel, `wasmcp approvals list`).

## Consequences

- **Positive:** The HITL waiver no longer depends on any claim a guest or remote peer makes. Existing dry-run previews of destructive tools keep working without an approval prompt. An operator sees whether a challenge is for a dry run.
- **Negative / Trade-offs:** A dry run cannot use the network or write anything, so a preview that needs a remote lookup must work from its input and local reads, or fail. A dry run still exposes the tool's read capabilities without an approval: HITL guards effects, not reads, which remain governed by access levels and profiles. A dry run against a remote MCP or legacy STDIO tool that needs approval still asks for it, and after approval runs as the remote side implements it.
- **Constitutional Impact:** None. The decision applies the existing sandbox principle (Architecture §3, ADR 0002) to dry runs.
