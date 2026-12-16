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

# Tech Spec — oMLX Connector

Implements `docs/prd/omlx-connect.md`. No new dependency. Checked against oMLX 0.8.6rc2 (`/openapi.json`).

## 1. Component — AC-1

`components/omlx-connect` (`wasmcp_omlx_connect.wasm`), world `wasmcp-http-tool` of `wasmcp:tool@0.4.0`, structure as `ollama-connect`.

- `timeout_ms = 300000`: loading a model takes about 1.4 seconds per GB, and the first chat loads the model as well.
- `max_output_bytes = 262144`, because embeddings are long number lists. `max_fuel = 60000000` covers such an answer: 240 KB of embeddings need about 24 million in the release build.

## 2. Configuration — AC-4

| Key | Meaning |
|---|---|
| `omlx_base_url` | default `http://127.0.0.1:8000`; a trailing `/v1` is removed, because other clients expect it |
| `omlx_api_key` | secret key, sent as `Authorization: Bearer` |
| `omlx_default_model` | model for `omlx_chat`, and for the other tools without an own key |
| `omlx_embed_model`, `omlx_rerank_model` | models for embeddings and reranking |

Only the three model keys are in `workspace_overridable_keys`. `omlx_base_url` is parsed strictly: only `http` and `https`, and no user name, query, fragment, backslash or spaces (`INVALID_CONFIG`). The host parses the final URL again, and a lenient parser could take a remote address for a loopback address. `http://` to a remote host is possible for servers in the local network; the key then travels unencrypted.

There is no `omlx_mode`: oMLX is a local server. Another port or host needs `--allow-outbound`, and a host other than loopback needs the key.

## 3. Requests — AC-2, AC-3

- The model name becomes one percent-encoded path segment. `.` and `..` are refused, because URL parsers resolve them even when encoded.
- `omlx_model_status` returns selected fields only. The server also reports paths of the host, which agents do not need.
- oMLX confirms an unload at once and frees the memory later. The tool does not wait; its description points to `omlx_model_status`.
- `omlx_chat` sends `stream: false` and optionally `temperature`, `max_tokens`, `enable_thinking` and `response_format` (JSON mode). The reasoning text is returned in its own field.
- `omlx_rerank` sends `return_documents: false`; the caller has the documents and gets index and score.
- Load, unload and chat return the planned request in a dry run. The host also blocks HTTP in dry runs (ADR 0010).

## 4. Errors — AC-5

`INVALID_INPUT`, `INVALID_CONFIG`, `MISSING_MODEL`, `MISSING_CONFIG`, `OMLX_UPSTREAM_ERROR` (4xx) and `OMLX_INVALID_RESPONSE` are permanent. `OMLX_HTTP_ERROR` (transport) and `OMLX_UPSTREAM_TRANSIENT` (429 and 5xx) are retryable. Answers are read into typed structures, so that a missing message or vector is an error and not an empty result. Error answers of the server are cut to 2048 bytes, because the host limits only successful outputs.

## 5. Documentation — AC-6

A test checks that the component README names every tool, the ports and the configuration keys.
