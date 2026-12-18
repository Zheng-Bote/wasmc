---
feature: mvp-sdk-and-builtin-tools
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-sdk/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/tests/**
  - components/**
release: v0.1.0
---

# Tech Spec — MVP Rust SDK, Host SQLite Capability & Built-in Components (`mvp-sdk-and-builtin-tools`)

Implements [`docs/prd/mvp-sdk-and-builtin-tools.md`](../prd/mvp-sdk-and-builtin-tools.md). [`constitution.md`](../../../constitution.md) and ADRs ([0001](../../adr/0001-tech-stack-and-workspace-layout.md), [0002](../../adr/0002-sandbox-and-capability-isolation.md)) take precedence.

## Architecture

1. **Guest Rust SDK (`crates/wasmcp-sdk` & `crates/wasmcp-sdk/macros`):**
   - Strictly decoupled from host runtime crates (`wasmtime`, `tokio`, `wasmcp-runtime`).
   - Targets both host (for fast `cargo test` verification) and `wasm32-wasip2` (used by `components/filesystem`, `components/git`, `components/sqlite`).
   - Uses `schemars = "1.2.3"` to generate Draft 2020-12 JSON Schemas directly from strongly typed Rust input/output structs, maintaining the component binary as Single Source of Truth.
2. **Host `wasmcp:sqlite` Capability (`crates/wasmcp-runtime::sqlite`):**
   - Adds `wasmtime::component::bindgen!` for `world: "wasmcp-sqlite-tool"` alongside `wasmcp-tool`.
   - Registers `wasmcp:sqlite` (`query`, `execute`) on `RuntimeEngine`'s `Linker<HostState>` so both `wasmcp-tool` and `wasmcp-sqlite-tool` components instantiate and execute without duplicate engines.
   - Uses bundled `rusqlite = { version = "0.44.0", features = ["bundled"] }` to enforce:
     - Database alias lookup in `manifest.permissions.sqlite.databases` (plus optional `.wasmcp.toml` workspace overrides within `$WORKSPACE`).
     - Canonical `$WORKSPACE` path containment (rejecting `..` or symlink escapes outside `--workspace`).
     - Native `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` + `SQLITE_DBCONFIG_DEFENSIVE` + `PRAGMA query_only = ON` for all `query()` calls and for any `SqliteMode::ReadOnly` database.
     - Safe positional parameter binding from `params_json` (`[]` or JSON array of null/bool/i64/f64/string).
     - Cooperative interruption via `Connection::progress_handler` checking `HostState.deadline` and `HostState.cancel_flag`.
3. **Built-in Reference Components (`components/`):**
   - Excluded from host `[workspace].members` (each is a `cdylib` compiled to `--target wasm32-wasip2` and tested automatically via `cargo test --workspace`).
   - `components/filesystem` (`manifest.toml` + `src/lib.rs`): `read_file`, `list_directory`, `write_file` (with `dry_run` preview).
   - `components/git` (`manifest.toml` + `src/lib.rs`): `git_status`, `git_log`, `git_diff` using `gitoxide` (`gix` with `default-features = false`, WASI-compatible single-threaded `no-mmap` features).
   - `components/sqlite` (`manifest.toml` + `src/lib.rs`): targets `wasmcp-sqlite-tool` (zero WASI filesystem preopens!), exposes `tables`, `query`, `execute` (with `dry_run` preview and `requires_approval = true`).

## Interfaces & Data Models

### 1. `crates/wasmcp-sdk` API

```rust
#[derive(Deserialize, JsonSchema)]
struct ReadFileInput {
    path: String,
}

#[derive(Serialize, JsonSchema)]
struct ReadFileOutput {
    path: String,
    content: String,
    bytes: usize,
}

#[wasmcp_tool(
    description = "Read a UTF-8 file inside the workspace",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn read_file(ctx: &InvocationContext, input: ReadFileInput) -> Result<ReadFileOutput, ToolError> {
    // ...
}
```

- `#[wasmcp_tool(...)]` accepts named arguments:
  - `description = "..."` (required)
  - `access = "read_only" | "mutating" | "destructive"` (required)
  - `idempotent = bool` (default `false`)
  - `open_world = bool` (default `false`)
  - `supports_dry_run = bool` (default `false`)
  - `requires_approval = bool` (default `false`)
  - `name = "..."` (optional; defaults to function identifier)
- Generates `<fn_name>_registration() -> wasmcp_sdk::ToolRegistration` capturing `ToolSpec` (with `schemars::schema_for!(Input)` and optional `schemars::schema_for!(Output)`), plus a typed JSON wrapper handler `fn(&InvocationContext, &str) -> Result<String, ToolError>`.
- `ToolRegistry::new().register(read_file_registration())` provides `.specs() -> Vec<ToolSpec>` and `.call(&ctx, tool_name, input_json) -> Result<String, ToolError>`.

### 2. Host `wasmcp:sqlite` (`crates/wasmcp-runtime::sqlite`)

- `query(db_alias, sql, params_json) -> Result<String, String>`:
  - Resolves `db_alias` in `HostState.sqlite_dbs` (`HashMap<String, ScopedSqliteDb>`).
  - Opens read-only connection (`OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX`), enables `SQLITE_DBCONFIG_DEFENSIVE` and `PRAGMA query_only = ON`, installs `progress_handler(1000, ...)` checking `deadline` and `cancel_flag`.
  - Executes single prepared statement with positional bindings from `params_json`, returning JSON `{"columns": [...], "rows": [{...}, ...]}`.
- `execute(db_alias, sql, params_json) -> Result<u64, String>`:
  - Rejects with explicit error if database entry is `SqliteMode::ReadOnly`.
  - Opens `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NO_MUTEX`, enables `SQLITE_DBCONFIG_DEFENSIVE`, installs `progress_handler`, binds positional params, returns modified row count (`u64`).

### 3. Built-in Component Tools & Manifests

- **`components/filesystem`:**
  - `read_file { path: String }` → `{ path, content, bytes }` (`read_only`, `idempotent`)
  - `list_directory { path?: String }` → `{ path, entries: [{ name, kind, bytes }] }` (`read_only`, `idempotent`)
  - `write_file { path: String, content: String }` → `{ path, bytes, dry_run, written, existed }` (`mutating`, `supports_dry_run`)
- **`components/git`:**
  - `git_status { path?: String }` → `{ branch, head, dirty, changed_files }` (`read_only`, `idempotent`)
  - `git_log { path?: String, limit?: u32 }` → `{ commits: [{ oid, summary, author, timestamp }] }` (`read_only`, `idempotent`)
  - `git_diff { path?: String, file?: String }` → `{ files: [{ path, status, diff }] }` (`read_only`, `idempotent`)
- **`components/sqlite`:**
  - `tables { db_alias?: String }` → `{ tables: [{ name, sql }] }` (`read_only`, `idempotent`)
  - `query { db_alias?: String, sql: String, params?: Vec<Value> }` → `{ columns, rows }` (`read_only`, `idempotent`)
  - `execute { db_alias?: String, sql: String, params?: Vec<Value> }` → `{ db_alias, dry_run, rows_affected, sql }` (`destructive`, `supports_dry_run`, `requires_approval`)

## Acceptance Criteria Traceability

| AC | Implementation | Test |
|---|---|---|
| AC-1 | `crates/wasmcp-sdk`, `crates/wasmcp-sdk/macros` (`#[wasmcp_tool]`, `ToolRegistry`, `schemars`) | `crates/wasmcp-sdk/tests/sdk_test.rs::test_sdk_macro_generates_schemas_and_dispatches` |
| AC-2 | `crates/wasmcp-runtime/src/engine.rs` & `bindings.rs` (dual-world `wasmcp-tool` + `wasmcp-sqlite-tool`) | `crates/wasmcp-runtime/tests/sqlite_host_test.rs::test_runtime_loads_both_tool_and_sqlite_worlds` |
| AC-3 | `crates/wasmcp-runtime/src/sqlite.rs` (`SQLITE_OPEN_READ_ONLY`, defensive mode, `$WORKSPACE` scoping, progress handler) | `crates/wasmcp-runtime/tests/sqlite_host_test.rs::test_host_sqlite_enforces_readonly_scoping_and_params` |
| AC-4 | `components/filesystem` (`read_file`, `list_directory`, `write_file` + `dry_run`) | `crates/wasmcp-mcp/tests/builtin_components_e2e_test.rs::test_builtin_filesystem_component` |
| AC-5 | `components/git` (`git_status`, `git_log`, `git_diff`) | `crates/wasmcp-mcp/tests/builtin_components_e2e_test.rs::test_builtin_git_component` |
| AC-6 | `components/sqlite` (`tables`, `query`, `execute` + `dry_run` + `requires_approval`) | `crates/wasmcp-mcp/tests/builtin_components_e2e_test.rs::test_builtin_sqlite_component` |
| AC-7 | Full stack (`Registry` + `RuntimeEngine` + `Dispatcher` + `McpServer` + `analyzer`/`fixer` profiles + HITL) | `crates/wasmcp-mcp/tests/builtin_components_e2e_test.rs::test_mcp_e2e_all_builtin_components_with_profiles_and_hitl` |

## Security

- `wasmcp-sdk` and `wasmcp-sdk-macros` inherit `unsafe_code = "forbid"` and zero host dependencies.
- `wasmcp:sqlite` prevents SQLite write bypasses via `PRAGMA`/`ATTACH` by combining `SQLITE_OPEN_READ_ONLY`, `SQLITE_DBCONFIG_DEFENSIVE`, `PRAGMA query_only = ON`, and strict alias-to-`$WORKSPACE` path canonicalization.
- `components/filesystem` and `components/git` normalize all guest paths under `/workspace` and reject `..` traversal; WASI Preview 2 `cap-std` preopens enforce the hard OS sandbox boundary.
- `components/sqlite` has zero filesystem WASI preopens (`permissions.filesystem = { read = [], write = [] }`), mediating all DB access solely through host `wasmcp:sqlite`.

## Open Points

- `gix` on `wasm32-wasip2`: verify minimal single-threaded `no-mmap` feature set during Task 4; if `gix` pulls an OS-only transitive dependency on `wasm32-wasip2`, isolate/fallback to minimal pure-Rust gitoxide sub-crates (`gix-object`, `gix-index`, `gix-ref`, `gix-diff`) so `git.wasm` remains 100% pure Rust + `gitoxide`-based on `wasm32-wasip2`.
