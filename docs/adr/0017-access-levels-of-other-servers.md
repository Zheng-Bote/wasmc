---
status: accepted
date: 2026-12-17
supersedes: []
references:
  - constitution.md
  - docs/requirements.md
  - docs/adr/0004-legacy-stdio-bridge-host-process-execution.md
  - docs/adr/0016-mcp-2026-07-28-dual-era.md
---

# ADR 0017 — The Operator Decides the Access Level of Tools of Other Servers

## Context

The access level of a tool (`read_only`, `mutating`, `destructive`) controls the read-only kill switch, `max_access_level` of connections and profiles, and approvals. For our own components it comes from the signed component. For other servers it comes from the server itself:

- `[remote_mcp.*]` and `[legacy_stdio.*]` use the annotations `readOnlyHint` and `destructiveHint`.
- `[remote_a2a.*]` derives it from the tags in the Agent Card.

A server that marks a deleting tool as read-only therefore passes all three protections. The MCP specification demands that clients consider annotations untrusted unless they come from a trusted server (`server/tools`). Issue #121 describes the problem.

## Decision

1. **A server cannot lower the access level of its tools.** Without further configuration, a tool of another server is at least `mutating`. `destructiveHint: true` or a destructive tag still raises it to `destructive`.
2. **Trust is declared per server.** `trust_annotations = true` in `[remote_mcp.<name>]`, `[legacy_stdio.<name>]` or `[remote_a2a.<name>]` uses the server's own statements as before. The default is `false`.
3. **Single tools can be set by the operator.** The table `access_levels` of a server maps tool names, as the server spells them, to an access level. An entry decides alone, in both directions, and regardless of `trust_annotations`.
4. **Only the host configuration counts.** Both settings exist only in `~/.wasmcp/config.toml`. `.wasmcp.toml`, profiles and tool arguments cannot change them.
5. **One effective level.** Kill switch, `max_access_level`, profiles, approval and the annotations in our own `tools/list` all use the result of decisions 1 to 3.
6. **Visible at startup.** The telemetry names each tool whose claim to be read-only was not accepted, and each name in `access_levels` that the server does not offer. Neither stops the start.

```toml
[remote_mcp.docs]
url = "https://docs.example.com/mcp"
trust_annotations = true

[legacy_stdio.files]
command = "files-mcp"

[legacy_stdio.files.access_levels]
read_file = "read_only"
purge = "destructive"
```

## Alternatives

- **Keep trusting annotations and only warn:** rejected. The kill switch and profiles would stay without effect against the servers they matter most for.
- **Only `access_levels`, without `trust_annotations`:** rejected. Operators would have to list every read-only tool of servers they run themselves.
- **Treat tools without annotations as `destructive`,** which is the default of the specification: rejected. Nearly every call to many servers would need an approval, and approvals that are always given protect nobody. A profile can demand approvals for `mutating` tools with `require_approval_for`.
- **Trust a server because of its transport or address:** rejected. A local process is not more honest than a remote one.

## Consequences

- **Positive:** The read-only kill switch and read-only profiles hold against a server that lies. The operator sees at startup which tools are affected.
- **Negative / Trade-offs:** This changes existing setups:
  - Read-only tools of other servers disappear from read-only mode and from connections and profiles with `max_access_level = "read_only"`.
  - A read-only profile that names such a tool in `enabled_tools` no longer loads. The error names the tool.
  - In both cases, `trust_annotations` or `access_levels` restores the old behaviour. The changelog must describe this, and the version number must show it.
- **Limits:** `wasmcp` does not check what a tool of another server really does. A trusted server can still lie, and a `mutating` tool that deletes data without saying so still needs no approval by default.
- **Constitutional Impact:** None. This enforces Security §4 and §5 for other servers.
