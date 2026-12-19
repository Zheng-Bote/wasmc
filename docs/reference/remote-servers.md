# Remote Servers Reference

Remote MCP servers, legacy STDIO bridges, and remote A2A peers are configured exclusively in `<registry>/config.toml` (never in `.wasmcp.toml`). All three config tables use `#[serde(deny_unknown_fields)]`.

If discovery fails at startup for a server or bridge, startup continues and a `WARN` `error.occurred` event is emitted (`remote_discovery_skipped`, `legacy_discovery_skipped`, or `a2a_discovery_skipped`). Tool name collisions across local components, remote servers, and A2A lifecycle tools fail startup.

Sources: `crates/wasmcp-dispatcher/src/remote_mcp.rs`, `crates/wasmcp-dispatcher/src/legacy_stdio.rs`, `crates/wasmcp-dispatcher/src/a2a.rs`, `crates/wasmcp-dispatcher/src/access.rs`, `crates/wasmcp-dispatcher/src/tool_pages.rs`, `crates/wasmcp-dispatcher/src/lib.rs`.

---

## `[remote_mcp.<name>]` (`RemoteMcpServerConfig`)

Proxies a remote Streamable HTTP MCP server. `<name>` (trimmed) must not be empty. Probes `server/discover` for MCP `2026-07-28` (up to half of `discovery_timeout_ms`); falls back to `initialize` with protocol version `2025-11-25`.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `url` | string | yes | — | trimmed value must start with `http://` or `https://` | Streamable HTTP endpoint URL. Must not be a `secret:` reference. |
| `bearer_token` | string | no | none | accepts `secret:<name>` | Sent in `Authorization: Bearer <token>`. Registered with `Redactor`. |
| `tool_prefix` | string | no | none | must not be a `secret:` reference | Prepends `<trimmed_prefix>_` to discovered tool names when non-blank. |
| `discovery_timeout_ms` | integer (`u64`) | no | `5000` | `>= 1` | Total startup discovery timeout in milliseconds. |
| `call_timeout_ms` | integer (`u64`) | no | `30000` | `>= 1` | Per-call timeout in milliseconds (further tightened by `.wasmcp.toml` `timeout_ms` via `min`). |
| `max_output_bytes` | integer (`usize`) | no | `65536` | `>= 1` | Max output bytes retained (further tightened by `.wasmcp.toml` `max_output_bytes` via `min`). |
| `max_access_level` | enum | no | none | `read_only`, `mutating`, `destructive` | Discovered tools with resolved `access_level` above this ceiling are excluded. |
| `trust_annotations` | boolean | no | `false` | `true`, `false` | When `true`, honors server-claimed `readOnlyHint`. |
| `access_levels` | table of `string = enum` | no | `{}` | values: `read_only`, `mutating`, `destructive` | Keyed by the server's **unprefixed** tool name. Highest precedence. |

**Mapped tool metadata defaults:** `idempotent` from `annotations.idempotentHint` (default `false`), `open_world` from `annotations.openWorldHint` (default `true`), `supports_dry_run = false`, `requires_approval = (access_level == destructive)`. Component ID in telemetry and `wasmcp list` is `remote:<name>`.

---

## `[legacy_stdio.<name>]` (`LegacyStdioServerConfig`)

Spawns a host-authorized STDIO MCP subprocess directly (no shell interpolation). `<name>` (trimmed) must not be empty. Probes `server/discover` for MCP `2026-07-28` (up to half of `discovery_timeout_ms`); falls back to `initialize` with protocol version `2025-11-25` (restarting the subprocess once if it exits or closes the pipe during the probe without being terminated by the host).

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `command` | string | yes | — | trimmed value must not be empty | Executable path or binary name. Must not be a `secret:` reference. |
| `args` | array of string | no | `[]` | must not contain `secret:` references | Explicit CLI arguments passed to `command`. |
| `working_dir` | string (path) | no | none (inherits host cwd) | must not be a `secret:` reference | Working directory for the child process. |
| `env` | table of `string = string` | no | `{}` | must not contain `secret:` references | Non-secret environment variables injected into the child. |
| `secrets` | table of `string = string` | no | `{}` | values accept `secret:<name>` | Secret environment variables injected into the child and registered with `Redactor`. |
| `inherit_env` | array of string | no | `[]` | must not contain `WASMCP_SECRETS_KEY` | Parent environment variable names inherited in addition to `PATH`. |
| `tool_prefix` | string | no | none | must not be a `secret:` reference | Prepends `<trimmed_prefix>_` to discovered tool names when non-blank. |
| `discovery_timeout_ms` | integer (`u64`) | no | `5000` | `>= 1` | Startup discovery timeout in milliseconds. |
| `call_timeout_ms` | integer (`u64`) | no | `30000` | `>= 1` | Per-call timeout in milliseconds (tightened by `.wasmcp.toml` via `min`). |
| `max_output_bytes` | integer (`usize`) | no | `65536` | `>= 1` | Max output bytes retained (tightened by `.wasmcp.toml` via `min`). |
| `max_access_level` | enum | no | none | `read_only`, `mutating`, `destructive` | Excludes discovered tools above this ceiling. |
| `trust_annotations` | boolean | no | `false` | `true`, `false` | When `true`, honors server-claimed `readOnlyHint`. |
| `access_levels` | table of `string = enum` | no | `{}` | values: `read_only`, `mutating`, `destructive` | Keyed by the server's **unprefixed** tool name. Highest precedence. |
| `enabled` | boolean | no | `true` | `true`, `false` | When `false`, the bridge is not spawned or discovered. |

