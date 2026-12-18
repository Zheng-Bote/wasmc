---
feature: v03-admin-api-and-signing
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-runtime/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.3.0
---

# Tech Spec — Isolated Admin & Session API + Ed25519 Component Signing (`v03-admin-api-and-signing`)

Implements [`docs/prd/v03-admin-api-and-signing.md`](../prd/v03-admin-api-and-signing.md) for Issue #32. [`constitution.md`](../../../constitution.md) takes strict precedence; unidirectional layering and all existing security invariants remain intact.

## Architecture

```text
  Operator / Control Plane                MCP Client / Peer A2A Agent
   (Bearer admin API key)                  (short-TTL session_token)
             │                                         │
             ▼                                         ▼
  ┌───────────────────────────┐         ┌─────────────────────────────────┐
  │ AdminServer (:9998)       │         │ StreamableHttpServer / A2aGateway│
  │ • POST/GET/DELETE /sessions├────────►│ • Validates session_token       │
  │ • POST /approvals/:id/confirm        │   via shared Arc<SessionStore>  │
  │ • GET /healthz            │         │ • Propagates session_id         │
  └───────────────────────────┘         └────────────────┬────────────────┘
                                                         ▼
                                               crates/wasmcp-dispatcher
                                                         │
                                                         ▼
                                               crates/wasmcp-runtime
                                                 • SHA-256 + Ed25519 signing.rs
                                                 • trusted_keys.toml enforcement
```

## Component Design

### 1. Ed25519 Component Signing & Trusted Keys (`crates/wasmcp-runtime/src/signing.rs`) — AC-1

- Uses pure-Rust `ed25519-dalek` (`2.2`) + `getrandom` CSPRNG (compatible with workspace `unsafe_code = "forbid"`).
- **Canonical Signed Payload:** `format!("wasmcp-v1:{id}:{version}:{sha256}")`. Signing the tuple `(id, version, sha256)` prevents binary tampering, component-ID swapping, and version rollback.
- **`SigningKeyPair`:**
  - `generate()` via `getrandom::fill(&mut [0u8; 32])`
  - `from_secret_hex(&str)` / `secret_key_hex()` (redacted in `Debug`) / `public_key_hex()`
  - `sign_component(id, version, sha256) -> String` (64-byte hex signature)
  - `verify_component_signature(public_key_hex, id, version, sha256, signature_hex) -> Result<(), RuntimeError>` (using `VerifyingKey::verify_strict` to reject malleable/small-order signatures).
- **`TrustedKeyStore` (`<registry>/trusted_keys.toml`):**
  - `require_signed: bool` (defaults to `false` for backwards compatibility).
  - `keys: BTreeMap<String, TrustedKeyEntry>` (`public_key: String` 64-char hex).
  - `TrustedKeyStore::load_optional(registry_root)` loads `<registry>/trusted_keys.toml` if present.
- **Manifest & Registry Integration (`manifest.rs`, `registry.rs`):**
  - Additive optional fields `signature: Option<String>` and `signer_public_key: Option<String>` on `ComponentManifest` and `LockedComponent`.
  - During `Registry::install` and `Registry::verify_component`:
    1. Load `TrustedKeyStore::load_optional(&self.root)`.
    2. If `signature` is present: require `signer_public_key`, verify strict Ed25519 signature over `"wasmcp-v1:{id}:{version}:{sha256}"`, and if `trusted_keys.require_signed || !trusted_keys.keys.is_empty()` verify that `signer_public_key` is listed in `trusted_keys.keys` (otherwise return `RuntimeError::Integrity`).
    3. If `signature` is absent and `trusted_keys.require_signed` is `true`: return `RuntimeError::Integrity("unsigned component rejected by trusted_keys.toml require_signed policy")`.

### 2. Scoped Session Store (`crates/wasmcp-policy/src/session.rs`) — AC-2

- Adds `PolicyError::Session(String)` mapped to standardized category `"SessionError"` (`docs/requirements.md` §13.2).
- **`SessionStore`:**
  - `issue(ttl: Duration, label: Option<String>, agent_profile: Option<String>) -> IssuedSession`: generates 32-byte CSPRNG opaque `session_token` (`wsess_<64hex>`) and public `session_id` (`sid_<16hex>`), stores hashed/indexed entry with `Instant` deadline & epoch timestamps.
  - `validate(&self, token: &str) -> Result<SessionSummary, PolicyError>`: rejects unknown, revoked, or expired tokens with `PolicyError::Session(...)`.
  - `list_active(&self) -> Vec<SessionSummary>`: returns only non-expired, non-revoked summaries (never exposing raw `session_token`).
  - `revoke(&self, id_or_token: &str) -> bool`: immediately revokes matching session by either `session_id` or `session_token`.
  - `Debug` implementations on `SessionStore` and `IssuedSession` redact raw `session_token` values (`"[REDACTED]"`).

