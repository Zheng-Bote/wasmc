---
feature: host-resource-bounds
status: archived
archive-after:
release: v0.4.0
---

# Plan — Host Resource Bounds for Stores and Bridged Frames

## Tasks

- [x] AC-6 `HostLimits` (`[limits]`) with defaults and validation, `resource.limit_reached` telemetry event, and request-body regression tests.
- [x] AC-1 `ApprovalStore`: entry limit, `ResourceLimit` policy error, `sweep()`; tests.
- [x] AC-2 `SessionStore` limit and sweep; MCP HTTP session limit, idle expiry and sweep; tests.
- [x] AC-3 A2A gateway task limit and retention; `A2aTaskTracker` limit, retention and pre-send check; tests.
- [x] AC-4 `ShadowRecorder` ring buffer; test.
- [x] AC-5 Bounded frame reader; legacy STDIO, remote MCP, A2A client and the host STDIO transport; tests.
- [x] AC-1..AC-3 Periodic sweeper in `wasmcp serve`.
- [x] AC-7 ADR 0011 (owner acceptance), requirements §10.3, arc42, README, CHANGELOG; all gates.
