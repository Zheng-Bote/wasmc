# wasmcp Documentation

Documentation is organized using the four Diátaxis quadrants plus project governance documents.

## Tutorials

Planned: step-by-step introductory tutorials.

## How-to guides

Planned: task-focused how-to guides.

## Reference

Factual, code-verified specifications for the CLI, configuration files, registry layout, environment variables, and telemetry.

| Page | Covers |
| :--- | :--- |
| [CLI](reference/cli.md) | `wasmcp` subcommands, options, defaults, environment bindings, output formats, `doctor` checks, and exit codes |
| [Host Configuration](reference/config-host.md) | `~/.wasmcp/config.toml` schema, `[components]`, `[secrets]`, `[limits]`, `[programs]`, and `secret:<name>` rules |
| [Workspace Configuration](reference/config-workspace.md) | `.wasmcp.toml` discovery, schema, `min`-merged limits, `workspace_overridable_keys`, and refused entries |
| [Profiles and Topologies](reference/profiles-and-topologies.md) | Agent profile schema, precedence, no-profile behavior, and multi-agent topology manifests |
| [Remote Servers](reference/remote-servers.md) | `[remote_mcp]`, `[legacy_stdio]`, `[remote_a2a]`, access levels, `tool_prefix`, pagination limits, and A2A lifecycle tools |
| [Registry Directory (`WASMCP_HOME`)](reference/wasmcp-home.md) | Directory layout, file permissions, `registry.lock`, `trusted_keys.toml`, and `wasmcp remove` behavior |
| [Environment Variables](reference/environment-variables.md) | Runtime, child-process, and test-only environment variables read or set by `wasmcp` |
| [Telemetry Events](reference/telemetry-events.md) | Structured `stderr` JSON event schema, event types, statuses, levels, and error categories |

## Explanation

Architecture, design decisions, and system requirements.

| Document | Covers |
| :--- | :--- |
| [Architecture (arc42)](arc42.md) | System architecture, building blocks, runtime view, and security concepts |
| [Architecture Decision Records](adr/) | Accepted ADRs documenting binding architectural and security decisions |
| [Requirements Specification](requirements.md) | Product vision and full functional and non-functional requirements |

## Project Governance

| Document | Covers |
| :--- | :--- |
| [Constitution](../constitution.md) | Highest-ranking permanent rules for layering, security, and governance |
| [Agent Guidelines](../AGENTS.md) | Spec-Driven Development workflow, branching, PR rules, and quality gates |
| [Changelog](../CHANGELOG.md) | Release history and notable changes |
| [Components](../components/README.md) | Built-in and connector WASM components catalog |
