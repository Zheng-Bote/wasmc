---
feature: encrypted-secret-store
status: archived
archive-after:
touches:
  - crates/wasmcp-secrets/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - crates/wasmcp-runtime/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-mcp/tests/**
  - Cargo.toml
  - Cargo.lock
  - docs/adr/0012-hidden-terminal-input.md
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Encrypted Host Secret Store

## Problem

1. API keys, tokens and DSNs are stored in plaintext in `~/.wasmcp/config.toml`. Every process of the same user, every backup and every dotfile sync can read them (ADR 0007).
2. `Redactor` derives `Debug` and would print every registered secret if it were ever formatted. `HostConfigFile` does the same for component config values.
3. Token comparison uses a hand-written constant-time loop instead of the `subtle` crate that ADR 0007 decision 3 requires.

## Goal

Operators keep secrets encrypted at rest and reference them by name in `config.toml`. A reference that cannot be resolved stops the start and is never passed on as text.

## Scope

- New host-only crate `wasmcp-secrets`: encrypted container, master key, store file.
- CLI `wasmcp secrets init | set | rm | list`.
- `secret:<name>` in `config.toml` for component config, `bearer_token` and `[legacy_stdio.<name>.secrets]`.
- Redaction and memory hygiene for resolved values; `subtle` for token comparison.

## Non-Goals

- Secret handles, the manifest field `secret_keys` and WIT `0.4.0` (ADR 0007 decision 4): they follow as a separate feature. Until then a component still receives the resolved value through `wasmcp:config`.
- OS keychain integration, changing the master key, and automatic migration of existing plaintext values.
- References in command line options and environment variables.

## Acceptance Criteria

- `AC-1`: The store is a `WCFG` container with AES-256-GCM and the header as authenticated data. A changed byte, a wrong key, an unknown version or key derivation and a truncated file are each refused with an error that contains no secret. Passphrases are derived with Argon2id (19 MiB, 2 iterations, 1 lane) and a random salt; every write uses a new nonce.
- `AC-2`: The master key comes from `WASMCP_SECRETS_KEY`, then the key file, then an interactive passphrase. A source that is present but unusable is an error, not a reason to try the next one. A key file accessible to group or others, or a symlink, is refused. Without a terminal nothing is prompted.
- `AC-3`: `wasmcp secrets init`, `set`, `rm` and `list` work. Values are never accepted as arguments and never printed; `list` shows names only; `init` never overwrites an existing store or key file. Files are created with mode `0600` and replaced atomically, and parallel writers lose no entry.
- `AC-4`: `secret:<name>` resolves for component config (except keys that never hold a secret, such as `*_mode`), remote MCP and A2A bearer tokens and legacy STDIO secrets. An unknown name, a missing or locked store, or a reference in any other field stops the start with an error that names the field. A configuration without references needs no store and no key.
- `AC-5`: An unresolved reference never reaches a component, a remote server or a child process, also when the dispatcher is built without the CLI. A legacy bridge cannot inherit `WASMCP_SECRETS_KEY`.
- `AC-6`: Every resolved value is redacted in telemetry and errors. `Debug` output of the redactor, the host config and key material shows no secret.
- `AC-7`: Every bearer token comparison uses `subtle`. Session tokens are looked up by their SHA-256 hash, and an `approval_id` is not a credential, so neither is compared as a secret.
- `AC-8`: `wasmcp doctor` checks the permissions of the store and key file and reports unresolvable references by name. Requirements, arc42, README and CHANGELOG describe the store, its limits and the migration; all quality and SDD gates pass.
