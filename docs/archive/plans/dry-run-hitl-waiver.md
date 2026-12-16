---
feature: dry-run-hitl-waiver
status: archived
archive-after:
release: v0.4.0
---

# Plan — Host-Enforced Dry Runs and Mode-Bound Approvals

## Tasks

- [x] AC-1, AC-2 `host_enforces_dry_run` and the new waiver condition in dispatcher step 7; tests.
- [x] AC-3, AC-4 Dry-run capability reduction in the runtime (read-only preopens, no network, read-only databases) and the probe fixture; tests.
- [x] AC-5 `dry_run` in `ApprovalChallenge`, mode-bound verify, `MODE` in `wasmcp approvals list`; tests.
- [x] AC-6 ADR 0010 (owner acceptance), requirements §10.2, arc42, README, CHANGELOG (OpenCode, standing in for Agy); all gates.
