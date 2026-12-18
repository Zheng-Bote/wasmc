---
feature: mcp-modern-http
status: archived
archive-after:
touches:
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/src/main.rs
  - crates/wasmcp-dispatcher/src/lib.rs
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — MCP 2026-07-28 over Streamable HTTP

Implements `docs/prd/mcp-modern-http.md` and step 3 of ADR 0016. No new dependency, no new ADR.

## 1. Order of checks — AC-3, AC-5

1. `Origin`, Bearer token, scoped session token. At this point only the headers tell the era, so `MCP-Protocol-Version` selects the code of our session error.
2. JSON and JSON-RPC form.
3. Era: modern if the header names a version that `initialize` does not negotiate, if `_meta` contains the protocol version, or if the method is `server/discover`.
4. The id, then the version header: it must occur once and match the body. Then the version and the capabilities in `_meta`.
5. The other headers against the body. They come after the version, because an unsupported version may define other headers.
6. The method.

A failed check ends the request; nothing falls back to legacy handling. Refusals use HTTP 400, an unknown method 404. Every occurrence of the version header counts: if one of them is unreadable or names another than a legacy version, the request is modern and refused. Only repeated legacy versions stay legacy, as before. GET and DELETE act on sessions; with a modern version header they get HTTP 405. Errors that concern the call itself, such as an unknown tool, keep HTTP 200. If the id of a modern message is unknown, the error has no `id`. A modern notification is accepted with 202 and has no effect, because this version defines none over HTTP.

`-31000` (resource limit) is not used yet: the only full store that answered with `-32000` is the session map, and modern requests do not use it.

## 2. Headers — AC-2, AC-4

`crates/wasmcp-mcp/src/mirror.rs` compares headers and body. A repeated header is refused, because a proxy could read another occurrence than we do. Values of the form `=?base64?…?=` are decoded strictly: padding is required and left-over bits must be zero. The decoder is about 30 lines of our own code, because the workspace has no Base64 dependency and ADR 0016 allows no new one.

`Mcp-Param-*` headers follow chains of `properties` in the input schema. Integers are compared exactly (`42.0` equals `42`), without `f64`, which would round other values. Spellings such as `+42` or `042` are refused, because a proxy may compare the text. An empty or otherwise invalid annotation has no header and is skipped. A header for an argument that is not in the body is refused as well. A tool that the client cannot see is answered like before, without a look at these headers; an error would reveal its schema. Our own components use no `x-mcp-header`; remote MCP servers can bring it in through their schemas.

## 3. Session — AC-1, AC-5

A modern request never creates, reads or returns an MCP session. The `session_id` of a call is the session of the scoped token, otherwise `_meta.session_id`, otherwise none. A foreign `_meta.session_id` is refused for `tools/call`, the only method that uses it. Without a session, the `memory` tools use their namespace `default`, which such clients then share; a client that needs its own passes `session_id`.

## 4. Results and cancellation — AC-6, AC-7

Both eras share the code for calls. Modern results go through the functions of step 2. The disconnect guard of step 1 covers both eras, and `notifications/cancelled` has no effect for modern requests.

## 5. Verification with real clients

On 2026-12-17, Claude Code 2.1.351 and OpenCode 2.6.0 connected through a logging proxy. Against a build of this branch, both sent `server/discover`, `tools/list` and one `tools/call` with `2026-07-28` and all required headers, and no `initialize`. Against 0.5.1, both fell back to `initialize` after `-32601`.

## 6. Documentation — AC-8

Requirements §7.1, arc42, README and the changelog.
