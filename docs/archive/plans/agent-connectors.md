---
feature: agent-connectors
status: archived
archive-after:
release: v0.2.1
---

# Plan — Host HTTP Capability & Agent Connectors (`agent-connectors`)

Ordered implementation steps for Issue #23. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-2 Extend `wit/wasmcp-tool.wit` with `interface http`, `world wasmcp-http-tool`, and `world wasmcp-host-tool`; add `reqwest` to `crates/wasmcp-runtime/Cargo.toml`, implement `crates/wasmcp-runtime/src/http.rs`, add loopback wildcard port support in `wasi.rs`, wire `bindings.rs` / `host.rs` / `engine.rs`, and add host HTTP tests (`crates/wasmcp-runtime/tests/http_host_test.rs`).
- [x] AC-3 Implement `components/agy-connect` (`Cargo.toml`, `manifest.toml`, `src/lib.rs`) targeting `wasmcp-http-tool` and add it to root `Cargo.toml` `[workspace].exclude`.
- [x] AC-4 Implement `components/opencode-connect` (`Cargo.toml`, `manifest.toml`, `src/lib.rs`) targeting `wasmcp-http-tool` and add it to root `Cargo.toml` `[workspace].exclude`.
- [x] AC-5 Implement `components/claude-connect` (`Cargo.toml`, `manifest.toml`, `src/lib.rs`) targeting `wasmcp-http-tool` and add it to root `Cargo.toml` `[workspace].exclude`.
- [x] AC-3, AC-4, AC-5, AC-6 Add end-to-end integration tests (`crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs`) exercising all three compiled `wasm32-wasip2` components against mock HTTP servers, verifying profiles, HITL approval, dry-run/shadow, retryable errors, and secret redaction.
- [x] AC-7 Run full quality and SDD verification gates (`cargo fmt`, `cargo clippy` on workspace + all 3 WASM components, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #23`.
