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

# PRD — Component Manifests Refuse Unknown Keys

## Problem

Component manifests (`manifest.toml`) ignore unknown keys in most tables: the top level, `[permissions]`, `[permissions.filesystem]`, `[permissions.network]`, `[permissions.sqlite]`, `[permissions.postgres]` and its database entries, `[permissions.state]`, `[permissions.process]`, `[limits]`, `[config]` and `[tool_overrides.<tool>]`. A typo is dropped without a warning. Under `[config]` (`secret_key` instead of `secret_keys`) it lets the component read a credential in plain text; under `[tool_overrides.<tool>]` it loses a tightening; under `[limits]` the default limit applies. Issue #150.

## Goal

Every table of a component manifest refuses keys it does not know, with an error that names the key, wherever a manifest is read (ADR 0019).

## Non-goals

- No new manifest keys, no change to `wit/`, the tool ABI, the manifest digest or the signature format.
- The handling of invalid `permissions.network.outbound` values at load does not change.
- `registry.lock` is not in scope.

## Acceptance criteria

- **AC-1:** An unknown key in any table of a component manifest is refused by `wasmcp install`, `wasmcp validate` and `wasmcp sign` with an error that names the key; nothing is installed or signed.
- **AC-2:** A stored manifest of an installed component with an unknown key stops `wasmcp serve`, `call`, `list` and `doctor` with an error that names the component, the key and the remedy (reinstall with a corrected manifest, or `wasmcp remove`); `wasmcp remove` of that component still works.
- **AC-3:** All built-in component manifests under `components/` and all manifests used by tests parse unchanged.
- **AC-4:** CHANGELOG (Breaking), docs/how-to/upgrade.md, docs/how-to/troubleshoot.md, docs/reference/cli.md and docs/requirements.md §9.1 describe the new behaviour.
