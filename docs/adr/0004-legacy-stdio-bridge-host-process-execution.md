---
status: proposed
date: 2026-12-12
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0002-sandbox-and-capability-isolation.md
---

# ADR 0004 — Legacy STDIO Bridge as Host-Level Process Execution

## Context

Requirements §7.3 and the v0.2 roadmap introduce a **Legacy STDIO MCP Wrapper Bridge**: existing Python/Node MCP servers are spawned as child processes of the `wasmcp` host and placed behind profiles, schema validation, `max_output_bytes`, HITL, and telemetry.

Constitution Security §1 and requirements §10.2 layer 1 state that process execution (`permissions.process.execute`) is disabled by default. That rule governs **WASM components**: the runtime rejects any manifest requesting it. The bridge, however, makes the **host** start arbitrary executables with the user's full OS privileges. Nothing records that these are two different trust domains, so readers can take "no process execution" as a statement about the whole system.

Current safeguards in `crates/wasmcp-dispatcher/src/legacy_stdio.rs`: bridged servers are configured only in host-managed `~/.wasmcp/config.toml` (never from `.wasmcp.toml` or from an agent), the environment is cleared (`env_clear()`) except for `PATH` and explicitly listed variables, and children are killed on drop. Child stdout is read line by line without a length limit.

## Decision

1. **Two trust domains, stated explicitly:** `permissions.process.execute` applies to WASM components and stays disabled. The Legacy STDIO bridge is **host-level process execution** outside the WASM sandbox, enabled only by the host operator.
2. **Configuration source:** bridged servers may be declared only in host-managed `~/.wasmcp/config.toml`. Project-local `.wasmcp.toml`, profiles, topologies, agents, and tool arguments can never add, modify, or parameterize a bridged command.
3. **Containment the host does guarantee:** cleared environment with an explicit allowlist, `kill_on_drop`, discovery and call timeouts, schema validation and `max_output_bytes` on results, profile filtering and HITL on bridged tools, and a maximum stdout frame length (requirements §10.3). A frame over the limit terminates that bridge and returns a structured error.
4. **Containment the host does not guarantee:** filesystem, network, and credential isolation of the child process. The documentation and `wasmcp doctor` label bridged servers as "unsandboxed", and telemetry marks their tool events with `source = legacy_stdio`.
5. **Migration intent:** the bridge is an adoption aid. New built-in functionality is delivered as WASM components, not as bridged processes.

## Consequences

- **Positive:** The security claims of the sandbox stay accurate. Operators can see which tools run unsandboxed.
- **Negative / Trade-offs:** Bridged servers remain as privileged as any classic STDIO MCP server; `wasmcp` only adds policy and observability around them.
- **Constitutional Impact:** None. Clarifies the scope of Security §1 without changing it.
