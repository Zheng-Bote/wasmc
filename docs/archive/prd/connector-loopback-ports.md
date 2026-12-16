---
feature: connector-loopback-ports
status: archived
archive-after:
touches:
  - components/*-connect/**
  - components/README.md
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - .github/workflows/ci.yml
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Concrete Loopback Ports in Built-in Connector Manifests

## Problem

1. All five built-in connectors allow `127.0.0.1:*` and `localhost:*`. A compromised connector can therefore reach every local service of the user, not only the one it is made for. Requirements §10.2 reserves loopback wildcards for development manifests.
2. An invalid `permissions.network.outbound` entry (e.g. `*:443`) passes `wasmcp validate`, `wasmcp sign` and `wasmcp install` without `--allow-outbound`. It is refused only when a tool is called.
3. CI does not test Linux `aarch64`, which requirements §22 lists for v0.4.
4. `test_legacy_stdio_stderr_redacted_telemetry` waits a fixed 80 ms for a background task and can fail under load, like the test fixed in #81.

## Goal

Built-in connectors reach only the local port they need by default, invalid allowlists are reported before installation, and CI covers Linux `aarch64`.

## Scope

- Manifests, manifest tests and documentation of the five connectors.
- Allowlist validation in `wasmcp validate`, `wasmcp sign` and every `wasmcp install`.
- A hint to `--allow-outbound` in the egress refusal.
- The CI matrix and the one timing-dependent test.

## Non-Goals

- Removing loopback wildcards from the manifest format: they stay valid for development manifests and for `--allow-outbound`.
- Changing already installed components. They keep their installed manifest until they are reinstalled.
- Refusing to load an installed component with an invalid allowlist: one bad manifest must not stop `wasmcp serve`. Invocation keeps refusing it.

## Acceptance Criteria

- `AC-1`: No built-in connector manifest contains a wildcard port. `ollama-connect`, `claude-connect` and `openrouter-connect` allow loopback port 11434, `opencode-connect` allows 49374, and `agy-connect`, which has no default port, allows no address. Cloud endpoints are unchanged.
- `AC-2`: A connector configured for another local port works after `wasmcp install --allow-outbound <host:port>` and is refused without it; the refusal names the address and `--allow-outbound`.
- `AC-3`: `wasmcp validate`, `wasmcp sign` and `wasmcp install` (with or without `--allow-outbound`) refuse a manifest with an invalid `permissions.network.outbound` entry and name the entry. An installed component with such an entry does not prevent other components from loading.
- `AC-4`: The CI matrix runs the full job on Linux `aarch64`, and `test_legacy_stdio_stderr_redacted_telemetry` waits for the event with a deadline instead of a fixed time.
- `AC-5`: Requirements, arc42, README, connector READMEs and CHANGELOG describe the new defaults and the migration; all quality and SDD gates pass.
