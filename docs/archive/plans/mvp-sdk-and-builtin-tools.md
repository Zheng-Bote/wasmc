---
feature: mvp-sdk-and-builtin-tools
status: archived
archive-after:
release: v0.1.0
---

# Plan — MVP Rust SDK, Host SQLite Capability & Built-in Components (`mvp-sdk-and-builtin-tools`)

Ordered implementation steps for [`docs/prd/mvp-sdk-and-builtin-tools.md`](../prd/mvp-sdk-and-builtin-tools.md) and [`docs/design/mvp-sdk-and-builtin-tools.md`](../design/mvp-sdk-and-builtin-tools.md). Each task references the acceptance criteria it satisfies.

## Tasks

- [x] AC-1 Implement `crates/wasmcp-sdk` and `crates/wasmcp-sdk/macros` (`#[wasmcp_tool]`, `ToolRegistry`, `schemars` Draft 2020-12 JSON Schema generation) and register them in root `Cargo.toml` with dedicated tests for `AC-1`.
- [x] AC-2 AC-3 Add bundled `rusqlite` and implement host `wasmcp:sqlite` (`crates/wasmcp-runtime/src/sqlite.rs`, dual-world `wasmcp-sqlite-tool` linking, `SQLITE_OPEN_READ_ONLY` + defensive config + `$WORKSPACE` scoping + progress-handler timeout) with tests for `AC-2` and `AC-3`.
- [x] AC-4 Implement `components/filesystem` (`read_file`, `list_directory`, `write_file` with `dry_run`) + `components/filesystem/manifest.toml` targeting `wasm32-wasip2`.
- [x] AC-5 Implement `components/git` (`git_status`, `git_log`, `git_diff` via WASI-compatible `gitoxide`) + `components/git/manifest.toml` targeting `wasm32-wasip2`.
- [x] AC-6 Implement `components/sqlite` (`tables`, `query`, `execute` with `dry_run` and `requires_approval`) + `components/sqlite/manifest.toml` targeting `wasmcp-sqlite-tool` (`wasm32-wasip2`).
- [x] AC-4 AC-5 AC-6 AC-7 Add end-to-end integration tests (`crates/wasmcp-mcp/tests/builtin_components_e2e_test.rs`) compiling and running all three built-in `.wasm` components through `Registry`, `Dispatcher`, `McpServer`, `analyzer`/`fixer` profiles, `dry_run`, and HITL confirmation.
- [x] AC-1 AC-2 AC-3 AC-4 AC-5 AC-6 AC-7 Run all quality gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`), verify every AC is green, and open PR referencing `Closes #9`.
