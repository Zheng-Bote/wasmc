---
feature: v02-streamable-http-and-remote-mcp
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.2.0
---

# Tech Spec — Streamable HTTP Transport, Remote MCP Proxy & Lifecycle Notifications (`v02-streamable-http-and-remote-mcp`)

Implements [`docs/prd/v02-streamable-http-and-remote-mcp.md`](../prd/v02-streamable-http-and-remote-mcp.md) for Issue #15. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

Preserves the unidirectional layering from `constitution.md` (`CLI` / `MCP Frontend` → `Policy` → `Dispatcher` → `Runtime` → `Components`):

```text
  MCP Client (STDIO or Streamable HTTP 2025-11-25: POST/GET/DELETE /mcp)
                         │
                         ▼
         crates/wasmcp-mcp (McpServer + http::StreamableHttpServer)
           • Session table (Mcp-Session-Id -> broadcast SSE sender)
           • Origin validation (localhost / allowlist)
           • notifications/progress & notifications/tools/list_changed
                         │
                         ▼
         crates/wasmcp-dispatcher (Dispatcher::new_async + invoke)
           • Unified Policy & Guardrail Pipeline (Kill Switch, Profile,
             Rate Limiter, Circuit Breaker, Schema, Shadow, HITL, Output Cap)
           • Tools-changed broadcast channel (tokio::sync::broadcast)
                   ┌─────┴──────────────────────┐
                   ▼                            ▼
     Local WASM Components              Remote MCP Servers
     (crates/wasmcp-runtime)        (remote_mcp::RemoteMcpClient
                                     over Streamable HTTP / reqwest)
```

## Interfaces

### 1. Workspace Dependencies (`Cargo.toml`)

- `tokio`: add `"net"` feature (`rt-multi-thread`, `time`, `sync`, `macros`, `io-util`, `io-std`, `net`).
- `axum = { version = "0.8.9", default-features = false, features = ["json", "tokio", "http1"] }`.
- `reqwest = { version = "0.13.5", default-features = false, features = ["json", "rustls"] }`.
- `futures-util = "0.3.34"`.

### 2. Remote MCP Proxy & Broadcast in `crates/wasmcp-dispatcher`

- `crates/wasmcp-dispatcher/src/remote_mcp.rs`:
  - `RemoteMcpServerConfig` (`Debug`, `Clone`, `Serialize`, `Deserialize`):
    - `url: String` (must start with `http://` or `https://`)
    - `bearer_token: Option<String>` (never logged; registered with `Redactor` on errors/telemetry)
    - `tool_prefix: Option<String>` (optional `<prefix>_<tool>` namespace prefix to avoid collisions)
    - `discovery_timeout_ms: u64` (default `5000`, must be `> 0`)
    - `call_timeout_ms: u64` (default `30000`, must be `> 0`)
    - `max_output_bytes: usize` (default `65536`, must be `> 0`)
    - `max_access_level: Option<AccessLevel>` (optional tightening cap for discovered remote tools)
  - `RemoteMcpClient`: wraps `reqwest::Client`, server `name`, `config`, and negotiated `session_id: Mutex<Option<String>>`:
    - `discover(&self) -> Result<Vec<DiscoveredRemoteTool>, String>`: sends `initialize` (capturing `Mcp-Session-Id` response header), `notifications/initialized`, and `tools/list` under `tokio::time::timeout(discovery_timeout)`. Maps MCP `ToolAnnotations` conservatively:
      - `destructiveHint == Some(true)` → `AccessLevel::Destructive`
      - else if `readOnlyHint == Some(true)` → `AccessLevel::ReadOnly`
      - else → `AccessLevel::Mutating` (safe default when annotations are absent!)
    - `call_tool(&self, remote_tool_name: &str, arguments: &Value, request_id: &str, cancel: &CancellationHandle) -> Result<RemoteCallResult, RuntimeError>`:
      - Sends Streamable HTTP `POST` `tools/call` with `Authorization: Bearer <token>` (when configured) and `Mcp-Session-Id` (when negotiated), racing against `tokio::time::timeout(call_timeout)` and `cancel.cancelled()`.
      - If cancelled, emits best-effort `notifications/cancelled` to remote and returns `RuntimeError::Cancelled`.
      - If remote returns MCP `isError: true`, maps into `RuntimeError::Invocation { code: "REMOTE_TOOL_ERROR", message, retryable: false }` (redacted!).
      - If HTTP/transport fails or times out, maps into `RuntimeError::Timeout` or `RuntimeError::Invocation { code: "REMOTE_TRANSPORT_ERROR", retryable: true }` (feeds Circuit Breaker!).
- `HostConfigFile` (`crates/wasmcp-dispatcher/src/lib.rs`):
  - Adds `#[serde(default)] pub remote_mcp: BTreeMap<String, RemoteMcpServerConfig>`.
  - Validates every `RemoteMcpServerConfig` during `HostConfigFile::load_optional`.
