---
feature: host-resource-bounds
status: archived
archive-after:
touches:
  - crates/wasmcp-policy/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - docs/adr/0011-host-resource-bounds.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Host Resource Bounds for Stores and Bridged Frames

This spec implements `docs/prd/host-resource-bounds.md` under ADR 0011. It needs no WIT change and no new dependency.

## 1. Configuration (`crates/wasmcp-policy/src/limits.rs`), AC-6

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostLimits {
    pub max_pending_approvals: usize,           // 1024
    pub max_scoped_sessions: usize,             // 1024
    pub max_mcp_http_sessions: usize,           // 1024
    pub mcp_http_session_idle_secs: u64,        // 3600
    pub max_a2a_tasks: usize,                   // 1024
    pub a2a_terminal_task_retention_secs: u64,  // 3600
    pub a2a_active_task_retention_secs: u64,    // 86_400
    pub max_shadow_records: usize,              // 10_000
    pub max_frame_bytes: usize,                 // 4 MiB
    pub sweep_interval_secs: u64,               // 60
}
impl Default for HostLimits { .. }
impl HostLimits { pub fn validate(&self) -> Result<(), PolicyError> }
```

- **Validation.** `validate` rejects zero and any value above the upper bound of ADR 0011 decision 5. For `max_frame_bytes` the range is `64 KiB..=64 MiB`. The `PolicyError::Manifest` message names the key, for example `` `limits.max_frame_bytes` must be between 65536 and 67108864 ``.
- **Host config.** `HostConfigFile` (`crates/wasmcp-dispatcher/src/lib.rs`) gets `#[serde(default)] pub limits: HostLimits`, and `parse_toml` calls `limits.validate()`. A workspace `.wasmcp.toml` has no `limits` key: `WorkspaceConfig` already denies unknown keys.
- **Startup order.** `wasmcp serve` loads `HostConfigFile` once, before it creates the stores. `build_dispatcher` takes the loaded config instead of reading the file a second time.

Shared pieces in the same module:

```rust
/// A store whose expired entries can be removed by the periodic sweeper.
pub trait Sweep: Send + Sync {
    fn store_name(&self) -> &'static str;
    /// Removes expired entries and returns how many were removed.
    fn sweep(&self) -> usize;
}
```

- **New error variant.** `PolicyError::ResourceLimit { store: &'static str, limit: usize }` has category `ResourceLimitError`. In `DispatcherError::to_structured_json` it carries `"retryable": true`, `"store"` and `"limit"`.
- **New telemetry event.** `EventType::ResourceLimitReached` is serialized as `"resource.limit_reached"` (WARN). `wasmcp_telemetry::resource_limit_event(source, limit, message)` builds it: `component` names the store (`approvals`, ...) or the frame source (`legacy:<name>`, `stdio`, the component id of a remote tool), and `message` ends with `(limit <n>)`.

## 2. Approval store (`crates/wasmcp-policy/src/hitl.rs`), AC-1

- **Limit.** `ApprovalStore` gets `max_entries: usize`, with a default of `HostLimits::default().max_pending_approvals`. `with_limits(self, max_entries)` sets it. `new` and `with_telemetry` are unchanged. The store emits `resource.limit_reached` itself, so the event needs a store built `with_telemetry`, as `wasmcp serve` does; the refusal itself does not depend on it.
- **Issuing when full.** `issue_for_mode` takes the lock and checks `len() >= max_entries`. If the store is full, it removes every expired entry under the same lock and remembers them. It checks the count again. If the store is still full, it releases the lock, emits `resource.limit_reached` and returns `PolicyError::ResourceLimit { store: "approvals", .. }`. Expired entries it removed emit `approval.expired` after the lock is released, as `take_expired` already does.
- **Sweep.** `impl Sweep for ApprovalStore`: `sweep` removes every entry past its deadline, in any state, and emits `approval.expired` for each one.
- **Ordering.** The CSPRNG nonce is drawn before the capacity check. A full store therefore never issues a challenge, and a broken CSPRNG still fails closed as before.

## 3. Scoped sessions (`crates/wasmcp-policy/src/session.rs`), AC-2