### 3. Isolated Admin API & Two-Layer Auth (`crates/wasmcp-mcp/src/admin.rs`, `http.rs`, `a2a.rs`) — AC-3, AC-4

- **`AdminConfig` & `AdminServer` (AC-3):**
  - Requires non-empty `bearer_token: String` (redacted in `Debug`), holds `Arc<SessionStore>`, `Arc<ApprovalStore>`, and `allowed_origins: Vec<String>`.
  - Enforces localhost DNS-rebinding `Origin` guard (`403 Forbidden`) and mandatory `Authorization: Bearer <admin_bearer_token>` (`401 Unauthorized`) on all admin endpoints.
  - Routes:
    - `GET /healthz`: readiness & active session count.
    - `POST /sessions`: body `{ ttl_secs?: u64 (default 300, max 86400), label?: string, agent_profile?: string }` → `201 Created` returning `{ session_id, session_token, label, agent_profile, expires_at_epoch_secs }`.
    - `GET /sessions`: returns `{ sessions: [SessionSummary] }` (strictly omitting raw `session_token`).
    - `DELETE /sessions/{id}`: revokes session by `session_id` or `session_token` → `200 OK` (`{ revoked: true }`) or `404 Not Found`.
    - `POST /approvals/{approval_id}/confirm`: calls `approval_store.confirm(&approval_id)` out-of-band → `200 OK` or `400 Bad Request`.
- **Two-Layer Auth Enforcement on Protocol Frontends (AC-4):**
  - `StreamableHttpConfig` and `A2aGatewayConfig` gain `pub session_store: Option<Arc<SessionStore>>` (default `None`, preserving 100% backwards compatibility).
  - When `Some(store)` is configured, incoming protocol requests (`POST/GET/DELETE /mcp` and `POST /` on A2A) extract a session token from `X-Wasmcp-Session-Token` (or `Authorization: Bearer <token>` when no separate static gateway bearer token is set) and call `store.validate(token)`.
  - Missing, expired, or revoked tokens fail immediately with `401 Unauthorized` and JSON-RPC error `-32002` (`SessionError`).
  - Validated sessions propagate `summary.session_id` into `DispatchRequest.session_id` / A2A `context_id`.

### 4. CLI Commands & Dual/Tri-Port Serving (`crates/wasmcp-cli/src/main.rs`) — AC-5

- `wasmcp keygen --out <dir>`: generates Ed25519 keypair, writes `signing.key` (`0600` permissions on Unix) and `signing.pub`, prints public key hex.
- `wasmcp sign <component.wasm> --manifest <manifest.toml> --key <key_file> [--in-place]`: computes SHA-256 and Ed25519 signature over `"wasmcp-v1:<id>:<version>:<sha256>"`, printing TOML fields or updating `manifest.toml` in place when `--in-place` is set.
- `wasmcp serve`: adds `--admin-port <u16>`, `--admin-host <String>` (default `"127.0.0.1"`), `--admin-bearer-token <String>` (env `WASMCP_ADMIN_BEARER_TOKEN`, required when `--admin-port` is enabled), and `--require-session-token` (wires shared `Arc<SessionStore>` into `StreamableHttpServer` and `A2aGateway`).

## Verification Strategy — AC-6

- `crates/wasmcp-runtime/tests/signing_test.rs`: covers `AC-1` (keygen, canonical signing/verification, tampered binary, swapped component ID/version, `trusted_keys.toml` `require_signed = true` rejecting unsigned/untrusted keys and accepting trusted signed components).
- `crates/wasmcp-policy/tests/session_test.rs`: covers `AC-2` (CSPRNG session issuance, TTL expiry, revocation, `SessionError` category, `Debug` & summary token omission).
- `crates/wasmcp-mcp/tests/admin_api_test.rs`: covers `AC-3` and `AC-4` (`AdminServer` Bearer 401, Origin 403, session CRUD, out-of-band HITL approval confirmation, two-layer auth enforcement on both `StreamableHttpServer` and `A2aGateway` returning `401` + `-32002` on missing/expired/revoked tokens and succeeding with valid tokens).
- `crates/wasmcp-cli/tests/cli_smoke_test.rs`: covers `AC-5` (`wasmcp keygen` → `wasmcp sign --in-place` → `wasmcp install` under `require_signed = true`, plus `wasmcp serve --transport http --port <p1> --admin-port <p2> --admin-bearer-token <tok> --require-session-token` end-to-end).
- Workspace fmt, clippy, test, `sdd lint`, and `sdd gate pre-merge` cover `AC-6`.
