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

# Tech Spec — Built-in OpenRouter WASM Connector (`openrouter-connect`)

Implements [`docs/prd/openrouter-connect.md`](../prd/openrouter-connect.md) for Issue #37. [`constitution.md`](../../../constitution.md) takes strict precedence; no `wit/` or `crates/wasmcp-runtime` modifications are required.

## Architecture

`components/openrouter-connect` reuses `world wasmcp-http-tool` (`wit/wasmcp-tool.wit`) and `HostHttpClient` (`crates/wasmcp-runtime/src/http.rs`):

- **Manifest & Isolation (AC-1):**
  - `id = "openrouter-connect"`, `version = "0.3.0"`, `component = "wasmcp_openrouter_connect.wasm"`.
  - `[permissions.network]`: `outbound = ["openrouter.ai:443"]` (redirects blocked via `Policy::none()`).
  - Zero filesystem, state, or process capabilities.
  - `[limits]`: `timeout_ms = 30000`, `max_memory_mb = 64`, `max_fuel = 25_000_000`, `max_output_bytes = 65536`.
  - `[config]`: `required_keys = ["openrouter_api_key"]`, `optional_keys = ["openrouter_base_url", "openrouter_default_model", "openrouter_embed_model", "openrouter_site_url", "openrouter_app_name"]`.
- **HTTP Request, Headers & Secret Scrubbing (AC-2, AC-3, AC-4):**
  - Base URL resolves `openrouter_base_url` (trimmed of trailing `/`) or defaults to `https://openrouter.ai/api/v1`.
  - Attaches `Authorization: Bearer <openrouter_api_key>`, `Accept: application/json`, optional `HTTP-Referer: <openrouter_site_url>`, and `X-Title: <openrouter_app_name>` (default `"wasmcp"`).
  - Scrubs `openrouter_api_key` from any transport or upstream HTTP error body before returning `SdkToolError` (defense-in-depth alongside host telemetry `Redactor`).
  - Classifies transport errors and HTTP `429` / `>= 500` as `retryable: true` (`OPENROUTER_HTTP_ERROR` / `OPENROUTER_UPSTREAM_TRANSIENT`), and HTTP `4xx` / validation errors as `retryable: false` (`OPENROUTER_UPSTREAM_ERROR` / `INVALID_INPUT` / `MISSING_MODEL`).

## Exported Tools (`get-tools()` Single Source of Truth)

| Tool | Endpoint | Access Level | Hints | Notes |
|---|---|---|---|---|
| `openrouter_list_models` | `GET /models` | `read_only` | `idempotent`, `open_world` | Optional `search` (case-insensitive substring match on `id`/`name`) and `limit` (1..=200, default 50) to keep output compact (AC-2) |
| `openrouter_get_key_info` | `GET /key` | `read_only` | `idempotent`, `open_world` | Returns key usage, credit limits, and free-tier status (AC-2) |
| `openrouter_get_generation` | `GET /generation?id=<id>` | `read_only` | `idempotent`, `open_world` | Validates `generation_id` against safe ASCII (`[A-Za-z0-9._:-]`), returns cost & latency metadata (AC-2) |
| `openrouter_embeddings` | `POST /embeddings` | `read_only` | `idempotent`, `open_world` | Resolves model via `input.model` → `openrouter_embed_model` → `openrouter_default_model` (else `MISSING_MODEL`), rejects empty `texts` (AC-2) |
| `openrouter_chat` | `POST /chat/completions` | `mutating` | `open_world`, `supports_dry_run` | Enforces `stream: false`, resolves model via `input.model` → `openrouter_default_model` (else `MISSING_MODEL`), returns preview JSON on `ctx.dry_run`, extracts assistant content, `finish_reason`, `id`, and `usage` (AC-3) |

## Verification & Documentation Strategy — AC-4, AC-5

- `crates/wasmcp-mcp/tests/openrouter_connect_e2e_test.rs` compiles `components/openrouter-connect` to `wasm32-wasip2`, verifies manifest isolation (`AC-1`), all 5 tools and header/validation behavior (`AC-2`, `AC-3`), guest+host secret scrubbing and 5-connector coexistence (27 tools, read-only profile & `--shadow`, `AC-4`), and presence/completeness of `components/openrouter-connect/README.md` (`AC-5`).
- Full workspace and `wasm32-wasip2` Clippy, fmt, test, and SDD pre-merge gates verify `AC-5`.
