---
feature: mvp-wit-and-runtime
status: archived
archive-after:
touches:
  - wit/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-runtime/**
release: v0.1.0
---

# PRD — MVP WIT Contract, Telemetry, Registry & Wasmtime Sandbox Runtime (`mvp-wit-and-runtime`)

Tracks GitHub Issue #5.

## Problem

`wasmcp` cannot safely host or execute WebAssembly MCP tools until its core execution substrate exists. Without a canonical Component Model WIT contract, a verified local component registry, a fresh-store Wasmtime sandbox engine with deterministic resource/cancellation limits, and redacted `stderr` telemetry, upper layers (Policy/Guardrails, Dispatcher, MCP STDIO Server, SDK, and Built-in Tools) have no secure foundation to build upon.

## Goal

Deliver the end-to-end core execution layer of `wasmcp` (MVP Feature 1):

- A canonical `wasmcp:tool@0.3.0` WIT contract compiling cleanly on both host (Wasmtime) and `wasm32-wasip2` guest components.
- A redacted, SemVer-versioned JSON telemetry crate (`wasmcp-telemetry`) writing strictly to `stderr`.
- A local component registry (`~/.wasmcp/` layout, configurable root) enforcing SHA-256 binary integrity pinning, zero-capability `get-tools()` metadata extraction, JSON Schema validation, tightening-only manifest override checks, and AOT `.cwasm` caching.
- A Wasmtime fresh-store execution engine (`wasmcp-runtime`) enforcing deny-by-default scoped WASI Preview 2 capabilities, scoped host configuration/secret injection, fuel/memory/Epoch-Interrupted timeouts, cooperative cancellation, and non-fatal error containment.

## Users

- **Internal `wasmcp` layers (Features 2 & 3):** `wasmcp-policy`, `wasmcp-dispatcher`, `wasmcp-mcp`, `wasmcp-cli`, and `wasmcp-sdk` consume the WIT contract, telemetry sink, registry, and runtime execution APIs.
- **Tool component authors:** Target `wasmcp:tool@0.3.0` (`wasmcp-tool` / `wasmcp-sqlite-tool`) to package portable `wasm32-wasip2` MCP tools.
- **Security-conscious local AI developers:** Benefit from hard capability sandboxing, SHA-256 verification, secret isolation, and glass-box execution logs.

## Scope

- `wit/wasmcp-tool.wit`: Canonical `package wasmcp:tool@0.3.0` interface and worlds (`wasmcp-tool`, `wasmcp-sqlite-tool`).
- `crates/wasmcp-telemetry`: Structured JSON event model, `EventType` taxonomy, `TelemetrySink` (`StderrSink`, test `BufferSink`), and secret/PII `Redactor`.
- `crates/wasmcp-runtime`:
  - `manifest`: `ComponentManifest` TOML parser and validator (scoped filesystem, network, sqlite, state, process permissions; resource limits; config keys; tightening-only `tool_overrides`).
  - `registry`: Component installation (zero-capability `get-tools()`, JSON Schema validation, SHA-256 pinning in `registry.lock`, AOT `.cwasm` pre-compilation), listing, inspection, removal, and integrity verification.
  - `engine`: Shared Wasmtime `Engine`, compiled `Component` / `.cwasm` cache, fresh `Store` + `Instance` per call, scoped WASI Preview 2 context, `wasmcp:config` & `wasmcp:logging` host bindings, fuel/memory/Epoch-Interrupted timeout and cooperative cancellation, non-fatal structured error mapping.
- Integration test suite compiling and running a minimal `wasm32-wasip2` fixture component exercising every acceptance criterion.

## Non-Goals

- MCP JSON-RPC 2.0 STDIO protocol framing and server loop (`crates/wasmcp-mcp`) — Feature 2.
- Agent Profiles, `.wasmcp.toml` merge, pre-execution `inputSchema` argument validation, `max_output_bytes` output truncation, and HITL approval tokens (`crates/wasmcp-policy`, `crates/wasmcp-dispatcher`) — Feature 2.
- CLI subcommands (`serve`, `call`, `install`, etc.) wired in `crates/wasmcp-cli` — Feature 2.
- Guest Rust SDK proc macros (`crates/wasmcp-sdk`) and production built-in components (`filesystem.wasm`, `git.wasm`, `sqlite.wasm`) — Feature 3.
- Host implementation of `wasmcp:sqlite` (interface is declared in `wit/wasmcp-tool.wit` now; host implementation ships with `sqlite.wasm` in Feature 3).

## Acceptance Criteria

- **AC-1** `wit/wasmcp-tool.wit` defines `package wasmcp:tool@0.3.0` (`types`, `config`, `logging`, `sqlite`, `tool`, worlds `wasmcp-tool` and `wasmcp-sqlite-tool`) and generates valid bindings for both the Wasmtime host and a `wasm32-wasip2` guest fixture component.
- **AC-2** Component installation validates the WASI Preview 2 component binary and `manifest.toml`, invokes `get-tools()` in a zero-capability sandbox, validates every returned JSON Schema (`input-schema` and optional `output-schema`), pins the component SHA-256 digest and cached tool metadata in `registry.lock`, and stores a pre-compiled AOT `.cwasm` artifact.
- **AC-3** Before loading or executing a component, the runtime verifies the `.wasm` binary's SHA-256 digest against `registry.lock` and fails deterministically with `IntegrityError` if the binary has been modified or is missing.
- **AC-4** Each `call-tool` invocation executes in a fresh Wasmtime `Store` and `Instance` created from the cached compiled `Component`, guaranteeing that guest linear memory and mutable globals do not persist across invocations.
- **AC-5** WASI Preview 2 capabilities are deny-by-default: a component without granted filesystem, network, or process permissions is denied access to host resources, whereas a component granted scoped `$WORKSPACE` read/write preopens can access only files within the bound workspace root (no path traversal outside `$WORKSPACE`).
- **AC-6** Host configuration and secrets are injected exclusively via `wasmcp:config/get` scoped to keys declared in `manifest.toml` (`required_keys` / `optional_keys`); undeclared keys return `None` and missing required keys fail deterministically before execution.
- **AC-7** Resource and execution guardrails enforce `max_fuel` (`ResourceLimitError`), `max_memory_mb` (`ResourceLimitError`), wall-clock `timeout_ms` via Wasmtime Epoch Interruption (`TimeoutError`), and external cooperative cancellation (`CancelledError`) without terminating the host process.
- **AC-8** Guest traps and panics are contained cleanly as `RuntimeError`, and component-returned `tool-error` values preserve `code`, `message`, and `retryable` as `InvocationError`.
- **AC-9** `wasmcp-telemetry` emits compact SemVer-versioned JSON events (`schema_version`, `timestamp`, `level`, `event_type`, `trace_id`, `span_id`, `component`, `tool`, `duration_ms`, `fuel_consumed`, `status`) strictly to a `stderr`-compatible sink (never `stdout`) and redacts registered secrets, Bearer tokens, and common credential patterns across runtime telemetry and `wasmcp:logging` guest logs.
- **AC-10** Manifest `tool_overrides` may tighten safety hints or set per-tool limits, while load-time validation rejects any override that weakens a component's intrinsic safety hints (`access_level` downgrade, `requires_approval: true -> false`, `open_world: true -> false`) with `ManifestError`.
