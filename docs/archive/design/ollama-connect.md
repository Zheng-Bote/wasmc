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

# Tech Spec — Built-in Ollama WASM Connector (`ollama-connect`)

Implements [`docs/prd/ollama-connect.md`](../prd/ollama-connect.md) for Issue #25. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

`components/ollama-connect` reuses the existing host-enforced `wasmcp:http` capability (`world wasmcp-http-tool` in [`wit/wasmcp-tool.wit`](../../../wit/wasmcp-tool.wit)) without changing `wit/` or `crates/wasmcp-runtime`:

```text
  MCP Client / CLI -> wasmcp-mcp -> wasmcp-policy -> wasmcp-dispatcher
                                                            │
                                                            ▼
                                               crates/wasmcp-runtime
                                                 • wasmcp:config   (ollama_base_url, ollama_api_key, defaults)
                                                 • wasmcp:logging  (correlated & redacted)
                                                 • wasmcp:http     (loopback egress allowlist, Policy::none(),
                                                                    deadline, cancellation, size cap, redaction)
                                                            │
                                                            ▼
                                               components/ollama-connect
                                               (Ollama REST API: /api/*)
```

## Interfaces & Manifest

### 1. Component Manifest (`components/ollama-connect/manifest.toml`)

- `id = "ollama-connect"`, `version = "0.2.0"`, `component = "wasmcp_ollama_connect.wasm"`
- `[permissions.filesystem]`: `read = []`, `write = []`
- `[permissions.network]`: `outbound = ["127.0.0.1:*", "localhost:*"]`
- `[permissions.state]`: `enabled = false`
- `[permissions.process]`: `execute = false`
- `[limits]`: `timeout_ms = 60000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`
- `[config]`:
  - `required_keys = []` (zero-config local default `http://127.0.0.1:11434`)
  - `optional_keys = ["ollama_base_url", "ollama_api_key", "ollama_default_model", "ollama_embed_model"]`

### 2. HTTP Client & Auth Behavior (`components/ollama-connect/src/lib.rs`)

- Base URL resolution: `config::get("ollama_base_url")` trimmed of trailing `/` if non-empty, otherwise `http://127.0.0.1:11434`.
- Optional auth header: if `config::get("ollama_api_key")` is non-empty, attach `Authorization: Bearer <key>`. Never log the key.
- Request encoding: attach `Accept: application/json`; for requests with JSON body attach `Content-Type: application/json`.
- Error classification:
  - `http::send` transport/host error → `SdkToolError::retryable("OLLAMA_HTTP_ERROR", ...)`
  - HTTP `429` or `>= 500` → `SdkToolError::retryable("OLLAMA_UPSTREAM_TRANSIENT", ...)`
  - HTTP `400..=499` (other than `429`) → `SdkToolError::permanent("OLLAMA_UPSTREAM_ERROR", ...)`
  - Empty body on `2xx` (e.g., `DELETE /api/delete` returning `200 OK` with empty body) → parsed gracefully as `json!({})`.
  - Non-empty invalid JSON on `2xx` → `SdkToolError::permanent("OLLAMA_INVALID_RESPONSE", ...)`.

### 3. Exported Tools (`get-tools()` Single Source of Truth)

| Tool | HTTP Endpoint | Access Level | Hints | Inputs & Model Resolution |
|---|---|---|---|---|
| `ollama_list_models` | `GET /api/tags` | `read_only` | `idempotent`, `open_world` | `{}` |
| `ollama_list_running` | `GET /api/ps` | `read_only` | `idempotent`, `open_world` | `{}` |
| `ollama_show_model` | `POST /api/show` | `read_only` | `idempotent`, `open_world` | `{ model, verbose? }` (rejects blank `model`) |
| `ollama_embed` | `POST /api/embed` | `read_only` | `idempotent`, `open_world` | `{ texts: Vec<String>, model?, truncate?, dimensions?, keep_alive? }`; model resolves `input.model` → `ollama_embed_model` → `ollama_default_model` (else `MISSING_MODEL`); rejects empty `texts` |
| `ollama_chat` | `POST /api/chat` | `mutating` | `open_world`, `supports_dry_run` | `{ prompt, system?, model?, temperature?, num_predict?, format?, keep_alive? }`; enforces `"stream": false`; model resolves `input.model` → `ollama_default_model` (else `MISSING_MODEL`); rejects blank `prompt`; returns preview payload on `ctx.dry_run` |
| `ollama_pull_model` | `POST /api/pull` | `mutating` | `idempotent`, `open_world`, `supports_dry_run` | `{ model, insecure? }`; enforces `"stream": false`; rejects blank `model`; returns preview payload on `ctx.dry_run` |
| `ollama_delete_model` | `DELETE /api/delete` | `destructive` | `open_world`, `supports_dry_run`, `requires_approval` | `{ model }`; rejects blank `model`; returns preview payload on `ctx.dry_run`; sends JSON `{"model": ...}` on confirmed execution |

## Security & Testing Strategy

- **Deny-by-default isolation (AC-1):** Manifest grants zero filesystem, state, or process capabilities; outbound HTTP is restricted to loopback (`127.0.0.1:*`, `localhost:*`) by `crates/wasmcp-runtime/src/http.rs`, with `ollama_base_url` defaulting to `http://127.0.0.1:11434`.
- **Read-only discovery & embeddings (AC-2):** `ollama_list_models`, `ollama_list_running`, `ollama_show_model`, and `ollama_embed` honor `ollama_embed_model` / `ollama_default_model` fallbacks and reject empty inputs with permanent structured errors.
- **Mutating chat & pull guardrails (AC-3):** `ollama_chat` and `ollama_pull_model` enforce `stream: false`, return dry-run previews without outbound HTTP calls, honor `ollama_default_model`, and classify HTTP 429/5xx as `retryable: true` vs 4xx/validation as `retryable: false`.
- **Role separation & HITL (AC-4):** `read_only` profiles expose only `ollama_list_models`, `ollama_list_running`, `ollama_show_model`, and `ollama_embed`; `ollama_delete_model` enforces out-of-band `ApprovalRequiredError` confirmation before sending `DELETE /api/delete`, and supports `dry_run` / `--shadow`.
- **Secret redaction & coexistence (AC-5):** Optional `ollama_api_key` is injected solely via `wasmcp:config` as `Authorization: Bearer <token>`, scrubbed in guest error handling and host telemetry redaction, and `ollama-connect` coexists cleanly with `agy-connect`, `opencode-connect`, and `claude-connect`.
- **E2E tests & quality gates (AC-6):** `crates/wasmcp-mcp/tests/ollama_connect_e2e_test.rs` compiles `components/ollama-connect` to `wasm32-wasip2`, installs it via `Registry`, runs against an Axum mock Ollama server, and passes `cargo fmt`, `cargo clippy`, `cargo test --workspace`, `sdd lint`, and `sdd gate pre-merge` with zero warnings.
