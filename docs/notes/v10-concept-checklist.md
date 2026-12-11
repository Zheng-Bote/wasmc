# Konzept-Checkliste — `wasmcp` v1.0 (Local / Standalone / Self-Hosted)

Living concept checklist for `v1.0` design and feature planning (non-normative until promoted into PRDs/Tech Specs under `docs/prd/` and `docs/design/`). Kubernetes deployment blueprints and operators are explicitly out of scope for `v1.0`.

## 1. Enterprise Policy Engine, RBAC & Multi-User Tenancy (`crates/wasmcp-policy`, `crates/wasmcp-cli`)

- [ ] **Three-Way Policy Decision Model (`allow` | `deny` | `escalate`):**
  - Declarative, ordered policy rules evaluated per invocation (first match wins, deny-by-default fallback).
  - Every decision returns `(decision, reason, matched_rule_name)` and propagates `matched_rule_name` + `reason` into structured telemetry, audit logs, and a CLI `wasmcp explain` / dry-run inspector.
- [ ] **Progressive Trust & Asymmetric Auto-Demotion:**
  - Optional autonomy ladder layered on top of static Agent Profiles (`observe` → `assist` → `supervised` → `autonomous` → `delegated`) with configurable `EscalationThresholds` (`min_actions`, `min_success_rate`, `max_override_rate`, `max_error_rate`, `consecutive_errors_for_demotion`).
  - **Asymmetric transitions:** Promotion requires sustained clean execution streaks; demotion triggers immediately after consecutive blocked/failed actions (e.g., auto-downgrading an agent session back to `supervised` or `read_only`).
  - **Permanent Sovereignty Boundaries:** `destructive` / `critical` actions and explicit `sovereignty_trigger` rules *always* require out-of-band HITL confirmation regardless of trust level.
- [ ] **RBAC & Multi-User Tenancy:**
  - Scoped tenant/user principals mapped to Agent Profiles, session tokens, and per-tenant capability ceilings.

## 2. Tamper-Evident Audit Log, OTLP Tracing, KPIs & Trace Replay (`crates/wasmcp-telemetry`, `crates/wasmcp-cli`)

- [ ] **Tamper-Evident Hash-Chain Audit Log:**
  - Append-only JSONL audit log recording every policy decision (`matched_rule_name`, `decision`, `reason`), trust level transition, HITL approval/rejection, and tool invocation.
  - Each entry links to the previous entry via `prev_hash` (`GENESIS` for entry 0) and computes `self_hash = SHA-256(canonical_json(entry_without_self_hash))` (redacted before hashing/writing).
  - CLI verification command (`wasmcp audit verify <audit.jsonl>`) walking the chain to detect tampering, deletions, or reordering.
- [ ] **Operational KPIs & Per-Task Cost Budgets:**
  - Track core agent/runtime KPIs alongside latency percentiles (`p50`/`p95`/`p99`) and fuel/memory usage:
    - `task_success_rate`
    - `tool_success_rate`
    - `human_override_rate` (fraction of HITL prompts declined or overridden by operators)
    - `tokens_per_task` and `total_cost_usd` (especially across model connectors such as `claude-connect` and `openrouter-connect`)
  - Optional per-task/session budget cap (`max_cost_per_task_usd`) enforced in the guardrail pipeline before dispatching external LLM/API tool calls.
- [ ] **OpenTelemetry (OTLP) Export & Deterministic Trace Replay:**
  - OTLP span/metric export for parent LLM trace correlation and deterministic offline trace replay / comparative diffing.

## 3. Resilience, Concurrency & Distribution (`crates/wasmcp-dispatcher`, `crates/wasmcp-runtime`)

- [ ] **Graceful Degradation Tiers & Scoped Kill Switches:**
  - Multi-tier runtime degradation beyond global `--read-only-mode` (per-component, per-profile, and per-backend kill switches).
- [ ] **Runtime Conflict Detection with TTL-Expiring Exclusive Resource Leases:**
  - Dynamic lock/lease table preventing concurrent multi-agent write conflicts on shared files, DBs, or state keys.
- [ ] **Hot-Reload, Tool Dependency Graph, Registry Federation & OCI Component Distribution:**
  - Safe zero-downtime component/profile reloads, dependency graph validation, and OCI artifact pull/verify (`wasmcp install oci://...`) backed by SHA-256 + Ed25519 verification.
