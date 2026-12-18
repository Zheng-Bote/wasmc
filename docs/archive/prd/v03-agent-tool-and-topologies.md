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

# PRD — `wasmcp:agent` WIT Contract, Local `AgentTool` & Multi-Agent Topologies (`v03-agent-tool-and-topologies`)

Tracks GitHub Issue #30. Delivers Slice 2 of the `v0.3` Multi-Agent & A2A roadmap from [`docs/requirements.md`](../../requirements.md) (§8.2, §9.2, §14.2, §14.3, §14.5, §17, §22): local WebAssembly sub-agent components (`AgentTool`) implementing `package wasmcp:agent@0.2.0` alongside declarative multi-agent topology manifests with static DAG cycle and capability-overlap analysis.

## Problem

Multi-agent deployments on `wasmcp` need to compose isolated local sub-agents and validate multi-agent role graphs statically before runtime startup:

1. **No local `AgentTool` contract or execution path:** Sub-agents packaged as portable WASI Preview 2 components cannot yet export a dedicated `wasmcp:agent` interface (`get-info()` / `invoke()`) and be routed through `Dispatcher` as first-class sandboxed tools.
2. **No static multi-agent topology verification:** Multi-agent teams declaring delegation graphs (`coordinator` → `analyzer` / `fixer`) lack load-time and CLI validation for cyclic delegation DAGs, dangling agent/profile references, missing turn limits on collaborative peers, or overlapping write/destructive capabilities across distinct agents.

## Goal

1. Introduce additive `wit/wasmcp-agent.wit` (`package wasmcp:agent@0.2.0`, `world wasmcp-agent`) and support `kind = "agent"` components in `crates/wasmcp-runtime` (`inspect_agent`, `call_agent`) and `crates/wasmcp-dispatcher` (`ToolSource::LocalAgent`) with full SHA-256 pinning, fresh-Store isolation, and unified guardrails.
2. Ship a standalone `wasm32-wasip2` reference sub-agent component (`components/ref-agent`) proving the contract end-to-end.
3. Implement `TopologyManifest` static analysis (`crates/wasmcp-policy/src/topology.rs`) detecting delegation DAG cycles, depth violations, dangling references, collaborative turn-limit gaps, and overlapping write resources / mutating tools, integrated into `wasmcp validate`.

## Users

- **Multi-Agent Architects & Developers:** Package specialized sub-agents as sandboxed `*.wasm` components (`AgentTool`) and statically verify multi-agent topologies in CI with `wasmcp validate`.
- **Security Reviewers:** Guarantee sub-agents obey the exact same deny-by-default WASI P2, fresh-Store, SHA-256, HITL, and redaction boundaries as tools, and prevent conflicting concurrent write authorities before deployment.

## Scope

- `wit/wasmcp-agent.wit`: additive `package wasmcp:agent@0.2.0` (`types`, `config`, `logging`, `agent`, `world wasmcp-agent`).
- `crates/wasmcp-runtime`: `ComponentKind` (`Tool` / `Agent`), `agent_bindings`, `RuntimeEngine::inspect_agent`, `RuntimeEngine::call_agent`, `Registry::install` agent support, `tests/agent_runtime_test.rs`.
- `crates/wasmcp-dispatcher`: `ToolSource::LocalAgent`, routing `kind = "agent"` components through all guardrails to `RuntimeEngine::call_agent`.
- `crates/wasmcp-policy`: `src/topology.rs` (`TopologyManifest`, `TopologyPattern`, `AgentNodeSpec`, `TopologyReport`, `TopologyManifest::parse_toml`, `TopologyManifest::validate`) and `tests/topology_test.rs`.
- `crates/wasmcp-cli`: `wasmcp validate <topology.toml>` auto-detection & diagnostics + CLI test in `tests/cli_smoke_test.rs`.
- `components/ref-agent`: standalone `wasm32-wasip2` reference agent component + root `Cargo.toml` exclude.

## Non-Goals

- Isolated Admin & Session API (`:9998`) and cryptographic component signing (Slice 3: `v03-admin-api-and-signing`).
- Runtime TTL-expiring exclusive resource leases / distributed locks (v1.0).
- Embedded LLM provider HTTP loops inside host crates.

## Acceptance Criteria

- **AC-1:** `wit/wasmcp-agent.wit` defines `package wasmcp:agent@0.2.0` (`world wasmcp-agent`) with zero breaking changes to `wit/wasmcp-tool.wit`; `components/ref-agent` compiles cleanly to `wasm32-wasip2` with zero Clippy warnings and declares deny-by-default capabilities (`kind = "agent"`).
- **AC-2:** `Registry::install` inspects `kind = "agent"` components via `get-info()` in a zero-capability sandbox, pins SHA-256 and synthesized `AgentTool` metadata in `registry.lock`, caches AOT `.cwasm`, and `RuntimeEngine::call_agent` enforces fresh-Store isolation, scoped `wasmcp:config`, redacted `wasmcp:logging`, fuel/memory/timeout limits, and non-fatal `AgentError` classification.
- **AC-3:** `Dispatcher` exposes installed `AgentTool` components as `ToolSource::LocalAgent` alongside regular WASM tools with full guardrail enforcement (Agent Profiles, Read-Only Kill Switch, strict JSON Schema zombie-parameter rejection, `dry_run`, Shadow Mode, HITL, `max_output_bytes`, and secret redaction).
- **AC-4:** `TopologyManifest::validate` in `crates/wasmcp-policy` parses `[topology]` / `[agents.*]` manifests, returns deterministic topological order for valid DAGs, and rejects dangling references, self-delegation, cyclic delegation DAGs (reporting the cycle path), depth limit violations, and missing collaborative `max_turns`.
- **AC-5:** `TopologyManifest::validate` statically detects capability overlaps across distinct agents (overlapping `write_resources` paths/prefixes and shared `mutating`/`destructive` tools across agent profiles unless explicitly opted in with `allow_shared_writes = true`).
- **AC-6:** `wasmcp validate <topology.toml>` validates valid topologies (printing topological order) and fails non-zero with clear diagnostics on cyclic DAGs or capability overlaps; full quality and SDD gates (`cargo fmt`, `cargo clippy` on workspace + `ref-agent`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) pass with zero errors and zero warnings.
