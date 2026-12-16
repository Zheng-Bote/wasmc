---
feature: encrypted-secret-store
status: archived
archive-after:
release: v0.4.0
---

# Plan — Encrypted Host Secret Store

## Tasks

- [x] AC-1 Crate `wasmcp-secrets`: container, payload and errors with tests.
- [x] AC-2 Master key sources.
- [x] AC-3 `wasmcp secrets` commands, atomic and locked writes.
- [x] AC-4 Resolution of `secret:<name>` at startup.
- [x] AC-5 Refusal of unresolved references in the dispatcher and of the key in `inherit_env`.
- [x] AC-6 `Zeroizing` values, redacted `Debug`, seeded telemetry sink.
- [x] AC-7 `subtle` in `constant_time_token_eq`.
- [x] AC-8 `doctor`, documentation (Agy), all quality and SDD gates.
