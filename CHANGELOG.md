# Changelog

All notable changes to `wasmcp` (`wasmc`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-10

Initial MVP release of `wasmcp` — a local-first, capability-sandboxed MCP runtime for WebAssembly Components (WASI Preview 2 + Wasmtime).

### Added

- **WIT Contract (`wit/wasmcp-tool.wit`):**
  - Canonical `package wasmcp:tool@0.3.0` defining `types`, `config`, `logging`, `sqlite`, `tool`, and worlds `wasmcp-tool` and `wasmcp-sqlite-tool`.
- **Structured Telemetry (`crates/wasmcp-telemetry`):**
  - SemVer-versioned (`schema_version = "1.0.0"`) compact JSON events emitted strictly to `stderr` (`StderrSink`), with automatic redaction of registered host secrets, `Bearer` tokens, API token patterns, and credential key-value assignments.
- **Registry & Wasmtime Sandbox Engine (`crates/wasmcp-runtime`):**
  - 4-stage component installation: `manifest.toml` validation, SHA-256 digest pinning in `~/.wasmcp/registry.lock`, zero-capability `get-tools()` metadata extraction + Draft 2020-12 JSON Schema validation, tightening-only `tool_overrides` enforcement, and AOT `.cwasm` caching.
  - Shared Wasmtime 51 `Engine` with fresh `Store` + `Instance` per invocation, SHA-256 verification before load (`IntegrityError`), deny-by-default WASI Preview 2 (`$WORKSPACE` canonical preopens), scoped `wasmcp:config/get`, correlated redacted `wasmcp:logging/log`, fuel budgets, `TrackingLimiter` memory caps, Epoch-Interrupted wall-clock timeouts, cooperative cancellation, and non-fatal trap containment.
  - Host-enforced `wasmcp:sqlite` interface (bundled `rusqlite`) enforcing `$WORKSPACE` path scoping, native `SQLITE_OPEN_READ_ONLY`, `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, SQLite authorizer blocking `ATTACH`/`DETACH` and non-read-only queries, parameterized bindings, and `progress_handler` query timeout interruption.
- **Policy & Guardrail Layer (`crates/wasmcp-policy`):**
  - Declarative Agent Profiles (`[profile.<name>]`, mutually exclusive `enabled_tools`/`disabled_tools`, `max_access_level` enforcement).
  - Project-local `.wasmcp.toml` discovery and strict least-privilege limit intersection (`min`).
  - Pre-execution JSON Schema validation enforcing `additionalProperties: false` by default (rejecting unknown/"zombie" parameters).
  - UTF-8-safe post-execution `max_output_bytes` truncation with byte-count metadata.
  - Tamper-resistant out-of-band HITL `ApprovalStore` issuing single-use SHA-256 `approval_id` challenges bound to tool, canonical input JSON, active profile, CSPRNG nonce, and TTL.
- **Dispatcher, MCP STDIO Server & CLI (`crates/wasmcp-dispatcher`, `crates/wasmcp-mcp`, `crates/wasmcp-cli`):**
  - Unified flat-namespace tool catalog with collision detection, profile routing, trace/span propagation, and active `CancellationHandle` tracking.
  - Full MCP JSON-RPC 2.0 STDIO server (`initialize`, `notifications/initialized`, `ping`, `tools/list` with 1:1 `ToolAnnotations` and optional `outputSchema`, `tools/call` with optional `structuredContent` and non-fatal `isError: true`, concurrent `notifications/cancelled`).
  - Complete CLI: `serve`, `call` (with `--dry-run`), `install`, `remove`, `list`, `info`, `validate`, and `doctor`.
- **Guest Rust SDK & Built-in Components (`crates/wasmcp-sdk`, `components/`):**
  - `#[wasmcp_tool(...)]` procedural macro and `ToolRegistry` generating Draft 2020-12 JSON Schemas via `schemars` with zero host runtime dependencies.
  - Built-in `wasm32-wasip2` components: `filesystem` (`read_file`, `list_directory`, `write_file`), `git` (`git_status`, `git_log`, `git_diff` via pure-Rust `gitoxide` crates), and `sqlite` (`tables`, `query`, `execute` via host `wasmcp:sqlite`).
- **Governance & CI:**
  - Spec-Driven Development governance (`constitution.md`, `sdd.config.yaml`, foundational ADRs `0001` and `0002`, archived v0.1.0 specs, `docs/arc42.md`) and GitHub Actions CI (`sdd.yml`, `ci.yml`).
