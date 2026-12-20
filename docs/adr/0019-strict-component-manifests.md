---
status: accepted
date: 2026-12-20
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0005-artifact-integrity-and-signing.md
  - docs/adr/0007-encrypted-host-secret-store-and-secret-handles.md
  - docs/adr/0013-tool-abi-0-4-and-strict-secret-handles.md
  - docs/adr/0014-operator-configured-programs.md
---

# ADR 0019 — Component Manifests Refuse Unknown Keys, Also When Loaded

## Context

A component manifest (`manifest.toml`) declares what a component may do: permissions, limits, config and secret keys, and tightening-only tool overrides. Most of its tables ignore keys they do not know. Only the SQLite database entries and the program sections (ADR 0014) refuse them. Issue #150.

An ignored key is not harmless. A typo in an allowlist only takes a capability away, but a typo in other places weakens protection:

- `secret_key = [...]` instead of `secret_keys` under `[config]`: the key is not a secret handle, so the component reads the credential in plain text (ADR 0007, ADR 0013).
- A misspelled key under `[tool_overrides.<tool>]`, such as `requires_aproval`: the tightening is lost and the tool keeps the weaker setting the component declares.
- A misspelled key under `[limits]`: the default limit applies instead of the intended lower one.

Manifests are read in two places: by `wasmcp install`, `validate` and `sign` from the publisher's file, and on every `serve`, `call`, `list`, `info` and `doctor` from the manifest stored in the registry. Today a parse error of a stored manifest stops these commands, like a digest mismatch (ADR 0005). An invalid `permissions.network.outbound` entry is the one exception: it is checked at install and at invocation, but not at load, so that the other components keep loading.

## Decision

1. **Every table of a component manifest refuses unknown keys**: the top level, `[permissions]` and all its sub-tables, `[limits]`, `[config]` and `[tool_overrides.<tool>]`, in addition to the tables that refuse them already. The error names the key.
2. **This applies at install, `validate` and `sign`, and when a stored manifest is loaded.** A stored manifest with an unknown key stops `serve`, `call`, `list`, `info` and `doctor`, as a stored manifest that cannot be parsed or whose digest does not match stops them today. The error names the component, the manifest file and the key, and says to reinstall the component with a corrected manifest or to remove it. `wasmcp remove` does not read the manifest and keeps working.
3. **The invalid-outbound exception stays as it is.** It is about values, not keys; this ADR does not change it.
4. **The rule is serde `deny_unknown_fields`** on the manifest structs. No new dependency, no second, lenient parse path.

## Consequences

- A typo in a component manifest can no longer change silently what the component may do or how a credential reaches it.
- Breaking for manifests with stray keys. Third-party manifests must be corrected and, if signed, signed again. An operator with such a component installed sees the error after the upgrade and reinstalls or removes the component. The CHANGELOG marks this as Breaking, and the upgrade guide says to run `wasmcp doctor` after the upgrade.
- All built-in component manifests and test fixtures must parse unchanged; tests check this.
- No change to `wit/`, to the tool ABI, to the manifest digest (ADR 0005) or to the signature format.
