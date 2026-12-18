---
feature: mcp-modern-clients
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — MCP 2026-07-28 to Other MCP Servers

Implements `docs/prd/mcp-modern-clients.md` and step 4 of ADR 0016. No new dependency, no new ADR. The shared protocol rules are in `crates/wasmcp-dispatcher/src/modern.rs`.

`rmcp` (ADR 0016, alternatives) is not used: frame limits, redaction, process handling and cancellation are our own code on both connections, and the protocol part that a library would replace is small.

## 1. Detecting the version — AC-1, AC-2, AC-5

The first request is `server/discover` with `2026-07-28`, on both transports, because it has no side effect. The answer decides:

| Answer | Meaning |
|---|---|
| Result whose `supportedVersions` contains `2026-07-28` | modern |
| Result or `-32022` error that names a version up to `2025-11-25`, but not `2026-07-28` | `initialize` |
| No common version, `-32020`, `-32021`, or `-32022` although the error names `2026-07-28` | refused; the server is skipped with the reason |
| Anything else, or no answer | `initialize` |

The version is a property of the server and kept until `wasmcp` ends. If no connection can be made or a response is oversized, discovery ends at once; a connection that closes without an answer counts as no answer. An event stream is read up to the response, because a server may keep it open. A `server/discover` result that is not `complete` is refused.

The detection may take half of `discovery_timeout_ms`, so `initialize` keeps the other half. A silent legacy server therefore starts later than before; a slow modern-only server needs a higher `discovery_timeout_ms`.

Some legacy STDIO servers exit if the first message is not `initialize`. If the connection is lost before the server was found to be modern, the process is started once more and `initialize` is the first message. An oversized frame does not cause a restart (ADR 0011); to notice it, the rest of stdout is read first, for at most 500 ms. A process is killed as soon as its client is dropped, so neither a restart nor a timeout leaves one behind.

## 2. Modern HTTP requests — AC-1, AC-3, AC-4

Headers are built from the same values as the body. `Mcp-Session-Id` is neither sent nor stored. Values with characters other than visible ASCII, space and tab, with outer blanks or that look like `=?base64?…?=` are sent as Base64.

At discovery, the annotations of each tool are read once and checked: a header token, unique without regard to case, on a `string`, `integer` or `boolean` (also combined with `null`), reachable only through `properties`. The data keywords `const`, `enum`, `default` and `examples` are not searched. A tool may have at most 64 annotations; this bounds the work for a schema that we do not trust. A tool that breaks a rule is left out and reported as `remote_tool_rejected`.

Integers are sent in their usual spelling (`42.0` becomes `42`). A value that does not fit its annotation or the range of ±(2^53−1) is refused before anything is sent.

After `-32020` the specification recommends to read the tool list again and to repeat the call. We report the error instead: the catalog is fixed at startup, so that a definition cannot change behind profile, schema check and approval.

## 3. Results and cancellation — AC-6, AC-7

We announce no client capabilities, so a server must not ask for input. If it does, the call fails with `INPUT_REQUIRED_UNSUPPORTED`; an unknown `resultType` is a protocol error. A missing `resultType` counts as `complete`. An HTTP error counts as an answer of the MCP server only if its body is a JSON-RPC error; otherwise it is a transport error and the call may be repeated.

Over HTTP, dropping the request closes the connection, which is the cancellation. Over STDIO, `notifications/cancelled` is sent as before.

## 4. Tests and documentation — AC-8

`crates/wasmcp-dispatcher/tests/modern_clients_test.rs` runs both connections against small servers that record headers and bodies. Requirements, arc42, README and changelog describe the detection.
