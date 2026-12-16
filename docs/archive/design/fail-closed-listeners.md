---
feature: fail-closed-listeners
status: archived
archive-after:
touches:
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-telemetry/**
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Fail-Closed Network Listeners and Constant-Time Authentication

Implements `docs/prd/fail-closed-listeners.md` and ADR 0003 decisions 2, 4, 5 and 6 under constitution Security §1 (deny by default) and requirements §10.2 layer 6 / §10.3. No WIT change, no new dependency.

## 1. Exposure rule (`crates/wasmcp-mcp/src/exposure.rs`, new) — AC-1, AC-2, AC-4

```rust
pub enum ListenerKind { McpHttp, A2a, Admin }

/// Loopback after canonicalizing IPv4-mapped IPv6 (`::ffff:127.0.0.1`).
pub fn is_loopback(ip: IpAddr) -> bool { ip.to_canonical().is_loopback() }

pub enum Exposure { Loopback, Authenticated, InsecureOverride }

pub fn check_exposure(kind: ListenerKind, addr: SocketAddr, authenticated: bool, insecure_bind: bool)
    -> Result<Exposure, String>
```

- Loopback → `Loopback`. Non-loopback with `authenticated` → `Authenticated`. Non-loopback without auth: `insecure_bind` → `InsecureOverride`, else `Err` naming the address and the flag to add (`--mcp-bearer-token` / `--require-session-token` for MCP, `--a2a-bearer-token` for A2A).
- `authenticated` per kind: MCP = `mcp_bearer_token.is_some() || require_session_token`; A2A = `a2a_bearer_token.is_some()`; Admin = always true (token mandatory today).
- Checked in `crates/wasmcp-cli/src/main.rs` **before** `TcpListener::bind`, for every listener, so a refused configuration never opens a socket.
- `InsecureOverride` emits one telemetry event per listener: level `Warn`, new `EventType::SecurityInsecureBind` (`"security.insecure_bind"`, `crates/wasmcp-telemetry`), message naming listener kind and address.

## 2. MCP Bearer token (`crates/wasmcp-mcp/src/http.rs`, CLI) — AC-3

- CLI: `--mcp-bearer-token` (`env = "WASMCP_MCP_BEARER_TOKEN"`), empty/whitespace treated as unset.
- `StreamableHttpConfig` gains `bearer_token: Option<String>` (`Debug` prints `[REDACTED]`, as in `A2aGatewayConfig`).
- `POST /mcp`, `GET /mcp` (SSE) and `DELETE /mcp`: check the Bearer first (after Origin), `401` + JSON-RPC `-32001`-style error body without echoing the token.
- Two-layer model (ADR 0003 decision 3): when a Bearer is configured, the session token must come via `X-Wasmcp-Session-Token`; the `Authorization: Bearer` fallback for session tokens is used only when no static Bearer is configured (same rule as A2A today).
- `/healthz` stays unauthenticated; it returns status, server version, tool count and the read-only flag, never a secret or tool argument (monitoring contract unchanged). The A2A Agent Card (`/.well-known/agent-card.json`) also stays public per the A2A protocol; it lists skills but executes nothing.
- The exposure rule is enforced by `wasmcp serve`. Embedders that call `serve_addr` / `serve_listener` of `wasmcp-mcp` directly must call `check_exposure` themselves.

## 3. Constant-time comparison (`crates/wasmcp-policy/src/secret_eq.rs`, new) — AC-5

```rust
/// Compares two secrets in time independent of their content: both are hashed to
/// fixed-length SHA-256 digests, which are compared with a branch-free XOR fold.
pub fn constant_time_token_eq(provided: &str, expected: &str) -> bool
```

- Uses `wasmcp_runtime::compute_sha256_hex` (already a dependency of `wasmcp-policy`); the XOR fold over the 64 hex bytes runs to the end with no early return. Hashing first removes the length side channel.
- Used by `check_admin_bearer` (`admin.rs`), `check_bearer_auth` (`a2a.rs`) and the new MCP check. Session tokens are already looked up by SHA-256 digest in `SessionStore`; unchanged.

## 4. Request body limit — AC-6

- `pub const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;` in `crates/wasmcp-mcp/src/lib.rs`.
- Each `router()` (MCP HTTP, A2A, Admin) adds `.layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))`; the `Bytes` / `Json` extractors then answer `413 Payload Too Large` before any parsing.

## 5. Doctor, README, docs — AC-7

- `wasmcp doctor` prints `network: listeners default to loopback; non-loopback binds require authentication (ADR 0003); TLS is not built in — terminate TLS at a reverse proxy`.
- README "Security" / serve flags: new flags, fail-closed rule, reverse proxy. CHANGELOG `### Security` (BREAKING: unauthenticated non-loopback binds now fail; migrate with a token or `--insecure-bind`). arc42 §11 listener gap removed (native TLS kept as a separate open gap), §10 quality scenario added.

## Security & Testing Strategy

- AC-1/AC-2/AC-4: unit tests for `check_exposure` over `127.0.0.1`, `127.1.2.3`, `::1`, `::ffff:127.0.0.1` (loopback), `0.0.0.0`, `::`, `192.0.2.10` (non-loopback), with/without auth and `--insecure-bind`; CLI smoke tests: `serve --transport http --host 0.0.0.0 --port 0` exits non-zero with the flag name and opens no socket; same with `--insecure-bind` starts and the stderr telemetry contains `security.insecure_bind` (kill after startup line).
- AC-3: HTTP integration tests (`crates/wasmcp-mcp/tests/`): no header / wrong token / correct token on `POST /mcp`; Bearer + session token via `X-Wasmcp-Session-Token`; token absent from responses and telemetry.
- AC-5: unit tests for equal, different, prefix, empty and different-length inputs; existing Admin and A2A auth tests stay green.
- AC-6: `POST` with `MAX_REQUEST_BODY_BYTES + 1` bytes gets `413` on each of the three listeners; a body just under the limit is parsed normally.
- Gates (AC-7): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`, `dev-gate --pr`.
