---
feature: connectors-cloud-local
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/**
  - components/README.md
  - components/agy-connect/**
  - components/opencode-connect/**
  - components/claude-connect/**
  - components/ollama-connect/**
  - components/openrouter-connect/**
release: v0.3.1
---

# PRD — Unified Cloud & Local Support for All Built-in Connectors (`connectors-cloud-local`)

Tracks GitHub Issue #39. Upgrades all five built-in HTTP connector components (`agy-connect`, `opencode-connect`, `claude-connect`, `ollama-connect`, `openrouter-connect`) to support both **Local** (loopback daemon / local proxy) and **Cloud / Self-Hosted Remote** deployments seamlessly under `wasmcp`'s deny-by-default security model, and adds explicit, validated `wasmcp install --allow-outbound <host:port>` support.

## Problem

Today, `agy-connect`, `opencode-connect`, and `ollama-connect` ship with loopback-only manifests, while `claude-connect` and `openrouter-connect` ship with cloud-only manifests and mandatory API keys. Users running local Anthropic/OpenAI-compatible proxies (LiteLLM, Ollama `/v1`, LM Studio, vLLM) or cloud/self-hosted remote instances (Ollama Cloud `https://ollama.com`, self-hosted OpenCode or Antigravity servers) cannot switch cleanly between Local and Cloud modes without manually editing manifests or working around missing auth options.

## Goal

Provide uniform **Local + Cloud** capability across all 5 built-in HTTP connectors:
1. Standard `manifest.toml` files permit loopback (`127.0.0.1:*`, `localhost:*`) plus known official cloud endpoints (`ollama.com:443`, `api.anthropic.com:443`, `openrouter.ai:443`), while keeping filesystem, SQLite, state, and process execution disabled.
2. `wasmcp install --allow-outbound <host:port>` (backed by `Registry::install_with_options`) allows operators to authorize explicit self-hosted/custom cloud endpoints at install time using the same strict `parse_outbound_allowlist` validation (rejecting host wildcards and non-loopback port wildcards).
3. Each connector supports `<prefix>_mode = "local" | "cloud"`, explicit URL overrides, flexible authentication (Bearer/API-Key/Basic/CSRF; optional on loopback where applicable, fail-closed required on Cloud/non-loopback targets), and defense-in-depth guest secret scrubbing.

## Users

- **Developers & Local-First Users:** Run `claude-connect`, `openrouter-connect`, `ollama-connect`, `opencode-connect`, and `agy-connect` against local loopback services with minimal config.
- **Cloud & Hybrid Orchestrators:** Switch any connector to `mode = "cloud"` (or a self-hosted HTTPS URL via `--allow-outbound`) with guaranteed fail-closed authentication and zero credential leakage.

## Scope

- `crates/wasmcp-runtime/src/registry.rs`, `crates/wasmcp-runtime/src/lib.rs`: `InstallOptions { extra_outbound }` and `Registry::install_with_options`.
- `crates/wasmcp-cli/src/main.rs`: repeatable `--allow-outbound <HOST:PORT>` option on `wasmcp install`.
- `components/{agy,opencode,claude,ollama,openrouter}-connect/{manifest.toml,src/lib.rs,README.md}`.
- `crates/wasmcp-mcp/tests/connectors_cloud_local_e2e_test.rs` and updated manifest check in `crates/wasmcp-mcp/tests/openrouter_connect_e2e_test.rs`.

## Non-Goals

- Permitting wildcard remote hosts (`*:443`) or non-loopback wildcard ports (`example.com:*`) — prohibited by `constitution.md` Deny-by-Default.
- Changing `wit/wasmcp-tool.wit` or altering any of the 27 exported tool names or schemas.

## Acceptance Criteria

- **AC-1:** `Registry::install_with_options` and `wasmcp install --allow-outbound <host:port>` validate and append explicit outbound allowlist entries to the installed manifest while strictly rejecting host wildcards (`*:443`) and non-loopback port wildcards (`example.com:*`).
- **AC-2:** All 5 connector production manifests declare zero fs/state/process permissions, permit loopback (`127.0.0.1:*`, `localhost:*`), pin known official cloud endpoints (`ollama.com:443`, `api.anthropic.com:443`, `openrouter.ai:443`), and declare `*_mode` + auth keys in `[config]`.
- **AC-3:** All 5 connectors support `<prefix>_mode = "local" | "cloud"` (rejecting invalid mode values with permanent `INVALID_CONFIG`), resolve appropriate default URLs/schemes, and work E2E in Local mode (loopback) with zero API key required for `ollama-connect`, `claude-connect`, `openrouter-connect`, and `opencode-connect`.
- **AC-4:** All 5 connectors enforce fail-closed authentication for Cloud / non-loopback URLs (returning permanent `MISSING_CONFIG` without making outbound HTTP calls when credentials are missing) and support Bearer auth (`agy_api_key`, `opencode_api_key`, `ollama_api_key`, `openrouter_api_key`) as well as existing auth schemes (`x-antigravity-csrf-token`, HTTP Basic, `x-api-key`).
- **AC-5:** All 5 connectors scrub configured credentials (`agy_csrf_token`, `agy_api_key`, `opencode_password`, `opencode_api_key`, `anthropic_api_key`, `ollama_api_key`, `openrouter_api_key`) in guest upstream error handling in addition to host telemetry redaction.
- **AC-6:** All 5 connector `README.md` files document Local, Cloud, and Self-Hosted (`wasmcp install --allow-outbound`) configuration examples; all 5 components compile cleanly to `wasm32-wasip2` with zero Clippy warnings and full quality + SDD gates pass.
