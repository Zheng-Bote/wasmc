# Connect A2A Agents

Federate skills from remote Agent-to-Agent (A2A) peers into `wasmcp`, invoke them through direct skill tools or host lifecycle tools, and expose `wasmcp` itself as an A2A Gateway.

All commands use `~/.wasmcp` by default; pass `--registry <dir>` or set `WASMCP_HOME` to use another registry.

## Prerequisites

- An initialized `~/.wasmcp` registry (`chmod 700 ~/.wasmcp`).
- For outbound federation: the base URL of a remote A2A peer exposing `GET /.well-known/agent-card.json` and `POST /`, plus its Bearer token if required.

## Part 1: Connect to a remote A2A peer (`[remote_a2a.<name>]`)

1. Store the peer's Bearer token in the secret store (skip if the peer requires no authentication):

   ```bash
   wasmcp secrets init
   wasmcp secrets set reviewer_a2a_token
   ```

2. Add `[remote_a2a.<name>]` to `~/.wasmcp/config.toml` (unknown keys stop startup):

   ```toml
   [remote_a2a.reviewer]
   url = "http://127.0.0.1:9999"
   bearer_token = "secret:reviewer_a2a_token"
   tool_prefix = "reviewer"
   max_access_level = "mutating"

   [remote_a2a.reviewer.access_levels]
   summarize_diff = "read_only"
   ```

   - If `tool_prefix` is omitted or blank, `wasmcp` defaults the prefix to `<name>`, exposing each skill as `<prefix>_<skill_id>` under component `a2a:<name>`.
   - `access_levels` is keyed by `skill.id`. Without `access_levels` or `trust_annotations = true`, skills tagged read-only default to `mutating`.

3. Set `0600` permissions on `config.toml` and restart `wasmcp serve`:

   ```bash
   chmod 600 ~/.wasmcp/config.toml
   ```

   At startup, `wasmcp` fetches `GET <url>/.well-known/agent-card.json`, registers each permitted skill as `<prefix>_<skill_id>`, and automatically registers the four host A2A lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`) under component `a2a:bridge`.

4. Call peer skills directly or via the host A2A lifecycle tools (full parameters and metadata: [Host A2A Lifecycle Tools](../reference/remote-servers.md#host-a2a-lifecycle-tools)):
   - **Direct skill tool** (`reviewer_summarize_diff`): accepts `{"message": "...", "task_id": "...", "arguments": {...}}` (`task_id` and `arguments` are optional). Passing `task_id` on a direct skill tool elevates the required access level to the agent's highest skill level.
   - **`a2a_send_message`**: has a `mutating` floor, so naming a `read_only` skill still requires `mutating` (blocked in `--read-only-mode` or a `read_only` profile; call the direct skill tool instead). Naming `skill` enforces `max(mutating, skill.access_level)` and refuses hidden or unknown skills. Omitting `skill` or passing `task_id` elevates the required level to the agent's highest skill level (or `destructive` if startup discovery failed).
   - **Other host lifecycle tools:** `a2a_list_tasks`, `a2a_task_status`, and `a2a_cancel_task` (see the reference table linked above).
   - Dry runs (`--dry-run` / `_meta.dry_run: true`) on remote A2A skills, `a2a_send_message`, and `a2a_cancel_task` return a local preview without contacting the peer.

## Part 2: Enable the `wasmcp` A2A Gateway

`wasmcp serve` can also serve A2A alongside STDIO or Streamable HTTP MCP.

1. Start `wasmcp serve` with `--a2a-port` and an authentication token:

   ```bash
   export WASMCP_A2A_BEARER_TOKEN="replace-with-random-token"
   wasmcp serve \
     --workspace /path/to/workspace \
     --a2a-port 9999 \
     --a2a-host 127.0.0.1 \
     --agent-name "wasmcp-local" \
     --agent-description "Local sandboxed tool agent"
   ```

2. Follow the A2A Gateway authentication rules:
   - `GET /.well-known/agent-card.json` is unauthenticated by design (it enforces localhost `Origin` checks and reflects the active profile and `--read-only-mode`).
   - `POST /` enforces `Authorization: Bearer <token>` whenever `--a2a-bearer-token` (`WASMCP_A2A_BEARER_TOKEN`) is set.
   - Binding `--a2a-host` to a non-loopback address refuses to start unless `--a2a-bearer-token` is set (passing only `--require-session-token` does not satisfy the non-loopback check without `--a2a-bearer-token`; terminate TLS at a reverse proxy).
   - If you combine `--a2a-bearer-token` with `--require-session-token`, clients send `Authorization: Bearer <a2a_token>` and `X-Wasmcp-Session-Token: <session_token>`.

## Verify

1. For outbound `[remote_a2a.<name>]`, verify config, tool catalog (`a2a:<name>` skills and `a2a:bridge` lifecycle tools), and the task list:

   ```bash
   wasmcp doctor
   wasmcp list
   wasmcp call a2a_list_tasks --input '{}'
   ```

2. For the inbound A2A Gateway, fetch the Agent Card and verify `POST /` requires the Bearer token:

   ```bash
   curl -s http://127.0.0.1:9999/.well-known/agent-card.json
   curl -s -X POST http://127.0.0.1:9999/ \
     -H "Content-Type: application/json" \
     -H "Authorization: Bearer replace-with-random-token" \
     -d '{"jsonrpc":"2.0","id":1,"method":"tasks/list","params":{}}'
   ```

## Related

- [Remote Servers Reference](../reference/remote-servers.md)
- [CLI Reference](../reference/cli.md)
- [Host Configuration Reference](../reference/config-host.md)
- [Environment Variables Reference](../reference/environment-variables.md)
- [Troubleshoot `wasmcp`](troubleshoot.md)
