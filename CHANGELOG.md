# Changelog

All notable changes to `wasmcp` (`wasmc`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-10

Operational resilience guardrails, Streamable HTTP MCP (`2025-11-25`), Remote MCP proxying, Legacy STDIO MCP Wrapper Bridge, persistent `memory.wasm`, Wasmtime Instance Pooling, and a non-Rust TypeScript reference component validating cross-language WIT portability.

### Added

- **Operational Guardrails (`crates/wasmcp-policy`, `crates/wasmcp-dispatcher`):**
  - Per-tool **Circuit Breakers** (`Closed -> Open -> HalfOpen`) with sliding-window failure ratio, single-probe half-open gating, probe release on pre-runtime rejections, and structured `CircuitOpenError` (`retryable: true`).
  - Per-tool **Token-Bucket Rate Limiters** enforcing burst capacity and monotonic refill, returning `ResourceLimitError` (`retryable: true`).
  - **Runtime Read-Only Kill Switch** (`set_read_only_mode`, CLI `--read-only-mode`) dynamically hiding and blocking `mutating`/`destructive` tools while keeping `read_only` tools online.
  - **Tool Shadowing** (`ShadowRecorder`, CLI `--shadow`) intercepting `mutating`/`destructive` calls as recorded no-op structured responses (`shadowed: true`) without invoking the underlying WASM guest or external backend.
- **Persistent Session Memory Component (`components/memory`):**
  - Built-in `wasm32-wasip2` component declaring state-only capability (`[permissions.state] enabled = true`, zero filesystem/network/process permissions) and exporting `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, and `delete_session` (`destructive`, HITL-gated, with guest-side `ACTIVE_SESSION_GUARD` forbidding active-session deletion).
  - Session ID generation and propagation across `McpServer` (with `_meta.session_id` override) and CLI `--session-id`.
- **Streamable HTTP MCP Transport (`2025-11-25`) & Lifecycle Notifications (`crates/wasmcp-mcp`):**
  - Single `/mcp` endpoint (`POST` JSON-RPC / inline SSE, `GET` session SSE stream, `DELETE` session termination → `204 No Content`, unknown/terminated sessions → `404` + JSON-RPC `-32002` `SessionError`), DNS-rebinding `Origin` protection (`403 Forbidden`), and `GET /healthz` readiness probe.
  - CLI `wasmcp serve --transport <stdio|http> --host 127.0.0.1 --port 8080`.
  - Lifecycle notifications: `notifications/progress` (for `_meta.progressToken`) and `notifications/tools/list_changed` (`capabilities.tools.listChanged = true`) across STDIO and Streamable HTTP SSE.
- **Remote MCP Server Proxy (`crates/wasmcp-dispatcher`):**
  - Declarative `[remote_mcp.<name>]` configuration in `~/.wasmcp/config.toml` with Streamable HTTP discovery under strict `discovery_timeout_ms` resilience (`remote_discovery_skipped` `WARN` telemetry on unreachable/slow remotes) and full unified guardrail enforcement + `bearer_token` redaction.
- **Legacy STDIO MCP Wrapper Bridge (`crates/wasmcp-dispatcher`):**
  - Host-only opt-in `[legacy_stdio.<name>]` in `~/.wasmcp/config.toml` (never allowed in project-local `.wasmcp.toml`) wrapping existing Python/Node STDIO MCP servers behind `wasmcp`'s Agent Profiles, JSON Schema checks, Circuit Breakers, Shadow Mode, HITL gates, `max_output_bytes` truncation, `kill_on_drop(true)`, and redacted `stderr` telemetry.
- **Optional Wasmtime Instance Pooling (`crates/wasmcp-runtime`, `crates/wasmcp-cli`):**
  - Validated `EngineConfig` / `PoolingConfig` + `RuntimeEngine::with_config(...)` (`InstanceAllocationStrategy::Pooling`) preserving strict fresh-`Store` isolation per call, exposed via CLI `--pooling` and `--pool-size <n>`.
- **Multi-Language TypeScript Reference Component (`components/ref-ts`):**
  - Non-Rust WASI Preview 2 component authored in TypeScript and compiled via `@bytecodealliance/componentize-js` directly against unmodified `wit/wasmcp-tool.wit` (`ts_inspect_text`, `ts_format_note`), verified end-to-end on both on-demand and pooled engines and in GitHub Actions CI (`ubuntu-latest` + `macos-15`).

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
