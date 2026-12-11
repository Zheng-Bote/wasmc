---
feature: openrouter-connect
status: archived
archive-after:
touches:
  - Cargo.toml
  - components/openrouter-connect/**
  - crates/wasmcp-mcp/**
release: v0.3.1
---

# PRD — Built-in OpenRouter WASM Connector (`openrouter-connect`)

Tracks GitHub Issue #37. Introduces a built-in `wasm32-wasip2` connector component (`components/openrouter-connect`) targeting the host-enforced `wasmcp:http` capability (`world wasmcp-http-tool`) to expose **OpenRouter**'s multi-model catalog, key/budget inspection, per-generation cost lookup, embeddings, and chat completions behind `wasmcp`'s capability sandbox, Agent Profiles, and Glass-Box telemetry.

## Problem

`wasmcp` ships HTTP connectors for Antigravity (`agy-connect`), OpenCode (`opencode-connect`), Anthropic Claude (`claude-connect`), and Ollama (`ollama-connect`), but lacks a multi-model cloud router connector for **OpenRouter** (`https://openrouter.ai/api/v1`). Orchestrators need sandboxed access to OpenRouter's 300+ models, embeddings, and cost/budget endpoints without leaking API keys or widening network egress.

## Goal

Implement a standalone `wasm32-wasip2` component (`components/openrouter-connect`) using `wasmcp-sdk` and `world wasmcp-http-tool` pinned to `openrouter.ai:443`, exporting five focused OpenRouter tools (`openrouter_list_models`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`, `openrouter_chat`) along with complete usage and configuration documentation (`components/openrouter-connect/README.md`).

## Users

- **Multi-Agent Orchestrators & Developers:** Route prompts and embeddings across 300+ OpenRouter models and track per-generation costs and remaining key budget via standard MCP/A2A tools.
- **Security Reviewers:** Audit egress pinned strictly to `openrouter.ai:443` with redirects disabled and verify `openrouter_api_key` is injected only via host `wasmcp:config` and scrubbed from guest errors and telemetry.

## Scope

- Root `Cargo.toml`: add `"components/openrouter-connect"` to `[workspace].exclude`.
- `components/openrouter-connect`: `Cargo.toml`, `manifest.toml`, `src/lib.rs`, `README.md`.
- `crates/wasmcp-mcp/tests/openrouter_connect_e2e_test.rs`: end-to-end integration test suite against a mock OpenRouter HTTP server verifying all 5 tools, config fallbacks, dry-run, shadow mode, error classification, secret scrubbing/redaction, and 5-connector coexistence (27 tools).

## Non-Goals

- Streaming SSE token output from `/api/v1/chat/completions` (`stream: false` synchronous JSON in this slice).
- Modifying `wit/wasmcp-tool.wit` or `crates/wasmcp-runtime`.

## Acceptance Criteria

- **AC-1:** `components/openrouter-connect` compiles cleanly to `wasm32-wasip2` with zero Clippy warnings, declares zero filesystem/state/process permissions, pins `permissions.network.outbound` to `["openrouter.ai:443"]`, requires `openrouter_api_key` via `wasmcp:config`, and installs via `Registry` with `get-tools()` as Single Source of Truth (zero credential fields in schemas).
- **AC-2:** Read-only tools (`openrouter_list_models` with `search`/`limit`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`) work E2E against a mock OpenRouter server, validate inputs (rejecting blank/unsafe generation IDs, empty texts, or missing model without config fallback), and send `Authorization: Bearer <key>` + optional `HTTP-Referer`/`X-Title` headers.
- **AC-3:** `openrouter_chat` enforces `stream: false`, honors `openrouter_default_model` config fallback, supports `dry_run` preview without making outbound HTTP calls, and classifies HTTP 429/5xx failures as `retryable: true` while classifying 4xx/validation errors as `retryable: false`.
- **AC-4:** `openrouter_api_key` is scrubbed in both guest upstream error handling and host telemetry redaction; `openrouter-connect` coexists cleanly with `agy-connect`, `opencode-connect`, `claude-connect`, and `ollama-connect` (27 distinct tools, 0 collisions) under read-only Agent Profiles and `--shadow`.
- **AC-5:** `components/openrouter-connect/README.md` documents capabilities, tools, build/install, `~/.wasmcp/config.toml` & Agent Profile configuration examples, and CLI/MCP usage; full quality and SDD gates (`cargo fmt`, `cargo clippy` workspace + component, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) pass with zero errors and zero warnings.
