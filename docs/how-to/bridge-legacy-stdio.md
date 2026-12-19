# Bridge a Legacy STDIO MCP Server

Wrap an existing local STDIO MCP server (for example a Python or Node.js process) behind `wasmcp`'s unified tool catalog, agent profiles, JSON Schema validation, output caps, and redaction.

A bridged STDIO server runs as a native host subprocess outside the WebAssembly sandbox with your OS user's permissions (risk class `L4`), so it can only be configured in host `~/.wasmcp/config.toml` and never in `.wasmcp.toml`.

All commands use `~/.wasmcp` by default; pass `--registry <dir>` or set `WASMCP_HOME` to configure another registry.

## Prerequisites

- An initialized `~/.wasmcp` registry (`chmod 700 ~/.wasmcp`).
- The legacy STDIO MCP server executable installed on the host.

## 1. Store any credentials in the secret store

Skip this step if the bridged server needs no credentials.

1. Initialize the secret store if `~/.wasmcp/secrets.wcfg` does not exist yet:

   ```bash
   wasmcp secrets init
   ```

2. Store the credential:

   ```bash
   wasmcp secrets set legacy_api_key
   ```

## 2. Add `[legacy_stdio.<name>]` to `~/.wasmcp/config.toml`

`wasmcp` spawns `command` directly without a shell, clears the child environment (`env_clear()`), and passes only `PATH`, variables named in `inherit_env` (`WASMCP_SECRETS_KEY` is refused), `[legacy_stdio.<name>.env]`, and `[legacy_stdio.<name>.secrets]`. Unknown keys in `[legacy_stdio.<name>]` stop startup.

1. Edit `~/.wasmcp/config.toml`:

   ```toml
   [legacy_stdio.files]
   command = "/path/to/legacy-mcp-server"
   args = ["--root", "/path/to/workspace"]
   working_dir = "/path/to/workspace"
   tool_prefix = "legacy"
   inherit_env = ["HOME"]
   max_access_level = "mutating"

   [legacy_stdio.files.env]
   LOG_FORMAT = "plain"

   [legacy_stdio.files.secrets]
   API_KEY = "secret:legacy_api_key"

   [legacy_stdio.files.access_levels]
   read_item = "read_only"
   delete_item = "destructive"
   ```

   - Put non-secret variables in `env` (`secret:` references are refused there) and secret values in `secrets` (registered automatically with the telemetry and error redactor).
   - `access_levels` uses the server's **unprefixed** tool names; without `access_levels` or `trust_annotations = true`, claimed read-only tools default to `mutating`.
   - Set `enabled = false` to disable the bridge temporarily without deleting its block.

2. Restrict permissions on `config.toml`:

   ```bash
   chmod 600 ~/.wasmcp/config.toml
   ```

## 3. Restart `wasmcp serve` and check `stderr`

Restart `wasmcp serve` (or your MCP client). At startup, `wasmcp` launches enabled bridges sequentially and probes MCP `2026-07-28` (`server/discover`) before falling back to `2025-11-25` (`initialize`). Inspect `stderr` for:

- `legacy_discovery_skipped`: the command failed to start, timed out (`discovery_timeout_ms`), or exceeded tool-list limits.
- `access_claims_ignored` / `access_levels_unmatched`: read-only claims promoted to `mutating`, or `access_levels` keys matching no discovered tool.
- `guest.log` with `status = "legacy_stdio_stderr"` or `"legacy_stdio_non_json"`: diagnostic output or non-JSON lines written by the child process.

## Verify

1. Verify config permissions, secret resolution, and bridge count:

   ```bash
   wasmcp doctor
   ```

2. Confirm the bridged tools appear under component `legacy:files` with risk class `L4`:

   ```bash
   wasmcp list
   ```

3. Invoke a read-only bridged tool directly:

   ```bash
   wasmcp call legacy_read_item --input '{}'
   ```

## Related

- [Remote Servers Reference](../reference/remote-servers.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Environment Variables Reference](../reference/environment-variables.md)
- [Telemetry Events Reference](../reference/telemetry-events.md)
- [Troubleshoot `wasmcp`](troubleshoot.md)
