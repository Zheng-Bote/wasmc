# Connect a Remote MCP Server

Federate tools from a remote Streamable HTTP MCP server through `wasmcp` with secret-store Bearer authentication, namespace prefixing, and operator-controlled access levels.

All commands use `~/.wasmcp` by default; pass `--registry <dir>` or set `WASMCP_HOME` to configure another registry.

## Prerequisites

- An initialized `~/.wasmcp` registry (`chmod 700 ~/.wasmcp`).
- The remote server's Streamable HTTP MCP URL (`http://` or `https://`) and, if required, its Bearer token.

## 1. Store the Bearer token in the secret store

Skip this step if the remote server does not require a Bearer token.

1. Initialize the encrypted secret store once (skip if `~/.wasmcp/secrets.wcfg` already exists):

   ```bash
   wasmcp secrets init
   ```

   Back up `~/.wasmcp/secrets.key` separately from `~/.wasmcp/secrets.wcfg`.

2. Store the token (prompts without echo on a terminal, or reads from standard input):

   ```bash
   wasmcp secrets set docs_mcp_token
   ```

## 2. Add `[remote_mcp.<name>]` to `~/.wasmcp/config.toml`

Remote servers are configured only in host `~/.wasmcp/config.toml` (never in `.wasmcp.toml`), and unknown keys in `[remote_mcp.<name>]` fail startup. By default, `wasmcp` treats remote `read_only` claims as `mutating` unless you set `trust_annotations = true` or override specific tools in `access_levels` (using the server's **unprefixed** tool names).

1. Edit `~/.wasmcp/config.toml` and add a `[remote_mcp.<name>]` section:

   ```toml
   [remote_mcp.docs]
   url = "https://mcp.example.invalid/mcp"
   bearer_token = "secret:docs_mcp_token"
   tool_prefix = "docs"
   max_access_level = "read_only"

   [remote_mcp.docs.access_levels]
   search_docs = "read_only"
   get_page = "read_only"
   ```

   - `tool_prefix` prepends `<prefix>_` to each discovered tool name to avoid catalog collisions.
   - Put tool names containing dots in quotes, for example `"docs.search" = "read_only"`.
   - If you trust all `readOnlyHint` annotations from the server, replace `[remote_mcp.docs.access_levels]` with `trust_annotations = true`.

2. Ensure `config.toml` is not accessible to group or others:

   ```bash
   chmod 600 ~/.wasmcp/config.toml
   ```

## 3. Restart `wasmcp serve` and check startup notices

Remote MCP servers are discovered at startup (`wasmcp` probes MCP `2026-07-28` via `server/discover` and falls back to `2025-11-25` via `initialize`). Restart `wasmcp serve` (or restart your MCP client) and watch `stderr` for startup `WARN` events:

- `status = "access_claims_ignored"`: the remote server claimed `read_only` for the listed tools, but `wasmcp` assigned `mutating` because `trust_annotations = false` and no `access_levels` entry matched. Set `access_levels` or `trust_annotations = true` if you want them available in read-only mode or read-only profiles.
- `status = "access_levels_unmatched"`: one or more keys under `[remote_mcp.<name>.access_levels]` did not match any tool offered by the server. Check the spelling and confirm you used the unprefixed remote tool name.
- `status = "remote_discovery_skipped"`: discovery failed (unreachable host, auth failure, `discovery_timeout_ms` exceeded, repeated pagination cursor, or tool-list limit hit). `wasmcp` continues starting without that server's tools; check `message` (and any paired `resource.limit_reached` event).
- `status = "remote_tool_rejected"`: a `2026-07-28` tool was skipped because its `x-mcp-header` annotation was invalid.

## Verify

1. Check permissions, secret resolution, and configured bridge counts:

   ```bash
   wasmcp doctor
   ```

   Confirm `secrets: ok` resolves your reference and `bridges:` includes the configured `remote_mcp` entry.

2. Confirm the discovered tools appear in the unified catalog (component `remote:docs`, risk class `-`):

   ```bash
   wasmcp list
   ```

   Or issue MCP `tools/list` from your connected client and verify the prefixed tools (such as `docs_search_docs`) are listed with the expected access levels.

## Related

- [Remote Servers Reference](../reference/remote-servers.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Telemetry Events Reference](../reference/telemetry-events.md)
- [Troubleshoot `wasmcp`](troubleshoot.md)
