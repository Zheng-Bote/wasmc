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

# PRD — Fail-Closed Network Listeners and Constant-Time Authentication

## Problem

`wasmcp serve` exposes up to three network listeners besides STDIO: MCP Streamable HTTP (`--transport http`), the A2A gateway (`--a2a-port`) and the Admin API (`--admin-port`). Only the Admin API requires a Bearer token. `--host 0.0.0.0` (or `--a2a-host 0.0.0.0`) starts a network-reachable `tools/call` endpoint without any client authentication and without a warning, which bypasses every sandbox guarantee because the caller picks the tool and its arguments. Bearer tokens are compared with `==` (not constant-time), and no listener sets an explicit request body limit. ADR 0003 (accepted) decides the fix; requirements §10.2 layer 6 and §10.3 specify it.

## Goal

No configuration path yields an unauthenticated non-loopback tool-execution endpoint by accident; token checks do not leak timing; every HTTP listener bounds request bodies.

## Scope

- Fail-closed bind rule for MCP HTTP and A2A listeners on non-loopback addresses (Admin already requires a token).
- New `--mcp-bearer-token` (env `WASMCP_MCP_BEARER_TOKEN`) for MCP Streamable HTTP.
- `--insecure-bind` override with a `WARN` telemetry event at startup.
- Constant-time comparison for Admin, A2A and MCP Bearer tokens.
- Explicit request body limit (default 1 MiB, §10.3) on MCP HTTP, A2A and Admin listeners.
- `wasmcp doctor` and README: TLS must be terminated at a reverse proxy for non-loopback deployments.

## Non-Goals

- Native TLS / mTLS (needs a follow-up ADR, ADR 0003 decision 5).
- Frame length caps for bridged peers and bounded in-memory stores (§10.3, later v0.4 step).
- RBAC, tenancy, OAuth.
- New dependencies.

## Acceptance Criteria

- `AC-1`: `wasmcp serve --transport http --host <non-loopback>` refuses to start, with an error naming the flag to add, unless `--mcp-bearer-token` or `--require-session-token` is set. Loopback means `127.0.0.0/8`, `::1` and IPv4-mapped loopback; `0.0.0.0` and `::` are non-loopback.
- `AC-2`: `--a2a-port` with a non-loopback `--a2a-host` refuses to start unless `--a2a-bearer-token` is set.
- `AC-3`: With `--mcp-bearer-token`, every MCP HTTP request without `Authorization: Bearer <token>` or with a wrong token gets `401` and a JSON-RPC error; the token never appears in logs or telemetry.
- `AC-4`: `--insecure-bind` lets AC-1 and AC-2 start without authentication and emits one `WARN` telemetry event per such listener at startup naming the address.
- `AC-5`: Admin, A2A and MCP Bearer tokens are compared in constant time (equal-length SHA-256 digests with a constant-time equality); behavior for correct, wrong, empty and missing tokens is unchanged.
- `AC-6`: MCP HTTP, A2A and Admin listeners reject request bodies above 1 MiB with `413` before parsing.
- `AC-7`: `wasmcp doctor` prints the reverse-proxy TLS note; README, CHANGELOG (BREAKING for unauthenticated non-loopback binds) and the arc42 §11 listener gap are updated; all quality and SDD gates pass.
