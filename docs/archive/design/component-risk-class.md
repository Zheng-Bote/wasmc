---
feature: component-risk-class
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/tests/**
  - docs/notes/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Component Risk Class

Implements `docs/prd/component-risk-class.md`. No new dependency, no change to the manifest, the lock file or the WIT interfaces.

## 1. Computation — AC-1

`crates/wasmcp-runtime/src/risk.rs`:

- `RiskClass` (`L0` to `L4`, ordered) with `as_str()` and `meaning()`.
- `RiskAssessment { class, reasons }` and `RiskAssessment::of(&Permissions)`.

Every declared permission yields one reason and a minimum class; the class is the maximum. A network target together with any other data access adds the reason for `L3`.

Decisions:

- The class is computed on demand and never stored, so that it cannot contradict the manifest.
- It uses the installed manifest, which already contains the overrides from the install. `.wasmcp.toml` can only narrow permissions, so the class is an upper bound.
- PostgreSQL is data source and network target at once: the host connects to the configured server without `network.outbound`, and even a read-only query can carry data in its parameters. Alone it is `L2`.
- Private state counts as data access for `L3`: it survives updates and `wasmcp remove`, so a version with network access could pass on what an earlier version stored.
- `[config]` does not change the class. The README names this limit.
- The access level that a tool reports about itself does not count, because the component can choose it freely.
- Loopback targets count as network: a local service can have more rights than the component.
- The runtime refuses `process.execute = true`. The rule exists so that such a manifest is never shown as harmless.

## 2. Output — AC-2, AC-3

- `install`: an additional line `risk: L2 (changes data or uses the network): outbound network: example.com:443`.
- `info`: the same content in the line `risk:`.
- `list`: a new column before the description: `<tool>\t<component>\t[<access level>]\t<class>\t<description>`. Scripts that read the description as the fourth column must be adapted.
- `list` uses `RegisteredTool::risk_class`, which the dispatcher sets while it builds the catalog: local components from their installed manifest, Legacy STDIO bridges `L4`, remote servers and A2A lifecycle tools `None` (`-`).

Reasons contain paths, database aliases and `host:port` entries of the manifest, and no configuration values. `printable()` escapes control characters, line separators and bidirectional marks in all texts of manifest and component (reasons, version, tool name, description), so that a component cannot forge its class in the output.

## 3. Documentation — AC-4

The README contains a table with every class and its meaning. A test compares it with `RiskClass::meaning()`.
