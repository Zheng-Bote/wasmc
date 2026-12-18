---
feature: tools-list-pagination
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-policy/**
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — Read All Pages of tools/list from Other MCP Servers

Implements `docs/prd/tools-list-pagination.md` under ADR 0018. No new dependency, no change to `wit/`.

## 1. Limits — AC-3

`HostLimits` (`crates/wasmcp-policy/src/limits.rs`) gets `max_tool_list_pages` (default 100, range 1 to 10 000) and `max_tools_per_server` (default 1000, range 1 to 100 000). `validate` checks both like the other keys; `[limits]` keeps `deny_unknown_fields`.

## 2. One reader for both connections — AC-1, AC-2, AC-3

A new module `crates/wasmcp-dispatcher/src/tool_pages.rs` holds `ToolPages`, built from `ToolListLimits { max_pages, max_tools, max_bytes }` (`max_bytes` is `max_frame_bytes`, ADR 0018 decision 3). Its method `add(&mut self, response: Value) -> Result<Option<String>, PageError>` takes one `tools/list` response and returns the cursor of the next page, or `None` at the end:

- A JSON-RPC `error` or a missing `result.tools` array is an error, as today.
- `nextCursor` must be a string if present; its value is returned unchanged, also `""`. Any other type is a protocol error. Only a missing `nextCursor` (or `null`) ends the list.
- Every entry of `result.tools` counts towards `max_tools`; the compact JSON length of each response counts towards `max_bytes`; each response counts as one page. A cursor already seen is `PageError::RepeatedCursor`.
- A limit error names the key (`limits.max_tool_list_pages`, `limits.max_tools_per_server` or `limits.max_frame_bytes`) and its value; the caller adds the server. `PageError::limit()` gives key and value for the report (§4). A page beyond `max_pages` is refused before it is read, also with a limit of zero.

The page check comes before the next request: the reader never asks for page `max_pages + 1`. When all pages are in, `into_tools()` hands over the entries in the order of the pages.

## 3. Connections — AC-1, AC-4, AC-5

- **Remote MCP (`remote_mcp.rs`):** `discover` asks for page after page with `tools/list` and `params.cursor`, through `post_modern` (`2026-07-28`) or `post_jsonrpc` (`2025-11-25`), with id `discover-tools` for the first page and `discover-tools-<n>` for page `n` after it. For a modern server, `check_result_type` applies to each page. The existing mapping of `read_tools` then runs once over the entries of all pages, so access levels, `max_access_level`, `x-mcp-header` and rejections apply to every page.
- **Legacy STDIO (`legacy_stdio.rs`):** `read_tools` asks the same way through `send_request` with `self.params(json!({"cursor": c}))`; the mapping runs once over all entries.
- The loop runs inside the existing discovery future, so `discovery_timeout_ms` covers all pages (AC-4).
- Name collisions and profiles act on the catalog, after discovery; they see the tools of all pages without change (AC-5).

## 4. Wiring and telemetry — AC-3

`RemoteMcpClient::with_tool_list_limits` and a `ToolListLimits` argument of `LegacyStdioClient::spawn_and_discover_with_limit` (renamed `spawn_and_discover_with_limits`, which also takes `max_frame_bytes` from it) pass the limits from `HostLimits`. `RemoteMcpClient::with_max_frame_bytes` also sets the byte limit of the tool list, unless `with_tool_list_limits` follows. The module `tool_pages` is private; only `ToolListLimits` is public.

`resource.limit_reached` comes from the structured error, never from the text of the reason, so an error text of the server cannot trigger it:

- **Remote MCP:** the client records the limit it hit (`limit_hit`: `max_frame_bytes` of a response, or a tool-list limit), cleared at the start of each discovery; `lib.rs` emits the event from it when discovery fails. This replaces the earlier search for `max_frame_bytes` in the reason for remote MCP servers; A2A keeps that search (unchanged, ADR 0011).
- **Legacy STDIO:** a tool-list limit is `DiscoveryError::Limit`; `spawn_and_discover_with_limits` emits the event, as the bridge already does for its frame limit.

The server is skipped with the existing discovery warning. A repeated cursor gives only that warning; its reason names the server and the cursor's page.

## 5. Tests — AC-1 to AC-5

- Unit tests of `ToolPages`: several pages, cursor `""`, cursor of another type, repeated cursor, each limit exactly at and one above its value, error response.
- STDIO: a `python3` server in `tools_list_pagination_test.rs` that answers in pages in both protocol versions; a server with a repeated cursor and one with too many pages is skipped, with `resource.limit_reached` naming the server for the limit.
- HTTP: an Axum server in the same file answers in pages in both protocol versions; the cursor arrives unchanged; a tool with an invalid `x-mcp-header` on page two is rejected; `max_access_level` hides a tool on page two.
- A server whose pages arrive slowly is skipped after `discovery_timeout_ms`.
- `HostLimits::validate` refuses 0 and values above the range for both keys.
- Entries without a name and entries dropped by `max_access_level` count towards `max_tools_per_server`; a profile that names a tool on a later page loads; an error text of the server that names a limit gives no `resource.limit_reached`; `with_max_frame_bytes` bounds all pages of the remote client.

## 6. Documentation — AC-6

requirements §10.3 (table and text), arc42 (discovery of other servers), CHANGELOG (Fixed and Added). README only if it lists the `[limits]` keys.
