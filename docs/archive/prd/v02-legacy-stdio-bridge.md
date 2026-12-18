---
feature: v02-legacy-stdio-bridge
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
release: v0.2.0
---

# PRD — Legacy STDIO MCP Wrapper Bridge (`v02-legacy-stdio-bridge`)

Tracks GitHub Issue #17. Implements the optional Legacy STDIO MCP Wrapper Bridge from [`docs/requirements.md`](../../requirements.md) §7.3 and §22 (v0.2).

## Problem

Teams adopting `wasmcp` commonly operate existing Python or Node.js STDIO MCP servers that cannot be rewritten to WASI Preview 2 WASM components immediately. Running those servers directly bypasses `wasmcp`'s Agent Profiles, strict JSON Schema zombie-parameter checks, `max_output_bytes` truncation, per-tool Circuit Breakers and Rate Limiters, Tool Shadowing, tamper-resistant HITL approval gates, and redacted Glass-Box telemetry.

## Goal

Provide an optional, host-explicit **Legacy STDIO MCP Wrapper Bridge** (`[legacy_stdio.<name>]` in `~/.wasmcp/config.toml`) that wraps existing STDIO MCP servers behind `wasmcp`'s unified dispatcher, policy/guardrail pipeline, and redacted `stderr` telemetry without leaking subprocesses or polluting `wasmcp`'s `stdout` JSON-RPC stream.

## Users

- **Engineering Teams Migrating to `wasmcp`:** Incrementally wrap existing Python/Node STDIO MCP servers under uniform security profiles, schema validation, HITL gates, and Glass-Box logs while migrating tools to WASM components over time.
- **Platform & Security Operators:** Control exactly which legacy commands are host-authorized (never from untrusted repository `.wasmcp.toml` files), scope child environment variables, redact secrets from child `stderr`, and contain subprocess crashes via circuit breakers.

## Scope

- Root `Cargo.toml` / `Cargo.lock`: add `"process"` feature to `tokio`.
- `crates/wasmcp-dispatcher`:
  - `legacy_stdio` module (`LegacyStdioServerConfig`, `LegacyStdioClient`) with direct `tokio::process::Command` spawning (no shell), `kill_on_drop(true)`, scoped env/secret injection, async stdin/stdout JSON-RPC 2.0 multiplexing, background redacted `stderr` telemetry drain, timeout enforcement, and `notifications/cancelled` propagation.
  - `HostConfigFile.legacy_stdio` (`[legacy_stdio.<name>]` parsing & validation in `config.toml`; explicitly absent from `.wasmcp.toml`).
  - `ToolSource::LegacyStdio` integrated into `Dispatcher::new_async` (with `discovery_timeout_ms` resilience) and `Dispatcher::invoke` (full guardrail pipeline).
- `crates/wasmcp-cli`:
  - `wasmcp doctor` reports verified configured legacy bridges; `list`, `call`, and `serve` automatically expose wrapped legacy tools.
- Integration tests wrapping a real Python STDIO MCP server in `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` and `crates/wasmcp-cli/tests/cli_smoke_test.rs`.

## Non-Goals

- OS-level process sandboxing (`seccomp` / `sandbox-exec` / containers) of legacy non-WASM binaries; legacy bridges are explicitly host-authorized migration wrappers.
- Project-local `.wasmcp.toml` spawning of legacy commands (explicitly forbidden for security).
- Wasmtime instance pooling & non-Rust reference components (planned in `v02-pooling-and-multilang-ref`).
- Changes to `wit/wasmcp-tool.wit` or `crates/wasmcp-runtime`.

## Acceptance Criteria

- **AC-1:** `HostConfigFile` parses and validates `[legacy_stdio.<name>]` entries from `<registry>/config.toml` (`command`, `args`, `env`, `secrets`, `inherit_env`, `tool_prefix`, non-zero timeouts/`max_output_bytes`, `max_access_level`), redacts `secrets` in `Debug` output, and keeps legacy bridge config excluded from project-local `.wasmcp.toml`.
- **AC-2:** `Dispatcher::new_async` spawns configured legacy STDIO servers (`kill_on_drop(true)`), completes `initialize` + `notifications/initialized` + `tools/list` under `discovery_timeout_ms`, maps `ToolAnnotations` conservatively, and skips missing, crashing, or timed-out commands with structured `WARN` telemetry (`legacy_discovery_skipped`) without failing startup or affecting local WASM tools.
- **AC-3:** Wrapped legacy STDIO tools run through the full `Dispatcher` guardrail pipeline (Kill Switch, Agent Profile, Rate Limiter, Circuit Breaker, JSON Schema validation rejecting zombie params, Shadow Mode, HITL approval, `max_output_bytes` truncation, and `tools/call` with timeout and `notifications/cancelled` propagation).
- **AC-4:** Child `stderr` lines from legacy STDIO servers are drained asynchronously, scrubbed through `Redactor` (registered `secrets` + built-in token patterns), and emitted as structured `guest.log` telemetry events without polluting `stdout`.
- **AC-5:** Mid-call child process crashes/exits or wall-clock timeouts are safely contained without crashing `wasmcp`, return non-fatal retryable errors (`InvocationError` / `TimeoutError`), and feed the per-tool Circuit Breaker (`CircuitOpenError`).
- **AC-6:** CLI (`list`, `call`, `serve`, `doctor`) works end-to-end with `[legacy_stdio.*]` configured in `<registry>/config.toml`, and all quality and SDD gates (`cargo fmt`, `cargo clippy`, `cargo test`, `sdd lint`, `sdd gate pre-merge`) pass with zero warnings.
