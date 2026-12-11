# `agy-connect` Connector (`wasmcp_agy_connect.wasm`)

Sandboxed **Antigravity (AGY)** agent connector targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-http-tool`. Communicates with a local Antigravity `ConversationService` Connect HTTP+JSON endpoint via `wasmcp:http` with zero filesystem, state, or subprocess privileges.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-http-tool`)
- **Outbound Network Allowlist:** `["127.0.0.1:*", "localhost:*"]` (loopback only; redirects blocked via `Policy::none()`)
- **Filesystem / State / Process:** all disabled (`process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`wasmcp:config`):**
  - **Required:** `agy_address`, `agy_csrf_token`
  - **Optional:** `agy_default_model`, `agy_project_id`

## Exported Tools

| Tool | Endpoint | Access Level | Hints | Inputs |
|---|---|---|---|---|
| `agy_list_conversations` | `ListConversations` | `read_only` | `idempotent`, `open_world` | `{ "page_size"?: 20, "page_token"?: "...", "project_id"?: "...", "tags"?: [...], "include_archived"?: false }` |
| `agy_get_conversation` | `GetConversation` | `read_only` | `idempotent`, `open_world` | `{ "conversation_id": "<id>" }` |
| `agy_create_conversation` | `CreateConversation` | `mutating` | `open_world`, `supports_dry_run` | `{ "title"?: "...", "prompt"?: "...", "model"?: "flash\|pro\|...", "tags"?: [...], "project_id"?: "..." }` |
| `agy_update_conversation` | `UpdateConversation` | `mutating` | `open_world`, `supports_dry_run` | `{ "conversation_id": "<id>", "title"?: "...", "archived"?: bool, "pinned"?: bool, "starred"?: bool, "tags"?: [...] }` |
| `agy_delete_conversation` | `DeleteConversation` | `destructive` | `open_world`, `requires_approval` | `{ "conversation_id": "<id>" }` *(HITL-gated)* |

## Build & Install

```bash
cargo build --release --manifest-path components/agy-connect/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_agy_connect.wasm \
  --manifest components/agy-connect/manifest.toml
```

## Configuration Examples

### Host Configuration (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`. Credentials are injected exclusively through `wasmcp:config` and scrubbed automatically from all `stderr` telemetry and errors.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.agy-connect]
# Local Antigravity server host:port (or full http://127.0.0.1:<port> URL)
agy_address = "127.0.0.1:42424"
# Antigravity CSRF token sent via `x-antigravity-csrf-token` header
agy_csrf_token = "replace-with-local-agy-csrf-token"
# Optional defaults applied when omitted from tool arguments
agy_default_model = "flash"
agy_project_id = "my-workspace"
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
