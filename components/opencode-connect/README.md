# `opencode-connect` Connector (`wasmcp_opencode_connect.wasm`)

Sandboxed **OpenCode v2.5 HTTP API** connector (manifest `0.3.0`) targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Local** (`http://127.0.0.1:49374`, the default `opencode service` background service) and **Cloud / Self-Hosted Remote** OpenCode servers (via `wasmcp install --allow-outbound <host:port>` with fail-closed Bearer `opencode_api_key` or Basic `opencode_password` authentication). Credentials stay in the host via `[config] secret_keys` and `secret-headers` (`prefixed` for Bearer, `basic` for HTTP Basic) and are redacted from HTTP responses, errors, and `stderr` telemetry.

## Capabilities & Limits (`manifest.toml`)

- **Manifest Version:** `0.3.0`
- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:49374", "localhost:49374"]` (loopback default for `opencode service`; redirects blocked via `Policy::none()`; add other local ports or cloud/self-hosted hosts with `wasmcp install --allow-outbound <host:port>`).
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 20000` (`[tool_overrides.opencode_wait_session] timeout_ms = 120000`), `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** none for local default (`http://127.0.0.1:49374`); in `cloud` mode or for any non-loopback `opencode_url`, `opencode_url` and at least one of `opencode_api_key` or `opencode_password` are enforced fail-closed
  - **Optional:** `opencode_mode` *(`"local"` default or `"cloud"`)*, `opencode_url` *(default `http://127.0.0.1:49374` in local)*, `opencode_api_key` *(Bearer token, preferred if set)*, `opencode_password` *(HTTP Basic Auth)*, `opencode_username` *(defaults to `"opencode"` when password is set)*
  - **Secret keys (`secret_keys`):** `opencode_api_key`, `opencode_password` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host via `secret-headers` as `Bearer ` or HTTP Basic)
  - **Address check (`opencode_url`):** accepts only a plain `http://` or `https://` address without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets. Any other address fails with `INVALID_CONFIG` without a request and without repeating the value.
  - **Error answers:** HTTP error answers from the server (`OPENCODE_UPSTREAM_ERROR`, `OPENCODE_UPSTREAM_TRANSIENT`) are cut to 2048 bytes.

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `opencode_list_sessions` | `GET /api/session` | `read_only` | `idempotent`, `open_world` | `{ "limit"?: 1..200, "search"?: "...", "directory"?: "..." }` |
| `opencode_get_session` | `GET /api/session/{id}` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>" }` |
| `opencode_get_messages` | `GET /api/session/{id}/message` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>", "limit"?: 1..200, "order"?: "asc" \| "desc" }` |
| `opencode_wait_session` | `POST /api/experimental/session/{id}/wait` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>", "timeout_ms"?: 1000..110000 }` *(default `100000`; returns retryable `OPENCODE_STILL_RUNNING` if still active)* |
| `opencode_list_permissions` | `GET /api/session/{id}/permission` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>" }` |
| `opencode_create_session` | `POST /api/session` | `mutating` | `open_world`, `supports_dry_run` | `{ "title"?: "...", "directory"?: "/abs/path", "model"?: "provider/model", "agent"?: "...", "parent_id"?: "<id>", "id"?: "<id>" }` *(`directory` must be absolute → sent as `location.directory`)* |
| `opencode_send_prompt` | `POST /api/session/{id}/prompt` *(+ `…/model` if `model` set)* | `mutating` | `open_world`, `supports_dry_run` | `{ "session_id": "<id>", "text": "<prompt>", "model"?: "provider/model", "delivery"?: "steer" \| "queue", "id"?: "<id>" }` |
| `opencode_set_model` | `POST /api/session/{id}/model` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ "session_id": "<id>", "model": "provider/model" }` |
| `opencode_interrupt_session` | `POST /api/session/{id}/interrupt` | `mutating` | `idempotent`, `open_world` | `{ "session_id": "<id>", "resume"?: true \| false }` *(no request body)* |
| `opencode_reply_permission` | `POST /api/session/{id}/permission/{requestID}/reply` | `mutating` | `open_world`, `supports_dry_run`, `requires_approval` | `{ "session_id": "<id>", "request_id": "<id>", "decision": "once" \| "always" \| "reject", "message"?: "..." }` *(HITL-gated)* |
| `opencode_delete_session` | `DELETE /api/session/{id}` | `destructive` | `open_world`, `requires_approval` | `{ "session_id": "<id>" }` *(HITL-gated)* |

## Build & Install

```bash
cargo build --release --manifest-path components/opencode-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_opencode_connect.wasm \
  --manifest components/opencode-connect/manifest.toml
```

## Configuration Examples

### Local Mode (`~/.wasmcp/config.toml`)

Targets the OpenCode v2.5 background service (`opencode service`) at `http://127.0.0.1:49374` by default (`opencode service status` prints the active address). If you run `opencode serve --port <p>` on another local port, set `opencode_url` to match and authorize that port at install time:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_opencode_connect.wasm \
  --manifest components/opencode-connect/manifest.toml \
  --allow-outbound 127.0.0.1:<p>
