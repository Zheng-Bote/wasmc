# wasmcp (`wasmc`)

**Multi-Agent-Ready MCP & A2A Runtime and Tool Ecosystem based on WebAssembly Components (WASI Preview 2) and Wasmtime.**

`wasmcp` executes Model Context Protocol (MCP) tools as isolated WebAssembly Components inside a shared Rust/Wasmtime runtime—enforcing deny-by-default WASI capabilities, SHA-256 integrity pinning, Agent Profiles, strict JSON Schema validation, deterministic resource limits (fuel, memory, Epoch-Interrupted timeouts), tamper-resistant HITL approvals, and redacted structured telemetry on `stderr`.

## Specification & Governance

This repository follows Spec-Driven Development (`sdd`). Precedence in case of conflict:

1. [`constitution.md`](constitution.md) — Permanent, system-wide rules
2. [`docs/adr/`](docs/adr/) — Architectural Decision Records
3. [`docs/design/`](docs/design/) — Feature Tech Specs
4. [`docs/prd/`](docs/prd/) — Feature PRDs & Acceptance Criteria
5. [`docs/plans/`](docs/plans/) — Implementation Plans

Product vision and full requirements specification: [`docs/requirements.md`](docs/requirements.md).

## Planned Workspace Layout

- `wit/` — WIT Component Model contracts (`wasmcp:tool@0.3.0`)
- `crates/wasmcp-cli` — `wasmcp` CLI binary (`serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`)
- `crates/wasmcp-mcp` — MCP JSON-RPC 2.0 protocol frontend (STDIO; post-MVP Streamable HTTP)
- `crates/wasmcp-policy` — Agent Profiles, `.wasmcp.toml` merge, JSON Schema & output guardrails, HITL approval tokens
- `crates/wasmcp-dispatcher` — Unified tool discovery, flat namespace routing, span propagation
- `crates/wasmcp-runtime` — Wasmtime execution engine, AOT `.cwasm` cache, SHA-256 `registry.lock`, scoped WASI P2 & host interfaces (`wasmcp:config`, `wasmcp:logging`, `wasmcp:sqlite`)
- `crates/wasmcp-telemetry` — Structured JSON `stderr` logging and secret/PII redaction
- `crates/wasmcp-sdk` — Guest Rust SDK for `wasm32-wasip2` components
- `components/` — Built-in tool components (`filesystem`, `git`, `sqlite`, future `memory`)

## Local Verification

Toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (`stable`, `rustfmt`, `clippy`, `wasm32-wasip2`).

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
sdd lint
sdd gate pre-merge
```

## License

Apache License 2.0 — see [`LICENSE`](LICENSE).
