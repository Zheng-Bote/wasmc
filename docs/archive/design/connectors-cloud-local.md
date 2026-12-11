---
feature: connectors-cloud-local
status: archived
archive-after:
release: v0.3.1
---

# Tech Spec — Unified Cloud & Local Support for All Built-in Connectors

Design for `docs/prd/connectors-cloud-local.md` (Issue #39). Preserves `constitution.md` unidirectional layering, Deny-by-Default network allowlists, SHA-256 pinning, and zero-secret tool schemas.

## 1. Install-Time Explicit Egress Extension (`AC-1`)

- Introduce `InstallOptions { pub extra_outbound: Vec<String> }` in `crates/wasmcp-runtime/src/registry.rs` (re-exported from `wasmcp_runtime`).
- Add `Registry::install_with_options(&self, engine, wasm_path, manifest_path, options: &InstallOptions) -> Result<LockedComponent, RuntimeError>`. Keep `Registry::install(...)` as a thin wrapper calling `install_with_options(..., &InstallOptions::default())`.
- Pipeline validation:
  1. Parse `manifest.toml` via `ComponentManifest::parse_toml`.
  2. Validate existing `manifest.permissions.network.outbound` and `options.extra_outbound` via `crate::wasi::parse_outbound_allowlist(...)` — rejecting malformed entries, host wildcards (`*:443`), port `0`, and non-loopback port wildcards (`example.com:*`).
  3. Deduplicate and append trimmed `extra_outbound` entries into `manifest.permissions.network.outbound`.
  4. When `extra_outbound` is non-empty, serialize the effective `ComponentManifest` with `toml::to_string_pretty(&manifest)` and persist it to `manifests/<id>.toml`; when empty, preserve exact original `manifest_raw`.
- In `crates/wasmcp-cli/src/main.rs`, add repeatable `--allow-outbound <HOST:PORT>` to `Commands::Install` and forward it via `InstallOptions`.

## 2. Production Manifests Matrix (`AC-2`)

All 5 manifests keep `filesystem.read = []`, `filesystem.write = []`, `state.enabled = false`, `process.execute = false`:

| Connector | `permissions.network.outbound` | `config.required_keys` | `config.optional_keys` |
|---|---|---|---|
| `ollama-connect` | `["127.0.0.1:*", "localhost:*", "ollama.com:443"]` | `[]` | `ollama_mode`, `ollama_base_url`, `ollama_api_key`, `ollama_default_model`, `ollama_embed_model` |
| `claude-connect` | `["api.anthropic.com:443", "127.0.0.1:*", "localhost:*"]` | `[]` | `claude_mode`, `anthropic_api_key`, `anthropic_base_url`, `anthropic_version`, `claude_default_model` |
| `openrouter-connect` | `["openrouter.ai:443", "127.0.0.1:*", "localhost:*"]` | `[]` | `openrouter_mode`, `openrouter_api_key`, `openrouter_base_url`, `openrouter_default_model`, `openrouter_embed_model`, `openrouter_site_url`, `openrouter_app_name` |
| `opencode-connect` | `["127.0.0.1:*", "localhost:*"]` | `[]` | `opencode_mode`, `opencode_url`, `opencode_api_key`, `opencode_username`, `opencode_password` |
| `agy-connect` | `["127.0.0.1:*", "localhost:*"]` | `[]` | `agy_mode`, `agy_address`, `agy_csrf_token`, `agy_api_key`, `agy_default_model`, `agy_project_id` |

Self-hosted/custom cloud endpoints (for `opencode-connect`, `agy-connect`, or enterprise gateways for `claude`/`openrouter`/`ollama`) are authorized explicitly at install time via `wasmcp install <wasm> --manifest <manifest> --allow-outbound <host:port>`.

## 3. Mode Resolution, Loopback Detection & Fail-Closed Auth (`AC-3`, `AC-4`)

Each connector implements deterministic helper functions:
- `parse_mode(config_key, default)`: accepts `"local"` or `"cloud"` (case-insensitive, trimmed). Any other non-empty value returns permanent `INVALID_CONFIG` (`retryable: false`).
- `is_loopback_url(url)`: extracts host authority after `http://` or `https://` and returns `true` only for `127.0.0.1`, `localhost`, or `[::1]` / `::1`.
- Default URL resolution & auth matrix:
  - **`ollama-connect`** (`default_mode = "local"`):
    - `local` default: `http://127.0.0.1:11434`; `cloud` default: `https://ollama.com`; overridden by `ollama_base_url`.
    - Auth: `Authorization: Bearer <ollama_api_key>` — optional on loopback, **required (`MISSING_CONFIG`)** on non-loopback/cloud.
  - **`claude-connect`** (`default_mode = "cloud"`):
    - `cloud` default: `https://api.anthropic.com`; `local` default: `http://127.0.0.1:11434`; overridden by `anthropic_base_url`.
    - Auth: `x-api-key: <anthropic_api_key>` — optional on loopback, **required (`MISSING_CONFIG`)** on non-loopback/cloud.
  - **`openrouter-connect`** (`default_mode = "cloud"`):
    - `cloud` default: `https://openrouter.ai/api/v1`; `local` default: `http://127.0.0.1:11434/v1`; overridden by `openrouter_base_url`.
    - Auth: `Authorization: Bearer <openrouter_api_key>` — optional on loopback, **required (`MISSING_CONFIG`)** on non-loopback/cloud.
  - **`opencode-connect`** (`default_mode = "local"`):
    - `local` default: `http://127.0.0.1:4096`; `cloud` requires explicit `opencode_url` (`MISSING_CONFIG` if omitted); overridden by `opencode_url`.
    - Auth: `Authorization: Bearer <opencode_api_key>` (preferred if set) or `Authorization: Basic <base64(user:pass)>` (if `opencode_password` set). Optional on loopback, **required (`MISSING_CONFIG`)** on non-loopback/cloud.
  - **`agy-connect`** (`default_mode = "local"`):
    - `agy_address` required (`MISSING_CONFIG` if omitted). Bare `host:port` defaults to `http://` in `local` mode and `https://` in `cloud` mode; explicit `http://` or `https://` is preserved.
    - Auth: sends `x-antigravity-csrf-token` when `agy_csrf_token` is set and/or `Authorization: Bearer <agy_api_key>` when `agy_api_key` is set. Requires at least one of `agy_csrf_token` or `agy_api_key` (`MISSING_CONFIG` when both are absent).

## 4. Defense-in-Depth Secret Scrubbing (`AC-5`)

All 5 connectors apply `scrub_secrets(&text, &[...])` before returning any `OPENROUTER_HTTP_ERROR` / `*_HTTP_ERROR` or `*_UPSTREAM_*` error message so guest errors never echo raw API keys, CSRF tokens, passwords, or Base64 Basic auth credentials back to callers, complementing host `Redactor` scrubbing in `wasmcp-telemetry`.

## 5. Documentation & Verification (`AC-6`)

- Update all 5 `components/*-connect/README.md` files with explicit **Local Mode**, **Cloud Mode**, and **Self-Hosted Remote (`wasmcp install --allow-outbound`)** configuration examples.
- Add `crates/wasmcp-mcp/tests/connectors_cloud_local_e2e_test.rs` linking every test to `connectors-cloud-local AC-1`..`AC-6` using `#[test]` + `block_on`.
- Update `crates/wasmcp-mcp/tests/openrouter_connect_e2e_test.rs` AC-1 assertion to reflect dual-mode manifest (`["openrouter.ai:443", "127.0.0.1:*", "localhost:*"]`, `required_keys = []`).
- Verify `cargo fmt`, `cargo clippy` (workspace + all 5 `wasm32-wasip2` components), `sdd lint`, `sdd gate pre-merge`, and `cargo test --workspace`.
