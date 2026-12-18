---
feature: v03-a2a-gateway
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.3.0
---

# Tech Spec — Native A2A Gateway & Host-Managed A2ATool Bridge (`v03-a2a-gateway`)

Implements [`docs/prd/v03-a2a-gateway.md`](../prd/v03-a2a-gateway.md) for Issue #28. [`constitution.md`](../../../constitution.md) takes strict precedence; unidirectional layering (`wasmcp-cli` → `wasmcp-mcp` → `wasmcp-dispatcher` → `wasmcp-policy` / `wasmcp-runtime`) is preserved without adding new crates or modifying `wit/`.

## Architecture

```text
  MCP Client (STDIO / HTTP)          Peer A2A Agent / Orchestrator
             │                                     │
             ▼                                     ▼
  ┌──────────────────────────────────────────────────────────┐
  │                 crates/wasmcp-mcp (Frontends)            │
  │    McpServer / StreamableHttpServer   │   A2aGateway     │
  │    (/mcp, /healthz)                   │   (Agent Card,   │
  │                                       │    POST / + SSE) │
  └──────────────────────────┬───────────────────────────────┘
                             ▼
  ┌──────────────────────────────────────────────────────────┐
  │               crates/wasmcp-dispatcher                   │
  │  Unified Guardrail Pipeline (Kill Switch, Profile, Rate, │
  │  Circuit Breaker, Schema, Shadow, HITL, Output Cap)      │
  ├────────────┬──────────────┬───────────────┬──────────────┤
  ▼            ▼              ▼               ▼              ▼
Local WASM  Remote MCP   Legacy STDIO    Remote A2A     A2A Task
Components  (HTTP)       Bridge          (A2ATool)      Lifecycle
```

## Component Design

### 1. A2A Protocol Gateway (`crates/wasmcp-mcp/src/a2a.rs`) — AC-1, AC-2

- **`A2aGatewayConfig`:**
  - `name: String` (default `"wasmcp"`), `description: String`, `public_url: String` (default derived from bound listener or configured URL), `version: String` (`env!("CARGO_PKG_VERSION")`), `allowed_origins: Vec<String>`, `bearer_token: Option<String>` (redacted in `Debug`).
- **Security Checks (AC-1):**
  - Reuses localhost DNS-rebinding `Origin` validation from `crates/wasmcp-mcp/src/http.rs` (`403 Forbidden` on untrusted `Origin`).
  - Optional Bearer authentication on `POST /` (and configurable): constant-time / exact token check returning `401 Unauthorized` when `bearer_token` is configured and header is missing or mismatched.
- **`GET /.well-known/agent-card.json` (AC-1):**
  - Dynamically maps `dispatcher.list_tools()` into A2A `skills` (`id`, `name`, `description`, `tags: [access_level]`, `inputModes`, `outputModes`), ensuring active Agent Profiles and runtime Read-Only Kill Switch filter A2A discovery identically to MCP `tools/list`.
  - Declares `preferredTransport: "JSONRPC"`, `capabilities: { streaming: true, pushNotifications: false, stateTransitionHistory: true }`, and `securitySchemes` when Bearer auth is enabled.
- **`POST /` JSON-RPC 2.0 + SSE Streaming (AC-1, AC-2):**
  - Methods:
    - `message/send` (alias `tasks/send`): extracts skill & structured/text arguments, creates/updates an `A2aTask` (`submitted` → `working`), invokes `dispatcher.invoke(DispatchRequest { ... })` with `request_id = Some(task_id)`, maps output to `Artifact` (`parts: [text, data?]`) and `state: "completed"`, maps `PolicyError::ApprovalRequired(challenge)` to `state: "input-required"` (including the `approval` challenge in task status metadata so callers can confirm out-of-band and re-submit with `approvalId`), maps cancellation to `state: "canceled"`, and other errors to `state: "failed"`.
    - `message/stream` (alias `tasks/sendSubscribe`): returns `text/event-stream` emitting JSON-RPC SSE frames: initial `TaskStatusUpdateEvent` (`state: "working"`, `final: false`), optional `TaskArtifactUpdateEvent` (`artifact`), and terminal `TaskStatusUpdateEvent` (`final: true`).
    - `tasks/get`: fetches a stored `A2aTask` by `params.id` (returns JSON-RPC `-32001` if unknown).
    - `tasks/list`: lists stored tasks with optional `contextId` / `state` filters.
    - `tasks/cancel`: marks the task `canceled` and invokes `dispatcher.cancel_request(&task_id)` for cooperative Wasmtime Epoch Interruption / async abort.

