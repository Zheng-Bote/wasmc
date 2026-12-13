---
feature: artifact-digest-pinning
status: active
archive-after:
---

# Plan — Pin and Verify the Executed Artifacts on Load

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [ ] AC-1 `cwasm_sha256` / `manifest_sha256` in `LockedComponent`, `canonical_manifest_sha256`, install pins both; tests.
- [ ] AC-3 `verify_component` checks the manifest digest; `verify_cwasm`; tests.
- [ ] AC-2, AC-4, AC-5 `LoadedComponent` cache with file identities, recompile + re-pin + `security.artifact_repinned`, migration, `verified_loads`; tests.
- [ ] AC-6 `0700` root, `permission_problems`, doctor checks; tests.
- [ ] AC-7 requirements §7.4/§11.3, arc42, README, CHANGELOG; all quality and SDD gates.
