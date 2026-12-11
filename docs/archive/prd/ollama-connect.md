---
feature: ollama-connect
status: archived
archive-after:
touches:
  - Cargo.toml
  - components/ollama-connect/**
  - crates/wasmcp-mcp/**
release: v0.2.1
---

# PRD — Built-in Ollama WASM Connector (`ollama-connect`)

Tracks GitHub Issue #25. Introduces a built-in `wasm32-wasip2` connector component (`components/ollama-connect`) targeting the host-enforced `wasmcp:http` capability (`world wasmcp-http-tool`) to expose local and proxy-hosted **Ollama** REST API operations behind `wasmcp`'s capability sandbox, Agent Profiles, HITL gates, and Glass-Box telemetry.

## Problem

`wasmcp` ships HTTP connectors for Antigravity (`agy-connect`), OpenCode (`opencode-connect`), and Anthropic Claude (`claude-connect`), but lacks a built-in local LLM connector for **Ollama**. Developers and multi-agent orchestrators running local models need to discover installed/running models, invoke chat completions, generate embeddings, and manage local model artifacts without granting unrestricted host network or shell access.

## Goal

Implement a standalone `wasm32-wasip2` component (`components/ollama-connect`) using `wasmcp-sdk` and `world wasmcp-http-tool` that exposes seven focused, schema-validated Ollama REST API tools with explicit role separation (`read_only` / `mutating` / `destructive`), dry-run previews, HITL protection on model deletion, and optional Bearer token authentication injected solely via host `wasmcp:config`.

## Users

- **Local-First Developers & Multi-Agent Orchestrators:** Run private local chat completions and embeddings through Ollama while enforcing `wasmcp` profiles, rate limits, circuit breakers, and tool shadowing.
- **Security Reviewers:** Audit outbound connectivity declaratively (`127.0.0.1:*`, `localhost:*`), verify zero filesystem/state/process privileges, and guarantee optional `ollama_api_key` credentials never appear in tool schemas, logs, or error messages.

## Scope

- Root `Cargo.toml`: add `"components/ollama-connect"` to `[workspace].exclude`.
- `components/ollama-connect`: `Cargo.toml`, `manifest.toml`, `src/lib.rs` exporting:
  - `ollama_list_models` (`GET /api/tags`, `read_only`, `idempotent`)
  - `ollama_list_running` (`GET /api/ps`, `read_only`, `idempotent`)
  - `ollama_show_model` (`POST /api/show`, `read_only`, `idempotent`)
  - `ollama_embed` (`POST /api/embed`, `read_only`, `idempotent`)
  - `ollama_chat` (`POST /api/chat`, `stream: false`, `mutating`, `supports_dry_run`)
  - `ollama_pull_model` (`POST /api/pull`, `stream: false`, `mutating`, `idempotent`, `supports_dry_run`)
  - `ollama_delete_model` (`DELETE /api/delete`, `destructive`, `supports_dry_run`, `requires_approval`)
- `crates/wasmcp-mcp/tests/ollama_connect_e2e_test.rs`: full end-to-end integration test suite against a local mock Ollama HTTP server verifying all 7 tools, config fallbacks, Agent Profiles, HITL approval, dry-run/shadow mode, retryable error classification, Bearer token redaction, and multi-connector coexistence.

## Non-Goals

- Streaming NDJSON token output from `/api/chat` or `/api/pull` (`stream: false` synchronous JSON responses via `wasmcp:http/send` in this slice).
- Spawning the `ollama` CLI subprocess (`permissions.process.execute` remains strictly `false`).
- Modifying `wit/wasmcp-tool.wit` or `crates/wasmcp-runtime`.

## Acceptance Criteria

- **AC-1:** `components/ollama-connect` compiles cleanly to `wasm32-wasip2` with zero Clippy warnings, declares zero filesystem/state/process permissions, restricts `permissions.network.outbound` to loopback (`127.0.0.1:*`, `localhost:*`), defaults `ollama_base_url` to `http://127.0.0.1:11434`, and installs cleanly via `Registry` with `get-tools()` as Single Source of Truth.
- **AC-2:** Read-only tools (`ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`) execute against the Ollama REST API (`/api/tags`, `/api/ps`, `/api/show`, `/api/embed`), honor `ollama_embed_model` / `ollama_default_model` config fallbacks, and reject empty inputs with structured permanent errors.
- **AC-3:** Mutating tools (`ollama_chat`, `ollama_pull_model`) enforce `stream: false`, support `dry_run` preview without making outbound HTTP calls, honor `ollama_default_model` config fallback, and classify HTTP 429/5xx upstream failures as `retryable: true` while classifying 4xx/validation errors as `retryable: false`.
- **AC-4:** `ollama_delete_model` is marked `destructive`, `supports_dry_run`, and `requires_approval`; it is blocked under read-only Agent Profiles, requires out-of-band HITL confirmation (`ApprovalRequiredError`) under unrestricted profiles before sending `DELETE /api/delete`, and supports `dry_run` / `--shadow`.
- **AC-5:** Optional `ollama_api_key` is injected exclusively via host `wasmcp:config` as `Authorization: Bearer <token>`, never exposed in tool schemas, and scrubbed from telemetry and upstream error responses; `ollama-connect` coexists with existing connectors (`agy-connect`, `opencode-connect`, `claude-connect`) with zero tool namespace collisions.
- **AC-6:** Full quality gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, component `wasm32-wasip2` clippy, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) pass with zero errors and zero warnings.
