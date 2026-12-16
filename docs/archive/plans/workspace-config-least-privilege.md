---
feature: workspace-config-least-privilege
status: archived
archive-after:
release: v0.4.0
---

# Plan — Least-Privilege Merge of Project-Local `.wasmcp.toml`

Ordered implementation steps. Each task names the acceptance criteria it fulfills.

## Tasks

- [x] AC-1 `ConfigSpec.workspace_overridable_keys`, `is_host_only_config_key`, manifest validation; unit tests.
- [x] AC-2, AC-3, AC-5 `WorkspaceConfig::validate_against_manifests`; unit tests per rule.
- [x] AC-2, AC-4, AC-5 Dispatcher: validate at construction, defensive merge, `ExecutionRequest.sqlite_overrides`; runtime applies overrides; integration tests.
- [x] AC-6 `HostConfigFile.default_profile` and CLI precedence; test.
- [x] AC-7 Built-in manifests; requirements §7.5/§9 wording check; README, CHANGELOG; all quality and SDD gates.
