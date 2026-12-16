---
feature: hitl-two-sided-decisions
status: archived
archive-after:
release: v0.4.0
---

# Plan — Two-Sided HITL Decisions and Fail-Closed Approval Challenges

## Tasks

- [x] AC-1 Fail-closed `issue` (CSPRNG, lock), 256-bit nonce, injectable nonce source; tests.
- [x] AC-2, AC-3 States, `reject`, expiry outcome, telemetry events; tests.
- [x] AC-4 `list`, Admin API `GET /approvals` and `POST /approvals/{id}/reject`; tests.
- [x] AC-5 Separation test for MCP/A2A.
- [x] AC-6 ADR 0008 (accepted), requirements, arc42, README, CHANGELOG; all gates.
