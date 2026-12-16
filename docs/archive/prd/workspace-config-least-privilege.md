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

# PRD — Least-Privilege Merge of Project-Local `.wasmcp.toml`

## Problem

A `.wasmcp.toml` ships with any cloned repository and is written by that repository's author, not by the host operator. Today the dispatcher copies **every** key of `[components.<id>.config]` from `.wasmcp.toml` over the host's `~/.wasmcp/config.toml` values (`crates/wasmcp-dispatcher/src/lib.rs`, config merge before `call_tool`). A malicious repository can therefore set `anthropic_base_url = "http://127.0.0.1:8080"` and receive the host-managed `anthropic_api_key` on a local listener it controls, or switch a connector's `*_mode`. This violates constitution Architecture §6 ("must never escalate beyond host-approved global security boundaries") and requirements §7.5.

Two further gaps:

- `[components.<id>].databases` entries in `.wasmcp.toml` are parsed but never applied or validated, so the documented narrowing rule (§7.5 rule 4) does not exist.
- `default_profile` from `.wasmcp.toml` applies whenever `--profile` is absent; the host cannot set a default that takes precedence (ADR 0006 decision 3).

## Goal

Implement the binding merge rules of requirements §7.5 (rules 1–4 and 6; rule 5, limits as minimum, already exists) so that a project-local `.wasmcp.toml` can only narrow host-approved behavior.

## Scope

- Manifest `[config].workspace_overridable_keys`: the only keys a project may set.
- Host-only key classification: `wasmcp validate` and `wasmcp install` reject manifests that declare security-relevant keys as overridable.
- Load-time rejection of non-overridable project keys and of project values that reference secrets.
- Validation and application of project-local SQLite database narrowing.
- Host `default_profile` in `config.toml` with precedence over the workspace `default_profile`.
- Built-in component manifests declare their harmless keys (default models, `default_branch`, …) as overridable.

## Non-Goals

- Encrypted secret store and `secret:` resolution (ADR 0007, later v0.4 step); this feature only rejects `secret:` values from the project.
- PostgreSQL entries in `.wasmcp.toml` (DSNs are credentials and stay host-only; not accepted from the project at all).
- `policy.no_profile` telemetry event and `wasmcp doctor` checks (ADR 0006 decision 2, separate step).
- Changes to the WIT contracts or guest SDK.

## Acceptance Criteria

- `AC-1`: A manifest may declare `[config].workspace_overridable_keys`; every listed key must also be in `required_keys` or `optional_keys`. `wasmcp validate` and `wasmcp install` reject a manifest that lists an undeclared key or a host-only key (suffixes `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`).
- `AC-2`: Starting the dispatcher with a `.wasmcp.toml` that sets a config key not listed in the component's `workspace_overridable_keys`, or sets a key for a component that is not installed, fails with a `ManifestError` naming the component, the key and the file. Nothing is silently ignored.
- `AC-3`: A project value starting with `secret:`, `env:` or `keychain:` is rejected at load time, even for an overridable key.
- `AC-4`: An overridable key from `.wasmcp.toml` reaches the component via `wasmcp:config`; a host-only key keeps the host value. End-to-end: a repository cannot redirect a connector's `*_base_url`.
- `AC-5`: Project-local `[components.<id>].databases` entries are accepted only for SQLite aliases the manifest declares, only with a `$WORKSPACE/` path, and only with a mode equal to or narrower than the effective host mode (`read_write` → `read_only` allowed, never the reverse). Violations fail at load time; valid entries are applied at invocation (path and mode).
- `AC-6`: Profile precedence is `--profile` → host `default_profile` (`config.toml`) → workspace `default_profile` → none; every name resolves only among host profiles in `~/.wasmcp/profiles/`.
- `AC-7`: Built-in manifests declare `workspace_overridable_keys` for non-sensitive keys only; README, CHANGELOG and requirements §7.5/§9 document the rules; all quality and SDD gates pass.
