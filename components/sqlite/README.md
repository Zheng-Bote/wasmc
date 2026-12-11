# `sqlite` Component (`wasmcp_sqlite.wasm`)

Database tool component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-sqlite-tool`. Instead of mounting database files into WASI, all SQL execution is delegated to the host-enforced `wasmcp:sqlite` capability (`rusqlite` with native `SQLITE_OPEN_READ_ONLY`, `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, authorizer blocking `ATTACH`/`DETACH`, parameterized bindings, and `progress_handler` query timeouts).

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-sqlite-tool`)
- **Filesystem:** `read = []`, `write = []` (zero WASI filesystem preopens)
- **SQLite (`[permissions.sqlite]`):** `databases = [{ alias = "main", path = "$WORKSPACE/data.db", mode = "read_write" }]`
- **Network / Process:** disabled (`outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 10_000_000`, `max_output_bytes = 65536`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `tables` | `read_only` | `idempotent` | `{ "db_alias"?: "main" }` |
| `query` | `read_only` | `idempotent` | `{ "db_alias"?: "main", "sql": "<SELECT ...>", "params"?: [...] }` |
| `execute` | `destructive` | `supports_dry_run`, `requires_approval` | `{ "db_alias"?: "main", "sql": "<SQL>", "params"?: [...] }` |

## Build & Install

```bash
cargo build --release --manifest-path components/sqlite/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm \
  --manifest components/sqlite/manifest.toml
```

## Workspace Scoping Example (`.wasmcp.toml`)

Restrict a repository to a read-only SQLite database via `<workspace>/.wasmcp.toml`:

```toml
[components.sqlite]
databases = [
  { alias = "main", path = "./dev.db", mode = "read_only" }
]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List tables in the `main` database
wasmcp call tables --input '{}' --workspace .

# Run a parameterized read-only SELECT query
wasmcp call query \
  --input '{"sql":"SELECT id, name FROM users WHERE active = ?","params":[1]}' \
  --workspace .

# Preview a destructive write statement (--dry-run bypasses mutation)
wasmcp call execute \
  --input '{"sql":"DELETE FROM sessions WHERE expired = ?","params":[1]}' \
  --workspace . --dry-run

# Calling `execute` without --dry-run triggers HITL ApprovalRequiredError
wasmcp call execute \
  --input '{"sql":"UPDATE users SET active = 0 WHERE id = ?","params":[42]}' \
  --workspace .
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "query",
    "arguments": {
      "db_alias": "main",
      "sql": "SELECT count(*) AS total FROM items",
      "params": []
    }
  }
}
```
