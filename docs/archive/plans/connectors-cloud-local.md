---
feature: connectors-cloud-local
status: archived
archive-after:
release: v0.3.1
---

# Plan — Unified Cloud & Local Support for All Built-in Connectors

Ordered implementation steps for Issue #39. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 Add `InstallOptions { extra_outbound }` and `Registry::install_with_options` in `crates/wasmcp-runtime`, plus `--allow-outbound <HOST:PORT>` in `crates/wasmcp-cli`.
- [x] AC-2, AC-3, AC-4, AC-5 Update `manifest.toml` and `src/lib.rs` for all 5 connectors (`ollama-connect`, `claude-connect`, `openrouter-connect`, `opencode-connect`, `agy-connect`) to support Local & Cloud modes, flexible fail-closed auth, and guest secret scrubbing.
- [x] AC-6 Update `README.md` across all 5 connectors with Local, Cloud, and Self-Hosted (`--allow-outbound`) configuration examples.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5, AC-6 Add `crates/wasmcp-mcp/tests/connectors_cloud_local_e2e_test.rs`, update dual-mode manifest test in `openrouter_connect_e2e_test.rs`, run all fmt/clippy/test/SDD gates across workspace and all 5 WASM components, and open PR referencing `Closes #39`.
