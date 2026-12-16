---
feature: strict-connector-urls
status: archived
archive-after:
touches:
  - components/**
  - crates/wasmcp-sdk/**
  - crates/wasmcp-mcp/tests/**
  - docs/arc42.md
  - CHANGELOG.md
release: v0.4.0
---

# PRD — Strict Connector Addresses

## Problem

`ollama-`, `claude-`, `openrouter-` and `opencode-connect` need no credential on a loopback address. Each has its own copy of a lenient check for that. The host parses the URL again by other rules, so the two can disagree: `http://remote.example\@127.0.0.1` counts as loopback, but the request goes to `remote.example`. An address with `?` or `#` moves the path of a tool into the query or fragment. `agy-connect` always needs a credential, but does not check its address either.

The risk is low: only the owner of the host configuration can set the address, and the outbound allowlist still applies.

In addition, all connectors except `opencode-connect` and `omlx-connect` pass on error answers of the server without a limit.

## Goal

One strict check for all connectors, so that connector and host always see the same target.

## Non-Goals

- Forcing `https://` for remote addresses: servers in the local network stay usable.
- Changes to the host, the allowlist or the WIT interfaces.

## Acceptance Criteria

- `AC-1`: `wasmcp-sdk` offers one check for base addresses. It accepts only plain `http://` and `https://` addresses and recognises loopback addresses from the parsed host.
- `AC-2`: All six HTTP connectors use it. An address that fails the check leads to `INVALID_CONFIG` without a request, and the message does not repeat the address.
- `AC-3`: All six HTTP connectors cut error answers of the server to 2048 bytes.
- `AC-4`: The documentation describes the accepted addresses; all quality and SDD gates pass.