- `ToolBackend` (internal enum on `RegisteredTool` / catalog entry):
  - `LocalWasm { component_id: String }`
  - `RemoteMcp { server_name: String, remote_tool_name: String, client: Arc<RemoteMcpClient> }`
- `DispatcherConfig`:
  - Existing sync `Dispatcher::new(cfg)` continues working identically for local-only tests/callers.
  - New `pub async fn Dispatcher::new_async(cfg: DispatcherConfig) -> Result<Self, DispatcherError>`:
    - Loads local WASM components from `Registry`.
    - Merges `cfg.host_config.remote_mcp` entries and runs discovery concurrently/bounded under each server's `discovery_timeout_ms`.
    - On discovery error/timeout: emits `TelemetryEvent(LogLevel::Warn, EventType::ErrorOccurred, ..., "remote_discovery_skipped")` with redacted error message, and skips the broken remote server without failing startup!
    - Checks cross-source namespace collisions across local + discovered remote tools.
    - Validates active `AgentProfile` against the unified catalog.
- Catalog change notifications:
  - `tools_changed_tx: tokio::sync::broadcast::Sender<()>` (capacity 16)
  - `pub fn subscribe_tools_changed(&self) -> tokio::sync::broadcast::Receiver<()>`
  - `pub fn notify_tools_changed(&self)`
  - `set_read_only_mode(&self, enabled: bool)` calls `notify_tools_changed()` whenever the mode actually changes.

### 3. Streamable HTTP & Lifecycle Notifications in `crates/wasmcp-mcp`

- `crates/wasmcp-mcp/src/lib.rs`:
  - `initialize` returns `"capabilities": { "tools": { "listChanged": true } }`.
  - Extracts optional `_meta.progressToken` (`Value::String` or `Value::Number`) on `tools/call`:
    - Before invoking `dispatcher.invoke`, emits `{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":<tok>,"progress":0,"total":100,"message":"invoking <tool>"}}`.
    - After completion (success or error), emits `{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":<tok>,"progress":100,"total":100,"message":"completed <tool>"}}`.
  - In `McpServer::serve` (STDIO): spawns a lightweight listener on `dispatcher.subscribe_tools_changed()` forwarding `{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}` onto `tx` (terminated cleanly when reader EOFs and in-flight tasks finish).
