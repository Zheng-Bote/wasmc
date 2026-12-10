# wasmcp (`wasmc`)

[![CI](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml)
[![SDD](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
![Rust 2024](https://img.shields.io/badge/Rust-2024%20%7C%20WASI%20Preview%202-orange.svg)

**Multi-Agent-Ready MCP & A2A Runtime and Tool Ecosystem based on WebAssembly Components and Wasmtime.**

`wasmcp` is a lightweight, secure, cross-platform, local-first runtime for **Model Context Protocol (MCP)** tools and **multi-agent AI workloads**. Instead of spawning full-privilege OS subprocesses for each MCP server—or relying on fragile prompt instructions to enforce agent boundaries—`wasmcp` executes portable `*.wasm` tool components inside a shared Rust/Wasmtime runtime with hard capability sandboxing, deterministic guardrails, and glass-box observability.

> [!NOTE]
> **Project Status:** Early foundation (`v0.1` MVP in Spec-Driven Development). The workspace scaffold, constitution, foundational ADRs, and cross-platform CI are in place; core runtime and built-in tool components are being implemented incrementally under [`sdd`](sdd.config.yaml).

---

## Table of Contents

- [Why `wasmcp`?](#why-wasmcp)
- [Architecture](#architecture)
- [Security & Defense-in-Depth](#security--defense-in-depth)
- [Component Model & Single Source of Truth](#component-model--single-source-of-truth)
- [Built-in Example Components (MVP)](#built-in-example-components-mvp)
- [CLI Overview (MVP)](#cli-overview-mvp)
- [Target Platforms](#target-platforms)
- [Workspace Layout](#workspace-layout)
- [Development & Verification](#development--verification)
- [Spec-Driven Development (SDD) Governance](#spec-driven-development-sdd-governance)
- [Roadmap](#roadmap)
- [License](#license)

---

## Why `wasmcp`?

Traditional local STDIO MCP servers ship as ad-hoc Python, Node.js, Go, or shell processes that inherit **all OS permissions** of the launching user and mix tool execution with brittle runtime environments. `wasmcp` replaces that model with:

- **Hard Capability Sandboxing:** Deny-by-default WASI Preview 2 permissions (workspace-scoped filesystem preopens, host-allowlisted outbound network, host-enforced SQLite, no process execution by default).
- **Portable Single-Artifact Tools:** Language-independent WebAssembly Components (`*.wasm`) verified via SHA-256 digest pinning and AOT-cached (`*.cwasm`).
- **Runtime-Enforced Role Separation:** Declarative **Agent Profiles** (`enabled_tools` / `disabled_tools`, `max_access_level`) separate read-only analyzers from mutating fixers deterministically outside the LLM prompt.
- **Deterministic Guardrails:** Pre-execution JSON Schema validation (rejecting unknown/"zombie" parameters), Wasmtime fuel & memory caps, Epoch-Interrupted wall-clock timeouts wired to MCP `notifications/cancelled`, `max_output_bytes` truncation, and tamper-resistant Human-in-the-Loop (HITL) approval tokens.
- **Glass-Box Observability:** Structured, trace/span-correlated JSON telemetry emitted strictly to `stderr` (keeping `stdout` pure for STDIO JSON-RPC 2.0 framing) with automatic secret and PII redaction.

---

## Architecture

Each tool invocation flows strictly downward through isolated layers and runs inside a **fresh Wasmtime `Store` + `Instance`** backed by a shared `Engine` and pre-compiled AOT `Component` cache (`*.cwasm`):

```mermaid
flowchart TD
    Client["MCP Client / Agent Host<br/>(JSON-RPC 2.0 over STDIO)"]
    MCP["crates/wasmcp-mcp<br/>Protocol Frontend"]
    Policy["crates/wasmcp-policy<br/>Agent Profiles · JSON Schema · HITL · Output Cap"]
    Dispatch["crates/wasmcp-dispatcher<br/>Unified Tool Manager & Routing"]
    Runtime["crates/wasmcp-runtime<br/>Wasmtime Engine · SHA-256 Lock · Fresh Store · Scoped WASI P2"]
    FS["filesystem.wasm"]
    Git["git.wasm"]
    SQLite["sqlite.wasm"]
    Mem["memory.wasm (v0.2)"]

    Client --> MCP --> Policy --> Dispatch --> Runtime
    Runtime --> FS
    Runtime --> Git
    Runtime --> SQLite
    Runtime --> Mem
```

---

## Security & Defense-in-Depth

| Layer | Mechanism | Enforcement Point |
|---|---|---|
| **1. Scoped WASI & Integrity** | SHA-256 pinning in `~/.wasmcp/registry.lock`; explicit `$WORKSPACE` preopens, egress `host:port` allowlists, `process.execute = false` | Install & `wasmcp-runtime` |
| **2. Role Separation** | Named Agent Profiles (`--profile <name>`) with mutually exclusive `enabled_tools` / `disabled_tools` and `max_access_level` | Load-time & `wasmcp-policy` |
| **3. Resource & I/O Guardrails** | Strict JSON Schema (`additionalProperties: false`), fuel budget, `StoreLimits` memory cap, Epoch-Interrupted timeouts (`notifications/cancelled`), `max_output_bytes` truncation | `wasmcp-policy` & `wasmcp-runtime` |
| **4. Credential Isolation** | Host-injected secrets via `wasmcp:config` (`0600` config files)—never exposed to LLM context or logs; automatic regex/PII redaction | `wasmcp-runtime` & `wasmcp-telemetry` |
| **5. Tamper-Resistant HITL** | `destructive` / `requires_approval` tools return `ApprovalRequiredError` with short-lived cryptographic `approval_id` verified out-of-band on re-execution | `wasmcp-policy` |
| **6. Non-Fatal Containment** | Guest traps, panics, OOMs, timeouts, and policy denials return MCP `isError: true` with `retryable` metadata—never crashing the host runtime | `wasmcp-runtime` & `wasmcp-mcp` |

---

## Component Model & Single Source of Truth

All tool components target `wasm32-wasip2` and implement the `wasmcp:tool@0.3.0` WIT package (`wasmcp-tool` or `wasmcp-sqlite-tool`):

- **Component `get-tools()`** is the authoritative **Single Source of Truth** for tool names, descriptions, JSON Schemas (`inputSchema`, optional `outputSchema`), and intrinsic safety hints mapped 1:1 to MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
- **Component Manifests (`*.toml`)** declare scoped capabilities, resource limits, host config keys, and tightening-only policy overrides—never weakening component safety hints.
- **Project-Local `.wasmcp.toml`** merges with `~/.wasmcp/` strictly via **least-privilege intersection** and may never silently escalate global host limits.

---

## Built-in Example Components (MVP)

| Component | Tools | Access Levels & Notes |
|---|---|---|
| `filesystem.wasm` | `read_file`, `list_directory`, `write_file` | `read_only` / `mutating` (`supports_dry_run`), scoped to `$WORKSPACE` |
| `git.wasm` | `git_status`, `git_log`, `git_diff` | `read_only`, `idempotent`; built on `gitoxide` (`no-mmap`, single-threaded) |
| `sqlite.wasm` | `tables`, `query`, `execute` | `read_only` / `destructive` (`requires_approval`); delegates to host `wasmcp:sqlite` for native `SQLITE_OPEN_READONLY` & query timeouts |
| `memory.wasm` *(v0.2)* | `list_sessions`, `load_session`, `get_session_id`, `delete_session`, `save_memory`, `retrieve_memory` | Isolated cross-cycle state & deduplication |

---

## CLI Overview (MVP)

```bash
# Start MCP JSON-RPC 2.0 STDIO server
wasmcp serve [--profile <name>] [--workspace <dir>]

# Invoke a tool directly through the policy, schema, and sandbox pipeline
wasmcp call <tool> --input '<json>' [--profile <name>] [--workspace <dir>] [--dry-run]

# Manage installed WASM components & inspect registry
wasmcp install <component.wasm> [--manifest <manifest.toml>]
wasmcp remove <component-id>
wasmcp list [--profile <name>]
wasmcp info <component-id>

# Validate manifests/profiles and run runtime & SHA-256 diagnostics
wasmcp validate <manifest-or-profile-path>
wasmcp doctor [--workspace <dir>]
```

---

## Target Platforms

- **macOS:** Apple Silicon (`aarch64-apple-darwin`, macOS 15+)
- **Linux:** `x86_64` and `ARM64` (`aarch64`)

---

## Workspace Layout

```text
.
├── constitution.md         # Highest-ranking permanent system rules
├── sdd.config.yaml         # SDD profiles, layers, thresholds, and test globs
├── rust-toolchain.toml     # Pinned Rust stable toolchain + wasm32-wasip2 target
├── Cargo.toml              # Cargo workspace root (Rust 2024, workspace lints)
├── wit/                    # WIT Component Model contracts (planned)
├── crates/
│   ├── wasmcp-cli/         # `wasmcp` CLI binary entrypoint (active scaffold)
│   ├── wasmcp-mcp/         # MCP JSON-RPC 2.0 STDIO frontend (planned)
│   ├── wasmcp-policy/      # Profiles, schema validation, HITL, output caps (planned)
│   ├── wasmcp-dispatcher/  # Tool discovery, namespace routing, spans (planned)
│   ├── wasmcp-runtime/     # Wasmtime engine, AOT cache, SHA-256 lock, WASI P2 (planned)
│   ├── wasmcp-telemetry/   # Structured JSON stderr logs & redaction (planned)
│   └── wasmcp-sdk/         # Guest Rust SDK & #[wasmcp_tool] macros (planned)
├── components/             # Built-in WASM tool components (planned)
└── docs/
    ├── requirements.md     # Full product vision & v0.3 requirements specification
    ├── adr/                # Architectural Decision Records
    ├── prd/                # Feature PRDs & Acceptance Criteria (AC-<n>)
    ├── design/             # Technical Specifications
    └── plans/              # Implementation Plans
```

---

## Development & Verification

### Prerequisites

- Rust toolchain (`rustup` automatically picks up [`rust-toolchain.toml`](rust-toolchain.toml): `stable`, `rustfmt`, `clippy`, and `wasm32-wasip2`)
- [`sdd`](https://github.com/Zheng-Bote/sdd_studio) CLI for local specification & gate checks

### Local Quality Gates

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
sdd lint
sdd gate pre-merge
```

Run the CLI scaffold directly:

```bash
cargo run -p wasmcp-cli -- --help
cargo run -p wasmcp-cli -- --version
```

---

## Spec-Driven Development (SDD) Governance

This project enforces Spec-Driven Development with automated CI gates ([`.github/workflows/sdd.yml`](.github/workflows/sdd.yml)). Precedence in case of conflict:

1. **[`constitution.md`](constitution.md)** — Permanent system-wide architecture, security, and strict rules
2. **[`docs/adr/`](docs/adr/)** — Architectural Decision Records
3. **[`docs/design/`](docs/design/)** — Feature Technical Specifications
4. **[`docs/prd/`](docs/prd/)** — Feature PRDs and Acceptance Criteria (`AC-<n>`)
5. **[`docs/plans/`](docs/plans/)** — Implementation Plans

See [`AGENTS.md`](AGENTS.md) for the full issue → branch → PR workflow and test traceability conventions (`// <slug> AC-<n>: ...`).

---

## Roadmap

- **v0.1 (MVP):** Local STDIO MCP server, `wasmcp:tool@0.3.0` WIT contract, Wasmtime fresh-store + AOT `.cwasm` runtime, SHA-256 pinning, Agent Profiles & `.wasmcp.toml`, JSON Schema & `max_output_bytes` guardrails, HITL tokens, redacted `stderr` telemetry, Rust SDK, and `filesystem.wasm` / `git.wasm` / `sqlite.wasm`.
- **v0.2:** Streamable HTTP MCP transport (`2025-11-25`), Legacy STDIO MCP Wrapper Bridge, composable Wasm guardrail middleware (circuit breakers, rate limits, interactive HITL), `memory.wasm`, and a non-Rust reference component.
- **v0.3:** Native A2A Gateway (`/.well-known/agent-card.json`, JSON-RPC 2.0 + SSE), `AgentTool` & `A2ATool`, declarative multi-agent topologies with static DAG validation, Admin/Session API, and component signing.
- **v1.0:** Enterprise RBAC & policy governance, control-plane/worker-plane Kubernetes blueprints, OTLP tracing, deterministic trace replay, kill switches, and OCI component distribution.

Full roadmap and architecture details live in [`docs/requirements.md`](docs/requirements.md).

---

## License

Licensed under the [Apache License 2.0](LICENSE).
