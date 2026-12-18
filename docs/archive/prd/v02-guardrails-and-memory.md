---
feature: v02-guardrails-and-memory
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - components/memory/**
release: v0.2.0
---

# PRD — Operational Guardrails & Persistent Memory (`v02-guardrails-and-memory`)

Tracks GitHub Issue #13. Implements the operational resilience guardrails and built-in `memory.wasm` component from [`docs/requirements.md`](../../requirements.md) §12.2, §13.2, §15.4, §16, and §22 (v0.2).

## Problem

`wasmcp` v0.1.0 enforces capability sandboxing, Agent Profiles, JSON Schema validation, HITL approval tokens, and per-call resource limits, but lacks four operational capabilities needed for reliable multi-agent workloads:

1. **Cascading failure & runaway loop protection:** Repeatedly failing or spammed tools have no per-tool circuit breaker or rate limiter, allowing runaway LLM retry loops to saturate host resources and latency budgets.
2. **Instant operational degradation:** Operators cannot switch a running runtime into global read-only mode (kill switch) without restarting with an alternate profile.
3. **Safe dev/staging validation of side-effecting tool chains:** Developers lack a no-op tool shadowing mode (`--shadow`) to observe mutating/destructive agent calls without executing real side effects.
4. **Durable session & cross-cycle memory:** Multi-agent orchestrators lack the built-in `memory.wasm` component to persist and retrieve cross-cycle state under `~/.wasmcp/state/<id>/` while guarding against deleting the currently active session.

## Goal

Deliver production-grade runtime guardrails and persistent cross-cycle memory as the first vertical slice of `v0.2`:

- Per-tool **Circuit Breakers** (`Closed -> Open -> Half-Open` → `CircuitOpenError`) and per-tool **Token-Bucket Rate Limiters** (`ResourceLimitError`).
- Runtime **Kill Switch** (global read-only degradation blocking `mutating` and `destructive` tools while keeping `read_only` tools operational).
- **Tool Shadowing** (`--shadow` + `ShadowRecorder`) intercepting `mutating` and `destructive` tool calls as recorded no-op responses.
- Built-in **`components/memory`** (`memory.wasm`, `wasm32-wasip2`, `[permissions.state] enabled = true`) exposing `list_sessions`, `load_session`, `get_session_id`, `delete_session`, `save_memory`, and `retrieve_memory`, with `session_id` propagation from `McpServer` and `wasmcp` CLI.

## Users

- **AI Agent Operators & Platform Engineers:** Protect host environments against runaway retries, enforce rate quotas, and trigger instant read-only degradation during incidents.
- **Agent & Tool Developers:** Safely test mutating/destructive agent workflows using `--shadow` and inspect recorded shadowed invocations.
- **Multi-Agent Orchestrators:** Persist and reload cross-cycle memory and session state cleanly via `memory.wasm` without polluting LLM context windows.

## Scope

- `crates/wasmcp-policy`:
  - `circuit_breaker`: per-tool `CircuitBreaker` / `CircuitBreakerRegistry` (`Closed`, `Open`, `HalfOpen`) with sliding-window failure ratio & cooldown.
  - `rate_limit`: per-tool token-bucket `RateLimiter` / `RateLimiterRegistry`.
  - `shadow`: `ShadowMode`, `ShadowRecord`, `ShadowRecorder`.
  - `PolicyError::{CircuitOpen, RateLimited}` mapped to `"CircuitOpenError"` and `"ResourceLimitError"`.
- `crates/wasmcp-dispatcher`:
  - `GuardrailConfig` (circuit breaker config, rate limit config, initial `read_only_mode`, `shadow_mode`) in `DispatcherConfig`.
  - Runtime kill switch toggle (`set_read_only_mode`, `is_read_only_mode`) and dynamic `list_tools()` filtering.
  - Full guardrail pipeline in `Dispatcher::invoke` + shadow recorder access + structured `guardrail.trigger` / `policy.deny` telemetry.
- `crates/wasmcp-mcp`:
  - Session ID generation & propagation (`McpServer::with_session_id`, default generated session ID, optional `_meta.session_id` per-call override) into `DispatchRequest.session_id`.
  - Structured non-fatal `isError: true` responses for `CircuitOpenError` and `ResourceLimitError` (with `retryable: true`).
- `crates/wasmcp-cli`:
  - `--read-only-mode`, `--shadow`, and `--session-id` flags on `wasmcp serve` and `wasmcp call`.
- `components/memory`:
  - Standalone `wasm32-wasip2` component (`Cargo.toml`, `manifest.toml`, `src/lib.rs`) using `wasmcp-sdk` and `/state`.
  - Added to `[workspace].exclude` in root `Cargo.toml`.

## Non-Goals

- Streamable HTTP MCP transport, remote MCP proxy, and `notifications/progress` / `notifications/tools/list_changed` (planned in `v02-streamable-http-and-remote-mcp`).
- Legacy STDIO MCP wrapper bridge (planned in `v02-legacy-stdio-bridge`).
- Wasmtime instance pooling and non-Rust reference components (planned in `v02-pooling-and-multilang-ref`).
- Distributed/multi-node rate limiting, OTLP export, or durable workflow checkpoint engines (v0.3 / v1.0).
- Changes to `wit/wasmcp-tool.wit` or `crates/wasmcp-runtime` (existing `/state` preopen and `InvocationContext.session_id` suffice).

## Acceptance Criteria

- **AC-1:** Per-tool Circuit Breaker (`Closed -> Open -> HalfOpen`) tracks outcomes in a sliding window, opens when failure ratio exceeds the configured threshold after minimum calls, rejects calls while `Open` with `PolicyError::CircuitOpen` (`error_category: "CircuitOpenError"`, `retryable: true`), transitions to `HalfOpen` after cooldown, closes on a successful probe, and re-opens on a failed probe.
- **AC-2:** Per-tool Token-Bucket Rate Limiter admits calls within configured burst capacity, refills monotonically over time, and rejects excess calls with `PolicyError::RateLimited` (`error_category: "ResourceLimitError"`, `retryable: true`).
- **AC-3:** Runtime Kill Switch (`read_only_mode`, settable at startup or toggled at runtime via `Dispatcher::set_read_only_mode`) hides `mutating`/`destructive` tools in `list_tools()`, blocks their invocation with `PolicyError::Permission` (`PermissionError`) and `policy.deny` telemetry, and keeps `read_only` tools operational.
- **AC-4:** Tool Shadowing (`ShadowRecorder` / `--shadow`) intercepts `mutating` and `destructive` tool invocations without executing the WASM guest, records the shadowed invocation (`tool`, `access_level`, `arguments`, `agent_profile`, `session_id`, `trace_id`), returns a deterministic structured shadow response (`shadowed: true`), and emits `guardrail.trigger` telemetry while executing `read_only` tools normally.
- **AC-5:** `Dispatcher::invoke` enforces Kill Switch → Agent Profile → Rate Limiter → Circuit Breaker → JSON Schema Validation → Shadow Mode / HITL → Wasmtime Execution → Output Cap; only runtime/tool failures feed the circuit breaker (not policy/validation rejections), and MCP returns non-fatal `isError: true` structured payloads with `retryable: true` for `CircuitOpenError` and `ResourceLimitError`.
- **AC-6:** Built-in `components/memory` compiles to `wasm32-wasip2`, declares `[permissions.state] enabled = true` (with zero filesystem/network/process permissions) in `manifest.toml`, uses `wasmcp-sdk`, and exports all 6 tools (`list_sessions`, `load_session`, `get_session_id`, `delete_session`, `save_memory`, `retrieve_memory`) with strict JSON Schemas and safety annotations.
- **AC-7:** Through `Dispatcher` and `McpServer` across fresh Wasmtime `Store` invocations, `memory.wasm` persists and retrieves cross-cycle key-value entries under `/state`, lists and loads sessions deterministically, and returns the active `session_id` propagated from `McpServer` / CLI.
- **AC-8:** `delete_session` is marked `destructive` (requiring HITL approval) and enforces a guest-side runtime guard rejecting deletion of the currently active session (`input.session_id == ctx.session_id`) with a permanent `InvocationError`, while permitting deletion of other inactive sessions once approved.
- **AC-9:** CLI `serve` and `call` expose `--read-only-mode`, `--shadow`, and `--session-id`; end-to-end CLI/MCP tests and all quality and SDD gates (`cargo fmt`, `cargo clippy`, `cargo test`, `sdd lint`, `sdd gate pre-merge`) pass with zero warnings.