```

Authentication uses HTTP Basic with username `opencode`. For unattended use, configure a fixed password:
- **Background service:** `opencode service set password <your-password>`
- **Foreground server (`opencode serve`):** export `OPENCODE_PASSWORD=<your-password>` before starting; otherwise `opencode serve` generates a new random password on every start and the stored `opencode_password` stops working.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.opencode-connect]
opencode_mode = "local"
opencode_url = "http://127.0.0.1:49374"
# HTTP Basic Auth (`Authorization: Basic ...`, username defaults to "opencode"):
opencode_username = "opencode"
opencode_password = "replace-with-opencode-server-password"
```

### Cloud / Self-Hosted Remote Mode (`--allow-outbound`)

Authorize your explicit remote OpenCode `host:port` at install time with `--allow-outbound` and configure Bearer (`opencode_api_key`) or Basic auth (enforced fail-closed):

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_opencode_connect.wasm \
  --manifest components/opencode-connect/manifest.toml \
  --allow-outbound opencode.example.com:443
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.opencode-connect]
opencode_mode = "cloud"
opencode_url = "https://opencode.example.com"
# Preferred for cloud/reverse-proxy deployments (`Authorization: Bearer ...`):
opencode_api_key = "replace-with-opencode-bearer-token"
```

### Agent Profile Example (`~/.wasmcp/profiles/opencode-roles.toml`)

```toml
[profile.opencode_reader]
description = "Read-only transcript, status, and permission inspection"
max_access_level = "read_only"
enabled_tools = [
  "opencode_list_sessions",
  "opencode_get_session",
  "opencode_get_messages",
  "opencode_wait_session",
  "opencode_list_permissions",
]
```

## Delegation Round Trip

A complete delegated task lifecycle against OpenCode v2.5:

```bash
# 1. Create a session in an absolute project directory (preview first with --dry-run)
wasmcp call opencode_create_session \
  --input '{"title":"Fix clippy lints","directory":"/path/to/repo","model":"anthropic/claude-sonnet-5-5"}'

# 2. Enqueue a prompt (returns the enqueued item immediately)
wasmcp call opencode_send_prompt \
  --input '{"session_id":"ses_101","text":"Run cargo clippy and fix all warnings","delivery":"steer"}'

# 3. Wait until the session becomes idle (retry if it returns OPENCODE_STILL_RUNNING)
wasmcp call opencode_wait_session --input '{"session_id":"ses_101"}'

# 4. If OpenCode pauses for a tool permission, inspect it (see "Answering permission requests")
wasmcp call opencode_list_permissions --input '{"session_id":"ses_101"}'

# 5. Fetch the latest assistant reply
wasmcp call opencode_get_messages \
  --input '{"session_id":"ses_101","order":"desc","limit":1}'
```

### Answering permission requests (HITL)

`opencode_reply_permission` has `requires_approval = true`, so every call first returns an `ApprovalRequiredError` with an `approval_id`, under every profile. `wasmcp call` cannot complete this flow (it has no way to pass an `approval_id`). Use an MCP client against `wasmcp serve` together with the Admin API:

1. The MCP client calls `opencode_reply_permission`; wasmcp answers with `ApprovalRequiredError` and an `approval_id`.
2. A human confirms out of band: `wasmcp serve --admin-port 9998` with `WASMCP_ADMIN_BEARER_TOKEN` set, then
   `curl -X POST -H "Authorization: Bearer $WASMCP_ADMIN_BEARER_TOKEN" http://127.0.0.1:9998/approvals/<approval_id>/confirm`
3. The MCP client repeats the identical `tools/call` with `"_meta": {"approval_id": "<approval_id>"}`.

Prefer `decision: "once"`. `always` stores a durable allow rule in OpenCode for that project, and `reject` stops the request. On Unix, operators can also confirm or reject pending approvals locally with `wasmcp approvals list | confirm <id> | reject <id>`. To avoid permission prompts in unattended delegation altogether, restrict the delegate with OpenCode's own project `permissions` (`opencode.json`).

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List OpenCode sessions
wasmcp call opencode_list_sessions --input '{"limit":10}'

# Preview session creation without making network calls
wasmcp call opencode_create_session \
  --input '{"title":"Refactor parser","directory":"/path/to/repo"}' \
  --dry-run

# Switch the model on an existing session
wasmcp call opencode_set_model \
  --input '{"session_id":"ses_101","model":"anthropic/claude-sonnet-5-5"}'

# Interrupt an active run (optionally resuming queued steering input)
wasmcp call opencode_interrupt_session \
  --input '{"session_id":"ses_101","resume":false}'

# Safely validate destructive deletion in shadow mode
wasmcp call opencode_delete_session --input '{"session_id":"ses_101"}' --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "opencode_send_prompt",
    "arguments": {
      "session_id": "ses_101",
      "text": "Explain the failing clippy lint",
      "delivery": "steer"
    }
  }
}
```

## Testing

Contract-validated end-to-end tests verify every request body emitted by the connector against the trimmed OpenCode v2.5.1 OpenAPI 3.1 fixture (`crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json`):

```bash
cargo test -p wasmcp-mcp --test opencode_connect_v2_e2e_test
```

To also run the optional live check against a local OpenCode v2.5 service, set `WASMCP_OPENCODE_LIVE_URL` and `WASMCP_OPENCODE_LIVE_PASSWORD`:

```bash
WASMCP_OPENCODE_LIVE_URL="http://127.0.0.1:49374" \
WASMCP_OPENCODE_LIVE_PASSWORD="replace-with-opencode-server-password" \
  cargo test -p wasmcp-mcp --test opencode_connect_v2_e2e_test
```
