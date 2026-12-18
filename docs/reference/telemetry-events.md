# Telemetry Events and Error Categories Reference

All telemetry events are emitted as compact, newline-delimited JSON objects strictly to `stderr` (`StderrSink`). Every free-text field passes through `Redactor` before serialization.

Sources: `crates/wasmcp-telemetry/src/lib.rs`, `crates/wasmcp-cli/src/main.rs`, `crates/wasmcp-dispatcher/src/{lib,access,legacy_stdio}.rs`, `crates/wasmcp-mcp/src/{lib,http,a2a,admin,approval_ipc}.rs`, `crates/wasmcp-policy/src/{hitl,error}.rs`, `crates/wasmcp-runtime/src/{engine,host,error}.rs`.

## Event Envelope (`TelemetryEvent`)

`SCHEMA_VERSION` is `"1.0.0"`. Optional fields with `None` are omitted from JSON output.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `schema_version` | string | yes | `"1.0.0"` | SemVer | Always `"1.0.0"`. |
| `timestamp` | string | yes | current UTC | `YYYY-MM-DDTHH:MM:SS.mmmZ` | RFC 3339 millisecond timestamp. |
| `level` | enum | yes | — | `DEBUG`, `INFO`, `WARN`, `ERROR` | Uppercase severity. |
| `event_type` | enum | yes | — | see table below | Dot-separated event name. |
| `trace_id` | string | yes | — | hex or literal | Correlation trace ID. |
| `span_id` | string | yes | — | hex or literal | Span ID. |
| `parent_span_id` | string | no | omitted | string | Parent span ID for nested/delegated calls. |
| `correlation_id` | string | no | omitted | string | Request identifier (`request_id`). |
| `session_id` | string | no | omitted | string | Active MCP session ID. |
| `agent_profile` | string | no | omitted | string | Active Agent Profile name. |
| `component` | string | no | omitted | string | Component ID, `remote:<name>`, `legacy:<name>`, `a2a:<name>`, `a2a:bridge`, or resource store name. |
| `tool` | string | no | omitted | string | Tool name. |
| `access_level` | string | no | omitted | `read_only`, `mutating`, `destructive` | Effective tool access level. |
| `duration_ms` | integer (`u64`) | no | omitted | `>= 0` | Execution duration in milliseconds. |
| `fuel_consumed` | integer (`u64`) | no | omitted | `>= 0` | Wasmtime fuel consumed (local components). |
| `status` | string | yes | — | see table below | Machine-readable status or error category. |
| `message` | string | no | omitted | string | Human-readable detail (redacted). |

**Redaction (`Redactor`):** Replaces with `[REDACTED]` (longest-first):
- Exact registered secret strings of length `>= 4` bytes.
- `Bearer <token>` (case-insensitive, `>= 8` token chars).
- Known token prefixes: `sk-`, `ghp_`, `gho_`, `github_pat_`, `AKIA`.
- Key-value patterns for `password`, `passwd`, `secret`, `api_key`/`api-key`, `access_token`/`access-token`, `auth_token`/`auth-token`.

---

## Event Types and Status Names

