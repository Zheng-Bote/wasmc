---
feature: agent-connectors
status: archived
archive-after:
touches:
  - wit/**
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - components/agy-connect/**
  - components/opencode-connect/**
  - components/claude-connect/**
release: v0.2.1
---

# PRD — Host HTTP Capability & Agent Connectors (`agent-connectors`)

Tracks GitHub Issue #23. Introduces a host-enforced `wasmcp:http` WIT capability (`world wasmcp-http-tool`) and three built-in `wasm32-wasip2` agent connector components for **Antigravity (`agy-connect`)**, **OpenCode (`opencode-connect`)**, and **Claude (`claude-connect`)**.

## Problem

`wasmcp` v0.2.0 ships local tool components (`filesystem`, `git`, `sqlite`, `memory`, `ref-ts`), remote MCP proxying, and legacy STDIO wrapping, but lacks:

1. **Host-enforced outbound HTTP capability for WASM components:** Components needing to talk to local or cloud HTTP APIs should not bundle heavyweight TLS/HTTP stacks or bypass host egress allowlists, timeouts, cancellation, and secret redaction.
2. **Built-in agent-to-agent / API connector components:** Multi-agent orchestrators running through `wasmcp` cannot delegate tasks or manage conversations/sessions across **Antigravity (AGY)**, **OpenCode**, and **Claude** through sandboxed, profile-controlled, HITL-gated WASM tools.

## Goal

1. Add an additive, host-enforced `wasmcp:http` WIT interface and `world wasmcp-http-tool` to `wit/wasmcp-tool.wit`, implemented in `crates/wasmcp-runtime` (`http.rs`) with strict `permissions.network.outbound` allowlisting (`host:port` + loopback-only `127.0.0.1:*` / `localhost:*`), disabled cross-host redirects (`Policy::none()`), deadline & cancellation enforcement, response-size caps, and secret redaction.
2. Implement three built-in `wasm32-wasip2` connector components using `wasmcp-sdk`:
   - **`components/agy-connect`**: Antigravity `ConversationService` Connect HTTP+JSON API (`agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation`).
   - **`components/opencode-connect`**: OpenCode V2 HTTP Server API (`opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_create_session`, `opencode_send_prompt`, `opencode_interrupt_session`, `opencode_delete_session`).
   - **`components/claude-connect`**: Anthropic Claude HTTP API (`claude_list_models`, `claude_send_message`, `claude_count_tokens`).

## Users

- **Multi-Agent Orchestrators & Developers:** Coordinate tasks across Antigravity, OpenCode, and Claude from any MCP host behind `wasmcp`'s Agent Profiles, Circuit Breakers, Rate Limiters, Tool Shadowing, HITL gates, and Glass-Box telemetry.
- **Security Reviewers:** Audit outbound destinations declaratively in each connector's `manifest.toml` (`permissions.network.outbound`) and guarantee API keys, CSRF tokens, and passwords are injected exclusively via `wasmcp:config` and scrubbed from logs/errors.

## Scope

- `wit/wasmcp-tool.wit`: additive `interface http`, `world wasmcp-http-tool`, and host-binding `world wasmcp-host-tool` (`config`, `logging`, `sqlite`, `http`, export `tool`).
- Root `Cargo.toml` / `Cargo.lock`: add `reqwest` to `crates/wasmcp-runtime/Cargo.toml` and exclude `components/{agy-connect,opencode-connect,claude-connect}` from workspace build (standalone `wasm32-wasip2` crates).
- `crates/wasmcp-runtime`: `http.rs`, loopback wildcard port support in `wasi.rs`, updated `bindings.rs`, `host.rs`, `engine.rs`, and host HTTP tests (`crates/wasmcp-runtime/tests/http_host_test.rs`).
- `components/agy-connect`: `Cargo.toml`, `manifest.toml`, `src/lib.rs`.
- `components/opencode-connect`: `Cargo.toml`, `manifest.toml`, `src/lib.rs`.
- `components/claude-connect`: `Cargo.toml`, `manifest.toml`, `src/lib.rs`.
- `crates/wasmcp-mcp`: E2E integration test suite (`crates/wasmcp-mcp/tests/agent_connectors_e2e_test.rs`) verifying all three connectors against local mock HTTP servers, profiles, HITL, dry-run/shadow, and secret redaction.

## Non-Goals

- Spawning local `agy`, `opencode`, or `claude` CLI subprocesses from WASM components (`permissions.process.execute` remains strictly `false`).
- Full A2A Gateway (`/.well-known/agent-card.json`) or Admin/Session API (separate v0.3 features).
- Streaming SSE token output from `claude_send_message` (synchronous JSON request/response via `wasmcp:http/send` in this slice).

## Acceptance Criteria

- **AC-1:** `wit/wasmcp-tool.wit` adds `interface http` and `world wasmcp-http-tool` while remaining 100% backwards-compatible with existing `wasmcp-tool` and `wasmcp-sqlite-tool` components; host `wasmcp:http/send` enforces `permissions.network.outbound` (exact `host:port` + loopback-only `127.0.0.1:*` / `localhost:*`), rejects unallowlisted hosts, non-HTTP schemes, non-loopback wildcard ports, and redirects (`Policy::none()`), and redacts registered secrets from error messages.
- **AC-2:** Host `wasmcp:http/send` enforces invocation deadlines, cooperative cancellation (`CancellationHandle`), and response-body size caps without blocking or crashing the host runtime.
- **AC-3:** `components/agy-connect` compiles to `wasm32-wasip2`, declares zero filesystem/state/process capabilities, reads `agy_address` and `agy_csrf_token` via `wasmcp:config`, exports `agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation` (`supports_dry_run`), `agy_update_conversation` (`supports_dry_run`), and `agy_delete_conversation` (`destructive`, `requires_approval`), and sends exact Connect HTTP+JSON headers (`Connect-Protocol-Version: 1`, `x-antigravity-csrf-token`) verified E2E against a mock Antigravity `ConversationService` server.
- **AC-4:** `components/opencode-connect` compiles to `wasm32-wasip2`, declares zero filesystem/state/process capabilities, reads `opencode_url` (and optional `opencode_password`/`opencode_username`) via `wasmcp:config`, exports `opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_create_session` (`supports_dry_run`), `opencode_send_prompt` (`supports_dry_run`), `opencode_interrupt_session`, and `opencode_delete_session` (`destructive`, `requires_approval`), injects HTTP Basic Auth without leaking credentials, and passes E2E tests against a mock OpenCode V2 HTTP server.
- **AC-5:** `components/claude-connect` compiles to `wasm32-wasip2`, declares zero filesystem/state/process capabilities, reads `anthropic_api_key` (and optional `anthropic_base_url`, `anthropic_version`, `claude_default_model`) via `wasmcp:config`, exports `claude_list_models`, `claude_send_message` (`supports_dry_run`), and `claude_count_tokens`, injects `x-api-key` and `anthropic-version` headers from host config, marks HTTP 429/5xx failures `retryable: true`, and passes E2E tests against a mock Anthropic API server.
- **AC-6:** All three connector components coexist inside `Dispatcher` + `McpServer` with zero namespace collisions, enforcing read-only Agent Profile separation, HITL approval (`ApprovalRequiredError`) on destructive delete tools, `dry_run` / `--shadow`, and full redaction of CSRF tokens, OpenCode passwords, and Anthropic API keys across telemetry and errors.
- **AC-7:** All three components build cleanly for `wasm32-wasip2` with zero Clippy warnings, and `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, and `sdd gate pre-merge` pass with zero errors and zero warnings.
