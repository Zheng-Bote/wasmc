---
feature: workspace-config-least-privilege
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/**
  - docs/arc42.md
  - components/*/manifest.toml
  - docs/requirements.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Least-Privilege Merge of Project-Local `.wasmcp.toml`

Implements `docs/prd/workspace-config-least-privilege.md` under constitution Architecture §6 and requirements §7.5. No WIT change, no new dependency.

## 1. Manifest schema (`crates/wasmcp-runtime/src/manifest.rs`) — AC-1

```toml
[config]
optional_keys = ["ollama_base_url", "ollama_api_key", "ollama_default_model"]
workspace_overridable_keys = ["ollama_default_model"]
```

- `ConfigSpec` gains `#[serde(default)] pub workspace_overridable_keys: Vec<String>` and `fn is_workspace_overridable(&self, key) -> bool`.
- New `pub fn is_host_only_config_key(key: &str) -> bool` in the same module: case-insensitive suffix match against `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`. The list is a `const` slice so tests and docs reference one source.
- `ComponentManifest::validate()` adds two checks, both `RuntimeError::Manifest`:
  1. every overridable key is declared (`is_declared`);
  2. no overridable key is host-only.
  `wasmcp validate` and `Registry::install` already call `validate()`, so both reject such manifests.

## 2. Workspace validation (`crates/wasmcp-policy/src/workspace.rs`) — AC-2, AC-3, AC-5

`WorkspaceConfig` stays a pure parser; validation against installed manifests needs the registry and therefore lives in a new function:

```rust
pub fn validate_against_manifests(
    &self,
    manifests: &BTreeMap<String, ComponentManifest>, // installed, by component id
) -> Result<(), PolicyError>
```

The stored manifests already carry the effective host database modes, because `wasmcp install --db-mode` rewrites the manifest copy in the registry; no separate lookup is needed. Helpers `overridable_config(component_id, &ConfigSpec)` and `sqlite_overrides(component_id)` return the validated values for the invocation path.

Rules, each a `PolicyError::Manifest` whose message names component, key/alias and `.wasmcp.toml`:

- component id not installed → error;
- config key not in `workspace_overridable_keys` → error (also covers host-only keys, which can never be overridable after §1);
- value (trimmed, lowercase prefix) starts with `secret:`, `env:` or `keychain:` → error;
- database alias not in the manifest's `[permissions.sqlite].databases` → error;
- database path not starting with `$WORKSPACE/` → error (the runtime resolver additionally canonicalizes and confines it);
- database mode wider than the effective host mode (`read_write` over `read_only`) → error.

`policy` already depends on `runtime` (layering unchanged).

## 3. Dispatcher (`crates/wasmcp-dispatcher/src/lib.rs`) — AC-2, AC-4, AC-5

- `Dispatcher::new`: if `workspace_config` is `Some`, collect the installed manifests from the registry and call `validate_against_manifests` before building the catalog. Failure aborts construction (load-time error), consistent with other manifest errors.
- Config merge at invocation: only `overridable_config(...)` values are merged over the host config (filtered by the manifest's `workspace_overridable_keys` again as defense in depth; after construction-time validation nothing is ever filtered out).
- `Dispatcher` keeps the manifest `ConfigSpec` per installed component for this filter.
- `wasmcp doctor` runs the same `validate_against_manifests` check and counts a required key as satisfied by `.wasmcp.toml` only if it is overridable.
- New `ExecutionRequest.sqlite_overrides: Vec<SqliteDatabasePermission>` filled from the validated workspace entries of the component (empty otherwise).

## 4. Runtime (`crates/wasmcp-runtime/src/engine.rs`, `sqlite.rs`) — AC-5

- Before `resolve_sqlite_databases`, the engine applies `sqlite_overrides` to a clone of the manifest's SQLite permissions: for a matching alias, replace `path` and set `mode = min(manifest_mode, override_mode)` (`read_only < read_write`). Unknown aliases in overrides are an internal error (`RuntimeError::Manifest`), never a widening.
- The existing resolver keeps confining paths under the canonical `$WORKSPACE`.

## 5. Profile precedence (`crates/wasmcp-dispatcher` `HostConfigFile`, `crates/wasmcp-cli`) — AC-6

- `HostConfigFile` gains `#[serde(default)] pub default_profile: Option<String>`.
- CLI resolution: `--profile` → `host_config.default_profile` → `workspace_config.default_profile` → none. The host config is loaded before the profile is resolved. Lookup stays `ProfileBundle::load_from_dir(<registry>/profiles)`; an unknown name is an error, as today.

## 6. Built-in manifests — AC-7

`workspace_overridable_keys` per component (only non-sensitive keys):

| Component | Overridable |
|---|---|
| claude-connect | `claude_default_model`, `anthropic_version` |
| ollama-connect | `ollama_default_model`, `ollama_embed_model` |
| openrouter-connect | `openrouter_default_model`, `openrouter_embed_model`, `openrouter_app_name` |
| agy-connect | `agy_default_model` |
| git | `default_branch` |
| ref-ts | `greeting_prefix` |
| ref-agent | `agent_persona` |
| opencode-connect, others | none |

Bumping a manifest changes its digest; installed components are re-installed by the user (`wasmcp install`), documented in CHANGELOG.

## 7. Compatibility

Breaking for users whose `.wasmcp.toml` sets non-overridable keys: the server now refuses to start with an explicit message. This is intended (fail closed); CHANGELOG lists it under "Security".

## 8. Tests

- Unit (`wasmcp-runtime`): manifest validation for undeclared and host-only overridable keys; `is_host_only_config_key` table test.
- Unit (`wasmcp-policy`): each rule of §2, valid and invalid.
- Integration (`crates/wasmcp-dispatcher/tests/`): dispatcher construction fails for a hostile `.wasmcp.toml` (`ollama_base_url`, `secret:` value, unknown component); an overridable key reaches a component via `wasmcp:config` while a host-only key keeps the host value (using `ref-ts` `greeting_prefix` or an existing test component); SQLite override narrows `read_write` to `read_only` and a write is refused.
- CLI: profile precedence with host and workspace `default_profile`.
- Each test carries `// workspace-config-least-privilege AC-<n>: …` directly above `#[test]`.