- **Limit.** `SessionStore` gets `max_entries` and `with_limits`.
- **Issuing when full.** `issue` first sweeps expired and revoked entries if the store is full. If it is still full, it returns `PolicyError::ResourceLimit { store: "scoped_sessions", .. }`. `sweep` removes expired and revoked entries from both maps under a consistent lock order: `by_id` first, then `id_by_token_hash`.
- **Admin API.** `crates/wasmcp-mcp/src/admin.rs` maps `ResourceLimit` to `503 Service Unavailable` with body `{"error","error_category":"ResourceLimitError","store","limit","retryable":true}`. `AdminServer::with_telemetry(sink)` sets an optional sink for `resource.limit_reached`; without it, current callers keep working.

## 4. MCP HTTP sessions (`crates/wasmcp-mcp/src/http.rs`), AC-2

- **Activity tracking.** `HttpSession` gets `last_seen: Mutex<Instant>`. Every `POST` and `GET` (SSE) that names the session updates it while holding the sessions read lock; `GET` also subscribes to `notify_tx` under that lock. The sweeper needs the write lock, so it cannot expire a session between lookup and activity. `DELETE` removes the session.
- **Limits.** `StreamableHttpServer::with_config_and_limits(dispatcher, config, &HostLimits)` takes `max_mcp_http_sessions` and `mcp_http_session_idle_secs`. `with_config` keeps its signature and uses the defaults, so `StreamableHttpConfig` struct literals stay valid.
- **Limit on `initialize`.** If the map is full and the session id is new, the server first removes idle sessions. If it is still full, it answers `503` with a JSON-RPC error (`code: -32000`, `data: {"error_category":"ResourceLimitError","store":"mcp_http_sessions","limit":n,"retryable":true}`) and emits `resource.limit_reached`. Re-initializing an existing session id always succeeds.
- **Idle expiry.** A session is idle when `now - last_seen > session_idle` and `notify_tx.receiver_count() == 0`, which means no SSE stream is open. `HttpState: Sweep` removes idle sessions. A removed session answers `404 SessionError` like an unknown one.
- **Sweeper handle.** `StreamableHttpServer::sweep_handle(&self) -> Weak<dyn Sweep>`.

## 5. A2A tasks, AC-3

**Gateway (`crates/wasmcp-mcp/src/a2a.rs`)**

- **Tracking updates.** `A2aTask` gets a private `#[serde(skip)] updated_at: Option<Instant>`, set by every `upsert_task`. `A2aGateway::with_config_and_limits(dispatcher, config, &HostLimits)` takes `max_a2a_tasks` and both retention times; `with_config` uses the defaults.
- **Limit for new tasks.** Before a task runs, `has_room_for(task_id)` checks the map. A new task id over `max_a2a_tasks` is refused after a retention sweep. `message/send` and `message/stream` then answer with a JSON-RPC error (`-32000`, data as in §4, `store: "a2a_gateway_tasks"`), and the dispatcher is not invoked. Updating an existing task always succeeds.
- **Retention.** The sweep removes terminal tasks (`completed`, `failed`, `canceled`, `rejected`) older than `terminal_retention` and every other task older than `active_retention`, both measured from `updated_at`.
- **Sweeper handle.** `A2aGateway::sweep_handle()`.

**Client tracker (`crates/wasmcp-dispatcher/src/a2a.rs`)**

- **Per-record timestamp.** `A2aTaskTracker` gets `max_entries`, the two retention durations and `updated_at` per record.
- **Pre-send check.** `ensure_capacity(&self, server, task_id: Option<&str>) -> Result<(), PolicyError>` runs before any HTTP request in `send_message`. If the store is full, it sweeps first, then refuses with `ResourceLimit { store: "a2a_client_tasks" }`. The peer is never contacted.
- **Race after the request.** `send_message`, `get_task` and `cancel_task` call `ensure_capacity` before contacting the peer. `upsert` returns `false` for a new key over the limit, which can only happen when two such calls race past `ensure_capacity`. It keeps the existing records and does not track the new task; the task result is still returned to the caller. The same holds for the gateway's `upsert_task`.
- **Error mapping.** `A2aClientError` gets `kind: A2aErrorKind` (`Peer`, `FrameTooLarge`, `TrackerFull { limit }`). `into_dispatcher_error` maps `FrameTooLarge` to the non-retryable invocation error `FRAME_TOO_LARGE` and `TrackerFull` to `PolicyError::ResourceLimit { store: "a2a_client_tasks" }`. The dispatcher emits `resource.limit_reached` for both.
- **Sweeper handle.** `impl Sweep`. `Dispatcher::sweep_handles()` returns the tracker if A2A is configured.

