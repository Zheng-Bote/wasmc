# `agy-connect` Connector (`wasmcp_agy_connect.wasm`)

Sandboxed **Antigravity (AGY)** agent connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Supports both **Local** Antigravity `ConversationService` instances (`http://127.0.0.1:<port>` with `x-antigravity-csrf-token`) and **Cloud / Self-Hosted Remote** Antigravity endpoints (`https://<host>` via `wasmcp install --allow-outbound <host:port>` with Bearer `agy_api_key` and/or `agy_csrf_token`), with zero filesystem, state, or subprocess privileges. Credentials stay in the host via `[config] secret_keys` and `secret-headers` and are redacted from HTTP responses, errors, and `stderr` telemetry.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.4.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `[]` (no default outbound address because `agy_address` is mandatory and its local port changes; redirects blocked via `Policy::none()`; grant the target with `wasmcp install --allow-outbound 127.0.0.1:<port>` or `<host:port>`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required at runtime:** `agy_address` and at least one of `agy_csrf_token` or `agy_api_key` (enforced fail-closed)
  - **Optional:** `agy_mode` *(`"local"` default `http://`, or `"cloud"` default `https://` for bare `host:port`)*, `agy_csrf_token` *(`x-antigravity-csrf-token`)*, `agy_api_key` *(`Authorization: Bearer`)*, `agy_default_model`, `agy_project_id`
  - **Secret keys (`secret_keys`):** `agy_csrf_token`, `agy_api_key` (unreadable via `config.get`; checked with `config.is-set` and inserted by the host via `secret-headers`)
  - **Address check (`agy_address`):** accepts a plain `http://` or `https://` address (or bare `host:port`, prefixed with `http://` in `local` mode and `https://` in `cloud` mode) without user name, query, fragment, backslash, control characters, or spaces; IPv6 hosts need brackets. Any other address fails with `INVALID_CONFIG` without a request and without repeating the value.
  - **Error answers:** HTTP error answers from the server (`AGY_UPSTREAM_ERROR`, `AGY_UPSTREAM_TRANSIENT`) are cut to 2048 bytes.

## Exported Tools

| Tool | Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `agy_list_conversations` | `ListConversations` | `read_only` | `idempotent`, `open_world` | `{ "page_size"?: 20, "page_token"?: "...", "project_id"?: "...", "tags"?: [...], "include_archived"?: false }` |
| `agy_get_conversation` | `GetConversation` | `read_only` | `idempotent`, `open_world` | `{ "conversation_id": "<id>" }` |
| `agy_create_conversation` | `CreateConversation` | `mutating` | `open_world`, `supports_dry_run` | `{ "title"?: "...", "prompt"?: "...", "model"?: "flash\|pro\|...", "tags"?: [...], "project_id"?: "..." }` |
| `agy_update_conversation` | `UpdateConversation` | `mutating` | `open_world`, `supports_dry_run` | `{ "conversation_id": "<id>", "title"?: "...", "archived"?: bool, "pinned"?: bool, "starred"?: bool, "tags"?: [...] }` |
| `agy_delete_conversation` | `DeleteConversation` | `destructive` | `open_world`, `requires_approval` | `{ "conversation_id": "<id>" }` *(HITL-gated)* |

## Build & Install

Because `manifest.toml` ships with `outbound = []`, grant your Antigravity endpoint at install time with `--allow-outbound 127.0.0.1:<port>` (or knowingly `--allow-outbound 127.0.0.1:*` if your local server picks a new port on restart):

```bash
cargo build --release --manifest-path components/agy-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_agy_connect.wasm \
  --manifest components/agy-connect/manifest.toml \
  --allow-outbound 127.0.0.1:<port>
```

## Configuration Examples

### Local Mode (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`. Credentials are declared in `secret_keys`, inserted by the host via `secret-headers`, and redacted from HTTP responses, errors, and `stderr` telemetry. Authorize the configured local port at install time:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_agy_connect.wasm \
  --manifest components/agy-connect/manifest.toml \
  --allow-outbound 127.0.0.1:42424
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.agy-connect]
agy_mode = "local"
# Local Antigravity server host:port (defaults to http:// in local mode)
agy_address = "127.0.0.1:42424"
# Antigravity CSRF token sent via `x-antigravity-csrf-token` header
agy_csrf_token = "replace-with-local-agy-csrf-token"
# Optional defaults applied when omitted from tool arguments
agy_default_model = "flash"
agy_project_id = "my-workspace"
```

### Cloud / Self-Hosted Remote Mode (`--allow-outbound`)

Authorize your explicit remote Antigravity `host:port` at install time with `--allow-outbound` and configure Bearer auth (`agy_api_key`, optionally alongside `agy_csrf_token`):

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_agy_connect.wasm \
  --manifest components/agy-connect/manifest.toml \
  --allow-outbound agy.example.com:443
```

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.agy-connect]
agy_mode = "cloud"
# Bare host:port defaults to https:// in cloud mode (or specify full https:// URL)
agy_address = "agy.example.com:443"
agy_api_key = "replace-with-agy-bearer-token"
agy_default_model = "pro"
```

### Agent Profile Example (`~/.wasmcp/profiles/agy-roles.toml`)

```toml
[profile.agy_observer]
description = "Read-only Antigravity conversation inspection"
max_access_level = "read_only"
enabled_tools = ["agy_list_conversations", "agy_get_conversation"]

[profile.agy_operator]
description = "Create/update conversations; destructive deletes require HITL"
max_access_level = "destructive"
enabled_tools = [
  "agy_list_conversations",
  "agy_get_conversation",
  "agy_create_conversation",
  "agy_update_conversation",
  "agy_delete_conversation",
]
require_approval_for = ["destructive"]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List recent Antigravity conversations
wasmcp call agy_list_conversations --input '{"page_size":10}'

# Inspect a specific conversation
wasmcp call agy_get_conversation --input '{"conversation_id":"conv-123"}'

# Dry-run creating a new conversation (no HTTP call made)
wasmcp call agy_create_conversation \
  --input '{"title":"Nightly Triage","prompt":"Review failed CI runs","tags":["ci","triage"]}' \
  --dry-run

# Pin and star an existing conversation
wasmcp call agy_update_conversation \
  --input '{"conversation_id":"conv-123","pinned":true,"starred":true}'

# Validate destructive deletion safely in shadow mode
wasmcp call agy_delete_conversation \
  --input '{"conversation_id":"conv-123"}' \
  --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "agy_create_conversation",
    "arguments": {
      "title": "Architecture Review",
      "prompt": "Summarize open PRs",
      "model": "pro"
    }
  }
}
```
