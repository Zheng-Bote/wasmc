---
feature: mcp-modern-stdio
status: archived
archive-after:
touches:
  - crates/wasmcp-mcp/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — MCP 2026-07-28 over STDIO

Implements `docs/prd/mcp-modern-stdio.md` and step 2 of ADR 0016. No new dependency, no new ADR.

## 1. Era and validation — AC-1, AC-2

`crates/wasmcp-mcp/src/modern.rs` holds everything that only the modern era needs; the HTTP server uses it in step 3. A message is modern if `_meta` contains `io.modelcontextprotocol/protocolVersion` or the method is `server/discover`.

`check_request` validates a modern request before it is handled: the id (string or integer), the version, the client capabilities, then the method. Only `server/discover`, `tools/list` and `tools/call` exist in this era; `initialize` and `ping` with modern `_meta` are unknown methods. The version comes before the capabilities, because another version may need other fields. There is no fallback to legacy handling.

`supportedVersions` and the data of `-32022` name only `2026-07-28`: the older versions are reachable only through `initialize`.

## 2. Results — AC-3, AC-4

Both eras share the code for `tools/list` and `tools/call`. `complete` adds `resultType: "complete"` and `serverInfo`; `cacheable` also adds `ttlMs: 0` and `cacheScope: "private"`. Approvals stay out-of-band: the result is the same as before, and unknown parameters such as `inputResponses` are not read.

## 3. Messages without a request — AC-5, AC-6

The specification forbids further messages for a cancelled request, so a modern call sends neither progress nor a result after its cancellation. A legacy call still gets its `CancelledError` result. `tools/list_changed` needs a subscription in the modern era, which we do not offer (`listChanged: false`); it is sent only after a legacy `initialize` on the same connection.

## 4. Verification with real clients

On 2026-12-17, Claude Code 2.1.351 and OpenCode (identifying itself as 2.5.1) connected to a build of this branch through a logging wrapper. Both sent `server/discover`, `tools/list` and one `tools/call` with `2026-07-28` and no `initialize`.

## 5. Documentation — AC-7

Requirements §7.1, arc42, README and the changelog.