### 2. Host-Managed A2A Bridge & `A2ATool` (`crates/wasmcp-dispatcher/src/a2a.rs` & `lib.rs`) — AC-3, AC-4

- **`HostConfigFile.remote_a2a` (AC-3):**
  - `pub remote_a2a: BTreeMap<String, RemoteA2aServerConfig>` parsed only from host-managed `~/.wasmcp/config.toml` (never project-local `.wasmcp.toml`).
  - `RemoteA2aServerConfig`: `url`, `bearer_token` (redacted in `Debug`), `tool_prefix`, `discovery_timeout_ms` (default 5000), `call_timeout_ms` (default 30000), `max_output_bytes` (default 65536), `max_access_level: Option<AccessLevel>`.
  - `validate()` rejects empty server names, non-`http://`/`https://` URLs, and zero timeouts / output caps.
- **Discovery Resilience (AC-3):**
  - `Dispatcher::new_async` spawns parallel `JoinSet` tasks fetching `<url>/.well-known/agent-card.json` via `A2aClient::discover()` under `discovery_timeout_ms`.
  - Failures (unreachable, timeout, invalid JSON, HTTP error) emit a redacted `WARN` telemetry event (`status = "a2a_discovery_skipped"`) and skip the peer without failing startup.
- **`A2ATool` Skill Proxies & Task Lifecycle Tools (AC-4):**
  - Each discovered Agent Card skill registers as `ToolSource::RemoteA2a { server_name, skill_id }` named `<prefix>_<skill_id>` (default prefix = `server_name`) with strict Draft 2020-12 input schema (`{ message: string, task_id?: string, arguments?: object }`, `additionalProperties: false`).
  - Access level is derived from skill tags (`read_only` / `mutating` / `destructive`, defaulting to `mutating` when unspecified) and capped by `max_access_level` (skills exceeding the ceiling are skipped).
  - When at least one remote A2A server is configured (even if discovery skipped others), `Dispatcher` registers four host-managed `ToolSource::A2aLifecycle` tools:
    - `a2a_list_tasks` (`read_only`, `idempotent`)
    - `a2a_task_status` (`read_only`, `idempotent`)
    - `a2a_send_message` (`mutating`, `open_world`, `supports_dry_run`)
    - `a2a_cancel_task` (`mutating`, `open_world`)
  - `A2aTaskTracker` tracks every remote `task_id`, `server`, `skill`, `state`, and last status summary in thread-safe host memory.
  - `DispatcherError::A2a(String)` maps to standardized `error_category: "A2AError"` (`docs/requirements.md` §13.2) and scrubs registered `bearer_token` secrets via `Redactor` before returning or logging.

### 3. Dual-Protocol CLI (`crates/wasmcp-cli/src/main.rs`) — AC-5

- Extends `Commands::Serve` with:
  - `--a2a-port <u16>` (optional; when provided, launches `A2aGateway` concurrently with MCP STDIO or Streamable HTTP)
  - `--a2a-host <String>` (default `"127.0.0.1"`)
  - `--agent-name <String>` (default `"wasmcp"`)
  - `--agent-description <String>` (default `"wasmcp multi-agent WebAssembly runtime"`)
  - `--a2a-bearer-token <String>` (optional env `WASMCP_A2A_BEARER_TOKEN`)
- When `--a2a-port` is enabled alongside `--transport http` or `--transport stdio`, both listeners share the same `Arc<Dispatcher>` via `tokio::try_join!`, so profile, kill switch, circuit breakers, approvals, and telemetry stay unified.

## Verification Strategy — AC-6

- `crates/wasmcp-mcp/tests/a2a_gateway_test.rs`: covers `AC-1` and `AC-2` (Agent Card profile/kill-switch filtering, `Origin` 403, Bearer 401, `message/send`, HITL `input-required`, `message/stream` SSE event ordering, `tasks/get`, `tasks/list`, cooperative `tasks/cancel`).
- `crates/wasmcp-dispatcher/tests/a2a_bridge_test.rs`: covers `AC-3` and `AC-4` (`[remote_a2a.*]` validation, discovery timeout resilience & redacted `WARN`, live end-to-end `A2aGateway` ↔ `Dispatcher` `A2ATool` + 4 lifecycle tools, profiles, kill switch, shadow mode, circuit breaker, `max_output_bytes`, secret redaction).
- `crates/wasmcp-cli/tests/cli_smoke_test.rs`: covers `AC-5` (`wasmcp serve --transport http --port <p1> --a2a-port <p2>` dual-protocol smoke test).
- Full workspace gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) cover `AC-6`.
