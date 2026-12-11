---
feature: v03-admin-api-and-signing
status: archived
archive-after:
release: v0.3.0
---

# Plan — Isolated Admin & Session API + Ed25519 Component Signing (`v03-admin-api-and-signing`)

Ordered implementation steps for Issue #32. Each task links to the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 Add `ed25519-dalek` to root `Cargo.toml` / `crates/wasmcp-runtime/Cargo.toml`, implement `crates/wasmcp-runtime/src/signing.rs` (`SigningKeyPair`, `TrustedKeyStore`), extend `ComponentManifest` / `LockedComponent` with optional `signature` & `signer_public_key`, and enforce signature verification in `Registry::install` & `Registry::verify_component`.
- [x] AC-2 Add `PolicyError::Session` (`SessionError`) and implement `crates/wasmcp-policy/src/session.rs` (`SessionStore`, `IssuedSession`, `SessionSummary`).
- [x] AC-3, AC-4 Implement `crates/wasmcp-mcp/src/admin.rs` (`AdminServer`, `AdminConfig`) and integrate optional `SessionStore` two-layer auth enforcement (`401` + JSON-RPC `-32002`) into `StreamableHttpServer` (`http.rs`) and `A2aGateway` (`a2a.rs`).
- [x] AC-5 Add `wasmcp keygen`, `wasmcp sign`, and `wasmcp serve --admin-port/--admin-host/--admin-bearer-token/--require-session-token` to `crates/wasmcp-cli/src/main.rs`.
- [x] AC-1, AC-2, AC-3, AC-4, AC-5, AC-6 Add AC-linked tests (`signing_test.rs`, `session_test.rs`, `admin_api_test.rs`, `cli_smoke_test.rs`), run full fmt/clippy/test/SDD gates, and open PR referencing `Closes #32`.
