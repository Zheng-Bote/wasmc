---
status: accepted
date: 2026-12-18
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0004-legacy-stdio-bridge-host-process-execution.md
  - docs/adr/0011-host-resource-bounds.md
  - docs/adr/0016-mcp-2026-07-28-dual-era.md
---

# ADR 0018 — Reading All Pages of the Tool List of Other Servers

## Context

MCP lets a server split the answer to `tools/list` into pages. A page carries `nextCursor`; the client sends it back in `params.cursor` to get the next page. This holds for `2025-11-25` and `2026-07-28`.

`wasmcp` reads only the first page from `[remote_mcp.*]` and `[legacy_stdio.*]` servers. Tools on later pages are missing, without an error and without telemetry (issue #119).

Reading all pages lets an untrusted server make the host send requests and keep data without end. ADR 0011 bounds each single frame by `max_frame_bytes`, not a list of many frames. Today one server can therefore hold at most one frame of tool list in memory; with 100 pages it could hold 100.

## Decision

1. **All pages are read at startup.** `wasmcp` follows `nextCursor` until a page has none. The cursor is sent back unchanged; an empty string is a cursor like any other.
2. **Two new limits in `[limits]` (ADR 0011 decision 5 applies: host only, validated, defaults):**

   | Key | Default | Range |
   |---|---|---|
   | `max_tool_list_pages` | 100 | 1 to 10 000 |
   | `max_tools_per_server` | 1000 | 1 to 100 000 |

   Every tool entry a server sends counts, also one that is left out later (no name, access level above the cap of the connection, rejected annotation).
3. **The whole list counts against `max_frame_bytes`.** The pages of one server together may not be larger than `max_frame_bytes`, measured as compact JSON. So a server can keep no more tool list in memory than one frame, as before.
4. **A repeated cursor ends the reading.** A server that sends a cursor a second time would send the same pages again.
5. **A server that exceeds a limit is skipped completely,** as a server whose discovery fails today. A partial tool list would hide tools without anyone noticing. The host emits `resource.limit_reached` naming the server and the limit; a repeated cursor is reported as a failed discovery naming the server.
6. **`discovery_timeout_ms` covers all pages together,** as it covers the whole discovery today.

## Consequences

- Servers with paged tool lists work completely; the access level rules (ADR 0017), profiles, name collisions and the check of `x-mcp-header` apply to the tools of every page.
- A server with more than 1000 tools, more than 100 pages or a list larger than `max_frame_bytes` is no longer used at all instead of in part. The operator raises the limit for it.
- Two more keys in `[limits]`; an unknown or out-of-range value stops startup, as for the other keys.
- No change to `wit/`, no new dependency, no new WASI capability.
