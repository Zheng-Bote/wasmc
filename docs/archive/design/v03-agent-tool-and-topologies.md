---
feature: v03-agent-tool-and-topologies
status: archived
archive-after:
touches:
  - wit/**
  - Cargo.toml
  - crates/wasmcp-runtime/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
  - components/ref-agent/**
release: v0.3.0
---

# Tech Spec — `wasmcp:agent` WIT Contract, Local `AgentTool` & Multi-Agent Topologies (`v03-agent-tool-and-topologies`)

Implements [`docs/prd/v03-agent-tool-and-topologies.md`](../prd/v03-agent-tool-and-topologies.md) for Issue #30. [`constitution.md`](../../../constitution.md) takes strict precedence; unidirectional layering and all sandbox invariants remain intact.

## Architecture

```text
  wasmcp validate <topology.toml>     MCP / A2A Client
               │                             │
               ▼                             ▼
       crates/wasmcp-policy         crates/wasmcp-dispatcher
       • TopologyManifest             • Unified Guardrail Pipeline
       • DAG Cycle / Depth Check      • ToolSource::LocalAgent
       • Capability Overlap Check            │
                                             ▼
                                    crates/wasmcp-runtime
                                      • WasmcpHostTool (wasmcp:tool@0.3.0)
                                      • WasmcpAgent    (wasmcp:agent@0.2.0)
                                      • Fresh Store + SHA-256 + AOT .cwasm
                                             │
                                             ▼
                                    components/ref-agent (wasm32-wasip2)
```

## Component Design

### 1. WIT Contract (`wit/wasmcp-agent.wit`) & Reference Agent (`components/ref-agent`) — AC-1

- `wit/wasmcp-agent.wit` declares `package wasmcp:agent@0.2.0` completely independent of `wit/wasmcp-tool.wit`:
  - `interface types`: `agent-info { name, description, role, access-level, supports-dry-run, requires-approval }`, `agent-message { session-id, trace-id, span-id, agent-profile, dry-run, message, context-json }`, `agent-error { code, message, retryable }`.
  - `interface config`: `get: func(key: string) -> option<string>;`
  - `interface logging`: `enum level { debug, info, warn, error }`, `log: func(level: level, message: string);`
  - `interface agent`: `get-info: func() -> agent-info;`, `invoke: func(req: agent-message) -> result<string, agent-error>;`
  - `world wasmcp-agent`: imports `config`, `logging`; exports `agent`.
- `components/ref-agent` is a standalone `wasm32-wasip2` crate excluded from root `Cargo.toml` `[workspace].exclude`, declaring `kind = "agent"` and zero filesystem/network/state/process capabilities, implementing `get-info()` and `invoke()` with fresh-Store counter verification, `wasmcp:config` reading, redacted `wasmcp:logging`, `dry_run` preview, and retryable vs. permanent `agent-error` responses.

### 2. Runtime & Registry `AgentTool` Support (`crates/wasmcp-runtime`) — AC-2

- **`manifest.rs` & `registry.rs`:**
  - `pub enum ComponentKind { #[default] Tool, Agent }` (snake_case `"tool"` / `"agent"`) added with `#[serde(default)]` to both `ComponentManifest` and `LockedComponent` for 100% backwards compatibility with existing manifests and `registry.lock`.
- **`bindings.rs` & `host.rs`:**
  - Adds `pub mod agent_bindings` running `wasmtime::component::bindgen!` on `wit/wasmcp-agent.wit` (`world: "wasmcp-agent"`, async imports & exports).
  - Implements `agent_bindings::wasmcp::agent::{config,logging}::Host` for `HostState` reusing the exact same scoped config lookup and redacted `TelemetrySink` logging logic as `wasmcp:tool`.
- **`engine.rs`:**
  - Links both `WasmcpHostTool` and `WasmcpAgent` onto the shared `Linker<HostState>` once during `RuntimeEngine` construction.
  - `RuntimeEngine::inspect_agent(&self, component)` instantiates `WasmcpAgent` in a zero-capability sandbox, invokes `get-info()`, parses `access-level` (`read_only` / `mutating` / `destructive`), and synthesizes a single `ToolMetadata` (`AgentTool`) with strict Draft 2020-12 `input_schema` (`{ message: string, session_id?: string, context?: object }`, top-level `additionalProperties: false`, `context.additionalProperties: true`) and structured `output_schema`.
  - `Registry::install` dispatches to `inspect_agent` when `manifest.kind == ComponentKind::Agent` (else `inspect_tools`) and persists `kind` + synthesized `ToolMetadata` + SHA-256 + AOT `.cwasm` into `registry.lock`.
  - `RuntimeEngine::call_agent(&self, req)` enforces SHA-256 verification, scoped WASI P2, scoped config/redactor, fuel/memory/Epoch timeouts, cooperative cancellation, fresh `Store` + `Instance`, invokes `agent::invoke(agent_message)`, emits `tool.invoke` / `tool.complete` / `error.occurred` telemetry, and maps `agent-error` into non-fatal `RuntimeError::Invocation { code, message, retryable }`.

### 3. Dispatcher `LocalAgent` Routing (`crates/wasmcp-dispatcher`) — AC-3

- Adds `ToolSource::LocalAgent` and `ToolBackend::LocalAgent` to `crates/wasmcp-dispatcher/src/lib.rs`.
- When populating the catalog from `Registry::list()`, components with `locked.kind == ComponentKind::Agent` register with `ToolSource::LocalAgent` / `ToolBackend::LocalAgent`.
- During `Dispatcher::invoke`, `LocalAgent` passes through all pre- and post-execution guardrails (Kill Switch, Agent Profile, Rate Limiter, Circuit Breaker, JSON Schema validation, Shadow Mode, HITL approval, `max_output_bytes` truncation) and delegates execution to `self.engine.call_agent(...)`.

### 4. Multi-Agent Topology Static Analysis (`crates/wasmcp-policy/src/topology.rs`) & CLI (`crates/wasmcp-cli`) — AC-4, AC-5, AC-6

- **`TopologyManifest`:**
  - `[topology]`: `name`, `pattern` (`sequential`, `parallel`, `hierarchical`, `event_driven`, `collaborative`, `hybrid`), `max_delegation_depth` (default `8`), `allow_shared_writes` (default `false`).
  - `[agents.<name>]`: `profile`, `role`, `delegates_to: Vec<String>`, `write_resources: Vec<String>`, `max_turns: Option<u32>`.
  - Optional inline `[profile.<name>]` table (merged with optional external registry profiles).
- **Static Validation Rules:**
  - **Reference & Pattern Checks (AC-4):** Non-empty topology name & agents; every `delegates_to` target exists and is not self; every agent's `profile` resolves; `collaborative` pattern requires `max_turns > 0` on every agent.
  - **DAG Cycle & Depth Analysis (AC-4):** 3-color DFS detects any cycle (`A -> B -> ... -> A`) returning `PolicyError::Manifest` containing the exact cycle chain; computes deterministic Kahn topological order and longest delegation path depth, rejecting graphs exceeding `max_delegation_depth`.
  - **Capability Overlap Detection (AC-5):** Unless `topology.allow_shared_writes == true`, rejects:
    1. Overlapping `write_resources` paths across two distinct agents (exact match or normalized parent/child prefix overlap such as `$WORKSPACE` vs `$WORKSPACE/src`).
    2. Shared `mutating` or `destructive` tools permitted by two distinct agents' resolved `AgentProfile`s when validated against a tool catalog.
- **CLI Integration (AC-6):** `wasmcp validate <path>` detects `[topology]`, validates against inline + registry profiles and installed tool catalog (if present), prints deterministic topological order on success, and exits non-zero with clear error details on invalid DAGs or capability overlaps.

## Verification Strategy — AC-6

- `crates/wasmcp-runtime/tests/agent_runtime_test.rs`: covers `AC-1` and `AC-2` (compile/install `components/ref-agent`, SHA-256 pinning, fresh-Store isolation, scoped config, redacted logging, fuel/timeout/cancellation, retryable vs. permanent `AgentError`).
- `crates/wasmcp-dispatcher/tests/dispatcher_test.rs` / `crates/wasmcp-mcp/tests/agent_tool_e2e_test.rs`: covers `AC-3` (coexistence of `LocalAgent` + `LocalWasm` tools, Agent Profiles, Kill Switch, zombie-parameter rejection, `dry_run`, Shadow Mode, HITL, `max_output_bytes`, redaction).
- `crates/wasmcp-policy/tests/topology_test.rs`: covers `AC-4` and `AC-5` (valid hierarchical/sequential/collaborative topologies, topological ordering, cycle detection with cycle path, self-delegation, depth limits, missing `max_turns`, overlapping `write_resources` prefixes, overlapping mutating/destructive tools, `allow_shared_writes` opt-in).
- `crates/wasmcp-cli/tests/cli_smoke_test.rs`: covers `AC-6` (`wasmcp validate <topology.toml>` passing valid topology and failing cyclic/overlapping topologies), plus full workspace & `ref-agent` `wasm32-wasip2` Clippy, fmt, test, and SDD gates.
