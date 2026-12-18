---
feature: v02-pooling-and-multilang-ref
status: archived
archive-after:
touches:
  - .gitignore
  - .github/workflows/ci.yml
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - components/ref-ts/**
release: v0.2.0
---

# PRD — Optional Instance Pooling & Multi-Language Reference Component (`v02-pooling-and-multilang-ref`)

Tracks GitHub Issue #19. Implements optional Wasmtime Instance Pooling and a non-Rust multi-language reference component validating WIT contract portability from [`docs/requirements.md`](../../requirements.md) §12.1, §15.5, and §22 (v0.2).

## Problem

`wasmcp` currently instantiates every tool call using Wasmtime's default on-demand allocator and only ships Rust-authored WASM components (`filesystem`, `git`, `sqlite`, `memory`):

1. **Allocation overhead for high-concurrency / heavy components:** Workloads invoking many concurrent or heavy components cannot opt into Wasmtime's pre-allocated **Instance Pooling** allocator (`PoolingAllocationConfig`) to reduce virtual-memory allocation overhead while keeping constitutional fresh-`Store` isolation.
2. **Unproven cross-language WIT portability:** Although `wit/wasmcp-tool.wit` (`wasmcp:tool@0.3.0`) is designed to be language-independent, no non-Rust toolchain has yet been compiled against it and verified end-to-end through `Registry`, `RuntimeEngine`, `Dispatcher`, and `McpServer`.

## Goal

Deliver the fourth and final `v0.2` vertical feature (`v02-pooling-and-multilang-ref`):

- **Optional Wasmtime Instance Pooling:** Configurable `EngineConfig` / `PoolingConfig` in `crates/wasmcp-runtime` (`RuntimeEngine::with_config`) wired to Wasmtime `InstanceAllocationStrategy::Pooling`, exposed via CLI `--pooling` / `--pool-size`, while keeping on-demand allocation as default and preserving strict fresh-`Store` isolation.
- **TypeScript Reference Component (`components/ref-ts`):** Minimal non-Rust WASI Preview 2 component written in TypeScript and compiled via `@bytecodealliance/componentize-js` directly against `wit/wasmcp-tool.wit` (`world: "wasmcp-tool"`), exercising `get-tools()`, `call-tool()`, `wasmcp:config/get`, `wasmcp:logging/log`, structured JSON responses, and structured `ToolError` across both on-demand and pooled engines.

## Users

- **High-Throughput Runtime Operators:** Opt into Wasmtime Instance Pooling (`--pooling`) for faster concurrent component instantiation without compromising per-call memory isolation.
- **Polyglot Tool Authors (TypeScript / JS / Go / Python):** Follow a concrete, CI-tested non-Rust reference component implementing `wit/wasmcp-tool.wit` from scratch.

## Scope

- `crates/wasmcp-runtime`:
  - `EngineConfig` & `PoolingConfig` (validated) + `RuntimeEngine::with_config(config, telemetry)` + `RuntimeEngine::is_pooling_enabled()`.
  - Integration tests (`crates/wasmcp-runtime/tests/pooling_test.rs`) verifying pooling config validation, concurrent fresh-store isolation, fuel/memory/timeout/cancellation parity.
- `crates/wasmcp-cli`:
  - `--pooling` and `--pool-size <n>` options on `serve`, `call`, and `doctor` + CLI smoke test.
- `components/ref-ts`:
  - `package.json`, `package-lock.json`, `tsconfig.json`, `src/index.ts`, `build.mjs`, `manifest.toml` targeting `wit/wasmcp-tool.wit` (`wasmcp-tool` world) via `@bytecodealliance/componentize-js`.
- `crates/wasmcp-mcp`:
  - E2E test (`crates/wasmcp-mcp/tests/multilang_ref_e2e_test.rs`) installing and executing the TypeScript component over `Dispatcher` and `McpServer` under both on-demand and pooled `RuntimeEngine`s.
- `.github/workflows/ci.yml` & `.gitignore`:
  - Build `components/ref-ts` in CI (`ubuntu-latest` + `macos-15`) and ignore `components/ref-ts/{node_modules,dist}`.

## Non-Goals

- Modifying `wit/wasmcp-tool.wit` (this feature specifically proves the existing `0.3.0` WIT contract works unmodified across languages).
- Reusing dirty guest linear memory across invocations (`constitution.md` Layering #4 forbids cross-call state leakage; Wasmtime Instance Pooling reuses clean pre-allocated virtual memory slots for fresh `Store`s).
- A2A Gateway, AgentTool, Admin API, or OCI distribution (v0.3 / v1.0).

## Acceptance Criteria

- **AC-1:** `crates/wasmcp-runtime` provides validated `EngineConfig` / `PoolingConfig` and `RuntimeEngine::with_config(...)` enabling Wasmtime `InstanceAllocationStrategy::Pooling` while keeping `RuntimeEngine::new(...)` on-demand by default.
- **AC-2:** A pooled `RuntimeEngine` preserves full fresh-`Store` isolation across sequential and concurrent calls, SHA-256 verification, AOT `.cwasm` caching, and fuel/memory/timeout/cancellation enforcement.
- **AC-3:** CLI `serve`, `call`, and `doctor` expose `--pooling` and `--pool-size`, verified end-to-end.
- **AC-4:** `components/ref-ts` compiles TypeScript via `@bytecodealliance/componentize-js` against `wit/wasmcp-tool.wit` (`wasmcp-tool` world) into a valid WASI Preview 2 component exporting `ts_inspect_text` (`read_only`, `idempotent`) and `ts_format_note` (`mutating`, `supports_dry_run`) exercising `wasmcp:config`, `wasmcp:logging`, `InvocationContext`, and structured `ToolError`.
- **AC-5:** The compiled TypeScript component installs via `Registry::install` (SHA-256 pinned, `.cwasm` cached) and executes through `Dispatcher` & `McpServer` (under both on-demand and pooled engines) with full schema validation, scoped config injection, redacted logging, dry-run/shadowing, and fresh-store isolation.
- **AC-6:** `.github/workflows/ci.yml` builds and tests `components/ref-ts` alongside Rust crates, and all local quality and SDD gates (`cargo fmt`, `cargo clippy`, `cargo test`, `sdd lint`, `sdd gate pre-merge`) pass with zero warnings.
