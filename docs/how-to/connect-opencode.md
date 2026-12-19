# Connect OpenCode to `wasmcp`

Configure OpenCode to connect to `wasmcp` as a local STDIO MCP server or as a remote Streamable HTTP MCP server.

All examples assume components are installed in `~/.wasmcp`; add `"--registry", "/path/to/registry"` to the `wasmcp` command or set `WASMCP_HOME` in `"environment"` to use another registry.

## Prerequisites

- Built `wasmcp` binary (for example `/path/to/wasmc/target/release/wasmcp`, or `wasmcp` on your `PATH`).
- Components installed in `~/.wasmcp` and passing `wasmcp doctor --workspace /path/to/workspace`.
- OpenCode installed (`opencode` CLI).

## Option 1: Local (STDIO) server in `opencode.json`

1. Add a `"local"` entry under `mcp.servers` in your project `opencode.json` (or `opencode.jsonc`):

   ```json
   {
     "$schema": "https://opencode.ai/config.json",
     "mcp": {
       "servers": {
         "wasmcp": {
           "type": "local",
           "command": [
             "/path/to/wasmc/target/release/wasmcp",
             "serve",
             "--workspace",
             "/path/to/workspace"
           ]
         }
       }
     }
   }
   ```

   OpenCode also accepts the older form without `servers`, with the entry directly under `mcp` (`"mcp": { "wasmcp": { ... } }`); both forms work in OpenCode v2.6.3.

   To use a non-default registry, add `"environment": { "WASMCP_HOME": "/path/to/registry" }` inside the `"wasmcp"` server object.

   You can also register the same entry via the CLI:

   ```bash
   opencode mcp add wasmcp -- \
     /path/to/wasmc/target/release/wasmcp serve --workspace /path/to/workspace
   ```

## Option 2: Remote (Streamable HTTP) server in `opencode.json`

`wasmcp serve --transport http` serves `/mcp` on `127.0.0.1:8080` by default (loopback allows unauthenticated access; non-loopback binds require `--mcp-bearer-token` or `--require-session-token`, and TLS must be terminated at a reverse proxy). OpenCode enables OAuth by default for remote servers, so set `"oauth": false` when authenticating with a Bearer token header.

1. Start `wasmcp` over Streamable HTTP with a Bearer token:

   ```bash
   export WASMCP_MCP_BEARER_TOKEN="replace-with-random-token"
   /path/to/wasmc/target/release/wasmcp serve \
     --transport http \
     --host 127.0.0.1 \
     --port 8080 \
     --workspace /path/to/workspace
   ```

2. Add a `"remote"` entry under `mcp.servers` in `opencode.json` (or `opencode.jsonc`), reading the token from the environment with `{env:WASMCP_MCP_BEARER_TOKEN}`:

   ```json
   {
     "$schema": "https://opencode.ai/config.json",
     "mcp": {
       "servers": {
         "wasmcp": {
           "type": "remote",
           "url": "http://127.0.0.1:8080/mcp",
           "oauth": false,
           "headers": {
             "Authorization": "Bearer {env:WASMCP_MCP_BEARER_TOKEN}"
           }
         }
       }
     }
   }
   ```

   If `wasmcp` runs on `127.0.0.1` without `--mcp-bearer-token`, omit `"headers"`. If you also enable `--require-session-token`, add `"X-Wasmcp-Session-Token": "{env:CLIENT_SESSION_TOKEN}"` to `"headers"` (a client-side shell variable holding the Admin-issued scoped session token; `wasmcp` does not read it).

## Verify

1. From `/path/to/workspace`, run:

   ```bash
   opencode mcp list
   ```

   Confirm `wasmcp` is listed as `connected`.

2. Inside OpenCode, open `/mcps` to verify the server status and available tools.

## Related

- [CLI Reference](../reference/cli.md)
- [Environment Variables Reference](../reference/environment-variables.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Troubleshoot `wasmcp`](troubleshoot.md)
