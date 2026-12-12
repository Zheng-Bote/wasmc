---
status: proposed
date: 2026-12-12
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0002-sandbox-and-capability-isolation.md
---

# ADR 0003 — Network Transports and Authentication

## Context

Since v0.2/v0.3, `wasmcp` exposes three optional network listeners in addition to STDIO: the MCP Streamable HTTP frontend (`--transport http`), the A2A gateway (`--a2a-port`) and the Admin API (`--admin-port`). They were introduced together with new dependencies (`axum`, `reqwest`, `rustls`) without an ADR.

The current behavior is inconsistent:

- The Admin API requires a Bearer token; the MCP HTTP frontend and the A2A gateway do not (session tokens and the A2A Bearer token are optional).
- All listeners default to `127.0.0.1`, but `--host 0.0.0.0` starts an unauthenticated tool-execution endpoint without any warning.
- Tokens are compared with `==`, which is not constant-time.
- There is no native TLS; requirements §10.2 layer 6 asks for "TLS/mTLS everywhere".

A network-reachable `tools/call` endpoint without authentication bypasses every guarantee of the sandbox: the caller chooses the tool and its arguments.

## Decision

1. **Approved transport stack:** `axum` (HTTP/1.1) for all inbound listeners, `reqwest` with `rustls` (`aws_lc_rs`) for outbound host HTTP. No OpenSSL, no HTTP/2 server until a separate ADR.
2. **Fail-closed exposure:** A listener bound to a non-loopback address refuses to start unless client authentication is configured for it:
   - MCP HTTP: `--require-session-token` or the new `--mcp-bearer-token` (env `WASMCP_MCP_BEARER_TOKEN`), analogous to `--a2a-bearer-token`.
   - A2A: `--a2a-bearer-token`.
   - Admin: Bearer token (already mandatory).
   An explicit `--insecure-bind` flag may override this for isolated test networks; it emits a `WARN` telemetry event at startup.
3. **Two-layer auth model (requirements §10.2 layer 6):** a static Bearer key authenticates the client; short-TTL opaque session tokens scope execution context. Session tokens are stored only as SHA-256 hashes (already implemented).
4. **Constant-time comparison:** Bearer and session tokens are compared in constant time (compare SHA-256 digests or use a constant-time equality primitive).
5. **TLS:** Native TLS termination is deferred. Until it exists, non-loopback deployments must terminate TLS at a reverse proxy; README and `wasmcp doctor` state this. Native TLS/mTLS requires a follow-up ADR.
6. **Request bounds:** every listener sets a maximum request body size (requirements §10.3).

## Consequences

- **Positive:** No configuration path yields an unauthenticated remote tool-execution endpoint by accident. RBAC and tenancy (v1.0) can build on a mandatory principal.
- **Negative / Trade-offs:** Breaking change for users who run `--host 0.0.0.0` without auth; they must add a token or `--insecure-bind`. TLS stays an operator responsibility until native support lands.
- **Constitutional Impact:** None. Implements requirements §10.2 layer 6 within Security §1 (deny by default).
