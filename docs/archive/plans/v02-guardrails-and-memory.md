---
feature: v02-guardrails-and-memory
status: archived
archive-after:
release: v0.2.0
---

# Plan — Operational Guardrails & Persistent Memory (`v02-guardrails-and-memory`)

Ordered implementation steps for Issue #13. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1, AC-2, AC-4 Add `PolicyError::{CircuitOpen, RateLimited}` and implement `circuit_breaker`, `rate_limit`, and `shadow` modules in `crates/wasmcp-policy` with unit tests (`crates/wasmcp-policy/tests/guardrails_test.rs`).
- [x] AC-3, AC-4, AC-5 Add `GuardrailConfig`, runtime `read_only_mode` kill switch, `ShadowRecorder` interception, `CircuitBreakerRegistry`, and `RateLimiterRegistry` into `crates/wasmcp-dispatcher` with integration tests (`crates/wasmcp-dispatcher/tests/guardrails_dispatcher_test.rs`).
- [x] AC-5, AC-7 Propagate `session_id` (generated default + `_meta.session_id` override) in `crates/wasmcp-mcp` and verify structured non-fatal `CircuitOpenError` / `ResourceLimitError` MCP responses.
- [x] AC-6, AC-7, AC-8 Implement built-in `components/memory` (`Cargo.toml`, `manifest.toml`, `src/lib.rs`) targeting `wasm32-wasip2`, add to root `Cargo.toml` `[workspace].exclude`, and add E2E MCP + state persistence + active-session guard tests (`crates/wasmcp-mcp/tests/memory_and_guardrails_e2e_test.rs`).
- [x] AC-9 Wire `--read-only-mode`, `--shadow`, and `--session-id` flags into `crates/wasmcp-cli` (`serve` & `call`) and add CLI tests (`crates/wasmcp-cli/tests/cli_smoke_test.rs`).
- [x] AC-9 Run full quality and SDD verification gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #13`.
