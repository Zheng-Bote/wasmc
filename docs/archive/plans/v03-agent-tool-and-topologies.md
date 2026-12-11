---
feature: v03-agent-tool-and-topologies
status: archived
archive-after:
release: v0.3.0
---

# Plan — `wasmcp:agent` WIT Contract, Local `AgentTool` & Multi-Agent Topologies (`v03-agent-tool-and-topologies`)

Ordered implementation steps for Issue #30. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 Author `wit/wasmcp-agent.wit` (`package wasmcp:agent@0.2.0`, `world wasmcp-agent`) and implement standalone `wasm32-wasip2` reference component `components/ref-agent` (excluded in root `Cargo.toml`).
- [x] AC-2 Add `ComponentKind` (`Tool` / `Agent`), `agent_bindings`, host `wasmcp:agent` imports, `RuntimeEngine::inspect_agent`, `RuntimeEngine::call_agent`, and `Registry::install` agent support in `crates/wasmcp-runtime`.
- [x] AC-3 Add `ToolSource::LocalAgent` and `ToolBackend::LocalAgent` routing through the unified guardrail pipeline in `crates/wasmcp-dispatcher`.
- [x] AC-4, AC-5 Implement `TopologyManifest` static analyzer (`crates/wasmcp-policy/src/topology.rs`) detecting dangling references, DAG cycles, depth violations, collaborative turn limits, and write/mutating capability overlaps.
- [x] AC-6 Wire `[topology]` detection and cross-validation into `wasmcp validate` (`crates/wasmcp-cli/src/main.rs`).
- [x] AC-1, AC-2, AC-3, AC-4, AC-5, AC-6 Add AC-linked tests (`agent_runtime_test.rs`, `topology_test.rs`, `agent_tool_e2e_test.rs`, `cli_smoke_test.rs`), run full fmt/clippy/test/SDD gates, and open PR referencing `Closes #30`.
