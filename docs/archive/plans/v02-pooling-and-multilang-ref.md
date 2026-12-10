---
feature: v02-pooling-and-multilang-ref
status: archived
archive-after:
release: v0.2.0
---

# Plan — Optional Instance Pooling & Multi-Language Reference Component (`v02-pooling-and-multilang-ref`)

Ordered implementation steps for Issue #19. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-2 Implement `EngineConfig`, `PoolingConfig`, `RuntimeEngine::with_config`, and `is_pooling_enabled()` in `crates/wasmcp-runtime/src/engine.rs` (re-exported from `lib.rs`) with integration tests (`crates/wasmcp-runtime/tests/pooling_test.rs`).
- [x] AC-3 Wire `--pooling` and `--pool-size` flags into `crates/wasmcp-cli/src/main.rs` (`serve`, `call`, `doctor`) and add CLI pooling test (`crates/wasmcp-cli/tests/cli_smoke_test.rs`).
- [x] AC-4 Implement `components/ref-ts` (TypeScript source, `package.json`, `package-lock.json`, `tsconfig.json`, `build.mjs`, `manifest.toml`) compiling against `wit/wasmcp-tool.wit` (`wasmcp-tool` world) via `@bytecodealliance/componentize-js`, and update `.gitignore`.
- [x] AC-4, AC-5 Add end-to-end tests (`crates/wasmcp-mcp/tests/multilang_ref_e2e_test.rs`) verifying `components/ref-ts` install, SHA-256 pinning, `.cwasm` caching, `wasmcp:config` & redacted `wasmcp:logging`, fresh-store isolation, and full guardrails on both on-demand and pooled engines.
- [x] AC-6 Update `.github/workflows/ci.yml` to build `components/ref-ts` before `cargo test --workspace`, run all local quality and SDD gates (`cargo fmt`, `cargo clippy`, `cargo test`, `sdd lint`, `sdd gate pre-merge`), and open PR referencing `Closes #19`.
