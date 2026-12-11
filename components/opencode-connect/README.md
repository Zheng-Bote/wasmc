# `opencode-connect` Connector (`wasmcp_opencode_connect.wasm`)

Sandboxed **OpenCode V2 HTTP Server** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Local** (`http://127.0.0.1:4096`, default, optional Basic or Bearer auth) and **Cloud / Self-Hosted Remote** OpenCode servers (via `wasmcp install --allow-outbound <host:port>` with fail-closed Bearer `opencode_api_key` or Basic `opencode_password` authentication). Credentials are injected exclusively through `wasmcp:config` and scrubbed in both guest errors and host telemetry.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:*", "localhost:*"]` (loopback default; redirects blocked via `Policy::none()`; add cloud/self-hosted hosts with `wasmcp install --allow-outbound <host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 20000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** none for local default (`http://127.0.0.1:4096`); in `cloud` mode or for any non-loopback `opencode_url`, `opencode_url` and at least one of `opencode_api_key` or `opencode_password` are enforced fail-closed
  - **Optional:** `opencode_mode` *(`"local"` default or `"cloud"`)*, `opencode_url` *(default `http://127.0.0.1:4096` in local)*, `opencode_api_key` *(Bearer token, preferred if set)*, `opencode_password` *(HTTP Basic Auth)*, `opencode_username` *(defaults to `"opencode"` when password is set)*

## Exported Tools

| Tool | HTTP Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `opencode_list_sessions` | `GET /api/session` | `read_only` | `idempotent`, `open_world` | `{ "limit"?: 20, "search"?: "...", "directory"?: "..." }` |
| `opencode_get_session` | `GET /api/session/{id}` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>" }` |
| `opencode_get_messages` | `GET /api/session/{id}/message` | `read_only` | `idempotent`, `open_world` | `{ "session_id": "<id>" }` |
| `opencode_create_session` | `POST /api/session` | `mutating` | `open_world`, `supports_dry_run` | `{ "title"?: "...", "directory"?: "..." }` |
| `opencode_send_prompt` | `POST /api/session/{id}/prompt` | `mutating` | `open_world`, `supports_dry_run` | `{ "session_id": "<id>", "text": "<prompt>", "model"?: "..." }` |
| `opencode_interrupt_session` | `POST /api/session/{id}/interrupt` | `mutating` | `open_world` | `{ "session_id": "<id>" }` |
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

Works out-of-the-box against a local `opencode serve` on `http://127.0.0.1:4096` (optional Basic or Bearer auth):

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.opencode-connect]
opencode_mode = "local"
opencode_url = "http://127.0.0.1:4096"
# Optional: Basic Auth (`Authorization: Basic ...`) when password is set:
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
description = "Read-only transcript and session inspection"
max_access_level = "read_only"
enabled_tools = [
  "opencode_list_sessions",
  "opencode_get_session",
  "opencode_get_messages",
]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List OpenCode sessions
wasmcp call opencode_list_sessions --input '{"limit":10}'

# Create a new OpenCode session (preview first with --dry-run)
wasmcp call opencode_create_session \
  --input '{"title":"Refactor parser","directory":"/path/to/repo"}' \
  --dry-run

# Send a prompt to an existing session
wasmcp call opencode_send_prompt \
  --input '{"session_id":"ses_101","text":"Run unit tests and summarize any failures"}'

# Read session message transcript
wasmcp call opencode_get_messages --input '{"session_id":"ses_101"}'

# Interrupt an active run
wasmcp call opencode_interrupt_session --input '{"session_id":"ses_101"}'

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
      "text": "Explain the failing clippy lint"
    }
  }
}
```
