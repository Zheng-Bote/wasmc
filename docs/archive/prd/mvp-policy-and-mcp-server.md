---
feature: mvp-policy-and-mcp-server
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.1.0
---

# PRD — MVP Policy, Guardrails, Dispatcher, MCP STDIO Server & CLI (`mvp-policy-and-mcp-server`)

Tracks GitHub Issue #7.

## Problem

Feature 1 (`mvp-wit-and-runtime`) established the WIT contract, redacted `stderr` telemetry, verified component registry, and Wasmtime fresh-store sandbox engine. However, MCP clients (Claude, Cursor, custom orchestrators) and local developers still cannot connect to `wasmcp` over STDIO, enforce role-based Agent Profiles, validate tool inputs against JSON Schemas, guard against oversized outputs, require out-of-band HITL confirmation for destructive tools, or manage components from the CLI.

## Goal

Deliver the complete upper runtime stack of the `wasmcp` v0.1 MVP:

- **`crates/wasmcp-policy`**: Declarative Agent Profiles, least-privilege `.wasmcp.toml` workspace configuration merge, strict JSON Schema pre-execution validation (rejecting zombie parameters), post-execution `max_output_bytes` truncation, and tamper-resistant HITL cryptographic approval tokens.
- **`crates/wasmcp-dispatcher`**: Registry-backed unified tool discovery, namespace collision validation, profile filtering, host config injection loading, routing, span propagation, and in-flight cancellation tracking.
- **`crates/wasmcp-mcp`**: Full MCP JSON-RPC 2.0 STDIO server (`initialize`, `notifications/initialized`, `ping`, `tools/list` with `ToolAnnotations`, `tools/call` with non-fatal `isError: true`, `notifications/cancelled`) with strict `stdout` framing purity.
- **`crates/wasmcp-cli`**: Complete developer and operator CLI (`serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, `doctor`).

## Users

- **MCP Clients & Agent Hosts:** Connect over STDIO (`wasmcp serve --profile <name> --workspace <dir>`) to discover profile-filtered tools and invoke them safely with deterministic error feedback.
- **Local Developers & Operators:** Use `wasmcp install`, `list`, `info`, `remove`, `validate`, `doctor`, and `call --dry-run` to manage components, verify SHA-256 integrity, and debug tools directly.
- **Security & Multi-Agent Architects:** Enforce hard read-only vs. mutating/destructive role boundaries and out-of-band HITL approvals outside LLM prompts.

## Scope

- `crates/wasmcp-policy`:
  - `profile`: Agent Profile TOML parsing & strict load-time validation (`enabled_tools` XOR `disabled_tools`, no dangling tool refs, `max_access_level` enforcement).
  - `workspace`: `.wasmcp.toml` parsing and least-privilege intersection merge with component/global limits and config.
  - `validation`: Draft 2020-12 JSON Schema input validation injecting `additionalProperties: false` by default to reject unknown ("zombie") parameters.
  - `output`: UTF-8-safe deterministic truncation at `max_output_bytes` with byte-count metadata.
  - `hitl`: Tamper-resistant `ApprovalStore` issuing and verifying short-lived single-use cryptographic `approval_id = sha256(tool || canonical_input_json || agent_profile || nonce || expires_at)`.
- `crates/wasmcp-dispatcher`:
  - Unified catalog loading from `Registry`, namespace collision detection, host `config.toml` + `.wasmcp.toml` config resolution, profile filtering, full Policy → Runtime → Output Cap execution pipeline, and active call `CancellationHandle` registry.
- `crates/wasmcp-mcp`:
  - Async newline-delimited JSON-RPC 2.0 STDIO server implementing `initialize`, `notifications/initialized`, `ping`, `tools/list` (with `ToolAnnotations` and optional `outputSchema`), `tools/call` (non-fatal `isError: true`, optional `structuredContent`), and `notifications/cancelled`.
- `crates/wasmcp-cli`:
  - `clap`-based CLI implementing `serve`, `call`, `install`, `remove`, `list`, `info`, `validate`, and `doctor`.

## Non-Goals

- Streamable HTTP MCP transport (`2025-11-25`) and remote MCP server proxying (v0.2).
- Legacy STDIO MCP Wrapper Bridge and composable Wasm guardrail middleware (v0.2).
- A2A Gateway, `AgentTool`, `A2ATool`, and Admin/Session API (v0.3).
- Guest Rust SDK proc macros (`crates/wasmcp-sdk`) and built-in tool components (`filesystem.wasm`, `git.wasm`, `sqlite.wasm`) — Feature 3.
- MCP Resources, MCP Prompts, and MCP Sampling.

## Acceptance Criteria

- **AC-1** Agent Profile loading rejects mutually exclusive `enabled_tools` + `disabled_tools`, dangling tool references, and explicitly enabled tools exceeding `max_access_level` with `ManifestError`; valid profiles restrict both `tools/list` visibility and `tools/call` execution (`PermissionError` for disallowed tools).
- **AC-2** Project-local `.wasmcp.toml` merges strictly via least-privilege intersection: it may select `default_profile`, supply project config overrides, and tighten resource limits (`min(global, project)`), but must never escalate limits above component/global caps.
- **AC-3** Pre-execution input validation enforces each tool's `inputSchema` (Draft 2020-12) and rejects unrecognized ("zombie") parameters by default (`additionalProperties: false`) with structured non-fatal `ValidationError`.
- **AC-4** Post-execution output guardrail deterministically truncates outputs exceeding `max_output_bytes` on valid UTF-8 character boundaries and appends structured byte-count truncation metadata.
- **AC-5** Operations marked `destructive`, `requires_approval`, or matching profile `require_approval_for` (unless `dry_run = true` on a tool with `supports_dry_run = true`) return `ApprovalRequiredError` carrying a short-lived cryptographic `approval_id = sha256(tool || canonical_input_json || agent_profile || nonce || expires_at)`; out-of-band confirmation enables single-use re-execution only when tool, profile, canonical parameters, and expiry match (rejecting unconfirmed, forged, parameter-tampered, expired, or replayed tokens).
- **AC-6** `wasmcp-dispatcher` detects tool name collisions across installed components at load time (`ManifestError`) and routes permitted invocations through Policy → Runtime → Output Cap with propagated `trace_id`/`span_id` and per-component host config injection.
- **AC-7** `wasmcp-mcp` implements JSON-RPC 2.0 over newline-delimited compact JSON (`stdout` strictly reserved for protocol frames): `initialize` (version negotiation + tool capabilities), `notifications/initialized` (no response), `ping`, and standard error codes (`-32700` Parse error, `-32600` Invalid Request, `-32601` Method not found, `-32602` Invalid params / Unknown tool).
- **AC-8** MCP `tools/list` returns profile-filtered tools containing `name`, `description`, parsed JSON `inputSchema`, optional `outputSchema`, and 1:1 MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
- **AC-9** MCP `tools/call` returns `content` (plus `structuredContent` when `outputSchema` is declared and output parses as a JSON object) on success, returns non-fatal `isError: true` structured diagnostics on validation/policy/HITL/timeout/resource/trap/domain errors without terminating the session, and cancels in-flight invocations upon receiving `notifications/cancelled`.
- **AC-10** `wasmcp` CLI implements `install`, `list`, `info`, `remove`, `validate`, `doctor`, `call` (including `--dry-run`), and `serve`, verified end-to-end against compiled `wasm32-wasip2` components.
