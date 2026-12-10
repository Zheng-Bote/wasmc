---
feature: v02-legacy-stdio-bridge
status: archived
archive-after:
release: v0.2.0
---

# Plan — Legacy STDIO MCP Wrapper Bridge (`v02-legacy-stdio-bridge`)

Ordered implementation steps for Issue #17. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-2 Enable `tokio` `"process"` feature in root `Cargo.toml`.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5 Implement `crates/wasmcp-dispatcher/src/legacy_stdio.rs` (`LegacyStdioServerConfig`, `LegacyStdioClient` with async stdin/stdout JSON-RPC multiplexing, redacted stderr telemetry drain, `kill_on_drop(true)`, timeout & cancellation propagation).
- [x] AC-1, AC-2, AC-3, AC-5 Wire `HostConfigFile.legacy_stdio`, `ToolSource::LegacyStdio`, `Dispatcher::new_async` discovery resilience, and `Dispatcher::invoke` guardrail routing in `crates/wasmcp-dispatcher/src/lib.rs`, with comprehensive integration tests using a real Python STDIO MCP server (`crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs`).
- [x] AC-6 Update `wasmcp doctor` in `crates/wasmcp-cli/src/main.rs` to report configured remote/legacy bridges and add end-to-end CLI test (`crates/wasmcp-cli/tests/cli_smoke_test.rs`).
- [x] AC-6 Run full quality and SDD verification gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #17`.
