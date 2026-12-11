# `memory` Component (`wasmcp_memory.wasm`)

Persistent session key-value memory component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-tool`. Designed for multi-agent cross-cycle state persistence and operation deduplication without bloating LLM context windows.

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-tool`)
- **State:** `enabled = true` (isolated exclusively to `~/.wasmcp/state/memory/`)
- **Filesystem / Network / Process:** disabled (`read = []`, `write = []`, `outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 5000`, `max_memory_mb = 64`, `max_fuel = 15_000_000`, `max_output_bytes = 65536`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `get_session_id` | `read_only` | `idempotent` | `{}` |
| `list_sessions` | `read_only` | `idempotent` | `{}` |
| `load_session` | `read_only` | `idempotent` | `{ "session_id": "<id>" }` |
| `retrieve_memory` | `read_only` | `idempotent` | `{ "key": "<key>", "session_id"?: "<id>" }` |
| `save_memory` | `mutating` | `idempotent`, `supports_dry_run` | `{ "key": "<key>", "value": "<text>", "session_id"?: "<id>" }` |
| `delete_session` | `destructive` | `requires_approval` | `{ "session_id": "<id>" }` *(forbids deleting active session via `ACTIVE_SESSION_GUARD`)* |

## Build & Install

```bash
cargo build --release --manifest-path components/memory/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_memory.wasm \
  --manifest components/memory/manifest.toml
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# Inspect active session ID
wasmcp call get_session_id --input '{}' --session-id sprint-42

# Save a key-value entry in the active session
wasmcp call save_memory \
  --input '{"key":"last_deploy","value":"v0.3.0"}' \
  --session-id sprint-42

# Retrieve the stored key
wasmcp call retrieve_memory \
  --input '{"key":"last_deploy"}' \
  --session-id sprint-42

# List all persisted sessions and load one in full
wasmcp call list_sessions --input '{}'
wasmcp call load_session --input '{"session_id":"sprint-42"}'

# Safely validate destructive calls using --shadow
wasmcp call delete_session \
  --input '{"session_id":"old-session"}' \
  --session-id sprint-42 --shadow
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "save_memory",
    "arguments": {
      "key": "triage_status",
      "value": "investigating"
    },
    "_meta": { "session_id": "incident-101" }
  }
}
```
