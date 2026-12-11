# `opencode-connect` Connector (`wasmcp_opencode_connect.wasm`)

Sandboxed **OpenCode V2 HTTP Server** connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Delegates session and prompt operations to a local OpenCode server via host-enforced `wasmcp:http` with optional HTTP Basic Authentication injected solely from host config.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:*", "localhost:*"]` (loopback only; redirects blocked via `Policy::none()`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 20000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** `opencode_url`
  - **Optional:** `opencode_password`, `opencode_username` *(defaults to `"opencode"` when password is set)*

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

### Host Configuration (`~/.wasmcp/config.toml`)

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.opencode-connect]
opencode_url = "http://127.0.0.1:4096"
# Optional: when set, Basic Auth (`Authorization: Basic ...`) is injected by the connector
opencode_username = "opencode"
opencode_password = "replace-with-opencode-server-password"
```

### Without Authentication (Local Development Server)

```toml
# ~/.wasmcp/config.toml
[components.opencode-connect]
opencode_url = "http://127.0.0.1:4096"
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
