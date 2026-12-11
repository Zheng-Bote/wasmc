# `sqlite` Component (`wasmcp_sqlite.wasm`)

Database tool component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-sqlite-tool`. Instead of mounting database files into WASI, all SQL execution is delegated to the host-enforced `wasmcp:sqlite` capability (`rusqlite` with native `SQLITE_OPEN_READ_ONLY`, `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, authorizer blocking `ATTACH`/`DETACH`, parameterized bindings, and `progress_handler` query timeouts).

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-sqlite-tool`)
- **Filesystem:** `read = []`, `write = []` (zero WASI filesystem preopens)
- **SQLite (`[permissions.sqlite]`):** `databases = [{ alias = "main", path = "$WORKSPACE/data.db", mode = "read_only" }]` *(deny-by-default read-only; opt-in to writes via `--db-mode main=read_write`)*
- **Network / State / Process:** disabled (`outbound = []`, `process.execute = false`)
- **Limits:** `timeout_ms = 15000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `tables` | `read_only` | `idempotent` | `{ "db_alias"?: "main" }` |
| `describe_table` | `read_only` | `idempotent` | `{ "db_alias"?: "main", "table": "<name>" }` |
| `query` | `read_only` | `idempotent` | `{ "db_alias"?: "main", "sql": "<SELECT ...>", "params"?: [...] }` |
| `insert` | `mutating` | `supports_dry_run` | `{ "db_alias"?: "main", "table": "<name>", "values": { ... } }` |
| `update` | `mutating` | `idempotent`, `supports_dry_run` | `{ "db_alias"?: "main", "table": "<name>", "set": { ... }, "where_equals": { ... } }` |
| `delete` | `destructive` | `idempotent`, `supports_dry_run`, `requires_approval` | `{ "db_alias"?: "main", "table": "<name>", "where_equals": { ... } }` *(HITL-gated)* |
| `execute` | `destructive` | `supports_dry_run`, `requires_approval` | `{ "db_alias"?: "main", "sql": "<SQL/DDL>", "params"?: [...] }` *(HITL-gated)* |

> **Built-in SQL safety:** `insert`, `update`, and `delete` strictly validate all table and column identifiers (`^[A-Za-z_][A-Za-z0-9_]*$`), bind all values via `?1..?N` parameters, and require a non-empty `where_equals` filter on `update` and `delete`.

## Build & Install

### Read-Only Default (Recommended for Analysts & Inspection)

```bash
cargo build --release --manifest-path components/sqlite/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm \
  --manifest components/sqlite/manifest.toml
```

### Opt-In Write Mode (`INSERT`, `UPDATE`, `DELETE`, DDL)

Enable `read_write` explicitly for the `main` alias at install time with `--db-mode`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm \
  --manifest components/sqlite/manifest.toml \
  --db-mode main=read_write
```

## Agent Profile Examples (`~/.wasmcp/profiles/sqlite-roles.toml`)

```toml
[profile.sqlite_reader]
description = "Read-only schema inspection and SELECT queries"
max_access_level = "read_only"
enabled_tools = ["tables", "describe_table", "query"]

[profile.sqlite_writer]
description = "Allow parameterized INSERT and UPDATE; block DELETE and DDL"
max_access_level = "mutating"
enabled_tools = ["tables", "describe_table", "query", "insert", "update"]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List tables and inspect table columns in `main`
wasmcp call tables --input '{}' --workspace .
wasmcp call describe_table --input '{"table":"users"}' --workspace .

# Run a parameterized read-only SELECT query
wasmcp call query \
  --input '{"sql":"SELECT id, name FROM users WHERE active = ?1","params":[1]}' \
  --workspace .

# Preview a parameterized INSERT (--dry-run bypasses mutation)
wasmcp call insert \
  --input '{"table":"users","values":{"name":"Ada","active":1}}' \
  --workspace . --dry-run

# Live parameterized UPDATE (requires `--db-mode main=read_write`)
wasmcp call update \
  --input '{"table":"users","set":{"active":0},"where_equals":{"id":42}}' \
  --workspace .

# Destructive DELETE or raw DDL (`execute`) triggers HITL ApprovalRequiredError
wasmcp call delete \
  --input '{"table":"users","where_equals":{"id":42}}' \
  --workspace . --dry-run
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
