---
feature: mvp-wit-and-runtime
status: archived
archive-after:
release: v0.1.0
---

# Plan — MVP WIT Contract, Telemetry, Registry & Wasmtime Sandbox Runtime (`mvp-wit-and-runtime`)

Ordered implementation steps for [`docs/prd/mvp-wit-and-runtime.md`](../prd/mvp-wit-and-runtime.md) and [`docs/design/mvp-wit-and-runtime.md`](../design/mvp-wit-and-runtime.md). Each task references the acceptance criteria it satisfies.

## Tasks

- [x] AC-1 Create `wit/wasmcp-tool.wit` defining `package wasmcp:tool@0.3.0` (`types`, `config`, `logging`, `sqlite`, `tool`, worlds `wasmcp-tool` and `wasmcp-sqlite-tool`) and register workspace crates (`crates/wasmcp-telemetry`, `crates/wasmcp-runtime`) in root `Cargo.toml`.
- [x] AC-9 Implement `crates/wasmcp-telemetry` (`TelemetryEvent`, `EventType`, `LogLevel`, `Redactor`, `TelemetrySink`, `StderrSink`, `BufferSink`) with unit tests covering SemVer JSON schema fields, `stderr`-only output, and secret/Bearer/PII redaction.
- [x] AC-2 AC-10 Implement `crates/wasmcp-runtime::error` and `crates/wasmcp-runtime::manifest` (`ComponentManifest` TOML parsing, permission/limit validation, and tightening-only `tool_overrides` enforcement) with unit tests.
- [x] AC-1 AC-4 AC-5 AC-6 AC-7 AC-8 Build minimal `wasm32-wasip2` test fixture component (`crates/wasmcp-runtime/tests/fixtures/test-tool`) implementing `wasmcp-tool` with test tools covering state mutation (fresh-store check), file read/write (WASI sandbox check), `wasmcp:config/get`, `wasmcp:logging/log`, infinite CPU loop (fuel/timeout/cancel), large memory allocation (memory cap), panic/trap, and retryable/non-retryable `tool-error`.
- [x] AC-2 AC-3 Implement `crates/wasmcp-runtime::registry` (`Registry`, `registry.lock`, SHA-256 calculation & verification, zero-capability `get-tools()` install inspection, JSON Schema Draft 2020-12 validation via `jsonschema`, and AOT `.cwasm` caching).
- [x] AC-4 AC-5 AC-6 AC-7 AC-8 AC-9 Implement `crates/wasmcp-runtime::wasi`, `host`, and `engine` (shared Wasmtime `Engine` + epoch ticker, verified `.cwasm`/in-memory component cache, fresh `Store` + `Instance` per call, scoped `$WORKSPACE` WASI P2 preopens, `wasmcp:config` & `wasmcp:logging` host bindings, fuel/memory/Epoch-Interruption/cancellation guardrails, and telemetry emission).
- [x] AC-1 AC-2 AC-3 AC-4 AC-5 AC-6 AC-7 AC-8 AC-9 AC-10 Write full integration test suite (`crates/wasmcp-runtime/tests/runtime_integration_test.rs`) linking every `AC-1` through `AC-10` with `// mvp-wit-and-runtime AC-<n>:` directly above `#[test]`.
- [x] AC-1 AC-2 AC-3 AC-4 AC-5 AC-6 AC-7 AC-8 AC-9 AC-10 Run all quality gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) and open PR referencing `Closes #5`.
