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

# Tech Spec — `opencode-connect` for the OpenCode v2.5 HTTP API

Implements [`docs/prd/opencode-connect-v2.md`](../prd/opencode-connect-v2.md). [`constitution.md`](../../../constitution.md) takes precedence; nothing here weakens it.

## Architecture

No change to `wit/` or host crates. The component keeps `world wasmcp-http-tool` and reaches OpenCode only through the host `wasmcp:http` capability (egress allowlist, no redirects, deadline, size cap, redaction). Credentials stay in host config (`wasmcp:config`).

```text
coordinator agent ─▶ wasmcp (profile, schema, HITL) ─▶ opencode-connect.wasm ─▶ wasmcp:http ─▶ OpenCode v2.5 service (127.0.0.1:49374, Basic auth)
```

Contract source: OpenCode v2.5.1 `GET /openapi.json` (OpenAPI 3.1, "opencode HttpApi"). Operations used:

| Tool | Operation | Request body (v2.5.1) | Access |
|---|---|---|---|
| `opencode_list_sessions` | `GET /api/session` | query `limit`, `search`, `directory` | read_only (AC-6) |
| `opencode_get_session` | `GET /api/session/{id}` | — | read_only |
| `opencode_get_messages` | `GET /api/session/{id}/message` | query `limit`, `order` | read_only (AC-5) |
| `opencode_wait_session` (new) | `POST /api/experimental/session/{id}/wait` | — (204 when idle) | read_only (AC-3) |
| `opencode_list_permissions` (new) | `GET /api/session/{id}/permission` | — | read_only (AC-4) |
| `opencode_create_session` | `POST /api/session` | `title?`, `location{directory}?`, `model{providerID,id}?`, `agent?`, `parentID?`, `id?` | mutating, dry-run (AC-1) |
| `opencode_send_prompt` | `POST /api/session/{id}/prompt` (+ `…/model` if `model` given) | `text`, `delivery?`, `id?` | mutating, dry-run (AC-2) |
| `opencode_set_model` (new) | `POST /api/session/{id}/model` | `model{providerID,id}` | mutating, dry-run (AC-3) |
| `opencode_interrupt_session` | `POST /api/session/{id}/interrupt` | none; query `resume?` | mutating (AC-5) |
| `opencode_reply_permission` (new) | `POST /api/session/{id}/permission/{requestID}/reply` | `decision` (`once`/`always`/`reject`), `message?` | mutating, requires_approval (AC-4) |
| `opencode_delete_session` | `DELETE /api/session/{id}` | — | destructive, requires_approval |

## Interfaces & Manifest

- **Model reference:** input `"provider/model"` (split at the first `/`, both parts non-empty, ≤ 256 chars) → `{ providerID, id }`. Anything else is a permanent `INVALID_MODEL` error.
- **Directory:** must be an absolute path (starts with `/`, or a Windows drive prefix) and ≤ 4096 chars → `location.directory`; otherwise `INVALID_DIRECTORY`.
- **Identifiers:** `session_id`, `request_id`, `parent_id`, and idempotency `id` reuse the existing ASCII validation (`[A-Za-z0-9._-]`, 1–256, not `.`/`..`).
- **Waiting:** `[tool_overrides.opencode_wait_session] timeout_ms = 120000`; the guest passes `timeout-ms` to `wasmcp:http`. A transport timeout maps to retryable `OPENCODE_STILL_RUNNING`; HTTP 204 maps to `{ "idle": true }`.
- **Permission replies:** `requires_approval = true` so the dispatcher's HITL path applies under every profile. `decision` is a closed enum in the input schema.
- **Defaults:** `DEFAULT_LOCAL_OPENCODE_URL = "http://127.0.0.1:49374"`. Manifest version `0.3.0`; egress allowlist unchanged (see PRD non-goals).
- **Interrupt:** sends no body and no `content-type`.

## Security & Testing Strategy

- **Contract test (AC-6):** fixture `crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json` holds the used operations plus all transitively referenced component schemas, extracted from the live server's document. Provenance (checked 2026-12-13 against OpenCode v2.5.1): the live `GET http://127.0.0.1:49374/openapi.json` has SHA-256 `19a8678aa9381ea8d4833e9d1cea05740a693eb0c279abf9043689883782f904`; the fixture has SHA-256 `d9a693213107f663a699853b644f2c313aec8088d1609a9badf94dae187a5579`; all 9 fixture paths and 80 component schemas are equal (as JSON values) to the live document. `test_openapi_fixture_digest_matches_design` pins the fixture digest. The strict mock server validates each request body with `jsonschema` (already a workspace dependency, added as a dev-dependency of `wasmcp-mcp`) and answers 400 on violation, so a contract drift fails the test.
- **E2E (mock):** all 11 tools, Basic auth, dry-run without network, HITL on `opencode_reply_permission`, retryable classification of a wait timeout, secret scrubbing in telemetry.
- **Live (optional):** runs only when `WASMCP_OPENCODE_LIVE_URL` and `WASMCP_OPENCODE_LIVE_PASSWORD` are set; lists sessions against the real service. Skipped otherwise, never in CI.
- Existing connector tests are updated for the new tool counts only.
- **Gates (AC-7):** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, component `wasm32-wasip2` clippy, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`; a test asserts that the built component exports exactly the 11 documented tools with closed input schemas (`additionalProperties: false`).
