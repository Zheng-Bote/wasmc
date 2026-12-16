---
feature: workspace-config-review-followups
status: archived
archive-after:
release: v0.4.0
---

# Plan — Review Follow-ups for `.wasmcp.toml` and `opencode-connect` v2

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [x] AC-2, AC-4, AC-5 Static checks, strict schema and filtering in `wasmcp-policy` / `wasmcp-runtime`; unit tests.
- [x] AC-1 `load_installed_manifests`, `validate_workspace` before discovery in `new_async`; integration test.
- [x] AC-3 `wasmcp validate .wasmcp.toml` against installed manifests; CLI smoke test.
- [x] AC-6 `opencode-connect` comment; OpenAPI digests in `docs/design/opencode-connect-v2.md`.
- [x] AC-7 arc42 gap list, CHANGELOG; all quality and SDD gates.
