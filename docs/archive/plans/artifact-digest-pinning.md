---
feature: artifact-digest-pinning
status: archived
archive-after:
release: v0.4.0
---

# Plan — Pin and Verify the Executed Artifacts on Load

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 `cwasm_sha256` / `manifest_sha256` in `LockedComponent`, `canonical_manifest_sha256`, install pins both; tests.
- [x] AC-3 `verify_component` checks the manifest digest; `verify_cwasm`; tests.
- [x] AC-2, AC-4, AC-5 `LoadedComponent` cache with file identities, recompile + re-pin + `security.artifact_repinned`, migration, `verified_loads`; tests.
- [x] AC-6 `0700` root, `permission_problems`, doctor checks; tests.
- [x] AC-7 requirements §7.4/§11.3, arc42, README, CHANGELOG; all quality and SDD gates.
