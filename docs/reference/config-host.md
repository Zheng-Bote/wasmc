# Host Configuration Reference (`config.toml`)

File location: `<registry>/config.toml` (default `~/.wasmcp/config.toml`). The file is optional; if absent, defaults apply. On Unix, mode must be at most `0600` (no group/other/execute bits: `mode & 0o177 == 0`).

Sources: `crates/wasmcp-dispatcher/src/lib.rs`, `crates/wasmcp-dispatcher/src/secret_refs.rs`, `crates/wasmcp-policy/src/limits.rs`, `crates/wasmcp-runtime/src/program.rs`, `crates/wasmcp-runtime/src/manifest.rs`, `crates/wasmcp-cli/src/secrets.rs`, `crates/wasmcp-secrets/src/{container,key,store}.rs`.

## Top-Level Structure (`HostConfigFile`)

Unknown keys are refused at the top level of `config.toml` (`HostConfigFile` sets `#[serde(deny_unknown_fields)]`). An unknown top-level key fails startup (`wasmcp serve`, `wasmcp call`, `wasmcp list`), `wasmcp doctor`, and every `wasmcp secrets` subcommand (`init`, `set`, `rm`, `list`) with `invalid host config.toml (line N): unknown field ...`, naming the key and never echoing values; `config.toml` must be fixed before `wasmcp secrets` can run. `[components.<id>]` remains an open map whose keys are checked against each component manifest's `required_keys` and `optional_keys`.

Every nested string value in the TOML document is scanned for `secret:<name>` references before deserialization, so a `secret:` value in a disallowed or unknown key is rejected. Parse errors report only the line number and safe message text (field names for `missing field` / `unknown field`, otherwise a generic message) so plaintext secrets in `config.toml` are not echoed.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `default_profile` | string | no | none | must exist in `<registry>/profiles/*.toml` when resolved | Overrides `.wasmcp.toml` `default_profile`; overridden by `--profile`. Must not be a `secret:` reference. |
| `[components.<id>]` | table of `string = string` | no | `{}` | `<id>` is the component ID; open map (keys checked against the component manifest) | Host-injected config values delivered via `wasmcp:config` (or host secret handles for `secret_keys` on `wasmcp:tool@0.4.0`). |
| `[secrets]` | table | no | `{}` | `deny_unknown_fields` | Encrypted secret store settings. |
| `[limits]` | table | no | defaults | `deny_unknown_fields` | Host-only in-memory store and frame limits (12 keys). |
| `[programs.<name>]` | table | no | `{}` | `deny_unknown_fields` | Operator-authorized host executables. |
| `[remote_mcp.<name>]` | table | no | `{}` | `deny_unknown_fields` | Remote Streamable HTTP MCP servers. See [remote-servers.md](remote-servers.md). |
| `[legacy_stdio.<name>]` | table | no | `{}` | `deny_unknown_fields` | Local STDIO MCP bridge subprocesses. See [remote-servers.md](remote-servers.md). |
| `[remote_a2a.<name>]` | table | no | `{}` | `deny_unknown_fields` | Remote A2A peer agents. See [remote-servers.md](remote-servers.md). |

---

## `[components.<id>]`

Maps string config keys to string values (`SecretString` in memory) for component `<id>`.

- Only keys declared in the component manifest's `required_keys` or `optional_keys` are exposed to the component.
- Keys listed in the manifest's `[config] workspace_overridable_keys` may be overridden by `.wasmcp.toml` (workspace value replaces host value for that invocation).
- Keys listed in the manifest's `[config] secret_keys` cannot be read via `wasmcp:config/get` on `wasmcp:tool@0.4.0` components (the host inserts them into outbound requests instead). Older ABI components reading a `secret_keys` entry emit `WARN` `security.secret_read_deprecated` once per key per invocation (for `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0`).
- Keys ending in `_mode`, `_address`, `_host`, `_port`, or `_model` are plain config keys (`is_plain_config_key`): their values are not treated as secrets for redaction and may **not** hold `secret:<name>` references. All other keys (including `*_url`) may hold `secret:<name>`.

---

## `[secrets]`

