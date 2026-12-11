---
feature: postgres-and-db-write-modes
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - wit/wasmcp-tool.wit
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/**
  - components/README.md
  - components/postgres/**
  - components/sqlite/**
release: v0.3.1
---

# PRD — Host-Enforced PostgreSQL Component & Optional Write Modes for PostgreSQL & SQLite (`postgres-and-db-write-modes`)

Tracks GitHub Issue #42. Adds a built-in host-enforced **PostgreSQL** WASM component (`components/postgres`) targeting a new `wasmcp:postgres` WIT interface (`world wasmcp-postgres-tool`) and upgrades both **PostgreSQL** and **SQLite** (`components/sqlite`) to deny-by-default `mode = "read_only"` with opt-in `mode = "read_write"` (`wasmcp install --db-mode <alias>=read_only|read_write`) and fine-grained read/mutating/destructive SQL tools.

## Problem

`wasmcp` ships a host-enforced SQLite component (`components/sqlite`) with `mode = "read_write"` enabled by default and only three coarse tools (`tables`, `query`, `execute`), and lacks a built-in PostgreSQL component. Operators need sandboxed access to local and cloud PostgreSQL databases (TLS) alongside SQLite, with read-only access by default and explicit, opt-in granular write permissions (`insert`, `update`, `delete`, DDL) that integrate cleanly with Agent Profiles and HITL approvals.

## Goal

1. Extend `wit/wasmcp-tool.wit` and `crates/wasmcp-runtime` with host-enforced `wasmcp:postgres` (`world wasmcp-postgres-tool`, linked into `world wasmcp-host-tool`) supporting local TCP and Cloud TLS (`rustls` + `webpki-roots`), `BEGIN TRANSACTION READ ONLY`, `SET LOCAL statement_timeout`, parameterized queries, and connection-URI/password redaction.
2. Default both `components/postgres/manifest.toml` and `components/sqlite/manifest.toml` to `mode = "read_only"` and provide `wasmcp install --db-mode <alias>=read_only|read_write` (backed by `InstallOptions.db_modes`) to enable or restrict writes explicitly at install time.
3. Export 7 fine-grained, non-colliding tools in both `components/postgres` (`pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`) and `components/sqlite` (`tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) with strict identifier validation and mandatory `where_equals` filters on `update`/`delete`.

## Users

- **Developers & Data Analysts:** Safely inspect schemas and run parameterized `SELECT` queries against local or cloud PostgreSQL and SQLite databases under guaranteed read-only defaults.
- **Agent Operators:** Grant controlled `INSERT`/`UPDATE` write rights (`mutating` profile + `--db-mode main=read_write`) while keeping `DELETE` and arbitrary DDL (`execute`) protected behind HITL approval (`destructive`, `requires_approval = true`).

## Scope

- `wit/wasmcp-tool.wit`: `interface postgres`, `world wasmcp-postgres-tool`, `import postgres;` in `world wasmcp-host-tool`.
- `Cargo.toml`, `crates/wasmcp-runtime`: `tokio-postgres`, `tokio-postgres-rustls`, `rustls`, `webpki-roots`, `PostgresPermissions`/`PostgresMode`, `crates/wasmcp-runtime/src/postgres.rs`, `InstallOptions.db_modes`.
- `crates/wasmcp-cli`: repeatable `--db-mode <ALIAS=MODE>` on `wasmcp install`.
- `components/postgres/**`: new standalone `wasm32-wasip2` component + `README.md`.
- `components/sqlite/**`: default `mode = "read_only"`, 4 new tools (`describe_table`, `insert`, `update`, `delete`), updated `README.md`.
- `components/README.md`: updated catalog table & guide.
- `crates/wasmcp-mcp/tests/postgres_and_db_write_modes_e2e_test.rs`, CLI test in `crates/wasmcp-cli/tests/cli_smoke_test.rs`, and updates to existing SQLite tests.

## Non-Goals

- Allowing guest WASM components to open raw TCP sockets or inspect PostgreSQL credentials directly.
- Unfiltered `UPDATE`/`DELETE` without a `where_equals` predicate in structured DML tools.

## Acceptance Criteria

- **AC-1:** `wit/wasmcp-tool.wit` exports `interface postgres` and `world wasmcp-postgres-tool` (linked in `world wasmcp-host-tool`) without breaking existing `wasmcp-tool`, `wasmcp-sqlite-tool`, or `wasmcp-http-tool` components; `Registry::install_with_options` and `wasmcp install --db-mode <alias>=read_only|read_write` override declared SQLite/PostgreSQL alias modes and reject unknown aliases or invalid mode strings.
- **AC-2:** `components/postgres` and `components/sqlite` compile cleanly to `wasm32-wasip2` with zero Clippy warnings, declare zero WASI filesystem/network/process permissions, default to `mode = "read_only"`, and export 7 non-colliding tools each (`pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute` and `tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) with zero credential fields in tool schemas.
- **AC-3:** In default `mode = "read_only"`, both PostgreSQL and SQLite allow read-only tools (`tables`/`describe_table`/`query`), enforce native host read-only guarantees (`BEGIN TRANSACTION READ ONLY` + `SET LOCAL statement_timeout` in PostgreSQL; `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON` in SQLite), and reject all write attempts (`insert`, `update`, `delete`, `execute`) at the host layer.
- **AC-4:** When installed with `mode = "read_write"` (`--db-mode main=read_write`), both PostgreSQL and SQLite execute parameterized `insert` and `update` (`mutating`, `supports_dry_run = true`, allowed under a `mutating` Agent Profile without HITL), enforce HITL approval on `delete` and `execute` (`destructive`, `requires_approval = true`), and reject invalid SQL identifiers or empty `where_equals` filters on `update`/`delete`.
- **AC-5:** PostgreSQL connection URIs and embedded passwords in host config (`~/.wasmcp/config.toml`) are never exposed to tool schemas and are scrubbed from both host-returned error strings and telemetry events.
- **AC-6:** `components/postgres/README.md`, `components/sqlite/README.md`, and `components/README.md` document Local & Cloud PostgreSQL configuration, `--db-mode`, and all 7 tools per component; full quality and SDD gates (`cargo fmt`, `cargo clippy` workspace + components, `sdd lint`, `sdd gate pre-merge`, `cargo test --workspace`) pass with zero warnings.
