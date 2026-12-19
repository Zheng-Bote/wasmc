# Profiles and Topologies Reference

Sources: `crates/wasmcp-policy/src/profile.rs`, `crates/wasmcp-policy/src/topology.rs`, `crates/wasmcp-cli/src/main.rs`, `crates/wasmcp-dispatcher/src/lib.rs`.

## Agent Profiles

### File Location

`<registry>/profiles/*.toml` (default `~/.wasmcp/profiles/*.toml`). Only files with the `.toml` extension are loaded; if the `profiles/` directory does not exist, an empty profile set is returned. All `.toml` files in the directory are merged.

- A single `.toml` file may contain one or more `[profile.<name>]` tables, and must contain at least one.
- Duplicate profile names across files are a load-time error.
- Unknown keys are refused at the top level and in `[profile.<name>]` (`ProfileBundle` and `AgentProfileSpec` set `#[serde(deny_unknown_fields)]`), failing with `PolicyError::Manifest` naming the unknown key:
  - `wasmcp doctor` loads every file in `<registry>/profiles/*.toml` and fails on an unknown key in any profile file.
  - `wasmcp serve`, `wasmcp call`, and `wasmcp list` fail when an active profile is resolved (`--profile` or `default_profile`, which loads `<registry>/profiles/*.toml`).
  - `wasmcp validate` fails on a profile bundle with an unknown key (and when validating a topology against `<registry>/profiles/*.toml`).
- Because profile files hold no secrets, parse errors (including unknown-key errors) keep the full TOML diagnostic and quote the offending TOML source line—unlike `config.toml`, whose errors give only the line number and key names.

### Schema (`[profile.<name>]`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<name>` | string (table key) | yes | — | trimmed value must be non-empty | Must be unique across all `*.toml` files in `<registry>/profiles/`. |
| `description` | string | no | `""` | any string | Human-readable summary. |
| `max_access_level` | enum | yes | — | `read_only`, `mutating`, `destructive` | Ordered `read_only < mutating < destructive`. Tools above this level are hidden and blocked. |
| `enabled_tools` | array of string | no | none | mutually exclusive with `disabled_tools`; each tool must exist in catalog and have `access_level <= max_access_level` | Allowlist of tool names. |
| `disabled_tools` | array of string | no | none | mutually exclusive with `enabled_tools`; each tool must exist in catalog | Denylist of tool names. |
| `require_approval_for` | array of enum | no | `[]` | elements in `read_only`, `mutating`, `destructive` | Additional access levels that require HITL approval. |
| `default_dry_run` | boolean | no | `false` | `true`, `false` | Forces `effective_dry_run = true` on every invocation under this profile (`req.dry_run \|\| profile.default_dry_run`). |

### Validation Rules

- **Structural (`validate_structure`):**
  - Profile name (trimmed) must not be empty.
  - `enabled_tools` and `disabled_tools` cannot both be specified on the same profile.
- **Catalog (`validate_against_catalog`):**
  - Every tool named in `enabled_tools` or `disabled_tools` must exist in the catalog.
  - Every tool named in `enabled_tools` must have `tool.access_level <= max_access_level`.
  - During `Dispatcher` startup, the catalog includes local components, discovered remote MCP/legacy STDIO tools, discovered remote A2A skills, and (when `remote_a2a` is non-empty) A2A lifecycle tools.
  - During `wasmcp validate` and `wasmcp doctor`, the catalog contains only locally installed components from `registry.lock`.

### Runtime Enforcement

- **Tool visibility & invocation (`allows_tool`):**
  1. Rejects if `tool.access_level > max_access_level`.
  2. If `enabled_tools` is set, permits only listed names.
  3. If `disabled_tools` is set, permits all unlisted names.
  4. Otherwise permits the tool.
- **Approval requirement (`requires_approval`):** returns `true` if `tool.requires_approval` is `true`, `tool.access_level == destructive`, or `require_approval_for` contains `tool.access_level`.
- **Dry-run waiver:** `effective_dry_run` waives HITL approval **only** when the host enforces dry runs for that backend (`LocalWasm`, `LocalAgent`, `RemoteA2a`, and `A2aLifecycle` tools with `supports_dry_run = true`). For `RemoteMcp` and `LegacyStdio`, the host cannot enforce dry runs, so approval is still required even in dry-run mode.

### Precedence and No-Profile Behavior

Resolution order (`resolve_profile_name`):

