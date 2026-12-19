# Connect Claude Code to `wasmcp`

Register `wasmcp` as an MCP server in Claude Code over STDIO (launched automatically by Claude Code) or over Streamable HTTP.

All examples assume components are installed in `~/.wasmcp`; append `"--registry", "/path/to/registry"` to the `wasmcp` arguments (or set `WASMCP_HOME`) to use another registry.

## Prerequisites

- Built `wasmcp` binary (for example `/path/to/wasmc/target/release/wasmcp`, or `wasmcp` on your `PATH`).
- Components installed in `~/.wasmcp` and passing `wasmcp doctor --workspace /path/to/workspace`.
- Claude Code CLI (`claude`) installed.

## Option 1: STDIO with `claude mcp add`

Claude Code launches `wasmcp serve` directly over STDIO. Use `--` to separate Claude Code flags from the `wasmcp` command and its `--workspace` argument.

1. Add `wasmcp` for the current project (default `local` scope in `~/.claude.json`), for the shared project config (`--scope project`, writes `.mcp.json`), or for all projects (`--scope user`, writes top-level `mcpServers` in `~/.claude.json`):

   ```bash
   claude mcp add --transport stdio --scope user wasmcp -- \
     /path/to/wasmc/target/release/wasmcp serve --workspace /path/to/workspace
   ```

   To bind a different workspace per repository instead, run with `--scope project` from `/path/to/workspace`.

## Option 2: STDIO with a JSON `mcpServers` entry

1. For project scope, create or update `/path/to/workspace/.mcp.json` (or for user scope, add the `"wasmcp"` entry under top-level `"mcpServers"` in `~/.claude.json`):

   ```json
   {
     "mcpServers": {
       "wasmcp": {
         "type": "stdio",
         "command": "/path/to/wasmc/target/release/wasmcp",
         "args": [
           "serve",
           "--workspace",
           "/path/to/workspace"
         ]
       }
     }
   }
   ```

   Use absolute paths for both `command` and `--workspace`.

## Option 3: Streamable HTTP (`wasmcp serve --transport http`)

`wasmcp serve --transport http` binds to `127.0.0.1:8080` (`/mcp`) by default and serves both MCP `2026-07-28` (stateless) and `2025-11-25` (session via `Mcp-Session-Id`). Loopback binds allow unauthenticated connections, whereas non-loopback binds refuse to start without client authentication (terminate TLS at a reverse proxy). See [CLI Reference — `wasmcp serve`](../reference/cli.md#wasmcp-serve) for the full exposure rules and [Host Configuration — `[limits]`](../reference/config-host.md#limits) for `mcp_http_session_idle_secs`.

1. Start `wasmcp` on loopback with a static Bearer token:

   ```bash
   export WASMCP_MCP_BEARER_TOKEN="replace-with-random-token"
   /path/to/wasmc/target/release/wasmcp serve \
     --transport http \
     --host 127.0.0.1 \
     --port 8080 \
     --workspace /path/to/workspace
   ```

   When `--mcp-bearer-token` is set, every `POST`/`GET`/`DELETE /mcp` request must carry `Authorization: Bearer <token>`. If you also enable `--require-session-token` (two-layer auth), pass the Admin-issued scoped session token in `X-Wasmcp-Session-Token`.

2. Register the HTTP endpoint in Claude Code with `claude mcp add`:

   ```bash
   claude mcp add --transport http wasmcp http://127.0.0.1:8080/mcp \
     --header "Authorization: Bearer replace-with-random-token"
   ```

   Or add it to `.mcp.json` using environment variable expansion so the token is not written into the file:

   ```json
   {
     "mcpServers": {
       "wasmcp": {
         "type": "http",
         "url": "http://127.0.0.1:8080/mcp",
         "headers": {
           "Authorization": "Bearer ${WASMCP_MCP_BEARER_TOKEN}"
         }
       }
     }
   }
   ```

   If you run on `127.0.0.1` without `--mcp-bearer-token`, omit `--header` / `"headers"`.

## Verify

1. From your shell, list configured MCP servers and their status:

   ```bash
   claude mcp list
   ```

2. Inside a Claude Code session, run `/mcp` and confirm `wasmcp` shows as connected and exposes your installed tools (such as `read_file` and `git_status`). For HTTP connections, bad credentials report HTTP `401`.

## Related

- [CLI Reference](../reference/cli.md)
- [Environment Variables Reference](../reference/environment-variables.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Workspace Configuration Reference](../reference/config-workspace.md)
- [Troubleshoot `wasmcp`](troubleshoot.md)