Configures the encrypted host secret store (`<registry>/secrets.wcfg`). Format: `WCFG` container (`AES-256-GCM`, 34-byte header authenticated as AAD, 16-byte tag; passphrase mode uses `Argon2id` with 19 MiB memory, 2 iterations, 1 lane). Maximum store size: `1048576` bytes (1 MiB).

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `key_file` | string (path) | no | `<registry>/secrets.key` | must be an absolute path; must not be a `secret:` reference | When set, the file must exist, be a regular file (not a symlink), have Unix mode with `mode & 0o077 == 0`, be `<= 256` bytes, and contain 64 hex characters (surrounding whitespace ignored). |

**Master key unlock precedence:** `WASMCP_SECRETS_KEY` environment variable → configured `key_file` (or `<registry>/secrets.key` if present) → terminal passphrase prompt (only for passphrase-protected stores when `stdin` is a TTY). A present but unusable source is an immediate error; there is no fallback.

The secret store is opened (and unlocked) only when `config.toml` contains at least one `secret:<name>` reference.

---

## `[limits]`

Host-only bounds (`HostLimits`). Project-local `.wasmcp.toml` cannot modify these keys. Unknown keys are rejected.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `max_pending_approvals` | integer (`usize`) | no | `1024` | `1..=1_000_000` | Live (unexpired) HITL approval challenges held at once (`approvals`). |
| `max_scoped_sessions` | integer (`usize`) | no | `1024` | `1..=1_000_000` | Admin-issued scoped sessions held at once (`scoped_sessions`). |
| `max_mcp_http_sessions` | integer (`usize`) | no | `1024` | `1..=1_000_000` | MCP Streamable HTTP sessions held at once (`mcp_http_sessions`). |
| `mcp_http_session_idle_secs` | integer (`u64`) | no | `3600` | `1..=604_800` | Idle timeout in seconds before an MCP HTTP session without an open SSE stream is removed. |
| `max_a2a_tasks` | integer (`usize`) | no | `1024` | `1..=1_000_000` | Applied separately to the A2A gateway (`a2a_gateway_tasks`) and the A2A client tracker (`a2a_client_tasks`). |
| `a2a_terminal_task_retention_secs` | integer (`u64`) | no | `3600` | `1..=604_800` | Retention in seconds from last update for A2A tasks in `completed`, `failed`, `canceled`, or `rejected`. |
| `a2a_active_task_retention_secs` | integer (`u64`) | no | `86400` | `1..=604_800` | Retention in seconds from last update for A2A tasks in any non-terminal state. |
| `max_shadow_records` | integer (`usize`) | no | `10_000` | `1..=1_000_000` | Ring-buffer capacity for `--shadow` records (`shadow_records`). |
| `max_frame_bytes` | integer (`usize`) | no | `4_194_304` (4 MiB) | `65_536..=67_108_864` (64 KiB..=64 MiB) | Maximum single frame/response size for STDIO transport, `remote_mcp`, `legacy_stdio`, and `remote_a2a`, plus cumulative JSON bytes of all `tools/list` pages from one server. |
| `sweep_interval_secs` | integer (`u64`) | no | `60` | `1..=3600` | Interval in seconds of the background sweeper for expired entries. |
| `max_tool_list_pages` | integer (`usize`) | no | `100` | `1..=10_000` | Maximum `tools/list` pages read from a single remote MCP or legacy STDIO server. |
| `max_tools_per_server` | integer (`usize`) | no | `1000` | `1..=100_000` | Maximum total tool entries across all `tools/list` pages from a single server. |

### Behavior When a Limit Is Hit

Existing entries are never evicted except in `shadow_records`. Every limit refusal (and the first shadow-record drop) emits `WARN` `resource.limit_reached`.

- `max_pending_approvals`: new approval challenge is refused with `ResourceLimitError` (`store = "approvals"`, `retryable = true`).
- `max_scoped_sessions`: `POST /sessions` returns HTTP `503 Service Unavailable` with JSON `error_category = "ResourceLimitError"`, `store = "scoped_sessions"`, `retryable = true`.
- `max_mcp_http_sessions`: `initialize` returns HTTP `503 Service Unavailable` with JSON-RPC error code `-32000` (`ResourceLimitError`, `store = "mcp_http_sessions"`, `retryable = true`).
- `max_a2a_tasks` (gateway): returns HTTP `200 OK` with JSON-RPC error code `-32000` (`ResourceLimitError`, `store = "a2a_gateway_tasks"`, `retryable = true`).
- `max_a2a_tasks` (client tracker): returns `ResourceLimitError` (`store = "a2a_client_tasks"`, `retryable = true`).
- `max_shadow_records`: drops the oldest record from the ring buffer; emits `WARN` `resource.limit_reached` (`component = "shadow_records"`) on the first drop (`RecordOutcome::FirstDrop`).
- `max_frame_bytes`:
  - Inbound STDIO transport: discards the rest of the line, emits `resource.limit_reached` (`component = "stdio"`), and responds with JSON-RPC parse error `-32700`.
  - `remote_mcp` / `remote_a2a`: drops the response and returns non-retryable `InvocationError` with `code = "FRAME_TOO_LARGE"` (or skips discovery if hit during startup).
  - `legacy_stdio`: oversized `stderr` line is truncated with ` [truncated]`; oversized `stdout` line terminates the bridge subprocess (failing subsequent calls with `FRAME_TOO_LARGE`; both emit `resource.limit_reached`).
