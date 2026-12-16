---
feature: omlx-connect
status: archived
archive-after:
touches:
  - components/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-runtime/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - Cargo.toml
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — oMLX Connector

## Problem

oMLX serves local models on a Mac through an OpenAI-compatible API. `wasmcp` has no connector for it: `openrouter-connect` and `ollama-connect` use other paths and other default ports, and neither can load or unload a model in oMLX.

## Goal

Agents use the models of a local oMLX server through `wasmcp`, with the same limits, approvals and protection of credentials as with the other connectors.

## Scope

A component `omlx-connect` with seven tools:

| Tool | Endpoint | Access level |
|---|---|---|
| `omlx_list_models` | `GET /v1/models` | `read_only` |
| `omlx_model_status` | `GET /v1/models/status` | `read_only` |
| `omlx_load_model` | `POST /v1/models/{id}/load` | `mutating` |
| `omlx_unload_model` | `POST /v1/models/{id}/unload` | `mutating` |
| `omlx_chat` | `POST /v1/chat/completions` | `mutating` |
| `omlx_embed` | `POST /v1/embeddings` | `read_only` |
| `omlx_rerank` | `POST /v1/rerank` | `read_only` |

## Non-Goals

- The admin API of oMLX.
- Web search, web fetch and MCP execution through oMLX: they would reach targets outside the permissions of the component.
- Audio, streaming, image input and tool calls.

## Acceptance Criteria

- `AC-1`: The manifest permits only `127.0.0.1:8000` and `localhost:8000`, no filesystem, state or process access, and lists `omlx_api_key` in `secret_keys`. The component exports exactly the seven tools.
- `AC-2`: The read-only tools send the documented requests. `omlx_model_status` returns no file paths of the host.
- `AC-3`: `omlx_load_model`, `omlx_unload_model` and `omlx_chat` support dry runs without a request. A model name cannot change the path of a request.
- `AC-4`: `omlx_api_key` is optional on loopback addresses and required elsewhere. The host inserts it; the component never reads it.
- `AC-5`: Missing input, missing models and errors of the server lead to stable error codes with the correct `retryable` value.
- `AC-6`: README, component README, arc42, requirements and CHANGELOG describe the connector; all quality and SDD gates pass.
