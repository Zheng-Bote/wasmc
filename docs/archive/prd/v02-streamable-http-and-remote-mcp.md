---
feature: v02-streamable-http-and-remote-mcp
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.2.0
---

# PRD — Streamable HTTP Transport, Remote MCP Proxy & Lifecycle Notifications (`v02-streamable-http-and-remote-mcp`)

Tracks GitHub Issue #15. Implements the Streamable HTTP MCP (`2025-11-25`) transport, Remote MCP Server Proxy with discovery resilience, and MCP lifecycle notifications from [`docs/requirements.md`](../../requirements.md) §7.1, §7.3, §17, and §22 (v0.2).

## Problem

`wasmcp` currently exposes tools only over local STDIO and only from local WASM components, and does not emit MCP lifecycle notifications:

1. **Networked & multi-agent clients:** Remote orchestrators and HTTP-native MCP clients cannot connect via MCP `2025-11-25` Streamable HTTP (`/mcp`, `Mcp-Session-Id`, SSE streams).
2. **Remote MCP federation:** Teams running external Streamable HTTP MCP servers cannot route them through `wasmcp`'s unified catalog, Agent Profiles, JSON Schema validation, Circuit Breakers, Rate Limiters, Shadow Mode, HITL approval tokens, and `max_output_bytes` caps.
3. **Lifecycle observability for clients:** Long-running tool calls and dynamic tool catalog changes (e.g., runtime kill-switch toggling or registry reloads) do not notify clients via `notifications/progress` or `notifications/tools/list_changed`.

## Goal

Deliver the second `v0.2` vertical feature (`v02-streamable-http-and-remote-mcp`):

- **Streamable HTTP MCP Server (`2025-11-25`):** Single `/mcp` endpoint (`POST` JSON-RPC / inline SSE, `GET` SSE notification stream, `DELETE` session termination), `Mcp-Session-Id` management, DNS-rebinding `Origin` validation, and `/healthz` readiness probe.
- **MCP Lifecycle Notifications:** `notifications/progress` (when `_meta.progressToken` is provided) and `notifications/tools/list_changed` (advertised via `capabilities.tools.listChanged: true`) over both STDIO and Streamable HTTP SSE.
- **Remote MCP Proxy in Unified Dispatcher:** Streamable HTTP MCP client, declarative `[remote_mcp.<name>]` config in `~/.wasmcp/config.toml`, discovery under strict `discovery_timeout_ms` resilience (skip unreachable/slow remotes with structured `WARN` telemetry), and unified policy/guardrail enforcement on remote tool invocations.
- **CLI Transport Selection:** `wasmcp serve --transport <stdio|http> --host 127.0.0.1 --port 8080`.

## Users

- **MCP Clients & Multi-Agent Orchestrators:** Connect over Streamable HTTP with session management and live SSE notifications.
- **Platform & Security Engineers:** Federate remote MCP servers behind `wasmcp` profiles, schema validation, circuit breakers, HITL gates, and credential redaction without letting unreachable remotes break local tool availability.

## Scope

- Root `Cargo.toml` / `Cargo.lock`: add `axum` (`0.8`), `reqwest` (`0.13`, `rustls` + `json`), `futures-util`, and `tokio` `"net"` feature.
- `crates/wasmcp-dispatcher`:
  - `remote_mcp` module (`RemoteMcpServerConfig`, `RemoteMcpClient`, Streamable HTTP `initialize` + `tools/list` + `tools/call` + `notifications/cancelled`).
  - `HostConfigFile.remote_mcp` (`[remote_mcp.<name>]` parsing & validation).
  - `Dispatcher::new_async` discovering local WASM components + configured remote MCP servers with timeout resilience.
  - Unified `Dispatcher::invoke` routing Local WASM and Remote MCP tools through identical policy/guardrail checks and output caps.
  - `tokio::sync::broadcast` channel (`subscribe_tools_changed`, `notify_tools_changed`, automatically triggered by `set_read_only_mode`).
