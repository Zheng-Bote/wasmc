---
feature: postgres-and-db-write-modes
status: archived
archive-after:
release: v0.3.1
---

# Tech Spec — Host-Enforced PostgreSQL Component & Optional Write Modes for PostgreSQL & SQLite

Design for `docs/prd/postgres-and-db-write-modes.md` (Issue #42), honoring `constitution.md` Architektur Rule 2 (WIT as Sole ABI), Rule 7 (Host-Enforced Database Capabilities), and Security Rule 1 (Deny by Default).

## 1. WIT Contract & Host Wiring (`AC-1`)

- Extend `wit/wasmcp-tool.wit` (`package wasmcp:tool@0.3.0`) with:
  ```wit
  interface postgres {
      query: func(db-alias: string, sql: string, params-json: string) -> result<string, string>;
      execute: func(db-alias: string, sql: string, params-json: string) -> result<u64, string>;
  }

  world wasmcp-postgres-tool {
      import config;
      import logging;
      import postgres;
      export tool;
  }
  ```
  and add `import postgres;` to `world wasmcp-host-tool`. All existing worlds (`wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-http-tool`) remain unchanged and fully compatible.
- In `crates/wasmcp-runtime/src/manifest.rs`:
  - Add `PostgresMode` (`read_only` default, `read_write`), `PostgresDatabasePermission { alias, config_key, mode }`, and `PostgresPermissions { databases }` on `Permissions.postgres`.
  - Validate non-empty `alias` and `config_key` in `ComponentManifest::validate()`.
- In `crates/wasmcp-runtime/src/registry.rs`:
  - Extend `InstallOptions` with `pub db_modes: BTreeMap<String, SqliteMode>`.
  - In `Registry::install_with_options`, apply each `(alias, mode)` to matching `[permissions.sqlite]` and/or `[permissions.postgres]` database entries. If an alias is not declared in either list, fail closed with `RuntimeError::Manifest`.
- In `crates/wasmcp-cli/src/main.rs`:
  - Add repeatable `--db-mode <ALIAS=MODE>` to `Commands::Install` accepting `<alias>=read_only` or `<alias>=read_write`.

## 2. Host PostgreSQL Engine (`AC-3`, `AC-5`)

Implement `crates/wasmcp-runtime/src/postgres.rs` using pure-Rust `tokio-postgres` + `tokio-postgres-rustls` + `rustls` (`ring`) + `webpki-roots` (zero native `libpq`/OpenSSL system library requirements on macOS and Linux):
- **`resolve_postgres_databases(&permissions, &host_config, &mut redactor)`:**
  - Maps each declared `alias` to its `config_key`, `mode`, and optional URI from host config (`~/.wasmcp/config.toml`).
  - Registers the full URI **and** any extracted URI password (`postgres://user:PASS@host...`, including percent-decoded password) in `Redactor` so secrets never leak to error messages or telemetry (`AC-5`).
  - Guests never receive the raw connection URI unless explicitly declared in `[config]`; `components/postgres/manifest.toml` declares `required_keys = []`, `optional_keys = []` so the guest only passes `db_alias` to `wasmcp:postgres`.
- **TLS & Local/Cloud support:**
  - Parses `sslmode` from the PostgreSQL URI (`disable`, `prefer`, `require`, `verify-ca`, `verify-full`).
  - Connects with `NoTls` when `sslmode=disable` (or when `sslmode` is omitted for loopback hosts `127.0.0.1` / `localhost` / `::1`), and uses `MakeRustlsConnect` with `webpki-roots` for `sslmode=require|verify-ca|verify-full` (or TLS-enabled cloud hosts such as Neon, Supabase, RDS, Cloud SQL).
- **Host-enforced Read-Only (`execute_query`):**
  - Opens a transaction with `BEGIN TRANSACTION READ ONLY` (`client.build_transaction().read_only(true).start()`).
  - Executes `SET LOCAL statement_timeout = '<remaining_ms>'` derived from invocation `deadline`.
  - Runs parameterized `tx.query(sql, &params)` raced against `deadline` and `cancel_flag`.
  - Converts PostgreSQL values (`BOOL`, `INT2`, `INT4`, `INT8`, `FLOAT4`, `FLOAT8`, `TEXT`, `VARCHAR`, `NAME`, `JSON`, `JSONB`, `BYTEA`, fallback string/null) to JSON `{"columns": [...], "rows": [...]}`.
  - Redacts all error strings with `redactor.redact_str(...)`.
- **Host-enforced Optional Write (`execute_mutation`):**
  - When `db.mode == PostgresMode::ReadOnly`, immediately returns `"postgres database \`<alias>\` is configured read_only; write operations are denied"` without opening a connection (`AC-3`).
  - When `db.mode == PostgresMode::ReadWrite`, opens a read-write transaction with `SET LOCAL statement_timeout`, executes parameterized `tx.execute(sql, &params)` under `deadline`/`cancel_flag`, commits, and returns `rows_affected`.

## 3. Fine-Grained Tools in `components/postgres` & `components/sqlite` (`AC-2`, `AC-4`)

Both manifests default to `mode = "read_only"`, zero filesystem/network/state/process permissions:

| Role | `components/sqlite` | `components/postgres` | `access` | `supports_dry_run` | `requires_approval` |
|---|---|---|---|---|---|
| List tables | `tables` | `pg_tables` | `read_only` | `false` | `false` |
| Describe columns | `describe_table` | `pg_describe_table` | `read_only` | `false` | `false` |
| Parameterized `SELECT` | `query` | `pg_query` | `read_only` | `false` | `false` |
| Structured `INSERT` | `insert` | `pg_insert` | `mutating` | `true` | `false` |
| Structured `UPDATE` | `update` | `pg_update` | `mutating` | `true` | `false` |
| Structured `DELETE` | `delete` | `pg_delete` | `destructive` | `true` | `true` |
| Raw write SQL / DDL | `execute` | `pg_execute` | `destructive` | `true` | `true` |

Safety invariants (`AC-4`):
- Table, schema, and column identifiers are validated against `^[A-Za-z_][A-Za-z0-9_]*$` (max 63 chars) and double-quoted (`"ident"`) — invalid identifiers fail with permanent `INVALID_IDENTIFIER`.
- `insert` / `pg_insert` requires non-empty `values` map (`EMPTY_VALUES` otherwise).
- `update` / `pg_update` requires non-empty `set` map and non-empty `where_equals` map (`EMPTY_FILTER` if `where_equals` is empty, preventing accidental full-table updates).
- `delete` / `pg_delete` requires non-empty `where_equals` map (`EMPTY_FILTER` if empty, preventing accidental full-table deletes).
- In `where_equals`, JSON `null` generates `"col" IS NULL`, non-null values generate parameterized `"col" = ?N` (SQLite) or `"col" = $N` (PostgreSQL).
- All `insert`/`update`/`delete`/`execute` tools support `dry_run = true`, returning the generated SQL and bound parameter count with `rows_affected = 0` without calling the host DB.

## 4. Documentation & Testing (`AC-6`)

- Author `components/postgres/README.md`, update `components/sqlite/README.md` (7 tools + `read_only` default + `--db-mode`), and update `components/README.md` catalog (12 components total).
- Add `crates/wasmcp-mcp/tests/postgres_and_db_write_modes_e2e_test.rs` with an in-process PostgreSQL wire-protocol v3 TCP mock server verifying real `tokio-postgres` E2E calls (`BEGIN TRANSACTION READ ONLY`, `SET LOCAL statement_timeout`, `pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`, read-only denial, read-write opt-in, HITL escalation, identifier/filter validation, and URI/password redaction) alongside real SQLite E2E calls!
- Add CLI `--db-mode` test in `crates/wasmcp-cli/tests/cli_smoke_test.rs` and update existing SQLite test installs (`sqlite_host_test.rs`, `builtin_components_e2e_test.rs`) to pass `db_modes: main=read_write` explicitly.
