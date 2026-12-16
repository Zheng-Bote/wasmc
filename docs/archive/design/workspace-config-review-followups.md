---
feature: workspace-config-review-followups
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/**
  - components/opencode-connect/src/**
  - docs/design/opencode-connect-v2.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Review Follow-ups for `.wasmcp.toml` and `opencode-connect` v2

Implements `docs/prd/workspace-config-review-followups.md` under constitution Architecture §6 and requirements §7.5 / §9.3. No WIT change, no new dependency, no manifest change.

## 1. Validation before discovery (`crates/wasmcp-dispatcher/src/lib.rs`) — AC-1

- New public helper `pub fn load_installed_manifests(registry: &Registry) -> Result<BTreeMap<String, ComponentManifest>, DispatcherError>` reads and parses every installed manifest (the loop body that `build_with_external` uses today).
- New private `fn validate_workspace(cfg: &DispatcherConfig) -> Result<(), DispatcherError>`: if `cfg.workspace_config` is set, load the manifests and call `validate_against_manifests`.
- `new_async` calls `validate_workspace(&cfg)?` as its first statement, before any `JoinSet::spawn`. `build_with_external` keeps its own check (it is also reached from the synchronous `new`), so the rule holds on both paths.

## 2. Static checks (`crates/wasmcp-policy/src/workspace.rs`) — AC-2, AC-5

- Extract `fn check_config_entry(component, key, value)` (host-only key via `wasmcp_runtime::is_host_only_config_key`, secret prefixes) and `fn check_workspace_db_path(component, alias, path)` (`$WORKSPACE/` prefix, at least one normal path component, relative, no `ParentDir` / `RootDir` / `Prefix`).
- `WorkspaceConfig::validate` calls both for every component, so `parse_toml` and `discover` reject them without a registry. `validate_against_manifests` keeps calling them (unchanged error texts naming `.wasmcp.toml`, component and key / alias).
- `overridable_config` additionally filters out keys for which `is_host_only_config_key` is true and values with a secret reference prefix.

## 3. Strict schema — AC-4

`#[serde(deny_unknown_fields)]` on `WorkspaceConfig`, `WorkspaceLimits`, `WorkspaceComponentConfig` and `wasmcp_runtime::SqliteDatabasePermission`. The documented schema (§9.3) and all built-in manifests use only known fields; the change makes `[legacy_stdio]`, `[remote_mcp]`, `postgres` tables and typos fail loudly.

## 4. CLI (`crates/wasmcp-cli/src/main.rs`) — AC-3

`wasmcp validate <path>/.wasmcp.toml`: after `parse_toml`, if `registry.lock` exists, open the registry, load the installed manifests with `wasmcp_dispatcher::load_installed_manifests` (same parsing as the dispatcher, no second copy) and call `validate_against_manifests`. Output: `valid workspace config: <path> (checked against N installed components)` or `(no registry; static checks only)`.

## 5. `opencode-connect` and contract provenance — AC-6

- Comment above the Basic `authorization` header construction: the host `Redactor` is seeded with the raw `opencode_password` only, not with `base64(user:password)`; guest `scrub_secrets` covers both; host-side header logging must add the encoded form to the redactor first.
- `docs/design/opencode-connect-v2.md`, "Contract test": record
  - live document `GET http://127.0.0.1:49374/openapi.json` of OpenCode v2.5.1 (fetched 2026-12-13): SHA-256 `19a8678aa9381ea8d4833e9d1cea05740a693eb0c279abf9043689883782f904`,
  - fixture `opencode-openapi-v2.5.1.json`: SHA-256 `d9a693213107f663a699853b644f2c313aec8088d1609a9badf94dae187a5579`,
  - all 9 fixture paths and 80 component schemas are byte-for-byte equal (as JSON values) to the live document.

## Security & Testing Strategy

- AC-1: integration test in `crates/wasmcp-dispatcher/tests/legacy_stdio_test.rs` with a `legacy_stdio` bridge whose command writes a marker file, plus a rejected `.wasmcp.toml`; assert the error and that the marker file does not exist.
- AC-2, AC-4, AC-5: unit tests in `crates/wasmcp-policy/tests/workspace_review_followups_test.rs` (existing tests in `workspace_least_privilege_test.rs` now propagate parse-time rejections).
- AC-3: CLI smoke test in `crates/wasmcp-cli/tests/cli_smoke_test.rs` with an installed component and a `.wasmcp.toml` setting a non-overridable key.
- Gates (AC-7): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge`, `dev-gate --pr`.