## 6. Shadow recorder (`crates/wasmcp-policy/src/shadow.rs`), AC-4

- **Ring buffer.** `ShadowRecorder` keeps a `VecDeque` capped at `max_records` (`with_capacity_limit`, `capacity_limit()`). When full, `record` drops the oldest record and increments `dropped`.
- **First drop.** The first drop returns `RecordOutcome::FirstDrop`. The dispatcher then emits `resource.limit_reached` (`store: "shadow_records"`).
- **API.** `records()`, `len()`, `clear()` and the new `dropped()` stay public.

## 7. Periodic sweeper (`crates/wasmcp-mcp/src/limits.rs`), AC-1..AC-3

```rust
pub fn spawn_sweeper(interval: Duration, stores: Vec<Weak<dyn Sweep>>) -> tokio::task::JoinHandle<()>
```

- **Loop.** The task uses `tokio::time::interval` with `MissedTickBehavior::Delay`. On every tick it upgrades each `Weak`, calls `sweep`, and drops stores that are gone. It stops when every store is gone.
- **Interval.** `spawn_sweeper` uses at least one second, so a zero interval cannot panic `tokio::time::interval`.
- **Panics and poisoning.** A panicking `sweep` is a bug and is not caught; it ends the sweeper task, and stores are then purged only on access (when full). `ApprovalStore` and `SessionStore` fail closed on a poisoned lock (`issue` errors, `sweep` returns 0); the HTTP session map and the A2A gateway and tracker recover the inner value.
- **Wiring.** `wasmcp serve` loads `HostConfigFile` once and passes it to `build_dispatcher` (bundled with the approval store and telemetry in `HostServices`). It spawns one sweeper with the approval store, the session store, `Dispatcher::sweep_handles()` and the `sweep_handle()` of the HTTP and A2A servers it started. In STDIO mode the sweeper is aborted when the transport ends.

## 8. Frame limits, AC-5

**Shared reader (`crates/wasmcp-dispatcher/src/frame.rs`)**

```rust
pub enum LineRead { Line(Vec<u8>), Eof, TooLong { kept: Vec<u8> } }
pub enum Overflow { Stop, DiscardRest }
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(r: &mut R, max: usize, overflow: Overflow)
    -> io::Result<LineRead>;
pub async fn read_bounded_body(resp: reqwest::Response, max: usize) -> Result<Vec<u8>, BodyError>;
pub enum BodyError { TooLarge { max: usize }, Read(String) }
```

- **`read_bounded_line`** uses `fill_buf`/`consume` and never holds more than `max + 1` bytes. The `\n` and a `\r` right before it do not count toward `max` and are not returned, so an exact-limit line ends in `\n` or `\r\n`. On overflow, `Stop` returns at once. `DiscardRest` consumes input up to and including the next `\n` (or EOF) without storing it, then returns `TooLong`.
- **`read_bounded_body`** first rejects a `Content-Length` above `max`. It then reads with `Response::chunk()` and stops as soon as the running total exceeds `max`.

**Callers**

- **Legacy STDIO stdout (`legacy_stdio.rs`).** `spawn_and_discover_with_limit(.., max_frame_bytes)` is new; `spawn_and_discover` uses the default. The client stores `Arc<tokio::sync::Mutex<Child>>` and `terminated: Arc<Mutex<Option<String>>>`. The stdout task reads with `Overflow::Stop`. On `TooLong` it:
  1. emits `resource.limit_reached` (`frame_source: "legacy:<name>"`);
  2. sets the termination reason `legacy STDIO bridge `<name>` terminated: a frame exceeded max_frame_bytes (<n>)`;
  3. calls `start_kill()`;
  4. sets `exited` and drains all pending calls under the pending-map lock, failing them with that reason.

  A call registers its response waiter under the same lock and only if `exited` is not set, so no call can register after the drain and wait until its timeout. Later calls return the same reason as a non-retryable invocation error, code `FRAME_TOO_LARGE`.
