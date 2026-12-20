---
feature: manifest-strictness
status: archived
archive-after:
touches:
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/tests/**
  - components/**
  - docs/**
  - CHANGELOG.md
release: v0.8.0
---

# Tech Spec — Component Manifests Refuse Unknown Keys

Implements `docs/prd/manifest-strictness.md` under ADR 0019. No new dependency, no WIT change.

## 1. Strict structs (AC-1, AC-2)

In `crates/wasmcp-runtime/src/manifest.rs`, add `#[serde(deny_unknown_fields)]` to every struct a manifest deserializes into that does not have it yet:

| Struct | Table |
| :--- | :--- |
| `ComponentManifest` | top level |
| `Permissions` | `[permissions]` |
| `FilesystemPermissions` | `[permissions.filesystem]` |
| `NetworkPermissions` | `[permissions.network]` |
| `SqlitePermissions` | `[permissions.sqlite]` |
| `PostgresPermissions` | `[permissions.postgres]` |
| `PostgresDatabasePermission` | `[[permissions.postgres.databases]]` |
| `StatePermissions` | `[permissions.state]` |
| `ProcessPermissions` | `[permissions.process]` |
| `Limits` | `[limits]` |
| `ConfigSpec` | `[config]` |
| `ToolOverride` | `[tool_overrides.<tool>]` |

`SqliteDatabasePermission` and the program structs in `program.rs` keep their attribute. No struct uses `#[serde(flatten)]`, so `deny_unknown_fields` is safe. Serialization is unchanged: the install-time override path (`--allow-outbound`, `--db-mode`) writes the manifest from the struct, so it only contains known keys.

`ComponentManifest::parse_toml` stays the one parse function. `wasmcp install` (`Registry::install_with_options`), `wasmcp validate` and `wasmcp sign` already call it, so they refuse unknown keys with the serde message (`unknown field `x`, expected one of ...`), which names the key and the line.

## 2. Error at load (AC-2)

`Registry::read_verified_manifest` (`crates/wasmcp-runtime/src/registry.rs`) parses the stored manifest after the digest check. Wrap a parse error there:

`invalid stored manifest of component `<id>` (`<path>`): <serde message>; reinstall the component with a corrected manifest or run `wasmcp remove <id>``

as `RuntimeError::Manifest`. Every load path (`load_verified_manifest`, `verify_component`, the dispatcher's catalog build and `load_installed_manifests`, `wasmcp doctor`) goes through this function, so the error reaches `serve`, `call`, `list` and `doctor` unchanged. `Registry::remove` does not parse the manifest and needs no change.

## 3. Tests

Unit tests in `manifest.rs` (AC-1):
- one test per table of §1: a valid manifest with one extra key in that table is refused, and the error contains the key name;
- the two examples from the issue: `outboud` under `[permissions.network]`, `secret_key` under `[config]`.

Registry / CLI tests (AC-1, AC-2):
- `wasmcp validate` and `wasmcp sign` on a manifest with an unknown key exit non-zero and name the key; `sign --in-place` leaves the file unchanged;
- `Registry::install` with such a manifest fails and leaves `registry.lock` without the component;
- a component installed from a valid manifest whose stored manifest is then replaced by one with an unknown key **and** a matching `manifest_sha256` in `registry.lock` (so the digest check passes): `load_verified_manifest` fails with the message of §2 naming the component and the key; `wasmcp list` (or `doctor`) exits non-zero with that message; `Registry::remove` succeeds afterwards.

Built-in manifests (AC-3):
- a test that parses every `components/*/manifest.toml` with `ComponentManifest::parse_toml` and runs `validate_outbound`.

Documentation (AC-4):
- extend the documentation test in `crates/wasmcp-mcp/tests/` (as for #142): CHANGELOG.md, docs/how-to/upgrade.md, docs/how-to/troubleshoot.md and docs/reference/cli.md mention that component manifests refuse unknown keys; the CHANGELOG entry is marked Breaking. Start it `#[ignore]` until the docs are written.

## 4. Documentation (AC-4)

- CHANGELOG under Unreleased, Breaking: unknown keys in component manifests are refused at install, `validate`, `sign` and when an installed component is loaded; how to fix (correct, re-sign, reinstall, or remove).
- docs/how-to/upgrade.md: run `wasmcp doctor` after the upgrade; reinstall or remove components it names.
- docs/how-to/troubleshoot.md: a row for `invalid stored manifest of component ...` and for `unknown field` from `install`/`validate`/`sign`.
- docs/reference/cli.md: `install`, `validate`, `sign` refuse unknown manifest keys.
- docs/requirements.md §9.1: every table refuses unknown keys (ADR 0019).
- docs/arc42.md and docs/explanation/component-model.md: one sentence each, next to the existing strictness statements.
