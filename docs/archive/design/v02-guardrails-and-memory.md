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

# Tech Spec — Operational Guardrails & Persistent Memory (`v02-guardrails-and-memory`)

Implements [`docs/prd/v02-guardrails-and-memory.md`](../prd/v02-guardrails-and-memory.md) for Issue #13. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

No new architectural layers or reverse dependencies are introduced. All additions strictly preserve the unidirectional runtime pipeline from `constitution.md`:

```text
CLI (wasmcp-cli) / MCP Frontend (wasmcp-mcp)
        │  (--read-only-mode, --shadow, --session-id, session propagation)
        ▼
Policy & Guardrail Layer (wasmcp-policy)
        │  • circuit_breaker (CircuitBreakerConfig, CircuitBreakerRegistry, CircuitState)
        │  • rate_limit      (RateLimitConfig, RateLimiterRegistry)
        │  • shadow          (ShadowRecord, ShadowRecorder)
        ▼
Dispatcher & Tool Manager (wasmcp-dispatcher)
        │  • Kill Switch (AtomicBool read_only_mode)
        │  • Guardrail pipeline order in Dispatcher::invoke
        │  • Dynamic filtering in Dispatcher::list_tools
        ▼
Wasmtime Runtime Engine (wasmcp-runtime — unchanged)
        │  • Existing permissions.state preopen (~/.wasmcp/state/<id>/ -> /state)
        │  • Existing InvocationContext.session_id propagation across WIT
        ▼
WASM Component (components/memory -> wasmcp_memory.wasm, wasm32-wasip2)
```

### Guardrail Execution Pipeline Order in `Dispatcher::invoke`

```text
Request
  1. Unknown tool lookup                  -> UnknownToolError (JSON-RPC -32602 over MCP)
  2. Global Kill Switch (read_only_mode)  -> PermissionError + telemetry `policy.deny`
  3. Agent Profile authorization          -> PermissionError + telemetry `policy.deny`
  4. Per-tool Rate Limiter                -> ResourceLimitError (retryable: true) + telemetry `guardrail.trigger`
  5. Per-tool Circuit Breaker (pre-check) -> CircuitOpenError (retryable: true) + telemetry `guardrail.trigger`
  6. JSON Schema Validation (zombie args) -> ValidationError + telemetry `guardrail.trigger`
  7. Tool Shadowing (if shadow_mode && access_level != ReadOnly)
        -> Record ShadowRecord + telemetry `guardrail.trigger` ("tool_shadowed")
        -> Return deterministic shadow DispatchOutput (guest NOT invoked)
  8. Dry-run & HITL Approval Check        -> ApprovalRequiredError + telemetry `approval.requested`
  9. Wasmtime Fresh-Store Execution
        -> Record success/failure in Circuit Breaker:
           • Ok(_)                              -> record_success()
           • Err(RuntimeError::Invocation { retryable: false, .. }) -> do NOT trip breaker (domain error)
           • Err(RuntimeError::Cancelled(_))    -> do NOT trip breaker (caller cancelled)
           • Err(RuntimeError::Timeout | Fuel | Memory | Trap | Invocation { retryable: true } | Load | ...) -> record_failure()
 10. Post-execution `max_output_bytes` Truncation + telemetry `guardrail.trigger`
```

Checking Kill Switch and Profile before Rate Limiter / Circuit Breaker ensures unauthorized calls cannot exhaust rate-limit tokens or half-open probe slots for authorized callers. Recording only runtime/transient failures in the Circuit Breaker prevents client-side schema typos or permanent domain errors (like invalid path or active-session deletion guard) from tripping the breaker for other callers.

## Interfaces

### 1. `crates/wasmcp-policy`

- `PolicyError` additions in `crates/wasmcp-policy/src/error.rs`:
  - `CircuitOpen { tool: String, retry_after_ms: u64 }` → `category() == "CircuitOpenError"`
  - `RateLimited { tool: String, retry_after_ms: u64 }` → `category() == "ResourceLimitError"`