- `crates/wasmcp-mcp`:
  - `http` module implementing MCP `2025-11-25` Streamable HTTP (`POST /mcp`, `GET /mcp`, `DELETE /mcp`, `GET /healthz`, `Mcp-Session-Id`, `Origin` validation).
  - `notifications/progress` emission on `tools/call` when `_meta.progressToken` is set (STDIO & HTTP inline/session SSE).
  - `notifications/tools/list_changed` forwarding to active STDIO and HTTP SSE sessions; `initialize` advertises `capabilities.tools.listChanged = true`.
- `crates/wasmcp-cli`:
  - `--transport <stdio|http>`, `--host`, `--port` on `wasmcp serve` and async dispatcher initialization for `serve` / `call` / `list`.

## Non-Goals

- Legacy STDIO MCP Wrapper Bridge wrapping local Python/Node subprocesses (planned in `v02-legacy-stdio-bridge`).
- Wasmtime instance pooling & non-Rust reference components (planned in `v02-pooling-and-multilang-ref`).
- A2A Gateway (`/.well-known/agent-card.json`), isolated Admin API, OAuth/Bearer client authentication on `wasmcp serve`, or mTLS (v0.3 / v1.0).
- Changes to `wit/wasmcp-tool.wit` or `crates/wasmcp-runtime`.

## Acceptance Criteria

- **AC-1:** `POST /mcp` implements MCP `2025-11-25` (`initialize` returning `Mcp-Session-Id`, `notifications/initialized` returning `202 Accepted`, `tools/list`, `tools/call`, `ping`), `DELETE /mcp` terminates the session (`204 No Content`), and subsequent requests referencing an unknown or terminated `Mcp-Session-Id` return HTTP `404` with JSON-RPC `-32002` (`SessionError`).
- **AC-2:** `Origin` headers outside localhost (`localhost`, `127.0.0.1`, `[::1]`) or configured allowlist are rejected with `403 Forbidden` (DNS rebinding protection); `GET /healthz` returns `200 OK` JSON readiness metadata.
- **AC-3:** When `tools/call` includes `_meta.progressToken`, `McpServer` emits structured `notifications/progress` frames (`progressToken`, `progress`, `total`, `message`) over STDIO and over Streamable HTTP (inline SSE response when `Accept: text/event-stream` or session `GET /mcp` SSE stream).
- **AC-4:** `initialize` advertises `capabilities.tools.listChanged: true`; invoking `Dispatcher::notify_tools_changed()` or toggling `set_read_only_mode(...)` broadcasts `{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}` to active STDIO and HTTP `GET /mcp` SSE subscribers.
- **AC-5:** `Dispatcher::new_async` discovers tools from configured Streamable HTTP remote MCP servers (`initialize` + `tools/list`) under `discovery_timeout_ms`; unreachable, timed-out, or invalid remote servers emit a structured `WARN` telemetry event and are skipped without blocking startup or affecting local WASM tools.
- **AC-6:** Discovered remote MCP tools appear in `tools/list`, run through the full `Dispatcher` guardrail pipeline (Kill Switch, Profile, Rate Limiter, Circuit Breaker, JSON Schema validation, Shadow Mode, HITL, `max_output_bytes`), proxy `tools/call` over Streamable HTTP, and keep remote `bearer_token` secrets redacted from telemetry and errors.
- **AC-7:** `HostConfigFile` parses and validates `[remote_mcp.<name>]` entries from `<registry>/config.toml` (URL scheme, non-zero timeouts, optional prefix and bearer token) and wires them automatically into `Dispatcher::new_async`.
- **AC-8:** `wasmcp serve --transport http --host 127.0.0.1 --port <port>` boots the Streamable HTTP server end-to-end while keeping `--transport stdio` default; all quality and SDD gates (`cargo fmt`, `cargo clippy`, `cargo test`, `sdd lint`, `sdd gate pre-merge`) pass with zero warnings.
