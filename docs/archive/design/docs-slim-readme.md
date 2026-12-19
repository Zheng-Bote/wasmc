---
feature: docs-slim-readme
status: archived
archive-after:
touches:
  - README.md
  - CONTRIBUTING.md
  - docs/README.md
  - docs/docs.json
  - docs/adr/README.md
  - docs/explanation/**
  - docs/roadmap.md
  - docs/reference/config-workspace.md
  - crates/wasmcp-cli/tests/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - crates/wasmcp-runtime/tests/**
release: v0.7.0
---

# Tech Spec — Slim README and Move Its Content

Implements `docs/prd/docs-slim-readme.md`. Documentation and test paths only: no production code, no new dependency, no WIT change, no ADR needed. The four crates are touched only in their `tests/` directories.

## 1. Where the README content goes

README.md keeps only the landing items of AC-1. The rest moves as follows (AC-2); links and the index pages are updated (AC-3):

| README content | New place |
| :--- | :--- |
| Security & Defense-in-Depth, risk classes, dry runs and HITL, local approvals, secret store and secret handles, signing, listeners | `docs/explanation/security-model.md` |
| Component model, operator-configured programs, access levels of other servers, `.wasmcp.toml` trust model, host resource limits, built-in components | `docs/explanation/component-model.md` |
| Per-component `workspace_overridable_keys` table | `docs/reference/config-workspace.md` |
| Target platforms, CI, workspace layout, development and verification, SDD governance | `CONTRIBUTING.md` |
| ADR list | `docs/adr/README.md` |
| Roadmap | `docs/roadmap.md` |
| Quick start, CLI reference, configuration snippets | `docs/tutorial/`, `docs/how-to/`, `docs/reference/` (parts 2 and 3) |

## 2. Documentation tests

`crates/wasmcp-mcp/tests/docs_layout_test.rs` checks the README length and links (AC-1), that each new page and every ADR file in the index exist (AC-2), and that docs/README.md and docs/docs.json list the new pages (AC-3).

For AC-4 each test keeps its asserted strings; only the file it reads changes:

| Test | File read instead of README.md |
| :--- | :--- |
| `test_docs_describe_access_levels`, `test_docs_describe_host_resource_bounds`, `test_docs_describe_no_profile_notice`, `test_docs_describe_programs`, `test_docs_describe_the_rule` | `docs/explanation/component-model.md` |
| `test_docs_describe_host_enforced_dry_runs`, `test_docs_describe_local_channel`, `test_docs_describe_secret_handles`, `test_docs_describe_signature_v2`, `test_docs_document_every_risk_class` (renamed from `test_readme_documents_every_risk_class`) | `docs/explanation/security-model.md` |
| `test_docs_describe_modern_clients`, `test_docs_describe_modern_stdio` | `docs/roadmap.md` |

Two tests keep reading README.md because their content stays on the landing page: `release_consistency_test.rs` (the release status note) and `test_docs_describe_modern_http` in `modern_http_test.rs` (the "Why" bullet on Streamable HTTP `2026-07-28` and `2025-11-25`). Negative checks that guarded old README text against stale component descriptions (`agy_connect_e2e_test.rs`, `git_component_e2e_test.rs`) now guard `docs/explanation/component-model.md`, which took over the component summary.

`docs/docs.json` lists only pages under `docs/`; `CONTRIBUTING.md` is listed in `docs/README.md` (AC-3).
