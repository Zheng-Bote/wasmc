---
status: proposed
date: 2026-12-10
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
---

# ADR 0001 — Tech Stack and Workspace Layout

## Context

`wasmcp` (`wasmc`) is a local-first, cross-platform MCP runtime that executes isolated WebAssembly Components (WASI Preview 2) instead of full-privilege OS subprocesses. The codebase must support:

- Native host binaries on macOS (Apple Silicon `aarch64-apple-darwin`, macOS 15+) and Linux (`x86_64`, `aarch64`)
- Guest tool components targeting `wasm32-wasip2` implementing the Component Model WIT ABI (`wasmcp:tool@0.3.0`)
- Strict unidirectional architectural boundaries enforced by `constitution.md` and validated via `sdd` layer thresholds (`sdd.config.yaml`)
- Reproducible zero-warning builds (`cargo fmt`, `cargo clippy -- -D warnings`, `cargo test`)

## Decision

1. **Language, Edition & Toolchain:**
   - Use **Rust** (`stable` channel pinned via `rust-toolchain.toml`, Edition `2024`, Cargo resolver `3`) with `rustfmt`, `clippy`, and the `wasm32-wasip2` target.
   - Use **Wasmtime** (Component Model + WASI Preview 2) as the sole WebAssembly execution engine.

2. **Cargo Workspace & Crate Boundaries:**
   Organize the repository into a single Cargo workspace whose crate boundaries map 1:1 to the architectural layers in `constitution.md` and `sdd.config.yaml`:

   - `wit/` — Canonical WIT contracts (`wasmcp:tool@0.3.0`, worlds `wasmcp-tool` and `wasmcp-sqlite-tool`; future `wasmcp:agent@0.2.0`).
   - `crates/wasmcp-cli` — Binary entrypoint (`wasmcp`: `serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`).
   - `crates/wasmcp-mcp` — Protocol frontend (MCP JSON-RPC 2.0 over STDIO; future Streamable HTTP / A2A).
   - `crates/wasmcp-policy` — Agent Profiles, `.wasmcp.toml` least-privilege merge, JSON Schema validation (zombie-parameter rejection), `max_output_bytes` truncation, and HITL approval token verification.
   - `crates/wasmcp-dispatcher` — Unified tool manager, flat namespace routing, discovery resilience, and trace/span propagation.
   - `crates/wasmcp-runtime` — Wasmtime execution engine, AOT `.cwasm` cache, SHA-256 `registry.lock` integrity verification, scoped WASI P2 bindings, and host capability implementations (`wasmcp:config`, `wasmcp:logging`, `wasmcp:sqlite`).
   - `crates/wasmcp-telemetry` — Cross-cutting structured JSON `stderr` logging, correlation/span IDs, and automatic secret/PII redaction.
   - `crates/wasmcp-sdk` (and `crates/wasmcp-sdk-macros`) — Guest-only Rust SDK for authoring `wasmcp-tool` components (`#[wasmcp_tool]`, `schemars` JSON Schema generation), strictly decoupled from host crates.
   - `components/` — Built-in WASM components (`filesystem`, `git` via `gitoxide` with `default-features = false`/single-threaded/`no-mmap`, `sqlite` targeting `wasmcp-sqlite-tool`; future `memory`).

3. **Strict Workspace Lints & CI:**
   - Configure workspace-level Rust and Clippy lints in root `Cargo.toml` (`unsafe_code = "forbid"` by default, opt-in only where strictly required and audited such as Wasmtime AOT deserialization with safety comments).
   - Enforce `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` in GitHub Actions on both `ubuntu-latest` and `macos-15`.

## Consequences

- **Positive:**
  - Crate boundaries enforce the constitutional layering at compile time (Cargo prevents cyclic or upward dependencies).
  - Guest SDK crates stay clean and portable for `wasm32-wasip2` without pulling in host Wasmtime/Tokio dependencies.
  - Every `sdd.config.yaml` layer glob corresponds directly to a workspace crate or `wit/`/`components/` directory.
- **Negative / Trade-offs:**
  - Slightly more Cargo manifest boilerplate across crates compared to a single monolithic crate.
  - Building guest components (`wasm32-wasip2`) requires an explicit `--target wasm32-wasip2` invocation or dedicated build step alongside host builds.
- **Constitutional Impact:**
  - Implements the existing rules in `constitution.md` (Architecture & Layering §1–2, Strict Rules §2–3) without changing any constitutional rule.
