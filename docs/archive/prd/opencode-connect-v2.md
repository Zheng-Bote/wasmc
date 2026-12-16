---
feature: opencode-connect-v2
status: archived
archive-after:
touches:
  - components/opencode-connect/**
  - crates/wasmcp-mcp/**
  - Cargo.lock
  - CHANGELOG.md
release: v0.4.0
---

# PRD — `opencode-connect` for the OpenCode v2.5 HTTP API

## Problem

`components/opencode-connect` (v0.2.0) targets the `/api/session…` routes of the OpenCode v2 server, but its request bodies no longer match the API served by OpenCode v2.5.1 (verified against the server's own OpenAPI 3.1 document, `GET /openapi.json`). The server rejects unknown fields (`additionalProperties: false`):

- `opencode_create_session` sends `directory`; v2.5.1 expects `location: { directory }` → HTTP 400.
- `opencode_send_prompt` sends `model` as a string; the prompt body has no `model` field → HTTP 400. The model is set on session creation (`model: { providerID, id }`) or via `POST /api/session/{id}/model`.
- `opencode_interrupt_session` sends a JSON body to an operation that declares none.
- A prompt only enqueues input (the response is an inbox item); there is no tool to wait for the run or to answer OpenCode's permission requests, so an agent cannot complete a delegation round trip.
- The default URL `http://127.0.0.1:4096` matches neither the v2.5 background service (`127.0.0.1:49374`) nor a stable password (`opencode serve` generates a new password on every start unless `OPENCODE_PASSWORD` is set).

The existing tests use a permissive mock server, so the drift went unnoticed.

## Goal

Make `opencode-connect` work end to end against OpenCode v2.5.1, add the tools needed for a full delegation round trip, and guard the contract with a test that validates every request body against the published OpenAPI schema.

## Users

- Coordinating agents that delegate work to OpenCode sessions through `wasmcp`, with profiles, HITL, and telemetry.
- Operators who run OpenCode as a local background service and want a sandboxed, auditable bridge instead of unsandboxed helper processes.

## Scope

- `components/opencode-connect`: v2.5.1 request bodies, new tools, default URL, manifest version `0.3.0`, per-tool timeout for waiting, README.
- `crates/wasmcp-mcp/tests`: contract-validated end-to-end test against a strict mock server, an OpenAPI fixture trimmed to the used operations, an optional live test, and updated tool counts in existing connector tests.

## Non-Goals

- Changing `wit/` or host crates.
- Narrowing the loopback egress allowlist (`127.0.0.1:*`); that is done for all connectors together in the v0.4 hardening (requirements §10.2 layer 6).
- Streaming via `GET /api/event` (SSE), forms, shell, revert, and experimental endpoints other than `wait`.
- Fixing third-party bridges (`opencode-mcp-bridge`, antigravity `opencode_delegate`).

## Acceptance Criteria

- **AC-1:** `opencode_create_session` sends a body valid against the v2.5.1 `session.create` schema: optional `title`, `location: { directory }` from `directory`, `model: { providerID, id }` parsed from `"provider/model"`, `agent`, `parentID`, and an idempotency `id`; invalid `model` strings are rejected with a permanent `INVALID_MODEL` error before any request.
- **AC-2:** `opencode_send_prompt` sends a body valid against `session.prompt` (`text`, optional `delivery` `steer`/`queue`, optional idempotency `id`); a legacy `model` input is applied first through `POST /api/session/{id}/model`; dry-run previews all requests without network calls.
- **AC-3:** New tools `opencode_wait_session` (`POST /api/experimental/session/{id}/wait`, `read_only`, timeout 120 s, a timeout is reported as retryable `OPENCODE_STILL_RUNNING`) and `opencode_set_model` (`POST /api/session/{id}/model`, `mutating`, dry-run) work against the mock server.
- **AC-4:** New tools `opencode_list_permissions` (`read_only`) and `opencode_reply_permission` (`mutating`, `requires_approval`, decisions `once` / `always` / `reject`) work; replying requires out-of-band HITL confirmation before the request is sent.
- **AC-5:** `opencode_get_messages` supports `limit` and `order`; `opencode_interrupt_session` sends no body and supports `resume`; the default URL is `http://127.0.0.1:49374`.
- **AC-6:** Every request body the connector emits in the e2e test validates against the trimmed OpenCode v2.5.1 OpenAPI fixture; credentials never appear in telemetry or errors.
- **AC-7:** Full quality gates pass (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, component `wasm32-wasip2` clippy, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`).
