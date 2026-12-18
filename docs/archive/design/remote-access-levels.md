---
feature: remote-access-levels
status: archived
archive-after:
touches:
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/tests/**
  - docs/adr/0017-access-levels-of-other-servers.md
  - docs/requirements.md
  - docs/arc42.md
  - README.md
  - CHANGELOG.md
release: v0.6.0
---

# Tech Spec — Access Levels of Tools of Other Servers

Implements `docs/prd/remote-access-levels.md` and ADR 0017. No new dependency.

## 1. Rule — AC-1, AC-2, AC-3

`crates/wasmcp-dispatcher/src/access.rs` holds the rule for all three kinds of servers. The two settings are part of each server configuration. What the server says is its claim:

- MCP: `destructiveHint: true` is `destructive`, otherwise `readOnlyHint: true` is `read_only`, otherwise `mutating`.
- A2A: the highest level among the tags, `mutating` without such a tag. Until now the first tag decided, so `["read_only", "destructive"]` was read-only.

The effective level is the entry in `access_levels`, else the claim if the server is trusted, else the higher one of the claim and `mutating`. Names in `access_levels` are those of the server, without `tool_prefix`; for A2A they are skill ids.

## 2. Use — AC-4

The effective level is set during discovery, before `max_access_level` of the connection is applied, and stored in the `ToolMetadata` of the catalog. Everything that comes later reads only this value.

A profile that names a tool above its `max_access_level` in `enabled_tools` does not load. This is the existing rule; the error names tool and level.

`idempotentHint` and `openWorldHint` of other MCP servers are passed on as they are, also without trust. `wasmcp` bases no decision on them, and for our clients they are hints of an MCP server like any other.

The rule covers tools that stand for one tool or skill of another server. `a2a_send_message` is our own `mutating` tool; its free message can cause anything at the agent, with or without the name of a skill. Its level is described in `docs/design/a2a-send-message-level.md`.

## 3. Telemetry — AC-5

Two `WARN` events per server, not per tool, so that a server with many tools does not flood the log: `access_claims_ignored` and `access_levels_unmatched`. The message lists up to 100 names, each cut after 64 characters and with control characters escaped, because they come from a server that is not trusted.

## 4. Configuration — AC-6

`[remote_mcp.<name>]`, `[legacy_stdio.<name>]` and `[remote_a2a.<name>]` in `~/.wasmcp/config.toml` accept `trust_annotations` and the table `access_levels`. An unknown key in one of these tables stops the start. Otherwise a misspelled `access_levels` would leave a tool without the approval that the operator wanted. `.wasmcp.toml` refuses server tables as a whole already (requirements §7.5).

## 5. Tests and documentation — AC-7

`crates/wasmcp-dispatcher/tests/access_levels_test.rs` runs the same cases against all three kinds of servers. Existing tests that need read-only tools of other servers declare trust.
