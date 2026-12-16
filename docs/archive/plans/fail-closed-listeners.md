---
feature: fail-closed-listeners
status: archived
archive-after:
release: v0.4.0
---

# Plan — Fail-Closed Network Listeners and Constant-Time Authentication

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [x] AC-5 `constant_time_token_eq` in `wasmcp-policy`; Admin and A2A checks use it; unit tests.
- [x] AC-1, AC-2, AC-4 `exposure.rs` (`check_exposure`, `is_loopback`), `EventType::SecurityInsecureBind`, CLI checks before bind, `--insecure-bind`; unit and CLI smoke tests.
- [x] AC-3 `--mcp-bearer-token`, `StreamableHttpConfig.bearer_token`, MCP Bearer check with session-token header rule; integration tests.
- [x] AC-6 `MAX_REQUEST_BODY_BYTES` and `DefaultBodyLimit` on all three routers; integration tests.
- [x] AC-7 `wasmcp doctor` note; README, CHANGELOG, arc42; all quality and SDD gates.
