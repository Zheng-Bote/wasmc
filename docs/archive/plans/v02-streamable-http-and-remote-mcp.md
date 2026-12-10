---
feature: v02-streamable-http-and-remote-mcp
status: archived
archive-after:
release: v0.2.0
---

# Plan — Streamable HTTP Transport, Remote MCP Proxy & Lifecycle Notifications (`v02-streamable-http-and-remote-mcp`)

Ordered implementation steps for Issue #15. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-5 Add `axum`, `reqwest` (rustls + json), `futures-util`, and `tokio` `"net"` feature to workspace `Cargo.toml` and crate manifests.
- [x] AC-4, AC-5, AC-6, AC-7 Implement `remote_mcp` module, `HostConfigFile.remote_mcp` config parsing, `Dispatcher::new_async` with discovery timeout resilience, unified guardrail routing for remote tools, and `tools_changed` broadcast channel in `crates/wasmcp-dispatcher` with integration tests (`crates/wasmcp-dispatcher/tests/remote_mcp_test.rs`).
- [x] AC-1, AC-2, AC-3, AC-4 Implement `notifications/progress` & `notifications/tools/list_changed` in `crates/wasmcp-mcp/src/lib.rs` and MCP `2025-11-25` Streamable HTTP server (`POST`/`GET`/`DELETE /mcp`, `/healthz`, `Mcp-Session-Id`, `Origin` validation) in `crates/wasmcp-mcp/src/http.rs` with integration tests (`crates/wasmcp-mcp/tests/streamable_http_test.rs`).
- [x] AC-8 Wire `--transport <stdio|http>`, `--host`, and `--port` into `crates/wasmcp-cli/src/main.rs` using `Dispatcher::new_async` and add CLI end-to-end HTTP test (`crates/wasmcp-cli/tests/cli_smoke_test.rs`).
- [x] AC-8 Run full quality and SDD verification gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #15`.