- `crates/wasmcp-policy/src/circuit_breaker.rs`:
  - `CircuitState`: `Closed`, `Open`, `HalfOpen`
  - `CircuitBreakerConfig`:
    - `window_size: usize` (default `10`)
    - `min_calls: usize` (default `5`)
    - `failure_ratio_threshold: f64` (default `0.5`, trips when `failures / calls > threshold` or `>=`? Spec: `> failure_ratio_threshold`, e.g., >50% over window; also supports `consecutive_failures` if configured via `min_calls = 3, failure_ratio_threshold = 0.5`)
    - `cooldown: Duration` (default `30s`)
  - `CircuitBreakerRegistry`: thread-safe (`Mutex<HashMap<String, ToolCircuit>>`), exposes:
    - `new(config: CircuitBreakerConfig) -> Self`
    - `check_at(&self, tool: &str, now: Instant) -> Result<(), PolicyError>` & `check(&self, tool: &str)`
    - `record_success_at(&self, tool: &str, now: Instant)` & `record_success(&self, tool: &str)`
    - `record_failure_at(&self, tool: &str, now: Instant)` & `record_failure(&self, tool: &str)`
    - `state(&self, tool: &str) -> CircuitState`
    - `HalfOpen` admits a single in-flight probe at a time (`half_open_probe_in_flight: bool`), rejecting concurrent calls with `CircuitOpen` until the probe reports success (→ `Closed`, window cleared) or failure (→ `Open`, reset `opened_at`).
- `crates/wasmcp-policy/src/rate_limit.rs`:
  - `RateLimitConfig`:
    - `capacity: u32` (burst capacity, must be `>= 1`)
    - `refill_per_sec: f64` (tokens added per second, must be `> 0.0`)
  - `RateLimiterRegistry`: thread-safe (`Mutex<HashMap<String, TokenBucket>>`), exposes:
    - `new(config: RateLimitConfig) -> Self`
    - `try_acquire_at(&self, tool: &str, now: Instant) -> Result<(), PolicyError>` & `try_acquire(&self, tool: &str)`
    - Calculates `retry_after_ms` deterministically from remaining deficit divided by `refill_per_sec`.
- `crates/wasmcp-policy/src/shadow.rs`:
  - `ShadowRecord` (`Serialize`, `Deserialize`, `Debug`, `Clone`):
    - `tool: String`, `component_id: String`, `access_level: AccessLevel`, `canonical_input: String`, `agent_profile: Option<String>`, `session_id: Option<String>`, `trace_id: String`
  - `ShadowRecorder`: thread-safe (`Mutex<Vec<ShadowRecord>>`), exposes `new()`, `record(ShadowRecord)`, `records() -> Vec<ShadowRecord>`, `clear()`.

### 2. `crates/wasmcp-dispatcher`

