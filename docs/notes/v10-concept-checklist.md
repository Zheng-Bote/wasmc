# Konzept-Checkliste — `wasmcp` v1.0 (Local / Standalone / Self-Hosted)

Living concept checklist for `v1.0` design and feature planning (non-normative until promoted into PRDs/Tech Specs under `docs/prd/` and `docs/design/`). Kubernetes deployment blueprints and operators are explicitly out of scope for `v1.0`.

## 0. Preconditions — v0.4 Security Hardening (must land before §1–§4)

RBAC, tenancy, progressive trust, and OCI distribution all assume authenticated transports, tamper-evident artifacts, and a complete HITL decision model. These are tracked in `docs/requirements.md` § 22 "Version 0.4" and ADRs 0003–0007:

- [x] **Least-privilege `.wasmcp.toml` merge:** manifest-declared `workspace_overridable_keys`; credentials, `*_base_url`, and `*_mode` are host-only; project-local database entries may only narrow declared aliases (requirements §7.5).
- [x] **Fail-closed network listeners:** non-loopback MCP/A2A/Admin listeners refuse to start without client auth; constant-time token comparison (ADR 0003).
- [x] **Artifact integrity:** `.cwasm` digest pinned and verified before `unsafe` deserialization; `0700` registry root; signature payload `wasmcp-v2` binds binary digest **and** manifest digest (ADR 0005).
- [x] **Two-sided HITL:** `confirm` **and** `reject`, plus expiry as a distinct outcome; local out-of-band CLI channel for STDIO mode; CSPRNG failure fails closed (requirements §10.2 layer 5).
- [x] **Host resource bounds:** capped and swept approval/session/task stores; HTTP body limits; max frame length for bridged peers (requirements §10.3).
- [x] **Recorded decisions:** Legacy STDIO bridge as host-level process execution (ADR 0004); policy without an active profile (ADR 0006).
- [x] **Encrypted host secret store:** `wasmcp-secrets` crate adapted from `wasm_config-mgr` (WCFG, AES-256-GCM, Argon2id, `zeroize`, `subtle`); `secret:<name>` references in host config; manifest `secret_keys` (ADR 0007).
- [x] **Risk class per component:** computed from the manifest (L0 isolated … L4 runs outside the sandbox), shown in `wasmcp list/info` and at install (strategic roadmap #21).
- [x] **Dependency hygiene:** `cargo deny check` in CI with a `deny.toml`; upgrade `ed25519-dalek` 2.2 → 3.x to clear RUSTSEC-2026-0620 (`curve25519-dalek` 4.1.3, AVX-512 backend only, not reachable on stable).

## 1. Enterprise Policy Engine, RBAC & Multi-User Tenancy (`crates/wasmcp-policy`, `crates/wasmcp-cli`)

- [ ] **Three-Way Policy Decision Model (`allow` | `deny` | `escalate`):**
  - Declarative, ordered policy rules evaluated per invocation (first match wins, deny-by-default fallback).
  - Decide whether the deny-by-default fallback also applies when no rule set or profile is configured, or stays opt-in for single-user local use (current behavior recorded in ADR 0006).
  - Every decision returns `(decision, reason, matched_rule_name)` and propagates `matched_rule_name` + `reason` into structured telemetry, audit logs, and a CLI `wasmcp explain` / dry-run inspector.
- [ ] **Progressive Trust & Asymmetric Auto-Demotion:**
  - Optional autonomy ladder layered on top of static Agent Profiles (`observe` → `assist` → `supervised` → `autonomous` → `delegated`) with configurable `EscalationThresholds` (`min_actions`, `min_success_rate`, `max_override_rate`, `max_error_rate`, `consecutive_errors_for_demotion`).
  - **Asymmetric transitions:** Promotion requires sustained clean execution streaks; demotion triggers immediately after consecutive blocked/failed actions (e.g., auto-downgrading an agent session back to `supervised` or `read_only`).
  - **Permanent Sovereignty Boundaries:** `destructive` / `critical` actions and explicit `sovereignty_trigger` rules *always* require out-of-band HITL confirmation regardless of trust level.
  - `max_override_rate` and demotion inputs depend on explicit HITL **rejections** (§0); expired approvals must not be counted as overrides.
- [ ] **RBAC & Multi-User Tenancy:**
  - Scoped tenant/user principals mapped to Agent Profiles, session tokens, and per-tenant capability ceilings.
  - Requires mandatory client authentication on every network listener (§0, ADR 0003); HITL decisions record the deciding principal.

## 2. Tamper-Evident Audit Log, OTLP Tracing, KPIs & Trace Replay (`crates/wasmcp-telemetry`, `crates/wasmcp-cli`)

- [ ] **Tamper-Evident Hash-Chain Audit Log:**
  - Append-only JSONL audit log recording every policy decision (`matched_rule_name`, `decision`, `reason`), trust level transition, HITL approval/rejection, and tool invocation.
  - Each entry links to the previous entry via `prev_hash` (`GENESIS` for entry 0) and computes `self_hash = SHA-256(canonical_json(entry_without_self_hash))` (redacted before hashing/writing).
  - CLI verification command (`wasmcp audit verify <audit.jsonl>`) walking the chain to detect tampering, deletions, or reordering.
  - **External anchor:** a writer of the log file can recompute the whole chain, so the chain head is periodically signed with the host Ed25519 key and/or exported to an external sink; `audit verify` checks the chain against the latest anchor and also detects truncation after it (ADR 0005).
- [ ] **Operational KPIs & Per-Task Cost Budgets:**
  - Track core agent/runtime KPIs alongside latency percentiles (`p50`/`p95`/`p99`) and fuel/memory usage:
    - `task_success_rate`
    - `tool_success_rate`
    - `human_override_rate` (fraction of HITL prompts explicitly rejected or overridden by operators; requires the `reject` decision from §0, expiries reported separately)
    - `tokens_per_task` and `total_cost_usd` (especially across model connectors such as `claude-connect` and `openrouter-connect`)
  - Optional per-task/session budget cap (`max_cost_per_task_usd`) enforced in the guardrail pipeline before dispatching external LLM/API tool calls.
- [ ] **OpenTelemetry (OTLP) Export & Deterministic Trace Replay:**
  - OTLP span/metric export for parent LLM trace correlation and deterministic offline trace replay / comparative diffing.

- [ ] **Bounded audit and telemetry output:** maximum size and rotation for the JSONL audit log (rotation keeps the hash chain continuous across files), bounded telemetry buffers with a drop counter, and a maximum outbound request body size for guest `wasmcp:http` calls (requirements §10.3).
- [ ] **Unified event stream:** one versioned event schema with sinks for stderr, the audit chain, OTLP, a Prometheus `/metrics` endpoint, and a local SSE subscription (strategic roadmap #10/#11).

## 3. Resilience, Concurrency & Distribution (`crates/wasmcp-dispatcher`, `crates/wasmcp-runtime`)

- [ ] **Graceful Degradation Tiers & Scoped Kill Switches:**
  - Multi-tier runtime degradation beyond global `--read-only-mode` (per-component, per-profile, and per-backend kill switches).
- [ ] **Runtime Conflict Detection with TTL-Expiring Exclusive Resource Leases:**
  - Dynamic lock/lease table preventing concurrent multi-agent write conflicts on shared files, DBs, or state keys.
- [ ] **Hot-Reload, Tool Dependency Graph, Registry Federation & OCI Component Distribution:**
  - Safe zero-downtime component/profile reloads, dependency graph validation, and OCI artifact pull/verify (`wasmcp install oci://...`) backed by SHA-256 + Ed25519 verification.
  - The Ed25519 signature must cover the manifest digest (signature payload `wasmcp-v2`, §0); otherwise a signed component pulled from a remote registry could ship with widened capabilities.
  - Hot-reload must re-verify `.wasm`, `.cwasm`, and manifest digests before swapping the in-memory `Component` cache.
- [ ] **PostgreSQL host pooling & metrics:** per-alias connection pool, retry of transient connection errors with backoff, and per-alias metrics in `wasmcp:postgres` (pooling crate requires an ADR).
- [ ] **Pluggable storage backends:** host-side storage traits for events, audit, memory, and coordination; embedded default (JSONL/SQLite), PostgreSQL optional (strategic roadmap, PostgreSQL section; ADR required).

## 4. Identity, Delegation, Secrets & Local Agent Mesh

- [ ] **Agent identity:** agent ID, Ed25519 public key, role, capability set, policy set; principals shared with RBAC (§1).
- [ ] **Capability delegation by attenuation only:** a delegate's effective capabilities are the intersection of the delegated set and its own manifest/profile; token format decided in an ADR.
- [ ] **Policy rules on tool arguments:** rules may match argument values (e.g. path globs) in addition to tool names; evaluate `cedar-policy` in an ADR.
- [x] **Secret handles:** `config.get` returns `none` for manifest `secret_keys`; built-in connectors authenticate via host-inserted secret headers only (ADR 0007, ADR 0013; implemented in v0.4.0).
- [ ] **Local agent mesh (`wasmcpd`):** daemon mode on a user-private Unix socket serving several clients, plus `wasmcp connect` STDIO shim; requires client identity and sessions (ADR 0003).
- [ ] **Pluggable component verifiers:** Ed25519 key list, Sigstore/cosign for OCI, x509 chain to a corporate CA; `wasmcp verify <artifact>`.
- [ ] **Uniform capability notation** (`filesystem.read:$WORKSPACE/src`, `postgres.read:crm`) in `wasmcp info`, install prompts, and audit events.