**Child environment:** Cleared via `env_clear()`, then populated in order with: host `PATH` (if set), each present variable in `inherit_env`, `env`, and `secrets`. `stdin`/`stdout`/`stderr` are piped and `kill_on_drop(true)` is set. If a `stdout` frame exceeds `limits.max_frame_bytes`, the bridge is terminated and later calls fail with non-retryable `FRAME_TOO_LARGE`; if a write is interrupted mid-frame, the bridge is terminated and later calls fail with non-retryable `LEGACY_PROCESS_TERMINATED` (if both occur, the first recorded reason stays). Component ID is `legacy:<name>`.

---

## `[remote_a2a.<name>]` (`RemoteA2aServerConfig`)

Proxies a remote A2A peer agent. Discovers skills via `GET <url>/.well-known/agent-card.json` and invokes them via JSON-RPC 2.0 `POST <url>/`. `<name>` (trimmed) must not be empty.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `url` | string | yes | — | trimmed value must start with `http://` or `https://` | Base URL of the remote A2A agent. Must not be a `secret:` reference. |
| `bearer_token` | string | no | none | accepts `secret:<name>` | Sent in `Authorization: Bearer <token>`. Registered with `Redactor`. |
| `tool_prefix` | string | no | `<name>` (the server table key) | must not be a `secret:` reference | Prepends `<trimmed_prefix>_` to each `skill.id` when non-blank (surrounding whitespace is trimmed, matching `remote_mcp` and `legacy_stdio`); a blank or absent `tool_prefix` defaults to `<name>`. |
| `discovery_timeout_ms` | integer (`u64`) | no | `5000` | `>= 1` | Agent Card discovery timeout in milliseconds. |
| `call_timeout_ms` | integer (`u64`) | no | `30000` | `>= 1` | Per-call timeout in milliseconds (tightened by `.wasmcp.toml` via `min`). |
| `max_output_bytes` | integer (`usize`) | no | `65536` | `>= 1` | Max output bytes retained (tightened by `.wasmcp.toml` via `min`). |
| `max_access_level` | enum | no | none | `read_only`, `mutating`, `destructive` | Excludes discovered skills above this ceiling. |
| `trust_annotations` | boolean | no | `false` | `true`, `false` | When `true`, honors peer-claimed read-only skill tags. |
| `access_levels` | table of `string = enum` | no | `{}` | values: `read_only`, `mutating`, `destructive` | Keyed by `skill.id`. Highest precedence. |

**Skill validation and metadata:**
- Discovery fails if any skill `id` is empty or has leading/trailing whitespace (`id.trim() != id`).
- If multiple skills share the same `id`, the highest resolved access level among them applies to all of them.
- Mapped tool metadata: `idempotent = (access_level == read_only)`, `open_world = true`, `supports_dry_run = true` (host returns a local preview without contacting the peer), `requires_approval = (access_level == destructive)`. Component ID is `a2a:<name>`.
- If discovery fails for a configured peer, its effective fallback level in the dispatcher stays `destructive` (fail-closed for `a2a_send_message`).
- Discovered skill tool input schema: `object` (`additionalProperties: false`) with required `message` (`string`), optional `task_id` (`string`), and optional `arguments` (`object`, `additionalProperties: true`).

---

## Tool Naming (`tool_prefix`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `remote_mcp` | string | no | `<remote_tool_name>` | non-blank trimmed | `<prefix.trim()>_<remote_tool_name>` when set and non-blank. |
| `legacy_stdio` | string | no | `<remote_tool_name>` | non-blank trimmed | `<prefix.trim()>_<remote_tool_name>` when set and non-blank. |
| `remote_a2a` | string | no | `<server_name>_<skill_id>` | non-blank trimmed | `<prefix.trim()>_<skill_id>` when set and non-blank; otherwise `<server_name>_<skill_id>`. |

---

## Access Levels (`access.rs`)

### Server-Claimed Level