1. `--profile <NAME>` (CLI flag)
2. `default_profile` in `<registry>/config.toml`
3. `default_profile` in `<workspace>/.wasmcp.toml`
4. None (no active profile)

Every resolved name is looked up strictly in `<registry>/profiles/*.toml`. If a resolved name is not found, startup fails.

When **no profile is active**:
- All installed and discovered tools are exposed (subject to `--read-only-mode` and per-server `max_access_level`).
- HITL approval is still required for tools with `requires_approval == true` or `access_level == destructive`.
- `wasmcp serve` emits one `INFO` `policy.no_profile` telemetry event reporting the total tool count and highest reachable access level (or `none` if zero tools).
- `wasmcp doctor` reports `no profile active` with the highest access level among installed local tools.

---

## Multi-Agent Topologies

Declarative TOML manifests describing static delegation graphs across agents. Unknown keys are refused at the top level, in `[topology]`, in `[agents.<name>]`, and in inline `[profile.<name>]` (`TopologyManifest`, `TopologyHeader`, `AgentNodeSpec`, and `AgentProfileSpec` set `#[serde(deny_unknown_fields)]`), failing `wasmcp validate` with `PolicyError::Manifest` (`invalid topology manifest: ...`) naming the unknown key. Because topology manifests hold no secrets, parse errors keep the full TOML diagnostic and quote the offending TOML source line—unlike `config.toml`, whose errors give only the line number and key names.

### `[topology]` (`TopologyHeader`)

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `name` | string | yes | — | trimmed value must be non-empty | Topology identifier. |
| `pattern` | enum | yes | — | `sequential`, `parallel`, `hierarchical`, `event_driven`, `collaborative`, `hybrid` | Orchestration pattern. |
| `max_delegation_depth` | integer (`usize`) | no | `8` | `>= 1` | Maximum allowed delegation edge depth across the DAG. |
| `allow_shared_writes` | boolean | no | `false` | `true`, `false` | When `true`, disables cross-agent `write_resources` and mutating/destructive tool overlap errors. |

### `[agents.<name>]` (`AgentNodeSpec`)

At least one `[agents.<name>]` entry is required.

| key | type | required | default | range/validation | notes |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `<name>` | string (table key) | yes | — | trimmed value must be non-empty | Agent node identifier. |
| `profile` | string | yes | — | must match an inline `[profile.<name>]` or a profile in `<registry>/profiles/*.toml` | Inline profiles overwrite external profiles with the same name during validation. |
| `role` | string | no | `""` | any string | Descriptive role label. |
| `delegates_to` | array of string | no | `[]` | each target must exist in `[agents.*]`; no self-delegation; must be acyclic | Downstream agent names. |
| `write_resources` | array of string | no | `[]` | any string | Mutable resource scopes checked for path/prefix overlap across distinct agents (trailing `/` trimmed; empty normalizes to `/`). |
| `max_turns` | integer (`u32`) | conditional | none | must be `> 0` when `pattern = "collaborative"` | Interaction turn ceiling. |

### Inline `[profile.<name>]`

Optional. Same schema as [Agent Profiles](#schema-profilename). Scoped to the topology manifest; if a catalog is present, inline profiles are validated against it.

### `wasmcp validate` for Profiles and Topologies

- Any file containing `[topology]` is parsed as a `TopologyManifest` (checked before `[profile.]`, so topologies with inline profiles are validated as topologies).
- Validation steps:
  1. Non-empty `topology.name`, at least one agent, `max_delegation_depth >= 1`.
  2. Merges inline `[profile.*]` over `<registry>/profiles/*.toml` and validates inline profiles.
  3. Verifies non-empty agent names, existing `profile` references, `max_turns > 0` for `collaborative`, and valid non-self `delegates_to` targets.
  4. Detects delegation cycles via 3-color DFS (reports exact cycle chain) and computes Kahn topological order and `max_depth`; fails if `max_depth > max_delegation_depth`.
  5. Unless `allow_shared_writes = true`, rejects overlapping `write_resources` (exact or `/` prefix match) and—when `registry.lock` exists—any `mutating` or `destructive` tool permitted by more than one agent's resolved profile.
- On success, prints: `valid multi-agent topology: <path> (name=<name>, pattern=<pattern>, agents=<count>, depth=<max_depth>, order=<a -> b>)`.

## Example

```toml
[profile.reviewer]
description = "Read-only code review with forced dry-run"
max_access_level = "read_only"
default_dry_run = true
```
