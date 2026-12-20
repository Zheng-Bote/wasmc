# wasmcp (`wasmc`)

[![CI](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml)
[![SDD](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
![Rust 2024](https://img.shields.io/badge/Rust-2024%20%7C%20WASI%20Preview%202-orange.svg)

[![M8ven Score](https://m8ven.ai/badge/mcp/zheng-bote-wasmc-dyzuyj?v=e7f52e05dfb00a6ff8bd03c76619914e)](https://m8ven.ai/mcp/zheng-bote-wasmc-dyzuyj?s=readme)

**Local-first runtime for Model Context Protocol (MCP) tools and A2A agents, built on WebAssembly Components and Wasmtime.**

`wasmcp` (`wasmc`) runs MCP tools and local sub-agents as portable `*.wasm` components (WASI Preview 2) in one shared Wasmtime host. It is for developers and operators who run MCP clients or multi-agent setups locally and want capability sandboxing, agent profiles, guardrails, and out-of-band HITL approvals instead of full-privilege OS subprocesses.

> [!NOTE]
> **Release status:** **Ready now: `v0.8.0`** (2026-12-20) — component manifests refuse unknown keys in every table, also when an installed component is loaded, and manifest parse errors report only the line and key names, never values. **Breaking / behaviour change:** an installed component whose manifest has an unknown key stops `wasmcp serve`, `call`, `list`, `info`, and `doctor`; run `wasmcp doctor` after the update, fix and reinstall each named component (re-signing signed manifests), or remove it. Details: [`CHANGELOG.md`](CHANGELOG.md).
>
> Built-in components keep running without a reinstall.

## Why `wasmcp`?

- **Capability sandboxing:** Deny-by-default WASI Preview 2 permissions—scoped workspace and `/state` preopens, allowlisted `wasmcp:http` egress with raw WASI sockets denied, host-enforced read-only-by-default SQLite and PostgreSQL, and no guest process execution.
- **Portable, pinned components:** Language-independent `*.wasm` components (Rust, TypeScript), SHA-256 and manifest-digest pinned, optionally Ed25519-signed, AOT-cached (`*.cwasm`), and isolated in a fresh Wasmtime `Store` per call.
- **Runtime roles and guardrails:** Agent Profiles, `--read-only-mode`, circuit breakers, rate limiters, tool shadowing (`--shadow`), strict JSON Schema validation, output truncation, encrypted secrets with secret handles, and out-of-band HITL approvals.
- **Multi-backend federation:** Serve local WASM components, remote Streamable HTTP MCP servers, host-authorized legacy STDIO MCP servers, and remote A2A peers over one MCP STDIO or Streamable HTTP (`2026-07-28` and `2025-11-25`) endpoint plus an A2A gateway.
- **Structured observability:** Trace-correlated JSON telemetry on `stderr` (keeping `stdout` strictly for STDIO JSON-RPC 2.0 frames), with automatic redaction of secrets and credential patterns.

## Architecture

Each call flows downward through isolated host layers into a fresh Wasmtime `Store` backed by a shared `Engine` and AOT `.cwasm` cache. Full architecture documentation lives in [`docs/arc42.md`](docs/arc42.md).

```mermaid
flowchart TD
    Client["MCP Client / A2A Peer / Admin Control Plane"]
    MCP["wasmcp-mcp<br/>MCP (STDIO & HTTP) · A2A Gateway · Admin & Approval IPC"]
    Policy["wasmcp-policy<br/>Profiles · Topologies · Guardrails · Schema · HITL · Limits"]
    Dispatch["wasmcp-dispatcher<br/>Unified Catalog & Routing"]
    Runtime["wasmcp-runtime<br/>Wasmtime 51 · Fresh Store · WASI P2 · SQLite / Postgres / HTTP / Programs"]
    Secrets["wasmcp-secrets<br/>Encrypted WCFG Store"]
    Telemetry["wasmcp-telemetry<br/>Redacted JSON stderr"]
    Comps["components/* (WASM Tools & Agents)"]
    External["Remote MCP · Remote A2A · Legacy STDIO"]

    Client --> MCP --> Policy --> Dispatch
    Dispatch --> Runtime --> Comps
    Dispatch --> External
    Secrets --> Dispatch
    MCP -.-> Telemetry
    Policy -.-> Telemetry
    Dispatch -.-> Telemetry
    Runtime -.-> Telemetry
```

## Quick Start

Requires `rustup` with the toolchain and `wasm32-wasip2` target from [`rust-toolchain.toml`](rust-toolchain.toml).

```bash
cargo build --release -p wasmcp-cli
cargo build --release --manifest-path components/filesystem/Cargo.toml \
  --target wasm32-wasip2 --target-dir target/wasm-components
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_filesystem.wasm \
  --manifest components/filesystem/manifest.toml
./target/release/wasmcp doctor --workspace .
./target/release/wasmcp call read_file --input '{"path":"LICENSE"}' --workspace .
./target/release/wasmcp serve --workspace .
```

Follow the full end-to-end walkthrough—including all four core components and MCP client setup—in [`docs/tutorial/getting-started.md`](docs/tutorial/getting-started.md).

## Documentation

| Section | Start here |
| :--- | :--- |
| **Tutorial** | [Getting Started](docs/tutorial/getting-started.md) — build, install core components, verify with `doctor`, run tools, and connect a client |
| **How-to guides** | [How-to guides](docs/README.md#how-to-guides) — install/remove, upgrade, connect Claude Code / OpenCode / remote MCP / Legacy STDIO / A2A, troubleshoot |
| **Reference** | [Reference](docs/README.md#reference) — CLI, `config.toml`, `.wasmcp.toml`, profiles & topologies, remote servers, `WASMCP_HOME`, env vars, telemetry |
| **Explanation** | [Security Model](docs/explanation/security-model.md) · [Component Model and Trust Boundaries](docs/explanation/component-model.md) |
| **Architecture** | [Architecture (arc42)](docs/arc42.md) — system context, building blocks, runtime flows, deployment, and security concepts |
| **Requirements** | [Requirements Specification](docs/requirements.md) — product vision and normative requirements |
| **ADRs** | [Architectural Decision Records](docs/adr/README.md) — index of all accepted ADRs (`0001`–`0018`) |
| **Changelog** | [Changelog](CHANGELOG.md) — release history and breaking/behaviour changes |
| **Components** | [Built-in & Reference Components](components/README.md) — catalog of all 13 components and authoring guide |
| **Roadmap** | [Roadmap](docs/roadmap.md) — completed milestones (`v0.1.0`–`v0.8.0`) and `v1.0` scope |
| **Contributing** | [Contributing](CONTRIBUTING.md) — platforms, CI, workspace layout, quality gates, and SDD workflow |

## License

Licensed under the [Apache License 2.0](LICENSE).