- **MCP / legacy STDIO (`claimed_by_annotations`):**
  1. `annotations.destructiveHint == true` → `destructive`
  2. `annotations.readOnlyHint == true` → `read_only`
  3. Otherwise → `mutating`
- **A2A (`claimed_by_tags`):** case-insensitive, trimmed tag match; the **highest** matched level wins (default `mutating` if none match):
  - `destructive` → `destructive`
  - `mutating` → `mutating`
  - `read_only`, `read-only`, `readonly` → `read_only`

### Effective Precedence (`AccessReview::level`)

Evaluated per tool name (MCP/legacy) or `skill.id` (A2A):

1. `access_levels.<name>` — if present, always wins (can both raise and lower).
2. `trust_annotations == true` or `claimed > read_only` — uses `claimed` (`mutating` and `destructive` claims are always honored even when `trust_annotations = false`).
3. Otherwise (`trust_annotations == false` and `claimed == read_only`) — promotes the tool to `mutating` and records it for the startup notice.

### Startup Notices

Emitted as `WARN` `error.occurred` (at most one event per notice kind per server; lists up to 100 names, each truncated to 64 characters and debug-escaped, followed by `and <n> more` if exceeded):

- `status = "access_claims_ignored"`: tools where the server claimed `read_only` but `wasmcp` assigned `mutating` because `trust_annotations = false` and no `access_levels` override was set.
- `status = "access_levels_unmatched"`: keys in `access_levels` that no tool/skill on the server matched (tools rejected for invalid `x-mcp-header` in modern MCP still count as offered and do not trigger this notice).

---

## Tool-List Pagination Limits (`tool_pages.rs`)

Applies to `tools/list` responses from `remote_mcp` and `legacy_stdio`. Controlled by `[limits]` in `config.toml`:

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `max_tool_list_pages` | integer (`usize`) | no | `100` | `1..=10_000` | A `nextCursor` on page `max_tool_list_pages` fails before requesting the next page. |
| `max_tools_per_server` | integer (`usize`) | no | `1000` | `1..=100_000` | Cumulative count of `result.tools` entries across all pages. |
| `max_frame_bytes` | integer (`usize`) | no | `4_194_304` | `65_536..=67_108_864` | Cumulative compact JSON byte length of all `tools/list` response envelopes. |

**Cursor rules:**
- `nextCursor` is forwarded unchanged (including the empty string `""`).
- Only an absent or `null` `nextCursor` terminates pagination.
- A non-string `nextCursor`, a JSON-RPC `error`, or a missing `result.tools` array fails discovery with a protocol error.
- A repeated `nextCursor` fails discovery immediately (`RepeatedCursor`).

---

## Host A2A Lifecycle Tools

Registered automatically under component ID `a2a:bridge` whenever `[remote_a2a]` has at least one valid entry in `config.toml` (even if peer discovery fails). All four use `additionalProperties: false` on their top-level input objects and default execution limits tightened by `.wasmcp.toml`.

| tool | parameters | access level & metadata | notes |
| :--- | :--- | :--- | :--- |
| `a2a_list_tasks` | `server?` (string), `state?` (string) | `read_only`, `idempotent=true`, `open_world=false`, `supports_dry_run=false` | Lists tasks tracked by the host bridge. |
| `a2a_task_status` | `server` (string, req), `task_id` (string, req) | `read_only`, `idempotent=true`, `open_world=true`, `supports_dry_run=false` | Calls `tasks/get`. |
| `a2a_send_message` | `server` (string, req), `message` (string, req), `skill?` (string), `task_id?` (string), `arguments?` (object) | Base `mutating`, `idempotent=false`, `open_world=true`, `supports_dry_run=true` | Calls `message/send`. |
| `a2a_cancel_task` | `server` (string, req), `task_id` (string, req) | `mutating`, `idempotent=true`, `open_world=true`, `supports_dry_run=true` | Calls `tasks/cancel`. |

**Dynamic access-level elevation (`for_a2a_target`):**
- `a2a_send_message` with `skill` (non-blank): requires that the skill exists in the catalog and is allowed by the active profile; raises the effective access level to `max(base, skill.access_level)`.
- `a2a_send_message` without `skill` (free text) or any `RemoteA2a` / `a2a_send_message` call with a non-blank `task_id`: raises the effective access level to `max(base, highest_skill_level_of_server)` (or `destructive` if the peer was not discovered).
- When both `skill` and `task_id` are supplied to `a2a_send_message`, both rules apply: `max(base, skill.access_level, highest_skill_level_of_server)`.

## Example

```toml
[remote_mcp.docs]
url = "https://mcp.example.com/mcp"
bearer_token = "secret:docs_token"
tool_prefix = "docs"
max_access_level = "read_only"

[remote_mcp.docs.access_levels]
search_docs = "read_only"
```
