---
status: active
release: v0.2.1
---
<!--
Gliederung: arc42-Template 9.1, © Dr. Peter Hruschka, Dr. Gernot Starke und Mitwirkende, https://arc42.org
Lizenz: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0), https://creativecommons.org/licenses/by-sa/4.0/
-->

# Architecture Documentation — wasmcp (`wasmc`)

Structured according to the [arc42](https://arc42.org) 9.1 template (© Dr. Peter Hruschka, Dr. Gernot Starke and contributors, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)). `release: v0.2.1` marks the current implemented baseline (`v0.1.0` MVP + `v0.2.0` operational guardrails, Streamable HTTP, remote/legacy bridges, persistent memory, pooling, and polyglot WIT verification + `v0.2.1` host-enforced `wasmcp:http` capability and built-in Antigravity, OpenCode, Claude, and Ollama connectors).

# 1. Introduction and Goals {#section-introduction-and-goals}

## Requirements Overview {#_requirements_overview}

`wasmcp` is a local-first, cross-platform Model Context Protocol (MCP) runtime that executes tools as isolated WebAssembly Components (WASI Preview 2) inside a shared Rust/Wasmtime host—and optionally proxies remote Streamable HTTP MCP servers or wraps legacy STDIO MCP servers behind identical runtime guardrails. System-wide invariants live in [`constitution.md`](../constitution.md), full vision and roadmap in [`docs/requirements.md`](requirements.md), and archived feature specifications (`v0.1.0`, `v0.2.0`, and `v0.2.1`) under `docs/archive/`.

## Quality Goals {#_quality_goals}

1. **Capability-Based Security & Isolation:** Deny-by-default WASI Preview 2 permissions, SHA-256 binary integrity pinning, fresh linear memory per call (both on-demand and pooled), host-enforced SQLite read-only mode, host-enforced outbound HTTP (`wasmcp:http`) with egress allowlisting and SSRF no-redirect protection, host-only legacy bridge opt-in, DNS-rebinding `Origin` protection, and tamper-resistant HITL approvals.
2. **Deterministic Containment & Operational Resilience:** Strict JSON Schema input validation (zero zombie parameters), per-tool Circuit Breakers (`CircuitOpenError`), per-tool Token-Bucket Rate Limiters (`ResourceLimitError`), global read-only Kill Switch, Tool Shadowing (`--shadow`), Wasmtime fuel/memory/Epoch-Interrupted timeouts, cooperative cancellation (`notifications/cancelled`), discovery timeout resilience, `max_output_bytes` truncation, and non-fatal MCP error reporting.
3. **Glass-Box Observability & STDIO Purity:** Compact JSON-RPC 2.0 frames exclusively on `stdout`; SemVer-versioned, trace-correlated, secret-redacted JSON telemetry exclusively on `stderr` (including drained legacy subprocess `stderr`).
4. **Cross-Language Portability & Ergonomics:** Single-artifact WASI Preview 2 components authored in Rust (`#[wasmcp_tool]`) or TypeScript (`@bytecodealliance/componentize-js`) implementing unmodified `wit/wasmcp-tool.wit`, running identically on macOS (Apple Silicon) and Linux (`x86_64`, `aarch64`).

## Stakeholders {#_stakeholders}

| Role | Expectation |
|---|---|
| MCP Clients / Agent Hosts | Standards-compliant STDIO and Streamable HTTP (`2025-11-25`) JSON-RPC 2.0 (`tools/list`, `tools/call`, `notifications/cancelled`, `notifications/progress`, `notifications/tools/list_changed`) without host crashes |
| AI Developers & Operators | Simple CLI (`install`, `validate`, `doctor`, `call --dry-run/--shadow`, `serve --transport http --pooling --read-only-mode`), reproducible profiles, and auditable `stderr` logs |
| Polyglot Tool Authors | Language-agnostic `wit/wasmcp-tool.wit` contract with Rust SDK (`wasmcp-sdk`) and TypeScript reference component (`components/ref-ts`) |
| Security Reviewers | Hard runtime role boundaries (`analyzer` vs. `fixer`), zero secret leakage into LLM prompts/logs, host-only legacy opt-in, and auditable `unsafe` boundaries |

# 2. Architecture Constraints {#section-architecture-constraints}

- **Language & Runtime:** Rust (`stable`, Edition 2024, MSRV 1.97), Wasmtime 51 (Component Model + WASI Preview 2 + optional `PoolingAllocationConfig`), WIT (`wasmcp:tool@0.3.0`), bundled `rusqlite` for host SQLite, `axum` 0.8 + `reqwest` 0.13 (`rustls`) for Streamable HTTP, Node/TypeScript + `@bytecodealliance/componentize-js` for `components/ref-ts`.
- **Target Platforms (`v0.2.1`):** macOS Apple Silicon (`aarch64-apple-darwin`, macOS 15+) and Linux (`x86_64`, `aarch64`).
- **Constitutional Rules:** Unidirectional layering, `unsafe_code = "forbid"` across all crates except one audited AOT `.cwasm` deserialization helper in `wasmcp-runtime`, zero Clippy warnings (`-D warnings`), and SDD traceability (`sdd lint`, `sdd gate pre-merge`, `sdd gate pre-release`).

# 3. Context and Scope {#section-context-and-scope}

## Business Context {#_business_context}

```mermaid
flowchart LR
    Host["MCP Client / Agent Host"] -->|"STDIO or Streamable HTTP 2025-11-25"| WASMCP["wasmcp Runtime"]
    Operator["Developer / Operator"] -->|"CLI (install, call, serve, doctor, validate)"| WASMCP
    WASMCP -->|"Redacted JSON telemetry (stderr)"| Logs["Operator / Log Collector"]
    WASMCP -->|"Scoped $WORKSPACE, /state, SQLite"| Workspace["Local Workspace, State & DBs"]
    WASMCP -->|"SHA-256 verified .wasm / .cwasm"| Registry["~/.wasmcp/ Registry"]
    WASMCP -->|"Streamable HTTP proxy"| Remote["Remote MCP Servers"]
    WASMCP -->|"Host-enforced wasmcp:http"| Agents["Antigravity / OpenCode / Claude / Ollama APIs"]
    WASMCP -->|"Host-authorized STDIO bridge"| Legacy["Legacy Python/Node MCP Servers"]
```

## Technical Context {#_technical_context}

- **MCP Transports:**
  - **STDIO:** Newline-delimited compact JSON-RPC 2.0 (`stdin`/`stdout`) including `notifications/progress` and `notifications/tools/list_changed`.
  - **Streamable HTTP (`2025-11-25`):** Single `/mcp` endpoint (`POST` JSON-RPC / inline SSE, `GET` SSE notification stream, `DELETE` session termination), `Mcp-Session-Id` header lifecycle, `Origin` DNS-rebinding guard, and `GET /healthz`.
- **Component ABI:** WIT package `wasmcp:tool@0.3.0` (`wit/wasmcp-tool.wit`) with guest worlds `wasmcp-tool` (`config`, `logging`, export `tool`), `wasmcp-sqlite-tool` (`config`, `logging`, `sqlite`, export `tool`), and `wasmcp-http-tool` (`config`, `logging`, `http`, export `tool`), plus host superset world `wasmcp-host-tool`.
- **Local Persistence:** `~/.wasmcp/` (`registry.lock`, `manifests/`, `tools/`, `profiles/`, `cache/*.cwasm`, `state/<component_id>/`, `config.toml` including `[remote_mcp.*]` and `[legacy_stdio.*]`) merged via least-privilege intersection with optional `<workspace>/.wasmcp.toml`.

# 4. Solution Strategy {#section-solution-strategy}

- **Shared Engine + Fresh Store (+ Optional Pooling):** Pre-compile verified `.wasm` components to `.cwasm` AOT artifacts and cache `Component` instances in memory while instantiating a fresh `Store` + `Instance` per invocation—optionally backed by Wasmtime `PoolingAllocationConfig` (`--pooling`) for low-overhead concurrent virtual-memory allocation without sacrificing zero-state isolation.
- **Component as Single Source of Truth:** Extract `get-tools()` metadata inside a zero-capability sandbox at `wasmcp install`, validate every Draft 2020-12 JSON Schema, pin SHA-256 + tool metadata in `registry.lock`, and allow manifests only to tighten safety hints.
- **Unified Defense-in-Depth Pipeline across All Backends:** Local WASM components, Remote Streamable HTTP MCP servers, and Legacy STDIO MCP bridges all traverse the same ordered guardrail pipeline: Kill Switch → Agent Profile → Rate Limiter → Circuit Breaker → JSON Schema Validation → Tool Shadowing → HITL Approval → Sandboxed/Proxied Execution → `max_output_bytes` Truncation.

# 5. Building Block View {#section-building-block-view}

## Whitebox Overall System {#_whitebox_overall_system}

```mermaid
flowchart TB
    CLI["crates/wasmcp-cli"] --> MCP["crates/wasmcp-mcp (STDIO + Streamable HTTP)"]
    CLI --> Dispatcher["crates/wasmcp-dispatcher"]
    MCP --> Dispatcher
    Dispatcher --> Policy["crates/wasmcp-policy"]
    Dispatcher --> Runtime["crates/wasmcp-runtime"]
    Dispatcher --> Remote["remote_mcp (Streamable HTTP Proxy)"]
    Dispatcher --> Legacy["legacy_stdio (STDIO Wrapper Bridge)"]
    Policy --> Runtime
    Runtime --> Telemetry["crates/wasmcp-telemetry"]
    Dispatcher --> Telemetry
    Runtime -->|"wit/wasmcp-tool.wit"| Components["components/{filesystem,git,sqlite,memory,ref-ts,agy-connect,opencode-connect,claude-connect,ollama-connect}"]
    Components --> SDK["crates/wasmcp-sdk (+ macros) / componentize-js"]
```

## Level 2 {#_level_2}

- **`crates/wasmcp-cli`:** `clap`-based entrypoint (`serve --transport stdio|http --pooling --read-only-mode --shadow`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`).
- **`crates/wasmcp-mcp`:** Async JSON-RPC 2.0 STDIO server (`lib.rs`) and MCP `2025-11-25` Streamable HTTP server (`http.rs`) with `Mcp-Session-Id` management, `Origin` validation, `notifications/progress`, and `notifications/tools/list_changed`.
- **`crates/wasmcp-dispatcher`:** Unified multi-source tool catalog (`LocalWasm`, `RemoteMcp`, `LegacyStdio`), discovery timeout resilience, kill switch + shadow mode + rate limiter + circuit breaker orchestration, `tools_changed` broadcast channel, and cancellation tracking.
- **`crates/wasmcp-policy`:** `profile`, `workspace`, `validation` (`additionalProperties: false`), `output` (UTF-8 truncation), `hitl` (`ApprovalStore`), `circuit_breaker` (`Closed -> Open -> HalfOpen`), `rate_limit` (token bucket), and `shadow` (`ShadowRecorder`).
- **`crates/wasmcp-runtime`:** `manifest`, `registry` (`registry.lock` + `.cwasm`), `wasi` (`$WORKSPACE`, `/state` preopens & outbound allowlist parsing), `sqlite` (`rusqlite` + authorizer + `progress_handler`), `http` (`HostHttpClient` with egress allowlist, `Policy::none()` redirect blocking, deadline/cancellation/size-cap enforcement & secret redaction), `host`, and `engine` (Wasmtime 51 on-demand or `PoolingAllocationConfig` + 10ms epoch ticker thread).
- **`crates/wasmcp-telemetry`:** `TelemetryEvent`, `EventType`, `Redactor`, `StderrSink`, `WriterSink`, `BufferSink`.
- **`crates/wasmcp-sdk` & `crates/wasmcp-sdk/macros`:** Guest-only `#[wasmcp_tool]`, `ToolRegistry`, and `schemars` Draft 2020-12 schema helpers.

## Level 3 {#_level_3}

- **`components/filesystem`:** `read_file`, `list_directory`, `write_file` (`dry_run` preview), scoped to `$WORKSPACE`.
- **`components/git`:** `git_status`, `git_log`, `git_diff` built on pure-Rust `gix-object`, `gix-hash`, and `flate2` (`no-mmap`, read-only).
- **`components/sqlite`:** `tables`, `query`, `execute` (`dry_run`, `requires_approval`) targeting `wasmcp-sqlite-tool`.
- **`components/memory`:** `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, `delete_session` (`destructive`, HITL-gated, guest `ACTIVE_SESSION_GUARD`), scoped exclusively to `/state`.
- **`components/agy-connect`:** Antigravity `ConversationService` Connect HTTP+JSON connector (`agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation`) targeting `wasmcp-http-tool`.
- **`components/opencode-connect`:** OpenCode V2 HTTP Server connector (`opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_create_session`, `opencode_send_prompt`, `opencode_interrupt_session`, `opencode_delete_session`) with host-injected Basic Auth targeting `wasmcp-http-tool`.
- **`components/claude-connect`:** Anthropic Claude connector (`claude_list_models`, `claude_send_message`, `claude_count_tokens`) pinned to `api.anthropic.com:443` targeting `wasmcp-http-tool`.
- **`components/ollama-connect`:** Ollama REST API connector (`ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model`) defaulting to `http://127.0.0.1:11434` with optional Bearer auth targeting `wasmcp-http-tool`.
- **`components/ref-ts`:** TypeScript reference component (`ts_inspect_text`, `ts_format_note`) compiled via `@bytecodealliance/componentize-js` against `wit/wasmcp-tool.wit`.

# 6. Runtime View {#section-runtime-view}

```mermaid
sequenceDiagram
    actor Client as MCP Client (STDIO / HTTP)
    participant MCP as wasmcp-mcp
    participant Disp as wasmcp-dispatcher
    participant Pol as wasmcp-policy
    participant Backend as Runtime / Remote / Legacy

    Client->>MCP: tools/call (+ optional _meta.progressToken)
    MCP-->>Client: notifications/progress (0/100)
    MCP->>Disp: invoke(DispatchRequest)
    Disp->>Pol: Kill Switch -> Profile -> Rate Limit -> Circuit Breaker -> Schema -> Shadow/HITL
    Pol-->>Disp: permitted
    Disp->>Backend: Fresh-Store WASM / Remote HTTP / Legacy STDIO
    Backend-->>Disp: Result<output_json, error> (feeds Circuit Breaker)
    Disp->>Pol: truncate_output(max_output_bytes)
    Disp-->>MCP: DispatchOutput
    MCP-->>Client: notifications/progress (100/100)
    MCP-->>Client: JSON-RPC result (content, structuredContent?, isError)
```

# 7. Deployment View {#section-deployment-view}

## Infrastructure Level 1 {#_infrastructure_level_1}

```mermaid
flowchart LR
    subgraph LocalHost["Host (macOS ARM64 / Linux x86_64 & ARM64)"]
        MCPHost["MCP Clients / Orchestrators"] -->|"STDIO or HTTP :8080/mcp"| Bin["wasmcp binary"]
        Bin --> Reg[("~/.wasmcp/ registry, .cwasm cache & state/")]
        Bin --> WS[("Scoped $WORKSPACE directory")]
        Bin -.->|"Optional [legacy_stdio.*]"| Sub["Legacy STDIO MCP Subprocesses"]
    end
    Bin -.->|"Optional [remote_mcp.*]"| Net["Remote Streamable HTTP MCP Servers"]
```

## Infrastructure Level 2 {#_infrastructure_level_2}

- Runs either on-demand over STDIO (`wasmcp serve`) or as a local/networked Streamable HTTP daemon (`wasmcp serve --transport http --host 127.0.0.1 --port 8080`) with `GET /healthz`.
- Optional `--pooling` enables Wasmtime's pre-allocated virtual-memory pool for concurrent invocations while keeping `.cwasm` artifacts keyed by SHA-256 and `engine_fingerprint`.

# 8. Cross-Cutting Concepts {#section-concepts}

- **Security & Secret Redaction:** Every value injected via `wasmcp:config`, remote `bearer_token`, or `[legacy_stdio.<name>.secrets]` is registered in `Redactor` alongside built-in Bearer/API-key/password regex patterns before any telemetry, `wasmcp:logging`, legacy `stderr`, or error payload is serialized.
- **Non-Fatal Error Model:** Protocol errors return JSON-RPC error objects (`-32700`, `-32600`, `-32601`, `-32602`, `-32002` `SessionError`); all tool, policy, HITL, rate-limit, circuit-breaker, timeout, resource, and trap failures return MCP `isError: true` structured JSON with `retryable` metadata.
- **Cooperative Cancellation:** A dedicated 10ms OS epoch ticker thread ensures Wasmtime `epoch_deadline_callback` fires promptly for WASM guests, while `tokio::select!` propagates `notifications/cancelled` to remote HTTP and legacy STDIO backends.

# 9. Architecture Decisions {#section-design-decisions}

- [ADR 0001 — Tech Stack and Workspace Layout](adr/0001-tech-stack-and-workspace-layout.md): Standardizes on Rust 2024, Wasmtime + WASI Preview 2, unidirectional crate-to-layer boundaries, workspace lints, and cross-platform CI.
- [ADR 0002 — Sandbox, Execution Isolation, and Capability Model](adr/0002-sandbox-and-capability-isolation.md): Establishes cached `Engine`/`.cwasm` + fresh `Store` isolation, `get-tools()` as Single Source of Truth, Epoch/Fuel/Memory guardrails, host-enforced `wasmcp:sqlite`, and tamper-resistant HITL approvals.

# 10. Quality Requirements {#section-quality-scenarios}

## Quality Requirements Overview {#_quality_requirements_overview}

Verified automatically on every PR via `npm --prefix components/ref-ts ci && npm --prefix components/ref-ts run build`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (78 automated tests covering Rust & TypeScript WASM components, host `wasmcp:http`, Antigravity/OpenCode/Claude/Ollama connectors, Streamable HTTP, Remote MCP proxy, Legacy Python STDIO bridge, and Wasmtime pooling), `sdd lint`, and `sdd gate pre-merge`.

## Quality Scenarios {#_quality_scenarios}

| Goal | Scenario | Expected Behavior |
|---|---|---|
| Binary Integrity | Installed `.wasm` binary has 1 byte modified on disk | `RuntimeEngine::call_tool` rejects execution before load with `IntegrityError` |
| State Isolation | Rust or TypeScript component increments module counter across pooled concurrent calls | Every fresh `Store` returns `count == 1` |
| Cascading Failure Containment | Tool repeatedly traps or legacy subprocess crashes mid-call | Per-tool Circuit Breaker trips `Open` and short-circuits with `CircuitOpenError` (`retryable: true`) |
| Discovery Resilience | Configured remote HTTP or legacy STDIO server is unreachable or hangs | Emits structured `WARN` telemetry and skips broken source; local WASM tools remain operational |
| Active-Session Safety | Approved `delete_session` targets currently active session ID | `memory.wasm` rejects deletion with permanent `ACTIVE_SESSION_GUARD` error |
| DNS Rebinding Defense | Browser sends `POST /mcp` with untrusted `Origin: https://evil.example.com` | Streamable HTTP server rejects request with `403 Forbidden` |
| Outbound HTTP SSRF Defense | `wasmcp-http-tool` component requests unallowlisted host or receives `302` redirect | `HostHttpClient` rejects request before follow with egress/redirect error and redacts secrets |

# 11. Risks and Technical Debt {#section-technical-risks}

1. **Git Packfile Support in `components/git` (Low/Medium):** `git.wasm` reads loose Git objects and `packed-refs` purely in WASI Preview 2 without `mmap`; repositories heavily compacted into `.pack` files require pure-Rust packfile decoding in a future release.
2. **Legacy STDIO Subprocess Trust Boundary (Documented Design):** Legacy Python/Node subprocesses run as OS processes rather than WASM sandboxes; mitigated by host-only `config.toml` opt-in, `env_clear()`, `kill_on_drop(true)`, redacted `stderr` drain, and full `wasmcp` policy/schema/HITL/circuit-breaker guardrails.
3. **Multi-Agent A2A & Auth Plane (Planned v0.3/v1.0):** Native A2A Gateway, `AgentTool`/`A2ATool`, isolated Admin API with Bearer/session auth, and OTLP distributed tracing are scoped for `v0.3` and `v1.0`.

# 12. Glossary {#section-glossary}

| Term | Definition |
|---|---|
| **MCP** | Model Context Protocol — JSON-RPC 2.0 protocol (`STDIO` / `Streamable HTTP 2025-11-25`) for structured tools |
| **WIT** | WebAssembly Interface Types — ABI specification language for the WebAssembly Component Model |
| **WASI Preview 2** | Capability-based WebAssembly System Interface standardized on the Component Model (`wasm32-wasip2`) |
| **Fresh Store** | Per-invocation Wasmtime `Store` + `Instance` created from a cached `Component` (on-demand or pooled) and destroyed after execution |
| **Tool Shadowing** | Dev/staging guardrail (`--shadow`) turning mutating/destructive invocations into recorded no-op responses |
| **HITL** | Human-in-the-Loop — out-of-band human confirmation bound via cryptographic `approval_id` |
