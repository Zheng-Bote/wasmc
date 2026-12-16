---
feature: local-approval-ipc
status: archived
archive-after:
release: v0.4.0
---

# Plan — Local Approval Channel (Unix Socket) and `wasmcp approvals` CLI

## Tasks

- [x] AC-3, AC-6 Typed decisions in `ApprovalStore` (`decide`, `ApprovalErrorKind`); tests.
- [x] AC-1, AC-2, AC-4 `approval_ipc` endpoint: run dir, stale cleanup, bind, peer check, drop cleanup; tests.
- [x] AC-3 Protocol v1 `handle_line` with error codes, limits and timeout; tests.
- [x] AC-5 Client fan-out and `wasmcp approvals list|confirm|reject`; tests.
- [x] AC-6 Separation test (MCP cannot reach approvals).
- [x] AC-7 ADR 0009 (owner acceptance), requirements, arc42, README, CHANGELOG (OpenCode, standing in for Agy); all gates.
