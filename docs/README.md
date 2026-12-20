# wasmcp Documentation

Documentation is organized using the four Diátaxis quadrants plus project governance documents.

## Tutorials

Step-by-step introductory paths verified end to end.

| Page | Covers |
| :--- | :--- |
| [Getting Started](tutorial/getting-started.md) | Build the CLI and core components, install them, run `doctor`, `list`, `call`, and `serve` over STDIO, and connect an MCP client |

## How-to guides

Task-focused guides for installing, upgrading, connecting clients and external servers, and troubleshooting.

| Page | Covers |
| :--- | :--- |
| [Install and Remove](how-to/install-and-remove.md) | Install `wasmcp` to `PATH`, build and install additional components (including `ref-ts`), uninstall a component, or remove `wasmcp` completely |
| [Upgrade](how-to/upgrade.md) | Pull, rebuild, when component reinstalls are needed, AOT cache recompilation, and release notes requiring operator action (`Unreleased` and `v0.4.0`–`v0.7.0`) |
| [Connect Claude Code](how-to/connect-claude-code.md) | Connect Claude Code over STDIO (`claude mcp add`, `.mcp.json`, user scope) or Streamable HTTP with Bearer authentication |
| [Connect OpenCode](how-to/connect-opencode.md) | Configure `opencode.json` for a local STDIO `wasmcp` server or a remote Streamable HTTP server with headers |
| [Connect a Remote MCP Server](how-to/connect-remote-mcp.md) | Add `[remote_mcp.<name>]` with `secret:<name>` auth, `tool_prefix`, access levels, and startup notice diagnostics |
| [Bridge a Legacy STDIO MCP Server](how-to/bridge-legacy-stdio.md) | Wrap a local STDIO MCP subprocess with `[legacy_stdio.<name>]`, `env`, `secrets`, and access-level controls |
| [Connect A2A Agents](how-to/connect-a2a-agents.md) | Federate `[remote_a2a.<name>]` peers, use host A2A lifecycle tools, and enable the native A2A Gateway with Bearer auth |
| [Troubleshoot](how-to/troubleshoot.md) | Diagnose build errors, `doctor` findings, structured error categories, limits, approvals, and `stderr` telemetry |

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

Security concepts, component trust boundaries, architecture, design decisions, and system requirements.

| Document | Covers |
| :--- | :--- |
| [Security Model](explanation/security-model.md) | Defense-in-depth layers, signing, risk classes (`L0`–`L4`), dry runs, HITL approvals, encrypted secret store, secret handles (`ABI 0.4.0`), and listener authentication |
| [Component Model and Trust Boundaries](explanation/component-model.md) | Single source of truth, operator-configured programs, access levels of other servers, `.wasmcp.toml` trust model, host vs. workspace limits, and component overview |
| [Architecture (arc42)](arc42.md) | System architecture, building blocks, runtime view, and security concepts |
| [Architecture Decision Records](adr/README.md) | Index of accepted ADRs documenting binding architectural and security decisions |
| [Requirements Specification](requirements.md) | Product vision and full functional and non-functional requirements |

## Project Governance

| Document | Covers |
| :--- | :--- |
| [Contributing](../CONTRIBUTING.md) | Target platforms, CI workflows, workspace layout, local quality gates, and PR workflow |
| [Constitution](../constitution.md) | Highest-ranking permanent rules for layering, security, and governance |
| [Agent Guidelines](../AGENTS.md) | Spec-Driven Development workflow, branching, PR rules, and quality gates |
| [Roadmap](roadmap.md) | Release milestones (`Done`, `Next`, `Later`) |
| [Changelog](../CHANGELOG.md) | Release history and notable changes |
| [Components](../components/README.md) | Built-in and connector WASM components catalog |
