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

# Tech Spec — Legacy STDIO MCP Wrapper Bridge (`v02-legacy-stdio-bridge`)

Implements [`docs/prd/v02-legacy-stdio-bridge.md`](../prd/v02-legacy-stdio-bridge.md) for Issue #17. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

Extends `crates/wasmcp-dispatcher` with a third execution backend alongside Local WASM Components and Remote Streamable HTTP MCP servers while keeping the unidirectional pipeline from `constitution.md` intact:

```text
  MCP Client (STDIO / Streamable HTTP) / CLI
                         │
                         ▼
         crates/wasmcp-dispatcher (Dispatcher::new_async + invoke)
           • Unified Guardrail Pipeline:
             Kill Switch → Profile → Rate Limiter → Circuit Breaker
             → JSON Schema → Shadow Mode → HITL → Backend → Output Cap
                   ┌─────┼──────────────────────┐
                   ▼     ▼                      ▼
          Local WASM   Remote MCP         Legacy STDIO Bridge
          (Wasmtime)   (HTTP 2025-11-25)  (legacy_stdio::LegacyStdioClient)
                                             ├── stdin  (serialized JSON-RPC)
                                             ├── stdout (async ID multiplexer)
                                             └── stderr (async redacted telemetry)
```

## Interfaces

### 1. Workspace Dependencies (`Cargo.toml`)

- Add `"process"` to `tokio` features (`rt-multi-thread`, `time`, `sync`, `macros`, `io-util`, `io-std`, `net`, `process`). Zero new external crates required.

### 2. Legacy STDIO Bridge (`crates/wasmcp-dispatcher/src/legacy_stdio.rs`)

- `LegacyStdioServerConfig` (`Clone`, `PartialEq`, `Eq`, `Serialize`, `Deserialize`, custom `Debug` redacting `secrets`):
  - `command: String` (non-empty executable path or binary name; executed directly, never via shell)
  - `args: Vec<String>` (default empty)
  - `working_dir: Option<PathBuf>`
  - `env: BTreeMap<String, String>` (explicit non-secret env vars)
  - `secrets: BTreeMap<String, String>` (explicit secret env vars injected into child and registered with `Redactor`, printed as `"[REDACTED]"` in `Debug`)
  - `inherit_env: Vec<String>` (optional allowlist of parent env var names to pass through; by default child starts with `env_clear()` + `PATH` only so host secrets never leak implicitly)
  - `tool_prefix: Option<String>`
  - `discovery_timeout_ms: u64` (default `5000`, `> 0`)
  - `call_timeout_ms: u64` (default `30000`, `> 0`)
  - `max_output_bytes: usize` (default `65536`, `> 0`)
  - `max_access_level: Option<AccessLevel>`
  - `enabled: bool` (default `true`)
- `LegacyStdioClient`:
  - Spawns `tokio::process::Command::new(&config.command)` with `.args(&config.args)`, `.env_clear()`, explicit `PATH` (from parent if present) + `inherit_env` + `env` + `secrets`, optional `.current_dir(...)`, `.stdin(Stdio::piped())`, `.stdout(Stdio::piped())`, `.stderr(Stdio::piped())`, `.kill_on_drop(true)`.
  - Holds:
    - `name: String`, `config: LegacyStdioServerConfig`
    - `_child: tokio::sync::Mutex<Child>` (dropped with `LegacyStdioClient`, triggering `kill_on_drop`)
    - `stdin: tokio::sync::Mutex<ChildStdin>`
    - `pending: Arc<std::sync::Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>`
    - `next_id: AtomicU64`
    - `exited: Arc<AtomicBool>`
  - Background `stderr` reader task: reads line-by-line, emits `TelemetryEvent(LogLevel::Warn, EventType::GuestLog, ..., "legacy_stdio_stderr")` via `telemetry.emit_with_redactor(&ev, &redactor)`.
  - Background `stdout` reader task: reads line-by-line, parses JSON-RPC responses, delivers to `pending.remove(&id_key)`. On non-JSON stray line, emits redacted `WARN` `GuestLog` without crashing. On EOF/error, marks `exited = true` and fails all remaining `pending` entries with `"legacy STDIO process exited unexpectedly"`.
  - `spawn_and_discover(name, config, telemetry) -> Result<(Arc<Self>, Vec<DiscoveredLegacyTool>), String>`:
    - Spawns subprocess and performs `initialize` → `notifications/initialized` → `tools/list` under `discovery_timeout_ms`.
    - Maps MCP `ToolAnnotations` identically to `remote_mcp` (conservative default `AccessLevel::Mutating`, `destructiveHint: true` → `Destructive`, `readOnlyHint: true` → `ReadOnly`, `openWorldHint` defaults to `true`, filtering tools above `config.max_access_level`).
  - `call_tool(&self, remote_tool_name: &str, arguments: &Value, cancel: &CancellationHandle) -> Result<LegacyCallResult, RuntimeError>`:
    - Checks `exited` flag immediately (`LEGACY_PROCESS_EXITED`, `retryable: true`).
    - Registers `oneshot` waiter under unique request ID, writes compact single-line JSON-RPC `tools/call\n` + flush.
    - Races `oneshot` against `tokio::time::timeout(call_timeout)` and `cancel.cancelled()` via `tokio::select!`.
    - On cancellation: removes waiter, sends best-effort `notifications/cancelled` to child `stdin`, returns `RuntimeError::Cancelled`.
    - On timeout: removes waiter, sends best-effort `notifications/cancelled`, returns `RuntimeError::Timeout { timeout_ms }`.
    - On child exit/broken pipe: returns `RuntimeError::Invocation { code: "LEGACY_PROCESS_EXITED", message, retryable: true }` (feeds Circuit Breaker!).
    - On JSON-RPC error or MCP `isError: true`: returns redacted `RuntimeError::Invocation { code: "LEGACY_TOOL_ERROR", message, retryable: false }`.

