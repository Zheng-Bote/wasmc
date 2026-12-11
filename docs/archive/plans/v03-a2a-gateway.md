---
feature: v03-a2a-gateway
status: archived
archive-after:
release: v0.3.0
---

# Plan — Native A2A Gateway & Host-Managed A2ATool Bridge (`v03-a2a-gateway`)

Ordered implementation steps for Issue #28. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-3, AC-4 Implement `crates/wasmcp-dispatcher/src/a2a.rs` (`RemoteA2aServerConfig`, `AgentCard`, `AgentSkill`, `A2aClient`, `A2aTaskTracker`, `A2ATool` metadata & 4 task lifecycle tool schemas) and integrate `[remote_a2a.*]`, `DispatcherError::A2a`, `ToolSource::RemoteA2a` / `ToolSource::A2aLifecycle`, resilient discovery, and unified guardrail routing into `crates/wasmcp-dispatcher/src/lib.rs`.
- [x] AC-1, AC-2 Implement `crates/wasmcp-mcp/src/a2a.rs` (`A2aGateway`, `A2aGatewayConfig`, `GET /.well-known/agent-card.json`, `POST /` JSON-RPC 2.0 + SSE `message/send`, `message/stream`, `tasks/get`, `tasks/list`, `tasks/cancel`, `Origin` guard, optional Bearer auth, HITL `input-required`, cooperative cancellation) and export from `crates/wasmcp-mcp/src/lib.rs`.
- [x] AC-5 Extend `crates/wasmcp-cli/src/main.rs` `wasmcp serve` with `--a2a-port`, `--a2a-host`, `--agent-name`, `--agent-description`, and `--a2a-bearer-token` for concurrent dual-protocol MCP + A2A serving.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5 Add AC-linked tests in `crates/wasmcp-mcp/tests/a2a_gateway_test.rs`, `crates/wasmcp-dispatcher/tests/a2a_bridge_test.rs`, and `crates/wasmcp-cli/tests/cli_smoke_test.rs`.
- [x] AC-6 Run full quality and SDD verification gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #28`.
