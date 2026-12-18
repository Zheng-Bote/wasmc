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

# PRD — Isolated Admin & Session API + Ed25519 Component Signing (`v03-admin-api-and-signing`)

Tracks GitHub Issue #32. Delivers Slice 3 (final feature slice) of the `v0.3` Multi-Agent & A2A roadmap from [`docs/requirements.md`](../../requirements.md) (§7.1, §10.2, §13.2, §17, §22): an isolated **Admin & Session API** enforcing two-layer authentication (Bearer admin key + short-TTL opaque `session_token`s) and **Ed25519 cryptographic component signing & verification**.

## Problem

Production multi-agent deployments of `wasmcp` need two remaining `v0.3` security primitives:

1. **Two-Layer Auth & Isolated Session Management:** Currently MCP Streamable HTTP and A2A Gateway lack an isolated administrative control endpoint (`POST/GET/DELETE /sessions`) for issuing and revoking short-TTL scoped `session_token`s or confirming HITL approvals out-of-band over HTTP.
2. **Cryptographic Component Provenance:** While `registry.lock` pins SHA-256 hashes at install time, operators cannot cryptographically sign component binaries with Ed25519 keys or enforce a trusted-signer policy (`require_signed = true`) preventing installation or loading of unsigned/untrusted WASM components.

## Goal

1. Implement pure-Rust Ed25519 component signing and trusted-key verification (`crates/wasmcp-runtime/src/signing.rs`) integrated into `ComponentManifest`, `LockedComponent`, `Registry::install`, and `Registry::verify_component`, plus CLI `wasmcp keygen` and `wasmcp sign`.
2. Implement `SessionStore` (`crates/wasmcp-policy/src/session.rs`) managing CSPRNG short-TTL opaque `session_token`s with revocation and `SessionError` classification.
3. Implement `AdminServer` (`crates/wasmcp-mcp/src/admin.rs`) on an isolated port (`--admin-port`) with mandatory Bearer auth, `Origin` protection, session CRUD (`POST/GET/DELETE /sessions`), and out-of-band HITL confirmation (`POST /approvals/{id}/confirm`), wired into `StreamableHttpServer` and `A2aGateway` for two-layer session enforcement.

## Users

- **Security Operators & Platform Teams:** Enforce signed-only component supply chains via `trusted_keys.toml`, mint/revoke short-lived agent sessions on an isolated private port, and confirm HITL escalations out-of-band.
- **Multi-Agent Orchestrators & Developers:** Use `wasmcp keygen` / `wasmcp sign` to sign `.wasm` components and authenticate protocol clients with short-TTL `session_token`s.

## Scope

- Root `Cargo.toml` / `Cargo.lock`: add `ed25519-dalek` workspace dependency.
- `crates/wasmcp-runtime`: `src/signing.rs` (`SigningKeyPair`, `TrustedKeyStore`, canonical signing payload `"wasmcp-v1:<id>:<version>:<sha256>"`), optional `signature` / `signer_public_key` on `ComponentManifest` & `LockedComponent`, verification in `Registry::install` & `Registry::verify_component`, and `tests/signing_test.rs`.
- `crates/wasmcp-policy`: `src/session.rs` (`SessionStore`, `IssuedSession`, `SessionSummary`), `PolicyError::Session` (`SessionError`), and `tests/session_test.rs`.
- `crates/wasmcp-mcp`: `src/admin.rs` (`AdminServer`, `AdminConfig`), optional `session_store: Option<Arc<SessionStore>>` two-layer enforcement in `StreamableHttpServer` (`http.rs`) and `A2aGateway` (`a2a.rs`), and `tests/admin_api_test.rs`.
- `crates/wasmcp-cli`: `wasmcp keygen`, `wasmcp sign`, `wasmcp serve --admin-port/--admin-host/--admin-bearer-token/--require-session-token`, and E2E test in `tests/cli_smoke_test.rs`.

## Non-Goals

- External OAuth2/OIDC providers or enterprise multi-tenant RBAC engine (v1.0).
- Remote OCI component distribution / registry federation (v1.0).
- Modifying `wit/` contracts.

## Acceptance Criteria

- **AC-1:** `crates/wasmcp-runtime/src/signing.rs` generates Ed25519 keypairs, signs/verifies canonical `"wasmcp-v1:<id>:<version>:<sha256>"` digests, and `Registry::install` + `Registry::verify_component` enforce valid signatures, reject tampered/forged/swapped signatures with `IntegrityError`, and enforce `trusted_keys.toml` (`require_signed = true` rejecting unsigned or untrusted signers).
- **AC-2:** `SessionStore` in `crates/wasmcp-policy` issues CSPRNG short-TTL opaque `session_token`s, validates active sessions, rejects expired or revoked sessions with `SessionError`, and never leaks raw `session_token` values in `Debug` output or session listings.
- **AC-3:** `AdminServer` (`crates/wasmcp-mcp/src/admin.rs`) enforces mandatory Bearer authentication (`401 Unauthorized`) and DNS-rebinding `Origin` protection (`403 Forbidden`), and serves `POST /sessions`, `GET /sessions`, `DELETE /sessions/{id}`, and `POST /approvals/{approval_id}/confirm`.
- **AC-4:** Two-layer auth integration: `StreamableHttpServer` and `A2aGateway` reject requests with missing, expired, or revoked `session_token`s with `401 Unauthorized` + JSON-RPC `-32002` (`SessionError`) when `SessionStore` enforcement is enabled, and accept valid tokens issued via `AdminServer` while propagating `session_id` into tool calls.
- **AC-5:** CLI supports `wasmcp keygen`, `wasmcp sign --in-place`, signed `wasmcp install` under `require_signed = true`, and `wasmcp serve --transport http --port <p1> --admin-port <p2> --admin-bearer-token <tok> --require-session-token` end-to-end.
- **AC-6:** Full quality and SDD gates (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`) pass with zero errors and zero warnings.
