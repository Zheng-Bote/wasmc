---
feature: v03-a2a-gateway
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.3.0
---

# PRD — Native A2A Gateway & Host-Managed A2ATool Bridge (`v03-a2a-gateway`)

Tracks GitHub Issue #28. Delivers Slice 1 of the `v0.3` Multi-Agent & A2A roadmap from [`docs/requirements.md`](../../requirements.md) (§6.2, §7.1, §7.3, §13.2, §14, §22): a native **Agent-to-Agent (A2A)** protocol gateway (`/.well-known/agent-card.json`, JSON-RPC 2.0 + SSE streaming) paired with a host-managed async **A2A client bridge** exposing remote agent skills as `A2ATool` entries and four task-lifecycle tools inside `Dispatcher`.

## Problem

While `wasmcp` `v0.2.1` handles fine-grained MCP tool execution over STDIO and Streamable HTTP (`2025-11-25`) across local WASM components, remote MCP servers, and legacy STDIO bridges, multi-agent systems also require coarse-grained, stateful **Agent-to-Agent (A2A)** delegation:

1. Peer agents and orchestrators cannot discover `wasmcp` capabilities via an A2A Agent Card (`/.well-known/agent-card.json`) or delegate stateful tasks with SSE streaming and cooperative cancellation.
2. MCP hosts connected to `wasmcp` cannot invoke remote A2A agent skills or monitor/cancel remote A2A tasks through the same profile-filtered, guardrail-protected tool catalog.

## Goal

1. Implement a native **A2A Protocol Gateway** (`crates/wasmcp-mcp/src/a2a.rs`) serving `GET /.well-known/agent-card.json` and `POST /` (JSON-RPC 2.0 + SSE streaming) backed directly by `Dispatcher`, enforcing Agent Profiles, HITL (`input-required`), cooperative cancellation, `Origin` DNS-rebinding protection, and optional Bearer auth.
2. Implement a **Host-Managed Async A2A Bridge** (`crates/wasmcp-dispatcher/src/a2a.rs`) configured via `[remote_a2a.<name>]` in `~/.wasmcp/config.toml` that discovers remote Agent Cards with timeout resilience, exposes per-skill `A2ATool` proxies and four task lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`), and routes every call through `wasmcp`'s unified guardrail and redaction pipeline.
3. Expose dual-protocol operation in `wasmcp serve` (`--a2a-port`, `--a2a-host`, `--agent-name`, `--agent-description`).

## Users

- **Multi-Agent Orchestrators & Peer A2A Agents:** Discover `wasmcp` skills via `/.well-known/agent-card.json` and invoke synchronous or SSE-streamed tasks with deterministic policy enforcement.
- **MCP Clients & Developers:** Delegate to remote A2A agents seamlessly via standard `tools/list` and `tools/call` (`<prefix>_<skill>` and `a2a_*` lifecycle tools) without custom A2A client code.
- **Operators & Security Reviewers:** Control remote A2A peers strictly in host-only `config.toml` with redacted Bearer tokens, DNS-rebinding `Origin` checks, and full Glass-Box telemetry.

## Scope

- `crates/wasmcp-dispatcher`:
  - `src/a2a.rs`: `RemoteA2aServerConfig`, `AgentCard`, `AgentSkill`, `A2aClient`, `DiscoveredA2aSkill`, `A2aTaskRecord`, `A2aTaskTracker`, `A2aCallResult`, plus lifecycle tool schema definitions (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`).
  - `src/lib.rs`: `HostConfigFile.remote_a2a`, `DispatcherError::A2a` (`A2AError`), `ToolSource::RemoteA2a` & `ToolSource::A2aLifecycle`, parallel discovery in `Dispatcher::new_async` (`a2a_discovery_skipped` `WARN`), and unified guardrail dispatch.
  - `tests/a2a_bridge_test.rs`: end-to-end A2A client bridge & guardrail integration tests.
- `crates/wasmcp-mcp`:
  - `src/a2a.rs`: `A2aGateway`, `A2aGatewayConfig`, `GET /.well-known/agent-card.json`, `POST /` (`message/send`, `message/stream`, `tasks/send`, `tasks/sendSubscribe`, `tasks/get`, `tasks/list`, `tasks/cancel`), SSE streaming, task store, `Origin` validation, optional Bearer auth.
  - `src/lib.rs`: re-export A2A gateway types.
  - `tests/a2a_gateway_test.rs`: end-to-end A2A server protocol, SSE, HITL, cancel, Origin, and Bearer auth tests.
- `crates/wasmcp-cli`:
  - `src/main.rs`: `--a2a-port`, `--a2a-host`, `--agent-name`, `--agent-description` flags on `wasmcp serve` for concurrent MCP + A2A serving.
  - `tests/cli_smoke_test.rs`: CLI dual-protocol serving test.

## Non-Goals

- Local sub-agent WASM components (`AgentTool` / `wasmcp:agent` WIT contract) and declarative multi-agent topology DAG validation (Slice 2: `v03-agent-tool-and-topologies`).
- Isolated Admin & Session API (`:9998`) and component cryptographic signing (Slice 3: `v03-admin-api-and-signing`).
- Outbound webhook push notifications (`capabilities.pushNotifications = false`).

## Acceptance Criteria

- **AC-1:** `A2aGateway` serves `GET /.well-known/agent-card.json` reflecting active Agent Profile / Kill Switch skills, enforces `Origin` DNS-rebinding protection (`403 Forbidden`) and optional Bearer auth (`401 Unauthorized`), and executes synchronous `message/send` through `Dispatcher` returning structured `Task` artifacts and mapping HITL `ApprovalRequiredError` to `state: "input-required"`.
- **AC-2:** `A2aGateway` supports SSE streaming via `message/stream` emitting ordered JSON-RPC `TaskStatusUpdateEvent` (`working`), `TaskArtifactUpdateEvent`, and final `TaskStatusUpdateEvent` (`completed`/`failed`/`input-required`), plus `tasks/get`, `tasks/list`, and cooperative `tasks/cancel` (invoking `Dispatcher::cancel_request`).
- **AC-3:** `HostConfigFile` parses and validates `[remote_a2a.<name>]` (rejecting invalid URLs/zero timeouts and redacting `bearer_token` in `Debug`/telemetry); `Dispatcher::new_async` discovers remote Agent Cards under strict `discovery_timeout_ms`, emitting redacted `WARN` telemetry (`a2a_discovery_skipped`) and skipping unreachable peers without aborting startup.
- **AC-4:** Discovered remote A2A skills register as unified `A2ATool` entries (`<prefix>_<skill_id>`) alongside the four host-managed lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`), all executing end-to-end against a live `A2aGateway` through Agent Profiles, Kill Switch, JSON Schema validation, Shadow Mode, Circuit Breakers, `max_output_bytes`, and secret redaction.
- **AC-5:** `wasmcp serve --a2a-port <port>` launches the native A2A Gateway concurrently with MCP (STDIO or Streamable HTTP), verified end-to-end via CLI integration tests serving both `/healthz` and `/.well-known/agent-card.json`.
- **AC-6:** Full quality and SDD gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) pass with zero errors and zero warnings.