- `GuardrailConfig` (`Debug`, `Clone`, `Default`):
  - `circuit_breaker: Option<CircuitBreakerConfig>` (default `None` for backwards-compatible default or `Some(CircuitBreakerConfig::default())` — let's default to `Some(CircuitBreakerConfig::default())` so circuit breakers are active by default with safe defaults `window_size: 10, min_calls: 5, failure_ratio_threshold: 0.5, cooldown: 30s`, and tests can customize or disable via `None`).
  - `rate_limit: Option<RateLimitConfig>` (default `None` unless configured, so burst test suites don't unexpectedly throttle unless enabled).
  - `read_only_mode: bool` (default `false`).
  - `shadow_mode: bool` (default `false`).
- `DispatcherConfig`:
  - Add `pub guardrails: GuardrailConfig` (with `#[derive(Default)]` on `GuardrailConfig`, plus a helper `DispatcherConfig::with_defaults(...)` or updating existing constructors cleanly).
- `Dispatcher` methods:
  - `list_tools(&self) -> Vec<RegisteredTool>`: filters `visible_tools` to `AccessLevel::ReadOnly` when `read_only_mode` is active.
  - `set_read_only_mode(&self, enabled: bool)` & `is_read_only_mode(&self) -> bool` (backed by `AtomicBool` for lock-free runtime kill switch).
  - `is_shadow_mode(&self) -> bool` & `shadow_recorder(&self) -> &Arc<ShadowRecorder>`.
  - `circuit_state(&self, tool: &str) -> Option<CircuitState>`.
- `DispatcherError::to_structured_json()`:
  - `PolicyError::CircuitOpen { retry_after_ms, .. }` → `{ "error_category": "CircuitOpenError", "message": ..., "retryable": true, "retry_after_ms": ... }`
  - `PolicyError::RateLimited { retry_after_ms, .. }` → `{ "error_category": "ResourceLimitError", "message": ..., "retryable": true, "retry_after_ms": ... }`

### 3. `crates/wasmcp-mcp`

- `McpServer`:
  - Stores `session_id: String` (default generated via `getrandom` as `sess-<16 hex chars>` in `McpServer::new`; configurable via `McpServer::with_session_id(dispatcher, session_id)`).
  - Exposes `session_id(&self) -> &str`.
  - On `tools/call`: reads optional `_meta.session_id` override, otherwise passes `Some(self.session_id.clone())` in `DispatchRequest.session_id`.
  - Non-fatal `isError: true` mapping automatically propagates `CircuitOpenError` and `ResourceLimitError` JSON via `DispatcherError::to_structured_json()`.

### 4. `crates/wasmcp-cli`

- `Commands::Serve`: add `--read-only-mode`, `--shadow`, `--session-id <id>`.
- `Commands::Call`: add `--read-only-mode`, `--shadow`, `--session-id <id>`.

### 5. `components/memory` (`wasmcp_memory.wasm`)

Exports 6 tools targeting `wasmcp-tool` world via `wasmcp-sdk`:

| Tool | Access Level | Idempotent | Requires Approval | Input | Output |
|---|---|---|---|---|---|
| `get_session_id` | `read_only` | `true` | `false` | `{}` | `{ session_id: Option<String> }` |
| `list_sessions` | `read_only` | `true` | `false` | `{}` | `{ sessions: Vec<String> }` |
| `load_session` | `read_only` | `true` | `false` | `{ session_id: String }` | `{ session_id: String, entries: BTreeMap<String, String> }` |
| `save_memory` | `mutating` | `true` | `false` | `{ key: String, value: String, session_id?: String }` | `{ session_id: String, key: String, saved: bool }` |
| `retrieve_memory` | `read_only` | `true` | `false` | `{ key: String, session_id?: String }` | `{ session_id: String, key: String, found: bool, value: Option<String> }` |
| `delete_session` | `destructive` | `false` | `true` | `{ session_id: String }` | `{ session_id: String, deleted: bool }` |

## Data Model

### Persistent Memory Layout under `/state` (`~/.wasmcp/state/memory/`)

- Directory structure: `/state/sessions/<validated_session_id>.json`
- Session ID validation inside `memory.wasm`:
  - Rejects empty IDs, IDs longer than 128 chars, or any character outside `[A-Za-z0-9._-]` (and rejects `.` / `..` / path separators) to prevent path traversal inside `/state`.
- File format: compact UTF-8 JSON object `BTreeMap<String, String>` mapping memory `key` → `value`.
- Atomic-like write pattern: ensure `/state/sessions` exists (`create_dir_all`), write session JSON file deterministically.
- Default session resolution for `save_memory` and `retrieve_memory`:
  - Uses explicit `input.session_id` if provided, otherwise falls back to `ctx.session_id`, otherwise `"default"`.
- Active-session deletion guard in `delete_session`:
  - If `ctx.session_id.as_deref() == Some(input.session_id.as_str())`, immediately returns `ToolError::permanent("ACTIVE_SESSION_GUARD", "cannot delete the currently active session")` without modifying `/state`.

## Acceptance Criteria Traceability

| AC | Implementation | Tests |
|---|---|---|
| AC-1 | `crates/wasmcp-policy/src/circuit_breaker.rs`, `error.rs` | `crates/wasmcp-policy/tests/guardrails_test.rs` (`test_circuit_breaker_state_transitions`) |
| AC-2 | `crates/wasmcp-policy/src/rate_limit.rs`, `error.rs` | `crates/wasmcp-policy/tests/guardrails_test.rs` (`test_rate_limiter_token_bucket_and_refill`) |
| AC-3 | `crates/wasmcp-dispatcher/src/lib.rs` (`read_only_mode`) | `crates/wasmcp-dispatcher/tests/guardrails_dispatcher_test.rs` (`test_kill_switch_global_read_only_mode`) |
| AC-4 | `crates/wasmcp-policy/src/shadow.rs`, `crates/wasmcp-dispatcher/src/lib.rs` | `crates/wasmcp-dispatcher/tests/guardrails_dispatcher_test.rs` (`test_tool_shadowing_records_without_executing`) |
| AC-5 | `crates/wasmcp-dispatcher/src/lib.rs`, `crates/wasmcp-mcp/src/lib.rs` | `crates/wasmcp-dispatcher/tests/guardrails_dispatcher_test.rs` (`test_dispatcher_circuit_breaker_and_rate_limit_pipeline`), `crates/wasmcp-mcp/tests/memory_and_guardrails_e2e_test.rs` (`test_mcp_guardrail_errors_non_fatal`) |
| AC-6 | `components/memory/{Cargo.toml,manifest.toml,src/lib.rs}` | `crates/wasmcp-mcp/tests/memory_and_guardrails_e2e_test.rs` (`test_memory_component_metadata_and_permissions`) |
| AC-7 | `components/memory/src/lib.rs`, `crates/wasmcp-mcp/src/lib.rs` | `crates/wasmcp-mcp/tests/memory_and_guardrails_e2e_test.rs` (`test_memory_session_persistence_and_retrieval`) |
| AC-8 | `components/memory/src/lib.rs` (`delete_session` guard) | `crates/wasmcp-mcp/tests/memory_and_guardrails_e2e_test.rs` (`test_memory_delete_session_active_guard_and_hitl`) |
| AC-9 | `crates/wasmcp-cli/src/main.rs` | `crates/wasmcp-cli/tests/cli_smoke_test.rs` (`test_cli_guardrail_flags_and_session_id`) |

## Security

- **Deny by Default (`constitution.md` Security #1):** `components/memory/manifest.toml` grants only `[permissions.state] enabled = true` and explicitly sets `filesystem.read = []`, `filesystem.write = []`, `network.outbound = []`, `process.execute = false`. The host preopens only `~/.wasmcp/state/memory/` at `/state`.
- **Path Traversal Prevention:** `memory.wasm` strictly validates `session_id` against `[A-Za-z0-9._-]` (blocking `/`, `\`, `..`) before constructing any path under `/state/sessions/`.
- **Non-Fatal Containment (`constitution.md` Strikte Regeln #1):** `CircuitOpenError` and `ResourceLimitError` return structured MCP `isError: true` payloads with `retryable: true` and `retry_after_ms`, never crashing the server.
- **HITL Enforcement (`constitution.md` Security #5):** `delete_session` is `destructive` (`requires_approval = true`), so it cannot execute silently without an out-of-band `approval_id`; even after approval, the guest active-session guard prevents self-deletion.
- **No `unsafe` Code:** All new host and guest code complies with `#![forbid(unsafe_code)]`.

## Open Questions

- None. All design choices align with `constitution.md`, ADRs `0001`/`0002`, and `docs/requirements.md` v0.3.
