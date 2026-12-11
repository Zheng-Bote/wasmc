---
feature: openrouter-connect
status: archived
archive-after:
release: v0.3.1
---

# Plan — Built-in OpenRouter WASM Connector (`openrouter-connect`)

Ordered implementation steps for Issue #37. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 Create standalone `components/openrouter-connect` crate (`Cargo.toml`, `manifest.toml`) targeting `wasm32-wasip2` and `world wasmcp-http-tool`, and exclude it in root `Cargo.toml`.
- [x] AC-1, AC-2, AC-3, AC-4 Implement `components/openrouter-connect/src/lib.rs` with all 5 OpenRouter tools (`openrouter_list_models`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`, `openrouter_chat`), Bearer + Referer/Title headers, `stream: false`, `dry_run`, guest secret scrubbing, and retryable error classification.
- [x] AC-5 Author `components/openrouter-connect/README.md` with capabilities, tool table, build/install, `~/.wasmcp/config.toml` & proxy/profile configuration examples, and CLI/MCP usage examples.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5 Add E2E integration tests (`crates/wasmcp-mcp/tests/openrouter_connect_e2e_test.rs`), run all fmt/clippy/test/SDD gates, and open PR referencing `Closes #37`.
