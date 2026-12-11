# `postgres` Component (`wasmcp_postgres.wasm`)

Host-enforced **PostgreSQL** database component targeting **WASI Preview 2** (`wasm32-wasip2`) and `world wasmcp-postgres-tool`. All SQL execution, TLS negotiation (`rustls` + `webpki-roots`), connection credentials, `BEGIN TRANSACTION READ ONLY`, and `SET LOCAL statement_timeout` are enforced natively by the host `wasmcp:postgres` capability. The guest WASM binary has zero filesystem, raw network, or credential access and only passes a `db_alias` (`"main"` by default).

## Capabilities & Limits (`manifest.toml`)

- **WIT World:** `wasmcp:tool@0.3.0` (`wasmcp-postgres-tool`)
- **Filesystem / Network / State / Process:** all disabled (`outbound = []`, `process.execute = false`)
- **PostgreSQL (`[permissions.postgres]`):** `databases = [{ alias = "main", config_key = "postgres_url", mode = "read_only" }]` *(deny-by-default read-only; opt-in to writes via `--db-mode main=read_write`)*
- **Limits:** `timeout_ms = 30000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- **Host Config (`~/.wasmcp/config.toml`):** `postgres_url` (read exclusively by the host runtime; automatically scrubbed from errors and telemetry)

## Exported Tools

| Tool | Access Level | Hints | Inputs |
|---|---|---|---|
| `pg_tables` | `read_only` | `idempotent`, `open_world` | `{ "db_alias"?: "main", "schema"?: "public" }` |
| `pg_describe_table` | `read_only` | `idempotent`, `open_world` | `{ "db_alias"?: "main", "schema"?: "public", "table": "<name>" }` |
| `pg_query` | `read_only` | `idempotent`, `open_world` | `{ "db_alias"?: "main", "sql": "<SELECT ... $1>", "params"?: [...] }` |
| `pg_insert` | `mutating` | `open_world`, `supports_dry_run` | `{ "db_alias"?: "main", "schema"?: "public", "table": "<name>", "values": { ... } }` |
| `pg_update` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ "db_alias"?: "main", "schema"?: "public", "table": "<name>", "set": { ... }, "where_equals": { ... } }` |
| `pg_delete` | `destructive` | `idempotent`, `open_world`, `supports_dry_run`, `requires_approval` | `{ "db_alias"?: "main", "schema"?: "public", "table": "<name>", "where_equals": { ... } }` *(HITL-gated)* |
| `pg_execute` | `destructive` | `open_world`, `supports_dry_run`, `requires_approval` | `{ "db_alias"?: "main", "sql": "<SQL/DDL>", "params"?: [...] }` *(HITL-gated)* |

> **Built-in SQL safety:** `pg_insert`, `pg_update`, and `pg_delete` strictly validate all schema, table, and column identifiers (`^[A-Za-z_][A-Za-z0-9_]*$`), bind all values via `$1..$N` parameters, and require a non-empty `where_equals` predicate on `pg_update` and `pg_delete` to prevent accidental full-table mutations.

## Build & Install

### Read-Only Default (Recommended for Analysts & Inspection)

```bash
cargo build --release --manifest-path components/postgres/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components

wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_postgres.wasm \
  --manifest components/postgres/manifest.toml
```

### Opt-In Write Mode (`INSERT`, `UPDATE`, `DELETE`, DDL)

Enable `read_write` explicitly for the `main` alias at install time with `--db-mode`:

```bash
wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_postgres.wasm \
  --manifest components/postgres/manifest.toml \
  --db-mode main=read_write
```

## Configuration Examples

### Local PostgreSQL (`~/.wasmcp/config.toml`)

Protect `~/.wasmcp/config.toml` with `chmod 600 ~/.wasmcp/config.toml`. Loopback hosts (`127.0.0.1`, `localhost`, `::1`) use plain TCP by default unless `sslmode=require` is set.

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.postgres]
postgres_url = "postgres://postgres:replace-with-local-password@127.0.0.1:5432/appdb"
```

### Cloud PostgreSQL — TLS (Neon, Supabase, AWS RDS, Cloud SQL, Azure)

Non-loopback hosts and `sslmode=require` / `verify-full` automatically negotiate TLS using `rustls` and `webpki-roots`:

```toml
# ~/.wasmcp/config.toml (chmod 600)
[components.postgres]
postgres_url = "postgresql://app_user:replace-with-cloud-password@ep-example.eu-central-1.aws.neon.tech:5432/neondb?sslmode=require"
```

### Agent Profile Examples (`~/.wasmcp/profiles/postgres-roles.toml`)

```toml
[profile.pg_analyst]
description = "Read-only schema inspection and SELECT queries"
max_access_level = "read_only"
enabled_tools = ["pg_tables", "pg_describe_table", "pg_query"]

[profile.pg_writer]
description = "Allow parameterized INSERT and UPDATE; block DELETE and DDL"
max_access_level = "mutating"
enabled_tools = ["pg_tables", "pg_describe_table", "pg_query", "pg_insert", "pg_update"]

[profile.pg_admin]
description = "Full access; destructive DELETE and DDL require out-of-band HITL approval"
max_access_level = "destructive"
enabled_tools = [
  "pg_tables",
  "pg_describe_table",
  "pg_query",
  "pg_insert",
  "pg_update",
  "pg_delete",
  "pg_execute",
]
require_approval_for = ["destructive"]
```

## Usage Examples

### Direct CLI (`wasmcp call`)

```bash
# List tables in the `public` schema
wasmcp call pg_tables --input '{}'

# Inspect columns of the `users` table
wasmcp call pg_describe_table --input '{"table":"users"}'

# Run a host-enforced read-only parameterized SELECT query
wasmcp call pg_query \
  --input '{"sql":"SELECT id, name FROM users WHERE active = $1 ORDER BY id","params":[true]}'

# Preview a parameterized INSERT (--dry-run does not touch the database)
wasmcp call pg_insert \
  --input '{"table":"users","values":{"name":"Ada","role":"engineer"}}' \
  --dry-run

# Live parameterized UPDATE (requires `--db-mode main=read_write`)
wasmcp call pg_update \
  --input '{"table":"users","set":{"role":"staff"},"where_equals":{"id":42}}'

# Destructive DELETE triggers HITL ApprovalRequiredError (preview safely with --dry-run or --shadow)
wasmcp call pg_delete \
  --input '{"table":"users","where_equals":{"id":42}}' \
  --dry-run
```

### MCP JSON-RPC (`tools/call`)

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "pg_query",
    "arguments": {
      "db_alias": "main",
      "sql": "SELECT count(*) AS total FROM orders WHERE status = $1",
      "params": ["open"]
    }
  }
}
```