- `max_tool_list_pages` / `max_tools_per_server`: stops discovery for that server, emits `resource.limit_reached`, and skips the server at startup. A `nextCursor` on page `max_tool_list_pages` fails before the next page is requested.

---

## `[programs.<name>]`

Maps a program name declared in a component manifest's `[[permissions.process.programs]]` to an executable on the host. Only `config.toml` can enable programs; agent components (`kind = "agent"`) cannot declare them. Execution is supported only on Unix (macOS and Linux).

`<name>` must match `^[a-z0-9][a-z0-9_-]*$`.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `path` | string (path) | yes | — | must be an absolute path | Canonicalized and checked for regular file + Unix executable bit (`mode & 0o111 != 0`) at run time and in `wasmcp doctor`. |
| `components` | array of string | yes | — | non-empty | Component IDs permitted to run this program. |
| `inherit_env` | array of string | no | `[]` | no empty strings, no `=` or NUL, no `WASMCP_*` prefix (case-insensitive) | Extra environment variable names inherited in addition to `PATH` and `HOME`. |
| `max_parallel` | integer (`usize`) | no | `1` | `1..=16` | Maximum concurrent runs across all components; excess calls fail with `busy`. |

**Runtime execution constraints:** Child runs with `env_clear()`, inheriting only `PATH`, `HOME`, and `inherit_env`, plus `WASMCP_PROGRAM_DEPTH=1`. Working directory is `--workspace` (required). Runs in its own process group (`process_group(0)`); the entire group receives `SIGKILL` when the child exits or the call future is dropped (with a 2 s stream drain timeout). Captured `stdout` is capped at 1 MiB, `stderr` at 64 KiB. Denied during dry runs or when `WASMCP_PROGRAM_DEPTH` is already present in the host environment.

---

## `secret:<name>` Reference Rules

A value is treated as a secret reference if, after trimming leading whitespace, it starts with `secret:` (case-insensitive).

- **Valid syntax:** exact lowercase prefix `secret:` followed by 1 to 128 characters from `[A-Za-z0-9_.-]` (no leading/trailing whitespace).
- **Allowed positions:**
  1. `components.<id>.<key>` where `<key>` does **not** end in `_mode`, `_address`, `_host`, `_port`, or `_model`.
  2. `remote_mcp.<name>.bearer_token`.
  3. `remote_a2a.<name>.bearer_token`.
  4. `legacy_stdio.<name>.secrets.<key>`.
- **Refused positions:** every other string field (including plain component keys, `default_profile`, `url`, `tool_prefix`, `command`, `args`, `legacy_stdio.<name>.env.*`, `working_dir`, `secrets.key_file`, `programs.*`, and unknown top-level keys).
- **Malformed or unknown references:** fail `config.toml` loading/resolution before startup. Resolution is all-or-nothing (no field is replaced if any referenced secret is missing). Resolved values are registered with `Redactor` on the `stderr` telemetry sink.
- **No double resolution:** secret values stored in `secrets.wcfg` may not themselves start with `secret:`.

## Example

```toml
default_profile = "reader"

[secrets]
key_file = "/etc/wasmcp/secrets.key"

[limits]
max_pending_approvals = 256
max_frame_bytes = 8388608

[components.openrouter-connect]
openrouter_api_key = "secret:openrouter_api_key"
openrouter_base_url = "https://openrouter.ai/api/v1"

[programs.formatter]
path = "/usr/local/bin/fmt-tool"
components = ["my_component"]
inherit_env = ["LANG"]
max_parallel = 2
```
