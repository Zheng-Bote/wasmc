# Workspace Configuration Reference (`.wasmcp.toml`)

Optional project-local configuration for narrowing limits, selecting a default profile, and supplying permitted per-component overrides.

Sources: `crates/wasmcp-policy/src/workspace.rs`, `crates/wasmcp-runtime/src/manifest.rs`, `crates/wasmcp-dispatcher/src/lib.rs`, `crates/wasmcp-cli/src/main.rs`.

## Discovery

Loaded only when `--workspace <DIR>` is passed (`serve`, `call`, `list`, `doctor`). `wasmcp` reads `<DIR>/.wasmcp.toml` directly — it does **not** walk parent directories. If the file does not exist, no workspace config is applied.

All structs (`WorkspaceConfig`, `WorkspaceLimits`, `WorkspaceComponentConfig`, `SqliteDatabasePermission`) use `#[serde(deny_unknown_fields)]`. Any unknown table or key is rejected.

## Top-Level Keys (`WorkspaceConfig`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `default_profile` | string | no | none | must resolve to a profile in `<registry>/profiles/*.toml` when active | Lowest precedence: overridden by `--profile` and host `config.toml` `default_profile`. |
| `[limits]` | table | no | none | `deny_unknown_fields` | Execution resource cap overrides (4 keys only). |
| `[components.<id>]` | table | no | `{}` | `<id>` must be an installed component; `deny_unknown_fields` | Per-component SQLite and config overrides. |

## `[limits]` (`WorkspaceLimits`)

Only the four per-execution limits below are accepted. Host-level `[limits]` from `config.toml` (such as `max_frame_bytes` or `max_pending_approvals`) are rejected as unknown fields.

Merged with the base limits (component manifest limits including `tool_overrides`, or `Limits::default()` / server `call_timeout_ms` & `max_output_bytes` for remote servers and A2A lifecycle tools) using strict `min(base, workspace)`. A workspace value larger than the base limit has no effect; a workspace value can only tighten a cap.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `timeout_ms` | integer (`u64`) | no | none (inherits base; manifest default `30000`) | `>= 1` | Wall-clock timeout cap in milliseconds. |
| `max_memory_mb` | integer (`usize`) | no | none (inherits base; manifest default `64`) | `>= 1` | Linear memory cap in MiB. |
| `max_fuel` | integer (`u64`) | no | none (inherits base; manifest default `10000000`) | `>= 1` | Wasmtime fuel budget cap. |
| `max_output_bytes` | integer (`usize`) | no | none (inherits base; manifest default `65536`) | `>= 1` | Maximum tool output bytes before truncation. |

## `[components.<id>]` (`WorkspaceComponentConfig`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `config` | table of `string = string` | no | `{}` | every key must be in the manifest's `workspace_overridable_keys` | Overrides `config.toml` value for the same key during invocation. |
| `databases` | array of tables (`SqliteDatabasePermission`) | no | `[]` | no duplicate `alias`; `alias` must be declared in manifest `[permissions.sqlite]` | Overrides SQLite database path/mode within `$WORKSPACE/`. |

### `[[components.<id>.databases]]`

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `alias` | string | yes | — | must match a declared SQLite alias in the component manifest | Duplicate aliases in the same component table are refused. |
| `path` | string | yes | — | must start with `$WORKSPACE/` (after `trim()`), have at least one normal path component, and contain no `..`, root dir, or prefix component | Must name a file inside `$WORKSPACE/`. |
| `mode` | enum | yes | — | `read_only`, `read_write` | Cannot widen a host-effective `read_only` manifest mode (including `wasmcp install --db-mode`) to `read_write`. |

## `workspace_overridable_keys` Rules

A component manifest (`[config] workspace_overridable_keys`) controls which config keys a `.wasmcp.toml` may set. At manifest validation time, an entry in `workspace_overridable_keys` is rejected if:
- it is not declared in `required_keys` or `optional_keys`;
- it matches a host-only key name (`is_host_only_config_key`);
- it is used as `config_key` of any `[permissions.postgres.databases]` entry;
- it is also listed in `[config] secret_keys`.

**Host-only key detection (`is_host_only_config_key`):** The key is trimmed, lowercased, `-` and `.` are replaced with `_`, and a leading `_` is prepended (so bare names like `password` or `url` and hyphenated names like `api-key` or `base-url` match). Any key ending with one of the following suffixes is host-only and always refused in `.wasmcp.toml`:

`_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`.

### Built-in Component `workspace_overridable_keys`

| Component | `workspace_overridable_keys` |
| :--- | :--- |
| `claude-connect` | `claude_default_model`, `anthropic_version` |
| `git` | `default_branch` |
| `ollama-connect` | `ollama_default_model`, `ollama_embed_model` |
| `omlx-connect` | `omlx_default_model`, `omlx_embed_model`, `omlx_rerank_model` |
| `openrouter-connect` | `openrouter_default_model`, `openrouter_embed_model`, `openrouter_app_name` |
| `ref-agent` | `agent_persona` |
| `ref-ts` | `greeting_prefix` |
| `agy-connect`, `filesystem`, `memory`, `opencode-connect`, `postgres`, `sqlite` | *(none)* |

## What Is Refused (Fail-Closed)

Validation aborts `Dispatcher` construction, `wasmcp doctor`, and `wasmcp validate` on the first violation; nothing is silently ignored.

- Any unknown top-level table or field (including `[remote_mcp]`, `[legacy_stdio]`, `[remote_a2a]`, `[programs]`, `[secrets]`, or host-only keys in `[limits]`).
- Any limit equal to `0`.
- Any `[components.<id>]` referencing a component that is not installed (when checked against a registry).
- Any `config` key not in the manifest's `workspace_overridable_keys`.
- Any `config` key matching a host-only suffix (checked even before manifest cross-checking).
- Any `config` value whose trimmed, case-insensitive prefix is `secret:`, `env:`, or `keychain:`.
- Any `databases` entry with a duplicate alias, undeclared alias, path outside `$WORKSPACE/` (or containing `..`/root/prefix/no filename), or `mode = "read_write"` when the installed manifest allows only `read_only`.

## `default_profile` Rules

- Precedence: `--profile` → host `config.toml` `default_profile` → workspace `.wasmcp.toml` `default_profile` → none.
- A workspace `default_profile` cannot define a profile; it can only name a profile already installed in `<registry>/profiles/*.toml`.
- If the workspace `default_profile` wins precedence and does not exist in `<registry>/profiles/`, startup and `wasmcp doctor` fail with an error.

## Example

```toml
default_profile = "analyst"

[limits]
timeout_ms = 10000
max_output_bytes = 16384

[components.sqlite]
databases = [
  { alias = "main", path = "$WORKSPACE/data/app.db", mode = "read_only" }
]
```
