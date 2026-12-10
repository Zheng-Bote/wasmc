---
feature: mvp-policy-and-mcp-server
status: archived
archive-after:
release: v0.1.0
---

# Plan — MVP Policy, Guardrails, Dispatcher, MCP STDIO Server & CLI (`mvp-policy-and-mcp-server`)

Ordered implementation steps for [`docs/prd/mvp-policy-and-mcp-server.md`](../prd/mvp-policy-and-mcp-server.md) and [`docs/design/mvp-policy-and-mcp-server.md`](../design/mvp-policy-and-mcp-server.md). Each task references the acceptance criteria it satisfies.

## Tasks

- [x] AC-1 AC-2 AC-3 AC-4 AC-5 Add `crates/wasmcp-policy`, `crates/wasmcp-dispatcher`, and `crates/wasmcp-mcp` to root `Cargo.toml` workspace members/dependencies (including `clap` and `getrandom`) and implement `crates/wasmcp-policy` (`profile`, `workspace`, `validation`, `output`, `hitl`) with dedicated tests for `AC-1`–`AC-5`.
- [x] AC-1 AC-2 AC-5 AC-6 Implement `crates/wasmcp-dispatcher` (registry discovery, namespace collision detection, host `config.toml` + `.wasmcp.toml` resolution, profile filtering, Policy → Runtime → Output Cap pipeline, span propagation, and active `CancellationHandle` registry) with integration tests for `AC-6`.
- [x] AC-7 AC-8 AC-9 Implement `crates/wasmcp-mcp` (async newline-delimited JSON-RPC 2.0 STDIO server: `initialize`, `notifications/initialized`, `ping`, `tools/list` with `ToolAnnotations` & `outputSchema`, `tools/call` with `structuredContent` & non-fatal `isError: true`, concurrent `notifications/cancelled` wired to `CancellationHandle`) with end-to-end duplex-stream tests for `AC-7`–`AC-9`.
- [x] AC-10 Implement full `crates/wasmcp-cli` (`clap` subcommands: `serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`) and end-to-end CLI integration tests against the compiled `wasm32-wasip2` fixture for `AC-10`.
- [x] AC-1 AC-2 AC-3 AC-4 AC-5 AC-6 AC-7 AC-8 AC-9 AC-10 Run all quality gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`), verify every AC is green, and open PR referencing `Closes #7`.
