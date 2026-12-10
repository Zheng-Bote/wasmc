---
status: accepted
date: 2026-12-10
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0001-tech-stack-and-workspace-layout.md
---

# ADR 0002 — Sandbox, Execution Isolation, and Capability Model

## Context

Conventional STDIO MCP servers run as full-privilege OS processes inheriting all user permissions and credentials, while multi-agent tool boundaries are frequently enforced only via LLM system prompts. `wasmcp` requires deterministic, defense-in-depth containment of untrusted or buggy tool components without degrading interactive tool latency or crashing the host MCP session.

## Decision

1. **Cached Engine & Pre-Compiled Component with Fresh `Store` per Invocation:**
   - The host maintains a shared Wasmtime `Engine` and loads AOT-compiled `Component` artifacts (`~/.wasmcp/cache/*.cwasm`) after verifying the corresponding `.wasm` binary's pinned SHA-256 digest in `~/.wasmcp/registry.lock`.
   - Every `tools/call` creates a fresh Wasmtime `Store` + `Instance` and destroys it immediately after execution completes, traps, times out, or is cancelled.
   - No guest linear memory, WASI descriptors, or transient in-memory state survives across invocations.

2. **Component `get-tools()` as Single Source of Truth:**
   - At `wasmcp install`, the binary is instantiated in a zero-capability sandbox (no filesystem, no network, no config, tight fuel/memory/timeout limits) to invoke `get-tools()`.
   - Returned tool schemas (`input-schema`, optional `output-schema`) and safety hints (`access-level`, `idempotent`, `open-world`, `supports-dry-run`, `requires-approval`) are validated and cached in `registry.lock`.
   - Component manifests (`~/.wasmcp/manifests/*.toml`) declare scoped capabilities, resource limits, config keys, and policy overrides that may only tighten—never weaken—component safety hints.

3. **Deterministic Resource Metering & Cooperative Cancellation:**
   - Every `Store` is configured with:
     - Wasmtime **fuel budget** (`max_fuel`)
     - Linear memory growth cap via `StoreLimits` (`max_memory_mb`)
     - Wall-clock deadline via **Wasmtime Epoch Interruption** combined with async host I/O timeouts (`timeout_ms`, default `30_000`)
   - MCP `notifications/cancelled` aborts in-flight invocations deterministically via the same Epoch/async cancellation path and emits `CancelledError`.

4. **Scoped Capabilities & Host-Managed SQLite:**
   - All WASI Preview 2 capabilities are deny-by-default and explicitly scoped: directory preopens (`$WORKSPACE` resolved via `--workspace`), outbound `host:port` allowlists, component-private state directories, and `process.execute = false` by default.
   - Secrets and host settings are injected exclusively via `wasmcp:config/store` from host-managed config (`0600` perms) and never placed in LLM inputs, tool schemas, or unredacted logs.
   - `sqlite.wasm` targets `wasmcp-sqlite-tool` and delegates queries/mutations to the host-provided `wasmcp:sqlite` interface so native `SQLITE_OPEN_READONLY`, query timeouts, and database path/alias scoping are guaranteed outside the guest.

5. **Tamper-Resistant HITL Approval & Non-Fatal Tool Semantics:**
   - Operations marked `destructive` or `requires_approval` under restricted profiles return a structured `ApprovalRequiredError` carrying `approval_id = sha256(tool || canonical_input_json || agent_profile || nonce || expires_at)`. Confirmation occurs strictly out-of-band and re-execution verifies exact parameter digest match and non-expiry.
   - All guest traps, panics, OOMs, timeouts, schema rejections, and permission denials are contained and returned as MCP `isError: true` tool results (never terminating the host STDIO loop).

## Consequences

- **Positive:**
  - Eliminates cross-call and cross-agent state leakage while preserving sub-millisecond instantiation latency via AOT `.cwasm` caching.
  - Prevents schema drift between component binaries and manifests, and prevents SQLite `PRAGMA`/`ATTACH` write bypasses or fragile WASI POSIX locking bugs.
  - Guarantees prompt-injection resistance at the runtime layer (profile filtering, schema validation, out-of-band HITL digest verification).
- **Negative / Trade-offs:**
  - AOT `.cwasm` deserialization in Wasmtime uses `unsafe` APIs and requires strict cache ownership/integrity validation (only loading host-compiled `.cwasm` tied to verified `.wasm` SHA-256 digests and matching engine config).
  - Components with heavy per-instantiation startup pay a small per-call initialization cost in MVP (mitigated via optional instance pooling planned for v0.2).
- **Constitutional Impact:**
  - Operationalizes `constitution.md` (Architecture & Layering §3–7, Security §1–6, Strict Rules §1) without modifying any constitutional rule.