| key (`event_type`) | type (`status`) | required (`level`) | default (`component`) | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `tool.invoke` | `started` | `INFO` | component / server | — | Tool invocation started (runtime engine and dispatcher). |
| `tool.complete` | `ok` | `INFO` | component / server | — | Tool invocation succeeded. Includes `duration_ms` (and `fuel_consumed` for local WASM). |
| `policy.deny` | `denied` | `WARN` | component / server | — | Blocked by active Agent Profile or A2A target-skill check. |
| `policy.deny` | `read_only_kill_switch` | `WARN` | component / server | — | Blocked because `--read-only-mode` is active on a non-`read_only` tool. |
| `policy.no_profile` | `no_profile` | `INFO` | omitted | — | Emitted once at `wasmcp serve` startup when no profile is active; reports tool count and highest reachable access level. |
| `guardrail.trigger` | `rate_limited` | `WARN` | component / server | — | Rejected by per-tool rate limiter. |
| `guardrail.trigger` | `circuit_open` | `WARN` | component / server | — | Rejected because the tool's circuit breaker is open. |
| `guardrail.trigger` | `validation_failed` | `WARN` | component / server | — | Input JSON failed schema validation (including unknown parameters). |
| `guardrail.trigger` | `tool_shadowed` | `INFO` | component / server | — | Non-`read_only` call intercepted as a recorded no-op under `--shadow`. |
| `guardrail.trigger` | `output_truncated` | `WARN` | component / server | — | Tool output exceeded `max_output_bytes` and was truncated. |
| `approval.requested` | `approval_required` | `WARN` | component / server | — | HITL challenge issued; `message` contains `approval_id=<id>`. |
| `approval.confirmed` | `approval_confirmed` | `INFO` | omitted | — | Operator confirmed a pending approval out of band. |
| `approval.rejected` | `approval_rejected` | `WARN` | omitted | — | Operator rejected a pending or confirmed approval out of band. |
| `approval.expired` | `approval_expired` | `INFO` | omitted | — | Pending approval expired during lookup or periodic sweep. |
| `error.occurred` | `<error_category>` | `ERROR` | component / server | see below | Tool invocation failed in runtime or dispatcher (`status` is `err.category()`, e.g. `TimeoutError`, `InvocationError`; `A2AError` for remote A2A / lifecycle calls). |
| `error.occurred` | `remote_discovery_skipped` | `WARN` | `remote:<name>` (or omitted on join error) | — | Startup discovery failed for a `[remote_mcp]` server. |
| `error.occurred` | `legacy_discovery_skipped` | `WARN` | `legacy:<name>` (or omitted on join error) | — | Startup discovery failed for a `[legacy_stdio]` bridge. |
| `error.occurred` | `a2a_discovery_skipped` | `WARN` | `a2a:<name>` (or omitted on join error) | — | Startup discovery failed for a `[remote_a2a]` peer. |
| `error.occurred` | `remote_tool_rejected` | `WARN` | `remote:<name>` | — | Modern MCP (`2026-07-28`) tool skipped because of an invalid `x-mcp-header` annotation. |
| `error.occurred` | `access_claims_ignored` | `WARN` | server component | — | Server claimed `read_only` for listed tools, but `wasmcp` assigned `mutating`. |
| `error.occurred` | `access_levels_unmatched` | `WARN` | server component | — | Configured `access_levels` entries matched no tool/skill offered by the server. |
| `guest.log` | `guest_log` | guest-chosen (`DEBUG`–`ERROR`) | component | — | Log emitted by a WASM component via host logging import. |
| `guest.log` | `legacy_stdio_stderr` | `WARN` | `legacy:<name>` | — | Line read from a legacy STDIO bridge's `stderr` (`trace_id = "legacy-stderr"`). |
| `guest.log` | `legacy_stdio_non_json` | `WARN` | `legacy:<name>` | — | Non-JSON line read from a legacy STDIO bridge's `stdout` (`trace_id = "legacy-stdout"`). |
| `program.run` | `ok` | `INFO` | component | — | Configured host program exited with code `0`. |
| `program.run` | `exit_code` | `WARN` | component | — | Configured host program exited with a non-zero code. |
| `program.run` | `denied`, `invalid_param`, `busy`, `failed` | `WARN` | component | — | Program run refused or failed (`ProgramError::status`). |
| `program.run` | `aborted` | `WARN` | component | — | Program run dropped before completion (timeout, cancellation, or host shutdown). |
| `security.insecure_bind` | `insecure_bind` | `WARN` | omitted | — | Non-loopback listener started without auth via `--insecure-bind`. |
| `security.artifact_repinned` | `artifact_repinned` | `WARN` | component | — | Missing/mismatched `.cwasm` was recompiled from verified `.wasm` and re-pinned, or an unpinned v0.3 manifest digest was pinned. |
| `security.registry_permissions` | `registry_permissions` | `WARN` | omitted | — | Registry root or `config.toml`/`secrets.wcfg`/`secrets.key` is more permissive than `0700`/`0600`. |
| `security.signature_deprecated` | `signature_deprecated` | `WARN` | component | — | Loaded component carries a deprecated `wasmcp-v1` signature (binary only). |
| `security.approval_channel` | `approval_channel` | `WARN` | omitted | — | Local approval socket could not be created, or refused a peer with a foreign UID / unreadable credentials. |
| `security.secret_read_deprecated` | `secret_read_deprecated` | `WARN` | component | — | Legacy-ABI component read a `[config] secret_keys` entry in plaintext (emitted once per key per invocation). |
| `resource.limit_reached` | `resource_limit_reached` | `WARN` | store or source name | — | Host store full (`approvals`, `scoped_sessions`, `mcp_http_sessions`, `a2a_gateway_tasks`, `a2a_client_tasks`), first shadow drop (`shadow_records`), or frame/tool-list limit exceeded (`stdio`, `remote:<name>`, `legacy:<name>`, `a2a:<name>`). |

