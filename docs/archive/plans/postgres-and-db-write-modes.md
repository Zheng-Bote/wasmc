---
feature: postgres-and-db-write-modes
status: archived
archive-after:
release: v0.3.1
---

# Plan — Host-Enforced PostgreSQL Component & Optional Write Modes for PostgreSQL & SQLite

Ordered implementation steps for Issue #42. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-3, AC-5 Extend `wit/wasmcp-tool.wit` with `interface postgres` and `world wasmcp-postgres-tool`, add `PostgresPermissions`/`PostgresMode`, `crates/wasmcp-runtime/src/postgres.rs`, `InstallOptions.db_modes`, and CLI `wasmcp install --db-mode <ALIAS=MODE>`.
- [x] AC-2, AC-3, AC-4 Upgrade `components/sqlite` (`mode = "read_only"` default, 7 tools: `tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) and create standalone `components/postgres` (`mode = "read_only"` default, 7 tools: `pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`), excluding `components/postgres` in root `Cargo.toml`.
- [x] AC-6 Author `components/postgres/README.md` and update `components/sqlite/README.md` and `components/README.md`.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5, AC-6 Update existing SQLite tests for `read_only` default / 7 tools, add `crates/wasmcp-mcp/tests/postgres_and_db_write_modes_e2e_test.rs` + CLI `--db-mode` test, run full fmt/clippy/test/SDD gates, and open PR referencing `Closes #42`.