- **Legacy STDIO stderr.** It reads with `DiscardRest`. On `TooLong` it emits `resource.limit_reached` (`legacy:<name>`, "legacy STDIO stderr line truncated") and logs the kept prefix with a `[truncated]` marker.
- **Remote MCP (`remote_mcp.rs`, `post_jsonrpc`) and A2A client (`a2a.rs`, discovery and `send`).** Both use `read_bounded_body(resp, max_frame_bytes)`. On `TooLarge` the call fails as non-retryable with code `FRAME_TOO_LARGE`, and the host emits the event. At discovery an oversized response skips that peer (`remote_discovery_skipped` / `a2a_discovery_skipped`) and the dispatcher emits the event for `remote:<name>` / `a2a:<name>`. The A2A discovery timeout covers reading the Agent Card body. The limit reaches these clients through their per-server config, filled from `HostConfigFile.limits` by `Dispatcher::new_async`.
- **Host STDIO transport (`crates/wasmcp-mcp/src/lib.rs`).** The read loop uses `read_bounded_line(.., DiscardRest)` with `Dispatcher::host_limits().max_frame_bytes`. On `TooLong` it sends `-32700 "Parse error: frame exceeds max_frame_bytes (<n>)"` with `id: null`, emits the event, and continues with the next line.

## 9. Request bodies, AC-6

The limits exist already (`DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES)` on all three routers). The new tests send `1 MiB + 1` bytes to `/mcp`, the A2A endpoint and `/sessions` and expect `413`.

## 10. Tests

| AC | Test file | What it shows |
|---|---|---|
| AC-1 | `crates/wasmcp-policy/tests/resource_bounds_test.rs` | A full store refuses with `ResourceLimit`. Existing approvals still confirm and redeem. Expired entries do not count. `sweep` emits `approval.expired`. |
| AC-1 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | A destructive call against a full store returns structured `ResourceLimitError` with `retryable: true`. |
| AC-2 | `crates/wasmcp-policy/tests/resource_bounds_test.rs` | Session limit, and a sweep of expired and revoked sessions. |
| AC-2 | `crates/wasmcp-mcp/tests/resource_bounds_http_test.rs` | `initialize` gets `503` when full. An idle session is swept and answers `404`. A session with an open SSE stream is kept. Admin `POST /sessions` gets `503`. |
| AC-2 | `crates/wasmcp-mcp/tests/resource_bounds_http_test.rs` | The sweeper runs on its (clamped) interval and ends once its stores are dropped. |
| AC-3 | `crates/wasmcp-mcp/tests/resource_bounds_http_test.rs` | The gateway refuses a new task when full. Retention sweep. |
| AC-3 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | `A2aTaskTracker` retention for terminal and active tasks; updates always fit. |
| AC-3 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | `a2a_send_message` with a full tracker is refused and the peer's request counter stays 0. |
| AC-4 | `crates/wasmcp-policy/tests/resource_bounds_test.rs` | Ring buffer, the `dropped` count and `FirstDrop`. |
| AC-6 | `crates/wasmcp-policy/tests/resource_bounds_test.rs` | `HostLimits` defaults and range validation. |
| AC-5 | `crates/wasmcp-dispatcher/src/frame.rs` (unit tests) | `read_bounded_line` with `Stop` and `DiscardRest`, exact-limit, `\r\n` and EOF-without-newline lines. |
| AC-5 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | A legacy Python fixture that prints an oversized line is terminated, its calls fail with `FRAME_TOO_LARGE`, another bridge keeps working, and an oversized stderr line is logged truncated; both emit the event. Oversized remote MCP and A2A responses (axum) fail. Oversized discovery responses skip the peer and emit the event. |
| AC-5 | `crates/wasmcp-mcp/tests/resource_bounds_http_test.rs` | Host STDIO: an oversized line gives `-32700`, and the next request is answered. |
| AC-6 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | `[limits]` parsing: defaults, unknown key, zero, out of range. |
| AC-6 | `crates/wasmcp-mcp/tests/fail_closed_listeners_test.rs` | `413` on all three frontends (existing test from PR #61, now also tagged for this feature). |
| AC-7 | `crates/wasmcp-dispatcher/tests/resource_bounds_dispatch_test.rs` | ADR 0011 is accepted, and the docs cite it. |