---

## Structured Error Categories

Returned by `DispatcherError::to_structured_json()` for MCP `isError: true` payloads and `wasmcp call` error output. Every payload includes `error_category`, `message`, and `retryable`.

| key (`error_category`) | type (`retryable`) | required (extra JSON fields) | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `UnknownToolError` | `false` | none | — | — | Requested tool name is not in the catalog. |
| `ManifestError` | `false` | none | — | — | Invalid manifest, profile, workspace config, schema, override, or missing required config key (`PolicyError::Manifest`, `RuntimeError::Manifest`). |
| `PermissionError` | `false` | none | — | — | Denied by profile, kill switch, `max_access_level`, WASI capability, or workspace boundary (`PolicyError::Permission`, `RuntimeError::Permission`). |
| `ValidationError` | `false` | none | — | — | Input JSON failed JSON Schema validation or contained unknown parameters (`PolicyError::Validation`). |
| `ApprovalRequiredError` | `false` | `approval` (object) | — | — | HITL confirmation required; retry with the returned `approval.approval_id` after out-of-band confirmation (`PolicyError::ApprovalRequired`). |
| `CircuitOpenError` | `true` | `tool`, `retry_after_ms` | — | — | Tool circuit breaker is open (`PolicyError::CircuitOpen`). |
| `ResourceLimitError` | `true` (policy) / `false` (runtime) | `tool`, `retry_after_ms` (rate limit); `store`, `limit` (host store); none (runtime) | — | — | `PolicyError::RateLimited` and `PolicyError::ResourceLimit` set `retryable = true`. `RuntimeError::ResourceLimit` (fuel exhausted or linear memory cap) sets `retryable = false`. |
| `SessionError` | `false` | none | — | — | Missing, expired, or revoked scoped session token (`PolicyError::Session`). |
| `LoadError` | `false` | none | — | — | Missing/invalid WASM binary or underlying filesystem I/O failure (`RuntimeError::Load`, `RuntimeError::Io`). |
| `IntegrityError` | `false` | none | — | — | SHA-256 digest mismatch, manifest digest mismatch, or signature verification failure (`RuntimeError::Integrity`). |
| `CancelledError` | `false` | none | — | — | Cooperative cancellation (`RuntimeError::Cancelled`). |
| `TimeoutError` | `true` | `timeout_ms` | — | — | Wall-clock execution timeout exceeded (`RuntimeError::Timeout`). |
| `RuntimeError` | `false` | none | — | — | Wasmtime trap, OOM, or guest panic contained by host (`RuntimeError::GuestTrap`). |
| `InvocationError` | dynamic (`bool`) | `code` | — | — | Component-reported error or host-generated invocation error (e.g. `FRAME_TOO_LARGE`, `LEGACY_PROCESS_TERMINATED`, both `retryable = false`). |
| `SerializationError` | `false` | none | — | — | Malformed JSON/TOML payload or serialization failure (`RuntimeError::Serialization`). |
| `A2AError` | dynamic (`bool`) | none | — | — | Remote A2A peer or transport error (`DispatcherError::A2a`). |

## Example

```json
{"schema_version":"1.0.0","timestamp":"2026-12-18T17:00:00.000Z","level":"WARN","event_type":"policy.deny","trace_id":"0123456789abcdef0123456789abcdef","span_id":"0123456789abcdef","agent_profile":"reader","component":"filesystem","tool":"write_file","access_level":"mutating","status":"denied","message":"tool `write_file` is not permitted by profile `reader`"}
```