### 3. Unified Dispatcher Integration (`crates/wasmcp-dispatcher/src/lib.rs`)

- `HostConfigFile`: adds `#[serde(default)] pub legacy_stdio: BTreeMap<String, LegacyStdioServerConfig>`, validated in `HostConfigFile::parse_toml`.
- `ToolSource`: adds `LegacyStdio { server_name: String, remote_tool_name: String }`.
- `CatalogEntry`: replaces `remote_client: Option<Arc<RemoteMcpClient>>` with `backend: ToolBackend` (`LocalWasm`, `RemoteMcp(Arc<RemoteMcpClient>)`, `LegacyStdio(Arc<LegacyStdioClient>)`).
- `Dispatcher::new_async`: discovers enabled `host_config.legacy_stdio` entries concurrently under their `discovery_timeout_ms`; failures emit `TelemetryEvent(LogLevel::Warn, EventType::ErrorOccurred, ..., "legacy_discovery_skipped")` and skip the failing bridge without blocking startup.
- `Dispatcher::invoke`: routes `ToolBackend::LegacyStdio` through the exact same guardrail pipeline, redacted `tool.invoke` / `tool.complete` / `error.occurred` telemetry, circuit breaker recording, and `max_output_bytes` truncation.

### 4. CLI (`crates/wasmcp-cli/src/main.rs`)

- `wasmcp doctor`: prints verified count of configured remote MCP servers and legacy STDIO bridges from `config.toml` (fail-fast if `config.toml` has invalid `[legacy_stdio.*]` syntax).
- `wasmcp list`, `wasmcp call`, `wasmcp serve` already use `Dispatcher::new_async` and thus automatically expose wrapped legacy STDIO tools.

## Data Model

`~/.wasmcp/config.toml` extension (strictly host-managed; never allowed in `.wasmcp.toml`):

```toml
[legacy_stdio.py_helper]
command = "python3"
args = ["-u", "/opt/mcp/helper.py"]
tool_prefix = "py"
discovery_timeout_ms = 5000
call_timeout_ms = 15000
max_output_bytes = 65536
max_access_level = "destructive"

[legacy_stdio.py_helper.env]
LOG_LEVEL = "info"

[legacy_stdio.py_helper.secrets]
UPSTREAM_API_KEY = "sk-legacy-secret"
```

## Acceptance Criteria Traceability

| AC | Implementation | Tests |
|---|---|---|
| AC-1 | `crates/wasmcp-dispatcher/src/legacy_stdio.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` (`test_legacy_stdio_config_validation_and_secret_redaction`) |
| AC-2 | `crates/wasmcp-dispatcher/src/legacy_stdio.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` (`test_legacy_stdio_discovery_and_timeout_resilience`) |
| AC-3 | `crates/wasmcp-dispatcher/src/legacy_stdio.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` (`test_legacy_stdio_full_guardrail_pipeline`) |
| AC-4 | `crates/wasmcp-dispatcher/src/legacy_stdio.rs` | `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` (`test_legacy_stdio_stderr_redacted_telemetry`) |
| AC-5 | `crates/wasmcp-dispatcher/src/legacy_stdio.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` (`test_legacy_stdio_crash_containment_and_circuit_breaker`) |
| AC-6 | `crates/wasmcp-cli/src/main.rs` | `crates/wasmcp-cli/tests/cli_smoke_test.rs` (`test_cli_legacy_stdio_bridge_end_to_end`) |

## Security

- **Host-Only Opt-In (`constitution.md` Security #1 & Layering #6):** `[legacy_stdio.*]` is parsed exclusively from host-managed `<registry>/config.toml` (never `.wasmcp.toml`), preventing malicious repositories from spawning host commands.
- **No Shell Execution:** Commands are executed directly via `tokio::process::Command::new(command).args(args)` with `env_clear()` by default (passing only `PATH`, explicit `inherit_env`, `env`, and `secrets`).
- **Secret Isolation & Redaction (`constitution.md` Security #6):** All `[legacy_stdio.<name>.secrets]` values are registered in `Redactor` and scrubbed from child `stderr` telemetry, error responses, and `Debug` representations.
- **No Leaked Subprocesses:** Every child process is configured with `kill_on_drop(true)`.
- **Zero `unsafe` Code:** All additions comply with `#![forbid(unsafe_code)]`.

## Open Questions

- None. All design choices align with `constitution.md`, ADRs `0001`/`0002`, and `docs/requirements.md` v0.3.
