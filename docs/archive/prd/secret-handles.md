---
feature: secret-handles
status: archived
archive-after:
touches:
  - wit/**
  - constitution.md
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - components/**
  - docs/adr/0013-tool-abi-0-4-and-strict-secret-handles.md
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - docs/img/**
  - opencode.json
  - .opencode/agents/local_tier-0.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Secret Handles

## Problem

1. Connectors read their API key with `config.get` and build the header themselves. The key lies in guest memory, and a faulty or malicious component can write it into a request body, a URL or its output (ADR 0007).
2. Since `encrypted-secret-store` the keys are encrypted at rest, but every component still receives the plaintext.

## Goal

A component uses a credential without seeing it: it names the key, and the host inserts the value into the outgoing request.

## Scope

- `wasmcp:tool@0.4.0` with `secret-headers` in `interface http` and `is-set` in `interface config`.
- Continued support for `wasmcp:tool@0.3.0`.
- Manifest field `[config] secret_keys`.
- Migration of the five HTTP connectors; all other built-in tool components move to `0.4.0` without functional change.

## Non-Goals

- Binding a secret to a single host of the allowlist.
- Secrets in URLs, query parameters, request bodies or signatures.
- A new version of `wasmcp:agent`; agents have no HTTP access.
- Removal of `wasmcp:tool@0.3.0`.

## Acceptance Criteria

- `AC-1`: The host runs components of `wasmcp:tool@0.3.0` and `wasmcp:tool@0.4.0` with the same limits, permissions, dry-run rules and error handling. A component that exports neither is refused at install with an error that names both versions.
- `AC-2`: The manifest field `[config] secret_keys` is validated: every entry must be declared in `required_keys` or `optional_keys`, must not be in `workspace_overridable_keys`, and must not be a key that never holds a secret (such as `*_mode`).
- `AC-3`: For a `0.4.0` component, `config.get` returns `none` for a secret key and `config.is-set` reports whether it has a non-blank value. `is-set` reports `false` for undeclared keys.
- `AC-4`: For a `0.3.0` tool or an agent component, `config.get` on a secret key returns the value and emits one deprecation `WARN` per key and invocation, with the key name and without the value.
- `AC-5`: `http.send` inserts secret headers as `prefix + value` or as HTTP Basic, only after the allowlist check has passed. An undeclared or unset key, an invalid or connection-related header and a header that the request already contains are refused before anything is sent, with an error that contains no secret.
- `AC-6`: Inserted secrets, including their Basic form, are replaced in response headers, response body and errors before the guest receives them.
- `AC-7`: The five connectors (`agy`, `claude`, `ollama`, `opencode`, `openrouter`) declare their credentials in `secret_keys`, use secret headers only and contain no call that reads a credential. Their requests and their `MISSING_CONFIG` errors stay the same.
- `AC-8`: Requirements, arc42, README, component READMEs and CHANGELOG describe both ABI versions, the migration of a component and the limits of secret handles; all quality and SDD gates pass.
