---
feature: ollama-connect
status: archived
archive-after:
release: v0.2.1
---

# Plan — Built-in Ollama WASM Connector (`ollama-connect`)

Ordered implementation steps for Issue #25. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 Create standalone `components/ollama-connect` crate (`Cargo.toml`, `manifest.toml`) targeting `wasm32-wasip2` and `world wasmcp-http-tool`, and add `"components/ollama-connect"` to root `Cargo.toml` `[workspace].exclude`.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5 Implement `components/ollama-connect/src/lib.rs` with all 7 Ollama REST API tools (`ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model`), host config resolution, optional Bearer authentication, `stream: false` enforcement, dry-run previews, and retryable/permanent error classification.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5 Add end-to-end integration tests (`crates/wasmcp-mcp/tests/ollama_connect_e2e_test.rs`) compiling and exercising `components/ollama-connect` against a mock Ollama HTTP server, verifying read-only/mutating/destructive tools, Agent Profiles, HITL approval, dry-run/shadow mode, error classification, Bearer token redaction, and multi-connector coexistence.
- [x] AC-6 Run full quality and SDD verification gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, component `wasm32-wasip2` clippy, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #25`.
