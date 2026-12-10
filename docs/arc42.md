---
status: active
release: v0.1.0
---
<!--
Gliederung: arc42-Template 9.1, © Dr. Peter Hruschka, Dr. Gernot Starke und Mitwirkende, https://arc42.org
Lizenz: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0), https://creativecommons.org/licenses/by-sa/4.0/
-->

# Architecture Documentation — wasmcp (`wasmc`)

Structured according to the [arc42](https://arc42.org) 9.1 template (© Dr. Peter Hruschka, Dr. Gernot Starke and contributors, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)). `release: v0.1.0` marks the implemented MVP baseline.

# 1. Introduction and Goals {#section-introduction-and-goals}

## Requirements Overview {#_requirements_overview}

`wasmcp` is a local-first, cross-platform Model Context Protocol (MCP) runtime that executes tools as isolated WebAssembly Components (WASI Preview 2) inside a shared Rust/Wasmtime host instead of spawning full-privilege OS subprocesses. System-wide invariants live in [`constitution.md`](../constitution.md), full vision and roadmap in [`docs/requirements.md`](requirements.md), and archived v0.1.0 feature specifications under `docs/archive/`.

## Quality Goals {#_quality_goals}

1. **Capability-Based Security & Isolation:** Deny-by-default WASI Preview 2 permissions, SHA-256 binary integrity pinning, fresh linear memory per call, host-enforced SQLite read-only mode, and tamper-resistant HITL approvals.
2. **Deterministic Containment & Resilience:** Strict JSON Schema input validation (zero zombie parameters), Wasmtime fuel/memory/Epoch-Interrupted timeouts, cooperative cancellation (`notifications/cancelled`), `max_output_bytes` truncation, and non-fatal MCP error reporting.
3. **Glass-Box Observability & STDIO Purity:** Compact JSON-RPC 2.0 frames exclusively on `stdout`; SemVer-versioned, trace-correlated, secret-redacted JSON telemetry exclusively on `stderr`.
4. **Portability & Ergonomics:** Single-artifact `wasm32-wasip2` components authored with `#[wasmcp_tool]` + `schemars` running identically on macOS (Apple Silicon) and Linux (`x86_64`, `aarch64`).

## Stakeholders {#_stakeholders}

| Role | Expectation |
|---|---|
| MCP Clients / Agent Hosts | Standards-compliant STDIO JSON-RPC 2.0 (`tools/list` with `ToolAnnotations`, `tools/call`, `notifications/cancelled`) without host crashes |
| AI Developers & Operators | Simple CLI (`install`, `validate`, `doctor`, `call --dry-run`, `serve`), reproducible profiles, and auditable `stderr` logs |
| Tool Component Authors | Minimal boilerplate via `wasmcp-sdk` (`#[wasmcp_tool]`) with component `get-tools()` as Single Source of Truth |
| Security Reviewers | Hard runtime role boundaries (`analyzer` vs. `fixer`), zero secret leakage into LLM prompts/logs, and auditable `unsafe` boundaries |

# 2. Architecture Constraints {#section-architecture-constraints}

- **Language & Runtime:** Rust (`stable`, Edition 2024, MSRV 1.97), Wasmtime 51 (Component Model + WASI Preview 2), WIT (`wasmcp:tool@0.3.0`), bundled `rusqlite` for host SQLite.
- **Target Platforms (v0.1.0):** macOS Apple Silicon (`aarch64-apple-darwin`, macOS 15+) and Linux (`x86_64`, `aarch64`).
- **Constitutional Rules:** Unidirectional layering, `unsafe_code = "forbid"` across all crates except one audited AOT `.cwasm` deserialization helper in `wasmcp-runtime`, zero Clippy warnings (`-D warnings`), and SDD traceability (`sdd lint`, `sdd gate pre-merge`, `sdd gate pre-release`).

# 3. Context and Scope {#section-context-and-scope}

## Business Context {#_business_context}

```mermaid
flowchart LR
    Host["MCP Client / Agent Host"] -->|"JSON-RPC 2.0 (STDIO stdin/stdout)"| WASMCP["wasmcp Runtime"]
    Operator["Developer / Operator"] -->|"CLI (install, call, doctor, validate)"| WASMCP
    WASMCP -->|"Redacted JSON telemetry (stderr)"| Logs["Operator / Log Collector"]
    WASMCP -->|"Scoped $WORKSPACE & SQLite"| Workspace["Local Workspace & DBs"]
    WASMCP -->|"SHA-256 verified .wasm / .cwasm"| Registry["~/.wasmcp/ Registry"]
```

## Technical Context {#_technical_context}

- **MCP Transport:** Newline-delimited compact JSON-RPC 2.0 over STDIO (`stdin`/`stdout`), supporting protocol versions `2025-11-25`, `2025-06-18`, `2025-03-26`, and `2024-11-05`.
- **Component ABI:** WIT package `wasmcp:tool@0.3.0` (`wit/wasmcp-tool.wit`) with worlds `wasmcp-tool` (`config`, `logging`, export `tool`) and `wasmcp-sqlite-tool` (`config`, `logging`, `sqlite`, export `tool`).
- **Local Persistence:** `~/.wasmcp/` (`registry.lock`, `manifests/`, `tools/`, `profiles/`, `cache/*.cwasm`, `state/`, `config.toml`) merged via least-privilege intersection with optional `<workspace>/.wasmcp.toml`.

# 4. Solution Strategy {#section-solution-strategy}

- **Shared Engine + Fresh Store:** Pre-compile verified `.wasm` components to `.cwasm` AOT artifacts and cache `Component` instances in memory while instantiating a fresh `Store` + `Instance` per invocation—achieving low latency with strict linear-memory isolation.
- **Component as Single Source of Truth:** Extract `get-tools()` metadata inside a zero-capability sandbox at `wasmcp install`, validate every Draft 2020-12 JSON Schema, pin SHA-256 + tool metadata in `registry.lock`, and allow manifests only to tighten safety hints.
- **Defense-in-Depth Pipeline:** Enforce Agent Profiles, JSON Schema zombie-parameter rejection, cryptographic HITL tokens, WASI P2 capability preopens, dedicated-thread Epoch Interruption, `TrackingLimiter` memory caps, host-side SQLite authorizers, and `max_output_bytes` truncation.

# 5. Building Block View {#section-building-block-view}

## Whitebox Overall System {#_whitebox_overall_system}

```mermaid
flowchart TB
    CLI["crates/wasmcp-cli"] --> MCP["crates/wasmcp-mcp"]
    CLI --> Dispatcher["crates/wasmcp-dispatcher"]
    MCP --> Dispatcher
    Dispatcher --> Policy["crates/wasmcp-policy"]
    Dispatcher --> Runtime["crates/wasmcp-runtime"]
    Policy --> Runtime
    Runtime --> Telemetry["crates/wasmcp-telemetry"]
    Dispatcher --> Telemetry
    Runtime -->|"wit/wasmcp-tool.wit"| Components["components/{filesystem,git,sqlite} (wasm32-wasip2)"]
    Components --> SDK["crates/wasmcp-sdk (+ macros)"]
```

## Level 2 {#_level_2}

- **`crates/wasmcp-cli`:** `clap`-based entrypoint (`serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`).
- **`crates/wasmcp-mcp`:** Async JSON-RPC 2.0 STDIO server spawning `tools/call` tasks concurrently so `notifications/cancelled` aborts in-flight work immediately.
- **`crates/wasmcp-dispatcher`:** Flat tool catalog with cross-component namespace collision checks, host `config.toml` + `.wasmcp.toml` config merging, policy enforcement, and `in_flight` cancellation tracking.
- **`crates/wasmcp-policy`:** `profile`, `workspace`, `validation` (`additionalProperties: false`), `output` (UTF-8 truncation), and `hitl` (`ApprovalStore` with CSPRNG nonces and canonical JSON hashing).
- **`crates/wasmcp-runtime`:** `manifest`, `registry` (`registry.lock` + `.cwasm`), `wasi` (`FsPerms::ReadOnly`/`ReadWrite` `$WORKSPACE` preopens), `sqlite` (`rusqlite` + authorizer + `progress_handler`), `host`, and `engine` (Wasmtime 51 + dedicated 10ms epoch ticker thread).
- **`crates/wasmcp-telemetry`:** `TelemetryEvent`, `EventType`, `Redactor`, `StderrSink`, `WriterSink`, `BufferSink`.
- **`crates/wasmcp-sdk` & `crates/wasmcp-sdk/macros`:** Guest-only `#[wasmcp_tool]`, `ToolRegistry`, and `schemars` Draft 2020-12 schema helpers.

## Level 3 {#_level_3}

- **`components/filesystem`:** `read_file`, `list_directory`, `write_file` (with `dry_run` preview) strictly normalized inside `/workspace`.
- **`components/git`:** `git_status`, `git_log`, `git_diff` built on pure-Rust `gix-object`, `gix-hash`, and `flate2` (single-threaded, `no-mmap`, WASI P2 read-only).
- **`components/sqlite`:** `tables`, `query`, `execute` (with `dry_run` & `requires_approval`) targeting `wasmcp-sqlite-tool` with zero WASI filesystem preopens.

# 6. Runtime View {#section-runtime-view}

```mermaid
sequenceDiagram
    actor Client as MCP Client
    participant MCP as wasmcp-mcp
    participant Disp as wasmcp-dispatcher
    participant Pol as wasmcp-policy
    participant Run as wasmcp-runtime
    participant Guest as *.wasm (Fresh Store)

    Client->>MCP: tools/call (JSON-RPC 2.0)
    MCP->>Disp: invoke(DispatchRequest)
    Disp->>Pol: profile check + JSON Schema + HITL verify
    Pol-->>Disp: permitted
    Disp->>Run: call_tool (verify SHA-256, scoped WASI/config/sqlite)
    Run->>Guest: instantiate fresh Store + call-tool
    Guest-->>Run: Result<output_json, tool-error>
    Run-->>Disp: ExecutionResult (fuel, duration) + drop Store
    Disp->>Pol: truncate_output(max_output_bytes)
    Disp-->>MCP: DispatchOutput
    MCP-->>Client: JSON-RPC result (content, structuredContent?, isError)
```

# 7. Deployment View {#section-deployment-view}

## Infrastructure Level 1 {#_infrastructure_level_1}

```mermaid
flowchart LR
    subgraph LocalHost["Developer Workstation (macOS ARM64 / Linux x86_64 & ARM64)"]
        MCPHost["MCP Client (Claude / Cursor / CLI)"] -->|STDIO pipe| Bin["wasmcp binary"]
        Bin --> Reg[("~/.wasmcp/ registry & .cwasm cache")]
        Bin --> WS[("Scoped $WORKSPACE directory")]
    end
```

## Infrastructure Level 2 {#_infrastructure_level_2}

- Zero background daemon dependencies in v0.1.0; launched on demand over STDIO by the MCP host.
- Pre-compiled `.cwasm` artifacts are keyed by component SHA-256 prefix and Wasmtime `engine_fingerprint`, automatically recompiling from verified `.wasm` if the host binary or Wasmtime version changes.

# 8. Cross-Cutting Concepts {#section-concepts}

- **Security & Secret Redaction:** Every value injected via `wasmcp:config` is registered in the per-invocation `Redactor` alongside built-in Bearer/API-key/password regex patterns before any telemetry or `wasmcp:logging` event is serialized to `stderr`.
- **Non-Fatal Error Model:** Protocol errors return JSON-RPC error objects (`-32700`, `-32600`, `-32601`, `-32602`); all tool/policy/HITL/timeout/resource/trap failures return MCP `isError: true` structured JSON so LLM agents can inspect and self-correct without losing the session.
- **Cooperative Cancellation:** A dedicated 10ms OS epoch ticker thread ensures Wasmtime `epoch_deadline_callback` fires promptly even when a guest CPU loop saturates a Tokio worker thread.

# 9. Architecture Decisions {#section-design-decisions}

- [ADR 0001 — Tech Stack and Workspace Layout](adr/0001-tech-stack-and-workspace-layout.md): Standardizes on Rust 2024, Wasmtime + WASI Preview 2, unidirectional crate-to-layer boundaries, workspace lints, and cross-platform CI.
- [ADR 0002 — Sandbox, Execution Isolation, and Capability Model](adr/0002-sandbox-and-capability-isolation.md): Establishes cached `Engine`/`.cwasm` + fresh `Store` isolation, `get-tools()` as Single Source of Truth, Epoch/Fuel/Memory guardrails, host-enforced `wasmcp:sqlite`, and tamper-resistant HITL approvals.

# 10. Quality Requirements {#section-quality-scenarios}

## Quality Requirements Overview {#_quality_requirements_overview}

Verified automatically on every PR via `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (35 automated tests including live `wasm32-wasip2` components), `sdd lint`, and `sdd gate pre-merge`.

## Quality Scenarios {#_quality_scenarios}

| Goal | Scenario | Expected Behavior |
|---|---|---|
| Binary Integrity | Installed `.wasm` binary has 1 byte modified on disk | `RuntimeEngine::call_tool` rejects execution before load with `IntegrityError` |
| State Isolation | Guest component increments static mutable counter across calls | Every invocation observes a fresh `Store` and returns `count == 1` |
| DoS Containment | Guest enters infinite CPU loop or allocates 24 MB under 8 MB cap | Terminates deterministically with `TimeoutError` / `ResourceLimitError` / `CancelledError`; host stays healthy |
| SQLite Safety | Guest executes `INSERT`, `ATTACH`, or `PRAGMA query_only = OFF` via `query` | Host `SQLITE_OPEN_READ_ONLY` + SQLite authorizer blocks execution cleanly |
| HITL Integrity | LLM replays or alters SQL arguments on a confirmed `approval_id` | `ApprovalStore::verify_and_consume` rejects TOCTOU tampering and replay |

# 11. Risks and Technical Debt {#section-technical-risks}

1. **Git Packfile Support in `components/git` (Low/Medium):** The v0.1.0 `git.wasm` component reads loose Git objects and `packed-refs` purely in WASI Preview 2 without `mmap`; repositories heavily compacted via `git gc` into `.pack` files will require adding pure-Rust packfile decoding in v0.2.
2. **Per-Call Instantiation Overhead for Heavy Guests (Low):** Fresh-store isolation is fast (<1ms for MVP components) via `.cwasm` caching; optional Wasmtime instance pooling is planned for v0.2 if heavy stateful components emerge.
3. **Interactive Out-of-Band HITL Transport (Planned v0.2/v0.3):** `ApprovalStore` enforces full cryptographic challenge/confirmation/consumption in v0.1.0; interactive terminal/Admin-API approval transports expand in v0.2/v0.3.

# 12. Glossary {#section-glossary}

| Term | Definition |
|---|---|
| **MCP** | Model Context Protocol — JSON-RPC 2.0 protocol for exposing structured tools to LLM hosts |
| **WIT** | WebAssembly Interface Types — ABI specification language for the WebAssembly Component Model |
| **WASI Preview 2** | Capability-based WebAssembly System Interface standardized on the Component Model (`wasm32-wasip2`) |
| **Fresh Store** | Per-invocation Wasmtime `Store` + `Instance` created from a cached `Component` and destroyed immediately after execution |
| **Zombie Parameter** | Unrecognized argument hallucinated by an LLM and rejected pre-execution via `additionalProperties: false` |
| **HITL** | Human-in-the-Loop — out-of-band human confirmation bound via cryptographic `approval_id` |
