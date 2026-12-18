---
feature: agent-connectors
status: archived
archive-after:
touches:
  - wit/**
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - components/agy-connect/**
  - components/opencode-connect/**
  - components/claude-connect/**
release: v0.2.1
---

# Tech Spec — Host HTTP Capability & Agent Connectors (`agent-connectors`)

Implements [`docs/prd/agent-connectors.md`](../prd/agent-connectors.md) for Issue #23. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

Follows the exact host-capability pattern established for `wasmcp:sqlite` (`constitution.md` Layering #1, #2, #7 and Security #1, #6):

```text
  MCP Client / CLI -> wasmcp-mcp -> wasmcp-policy -> wasmcp-dispatcher
                                                            │
                                                            ▼
                                               crates/wasmcp-runtime
                                                 • wasmcp:config   (secrets/endpoints)
                                                 • wasmcp:logging  (redacted telemetry)
                                                 • wasmcp:sqlite   (read-only SQLite)
                                                 • wasmcp:http     (NEW: egress allowlist,
                                                                    no redirects, timeout,
                                                                    cancel, size cap, redaction)
                                                            │
                                       ┌────────────────────┼────────────────────┐
                                       ▼                    ▼                    ▼
                          components/agy-connect  components/opencode-connect  components/claude-connect
                          (Connect HTTP+JSON)     (OpenCode V2 REST + Basic)   (Anthropic Messages API)
```

## Interfaces

### 1. WIT Contract (`wit/wasmcp-tool.wit`)

Additive additions to `package wasmcp:tool@0.3.0`:

```wit
/// Optional host-provided HTTP client capability enforcing manifest egress allowlists,
/// no-redirect SSRF protection, timeouts, response size limits, cancellation, and redaction.
interface http {
    record http-header {
        name: string,
        value: string,
    }

    record http-request {
        method: string,
        url: string,
        headers: list<http-header>,
        body: option<string>,
        timeout-ms: option<u64>,
    }

    record http-response {
        status: u16,
        headers: list<http-header>,
        body: string,
    }

    send: func(req: http-request) -> result<http-response, string>;
}

/// Extended world for HTTP-backed connector components using host-enforced egress allowlists.
world wasmcp-http-tool {
    import config;
    import logging;
    import http;
    export tool;
}

/// Internal host-superset world used by wasmcp-runtime to link all optional host capabilities once.
world wasmcp-host-tool {
    import config;
    import logging;
    import sqlite;
    import http;
    export tool;
}
```

Wasmtime's `Linker` links `WasmcpHostTool` once and seamlessly instantiates components targeting `wasmcp-tool`, `wasmcp-sqlite-tool`, or `wasmcp-http-tool`.

### 2. Host `wasmcp:http` Implementation (`crates/wasmcp-runtime/src/http.rs` & `wasi.rs`)

- **`wasi.rs` (`OutboundAllowEntry`):**
  - `pub port: Option<u16>` (`Some(port)` for exact `host:port`, `None` ONLY for explicit loopback wildcard entries `127.0.0.1:*`, `localhost:*`, `[::1]:*`).
  - Rejects wildcard ports for any non-loopback host (`ManifestError`), preserving strict deny-by-default egress control for remote hosts like `api.anthropic.com:443`.
  - Adds `is_host_port_allowed(allowlist: &[OutboundAllowEntry], host: &str, port: u16) -> bool`.
- **`http.rs` (`HostHttpClient`):**
  - Built once with `reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build()` (disabling redirects eliminates SSRF redirect bypasses to unallowlisted hosts or link-local metadata endpoints).
  - `send(&self, req, allowlist, deadline, cancel_flag, redactor)`:
    1. Rejects empty `allowlist` immediately (`"outbound HTTP denied: no permissions.network.outbound allowlist configured"`).
    2. Parses `req.url` via `reqwest::Url::parse`; permits only `http` and `https`.
    3. Extracts host and `port_or_known_default()`; verifies `is_host_port_allowed(allowlist, host, port)` — returns explicit permission error if denied.
    4. Validates HTTP method (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`).
    5. Computes effective timeout = `min(remaining_until_deadline, req.timeout_ms)` (rejects immediately if deadline expired or `cancel_flag` already set).
    6. Executes async request racing against effective timeout and `cancel_flag` polling/notification.
    7. Streams/reads response body up to `MAX_HTTP_RESPONSE_BYTES` (`2 * 1024 * 1024`), rejecting oversized bodies cleanly.
    8. Scrubs any error string via `redactor.redact_str(...)`.
- **`bindings.rs`, `host.rs`, `engine.rs`:**
  - `bindings.rs` binds `world: "wasmcp-host-tool"` (with async `http` import) so `wit_http::Host::send` runs asynchronously on the Tokio runtime without blocking worker threads!
  - `HostState` stores `http_client: Arc<HostHttpClient>` and `outbound_allowlist: Vec<OutboundAllowEntry>` parsed from `manifest.permissions.network.outbound`.

### 3. Connector Components (`components/`)

All three are standalone `wasm32-wasip2` crates listed in root `Cargo.toml` `[workspace].exclude`, using `wasmcp-sdk` (`#[wasmcp_tool]`), targeting `world: "wasmcp-http-tool"`, with zero filesystem/state/process permissions:

1. **`components/agy-connect` (`id = "agy-connect"`):**
   - Config: `required_keys = ["agy_address", "agy_csrf_token"]`, `optional_keys = ["agy_default_model", "agy_project_id"]`.
   - Network: `outbound = ["127.0.0.1:*", "localhost:*"]`.
   - Tools: `agy_list_conversations` (`read_only`), `agy_get_conversation` (`read_only`), `agy_create_conversation` (`mutating`, `supports_dry_run`), `agy_update_conversation` (`mutating`, `supports_dry_run`), `agy_delete_conversation` (`destructive`, `requires_approval`).
   - Sends `POST http://<agy_address>/product.v1.ConversationService/<Method>` with `Content-Type: application/json`, `Connect-Protocol-Version: 1`, `x-antigravity-csrf-token: <agy_csrf_token>`.

2. **`components/opencode-connect` (`id = "opencode-connect"`):**
   - Config: `required_keys = ["opencode_url"]`, `optional_keys = ["opencode_password", "opencode_username"]`.
   - Network: `outbound = ["127.0.0.1:*", "localhost:*"]`.
   - Tools: `opencode_list_sessions` (`read_only`), `opencode_get_session` (`read_only`), `opencode_get_messages` (`read_only`), `opencode_create_session` (`mutating`, `supports_dry_run`), `opencode_send_prompt` (`mutating`, `supports_dry_run`), `opencode_interrupt_session` (`mutating`), `opencode_delete_session` (`destructive`, `requires_approval`).
   - Calls OpenCode V2 `/api/session` endpoints with optional HTTP Basic Auth (`opencode:<password>` base64-encoded inside guest) and strict `session_id` path-segment validation (`[A-Za-z0-9._-]`, blocking `/` and `..`).

3. **`components/claude-connect` (`id = "claude-connect"`):**
   - Config: `required_keys = ["anthropic_api_key"]`, `optional_keys = ["anthropic_base_url", "anthropic_version", "claude_default_model"]`.
   - Network: `outbound = ["api.anthropic.com:443"]` (overridable in custom manifests for local proxy testing).
   - Tools: `claude_list_models` (`read_only`), `claude_send_message` (`mutating`, `supports_dry_run`), `claude_count_tokens` (`read_only`).
   - Sends `x-api-key` and `anthropic-version` (default `2023-06-01`) to `<base_url>/v1/models`, `/v1/messages`, `/v1/messages/count_tokens` (default base URL `https://api.anthropic.com`). Maps HTTP `429` and `5xx` to `ToolError::retryable(...)`, HTTP `4xx` to `ToolError::permanent(...)`.

## Data Model

No new persistent storage files. All connector endpoints and credentials live exclusively in host-managed `~/.wasmcp/config.toml` under `[components.agy-connect]`, `[components.opencode-connect]`, and `[components.claude-connect]`.

## Acceptance Criteria Traceability

| AC | Implementation | Tests |
|---|---|---|
| AC-1 | `wit/wasmcp-tool.wit`, `crates/wasmcp-runtime/src/{http,wasi,bindings,host,engine}.rs` | `crates/wasmcp-runtime/tests/http_host_test.rs` (`test_host_http_enforces_egress_allowlist_redirects_and_redaction`) |
| AC-2 | `crates/wasmcp-runtime/src/http.rs` | `crates/wasmcp-runtime/tests/http_host_test.rs` (`test_host_http_enforces_timeout_cancellation_and_size_cap`) |
| AC-3 | `components/agy-connect/{Cargo.toml,manifest.toml,src/lib.rs}` | `crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs` (`test_agy_connect_component_e2e`) |
| AC-4 | `components/opencode-connect/{Cargo.toml,manifest.toml,src/lib.rs}` | `crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs` (`test_opencode_connect_component_e2e`) |
| AC-5 | `components/claude-connect/{Cargo.toml,manifest.toml,src/lib.rs}` | `crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs` (`test_claude_connect_component_e2e`) |
| AC-6 | `components/{agy,opencode,claude}-connect`, `crates/wasmcp-dispatcher`, `crates/wasmcp-mcp` | `crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs` (`test_all_agent_connectors_unified_profiles_hitl_and_redaction`) |
| AC-7 | All crates & 3 components | `cargo fmt`, `cargo clippy` (workspace + 3 wasm components), `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge` |

## Security

- **Strict Deny-by-Default Egress (`constitution.md` Security #1):** Components with empty `permissions.network.outbound` cannot issue any `wasmcp:http` request; non-loopback wildcard ports are rejected as `ManifestError`; HTTP redirects are disabled (`Policy::none()`) to prevent SSRF redirect escapes.
- **Credential Isolation & Redaction (`constitution.md` Security #6):** `agy_csrf_token`, `opencode_password`, and `anthropic_api_key` are injected solely via `wasmcp:config/get` from host-managed `config.toml`, registered in `Redactor`, and scrubbed from all logs and error payloads.
- **Path-Segment Validation:** `opencode-connect` and `agy-connect` strictly validate IDs before interpolating URL paths to prevent path-traversal/URL-confusion attacks against local agent servers.
- **HITL Escalation (`constitution.md` Security #5):** `agy_delete_conversation` and `opencode_delete_session` are marked `destructive` + `requires_approval = true` so no agent can silently delete conversations or sessions.

## Open Questions

- None. All design decisions align with `constitution.md`, ADRs `0001`/`0002`, and `docs/requirements.md`.
