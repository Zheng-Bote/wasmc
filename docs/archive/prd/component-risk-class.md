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

# PRD — Component Risk Class

## Problem

The permissions of a component are only visible in its `manifest.toml`. `wasmcp list` and `wasmcp info` do not show them, so an operator cannot see at a glance which installed component can do the most damage, or that a combination of permissions is riskier than each one alone.

## Goal

`wasmcp` computes a risk class from L0 to L4 for every component and shows it at install, in `wasmcp list` and in `wasmcp info`.

## Scope

| Class | Meaning | Rule |
|---|---|---|
| `L0` | isolated | none of the permissions below |
| `L1` | reads local data | filesystem read, a `read_only` SQLite database, or private persistent state |
| `L2` | changes data or uses the network | filesystem write, a `read_write` SQLite database, any PostgreSQL database, or outbound network |
| `L3` | can pass data on | a network target (outbound network or a PostgreSQL database) together with any other data access: filesystem, SQLite, private state, or another PostgreSQL database |
| `L4` | runs outside the sandbox | process execution, or a Legacy STDIO bridge (ADR 0004) |

The highest matching class applies.

## Non-Goals

- Enforcement: the class changes no permission, policy or approval.
- An assessment of the code or of the publisher. The class states what a component may do, not whether it is trustworthy.
- Configuration values: the operator hands them to a component deliberately. A component can therefore read a credential that is not protected by `secret_keys`, whatever its class; `wasmcp validate` warns about such keys.
- A class for remote MCP and A2A servers: the host knows nothing about their permissions.
- Autonomy levels of agents (concept checklist §1).

## Acceptance Criteria

- `AC-1`: The runtime computes the class from the permissions of a manifest by the rules above and names every reason for it.
- `AC-2`: `wasmcp install` and `wasmcp info` print the class with its meaning and reasons. Permissions added at install (`--allow-outbound`, `--db-mode`) are included.
- `AC-3`: `wasmcp list` prints the class of the owning component for every tool: `L4` for a Legacy STDIO bridge and `-` for remote servers.
- `AC-4`: Requirements, arc42, README, concept checklist and CHANGELOG describe the classes and their limits; all quality and SDD gates pass.