- `crates/wasmcp-mcp/src/http.rs`:
  - `StreamableHttpConfig`:
    - `allowed_origins: Vec<String>` (empty means localhost-only default: `http://localhost`, `https://localhost`, `http://127.0.0.1`, `https://127.0.0.1`, `http://[::1]`, `https://[::1]` with any port)
  - `StreamableHttpServer`:
    - Holds `dispatcher: Arc<Dispatcher>`, `config: StreamableHttpConfig`, `sessions: Arc<RwLock<HashMap<String, HttpSession>>>`.
    - Each `HttpSession` holds `id: String`, `initialized: AtomicBool`, and `notify_tx: broadcast::Sender<Value>` (capacity 64).
    - Background task forwards `dispatcher.subscribe_tools_changed()` into every active session's `notify_tx`.
    - Routes:
      - `GET /healthz` → `200 OK` JSON `{ "status": "ok", "server": "wasmcp", "version": ..., "tools": <count>, "read_only_mode": <bool> }`
      - `POST /mcp`:
        - Validates `Origin` header (`403 Forbidden` if present and untrusted).
        - Parses JSON-RPC 2.0 request object (`-32700` parse error / `-32600` invalid request with `400 Bad Request`).
        - For `initialize`: allocates a new `HttpSession`, returns `200 OK` with `Mcp-Session-Id: <id>` header and `application/json` body (or `text/event-stream` if `Accept` prefers SSE).
        - For non-`initialize` requests: if `Mcp-Session-Id` header is provided, looks it up in `sessions` — if missing/terminated, returns `404 Not Found` with JSON-RPC error `-32002` (`SessionError: unknown or terminated session`).
        - For notifications (`notifications/initialized`, `notifications/cancelled`): processes and returns `202 Accepted` with empty body.
        - For `tools/call`:
          - If client sends `Accept: text/event-stream` AND includes `_meta.progressToken`, streams inline SSE events (`notifications/progress` start → `notifications/progress` complete → final JSON-RPC response) with `Content-Type: text/event-stream`.
          - Otherwise returns `200 OK` `application/json` (and still pushes `notifications/progress` to the session's `GET /mcp` SSE stream when `_meta.progressToken` is present).
      - `GET /mcp`:
        - Validates `Origin` header (`403 Forbidden` if untrusted).
        - Requires valid active `Mcp-Session-Id` (`400 Bad Request` if header omitted, `404 Not Found` if unknown/terminated).
        - Returns `text/event-stream` (`axum::response::sse::Sse`) streaming `notifications/tools/list_changed` and `notifications/progress` JSON-RPC frames as SSE `message` events with keep-alive.
      - `DELETE /mcp`:
        - Validates `Origin` header (`403 Forbidden` if untrusted).
        - Requires valid `Mcp-Session-Id`; removes session from `sessions` and returns `204 No Content` (or `404 Not Found` if unknown).
    - Exposes `router(&self) -> axum::Router` and `serve_listener(&self, listener: TcpListener) -> io::Result<()>` + `serve_addr(&self, addr: SocketAddr) -> io::Result<()>` (supporting ephemeral port `:0` binding in tests).

### 4. CLI (`crates/wasmcp-cli/src/main.rs`)

- `TransportMode` (`clap::ValueEnum`): `Stdio`, `Http`.
- `Commands::Serve`:
  - `--transport <stdio|http>` (default `stdio`)
  - `--host <addr>` (default `127.0.0.1`)
  - `--port <port>` (default `8080`)
- `build_dispatcher_async(...)` calls `Dispatcher::new_async(...)` so `[remote_mcp.*]` in `<registry>/config.toml` works across `serve`, `call`, and `list`.

## Data Model

`~/.wasmcp/config.toml` schema extension (backwards-compatible via `#[serde(default)]`):

```toml
[components.git]
default_branch = "main"

[remote_mcp.docs]
url = "http://127.0.0.1:9001/mcp"
bearer_token = "secret-token"
tool_prefix = "docs"
discovery_timeout_ms = 5000
call_timeout_ms = 30000
max_output_bytes = 65536
```

## Acceptance Criteria Traceability

| AC | Implementation | Tests |
|---|---|---|
| AC-1 | `crates/wasmcp-mcp/src/http.rs` | `crates/wasmcp-mcp/tests/streamable_http_test.rs` (`test_streamable_http_mcp_lifecycle_and_session_termination`) |
| AC-2 | `crates/wasmcp-mcp/src/http.rs` (`validate_origin`, `/healthz`) | `crates/wasmcp-mcp/tests/streamable_http_test.rs` (`test_streamable_http_origin_protection_and_healthz`) |
| AC-3 | `crates/wasmcp-mcp/src/lib.rs`, `http.rs` (`notifications/progress`) | `crates/wasmcp-mcp/tests/streamable_http_test.rs` (`test_notifications_progress_stdio_and_http_sse`) |
| AC-4 | `crates/wasmcp-dispatcher/src/lib.rs`, `crates/wasmcp-mcp/src/{lib,http}.rs` | `crates/wasmcp-mcp/tests/streamable_http_test.rs` (`test_notifications_tools_list_changed_stdio_and_http_sse`) |
| AC-5 | `crates/wasmcp-dispatcher/src/remote_mcp.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/remote_mcp_test.rs` (`test_remote_mcp_discovery_timeout_resilience`) |
| AC-6 | `crates/wasmcp-dispatcher/src/remote_mcp.rs`, `lib.rs` | `crates/wasmcp-dispatcher/tests/remote_mcp_test.rs` (`test_remote_mcp_unified_guardrails_and_redaction`) |
| AC-7 | `crates/wasmcp-dispatcher/src/lib.rs` (`HostConfigFile`) | `crates/wasmcp-dispatcher/tests/remote_mcp_test.rs` (`test_host_config_parses_and_validates_remote_mcp`) |
| AC-8 | `crates/wasmcp-cli/src/main.rs` (`--transport http`) | `crates/wasmcp-cli/tests/cli_smoke_test.rs` (`test_cli_serve_streamable_http_transport`) |

## Security

- **Localhost-Only Default Binding & DNS Rebinding Protection:** `wasmcp serve --transport http` binds to `127.0.0.1:8080` by default and rejects untrusted `Origin` headers with `403 Forbidden`.
- **Conservative Remote Tool Safety Mapping:** Remote MCP tools without explicit `readOnlyHint: true` default to `AccessLevel::Mutating` (and `destructiveHint: true` maps to `AccessLevel::Destructive`, enforcing HITL approval).
- **Credential Isolation & Redaction (`constitution.md` Security #6):** Remote `bearer_token` values from `config.toml` are sent exclusively in outbound HTTP `Authorization` headers and scrubbed via `wasmcp_telemetry::Redactor` from any error payloads or telemetry events.
- **STDIO Framing Purity (`constitution.md` Layering #5):** Over STDIO, `notifications/progress` and `notifications/tools/list_changed` are compact single-line JSON-RPC 2.0 frames on `stdout`; all diagnostics remain strictly on `stderr`.
- **Zero `unsafe` Code:** All additions comply with `#![forbid(unsafe_code)]`.

## Open Questions

- None. All design choices align with `constitution.md`, MCP `2025-11-25` Streamable HTTP spec, and `docs/requirements.md` v0.3.
