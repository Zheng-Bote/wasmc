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

# PRD — Review Follow-ups for `.wasmcp.toml` Least-Privilege and `opencode-connect` v2

## Problem

The reviews of PR #55 (`workspace-config-least-privilege`) and PR #49 (`opencode-connect-v2`) left non-blocking findings open:

1. `Dispatcher::new_async` spawns `legacy_stdio` subprocesses and runs remote MCP / A2A discovery **before** `.wasmcp.toml` is validated against the installed manifests. A rejected project config therefore still causes process spawns and outbound requests.
2. `wasmcp validate .wasmcp.toml` only parses the file and reports `valid workspace config` for files that the dispatcher later rejects (secret references, non-overridable keys, paths outside `$WORKSPACE/`).
3. `WorkspaceConfig::overridable_config` trusts that `validate_against_manifests` ran; a caller that skips it would forward host-only keys or secret references. Unknown tables (`[legacy_stdio]`, `[remote_mcp]`, `postgres`, typos) are silently ignored instead of rejected.
4. `docs/arc42.md` still lists the implemented `.wasmcp.toml` merge under "Open security and hardening gaps".
5. `components/opencode-connect`: the Base64 form of the Basic credential is scrubbed only guest-side; the host redactor does not know it. Nothing documents this at the place the header is built.
6. The OpenAPI contract fixture's provenance is not verifiable from the repository (no digest of the source document).

## Goal

Close these findings so that a rejected `.wasmcp.toml` has no side effects, the CLI and the dispatcher agree on what is valid, and the `opencode-connect` contract and credential handling are documented for later changes.

## Scope

- Validate `.wasmcp.toml` against installed manifests before any external discovery in `new_async` (and keep the check in the synchronous path).
- Registry-free static checks in `WorkspaceConfig::validate` (host-only keys, secret reference prefixes, `$WORKSPACE/` path syntax); `wasmcp validate .wasmcp.toml` additionally cross-validates against installed manifests when `registry.lock` exists.
- `#[serde(deny_unknown_fields)]` on the `.wasmcp.toml` structs and on `SqliteDatabasePermission`.
- Defense-in-depth filtering in `overridable_config`.
- Code comment in `opencode-connect` where the Basic header is built; SHA-256 digests of the live OpenAPI document and of the fixture in the tech spec of `opencode-connect-v2`.
- arc42 gap list and CHANGELOG.

## Non-Goals

- Fail-closed network listeners (ADR 0003, next v0.4 step).
- A host-side `Basic` regex in the telemetry redactor (no host code logs request headers today).
- Changes to the WIT contracts, manifests of built-in components, or new dependencies.

## Acceptance Criteria

- `AC-1`: When `.wasmcp.toml` fails validation against the installed manifests, `Dispatcher::new_async` returns the error before any `legacy_stdio` process is spawned or any remote MCP / A2A discovery request is sent.
- `AC-2`: `WorkspaceConfig::parse_toml` rejects, without a registry, a config key that is host-only, a value starting with `secret:`, `env:` or `keychain:`, and a database path that does not start with `$WORKSPACE/` or contains `..`, root or prefix components.
- `AC-3`: `wasmcp validate .wasmcp.toml` reports the same violations the dispatcher reports when `registry.lock` exists (non-overridable key, uninstalled component, undeclared alias) and exits non-zero.
- `AC-4`: A `.wasmcp.toml` with an unknown top-level table or key, an unknown key under `[limits]` or `[components.<id>]`, or an unknown field in a database entry is rejected with an error naming the field.
- `AC-5`: `WorkspaceConfig::overridable_config` never returns a host-only key or a secret-referencing value, even if `validate_against_manifests` was not called.
- `AC-6`: `components/opencode-connect` documents at the Basic header construction that only the guest scrubs the Base64 credential; `docs/design/opencode-connect-v2.md` records the SHA-256 of the OpenCode v2.5.1 `/openapi.json` and of the fixture, and states that the fixture is an exact subset of it.
- `AC-7`: The `.wasmcp.toml` example in requirements §9.3 parses under the strict schema; arc42 no longer lists the `.wasmcp.toml` merge as an open gap; CHANGELOG describes the changes; all quality and SDD gates pass.
