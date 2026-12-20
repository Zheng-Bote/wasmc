# Component Model and Trust Boundaries

This page explains how `wasmcp` treats WebAssembly components as the single source of truth for tool metadata, how operator-configured programs and external servers fit into the trust model, how project-local `.wasmcp.toml` files are merged safely, and how host vs. workspace limits work. For full configuration schemas and CLI syntax, see the [Reference](../reference/config-host.md) pages.

## Component Model and Single Source of Truth

All tool components target WASI Preview 2 (`wasm32-wasip2`) and implement [`wit/wasmcp-tool.wit`](../../wit/wasmcp-tool.wit) (`wasmcp:tool@0.4.0`, worlds `wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-postgres-tool`, `wasmcp-http-tool`). The host also runs components built against the frozen [`wit/wasmcp-tool-0.3.wit`](../../wit/wasmcp-tool-0.3.wit) (`wasmcp:tool@0.3.0`), whose removal is planned for `v1.0` at the earliest. All built-in tool components use `0.4.0`.

Local sub-agent components (`kind = "agent"`) implement [`wit/wasmcp-agent.wit`](../../wit/wasmcp-agent.wit) (`wasmcp:agent@0.2.0`, world `wasmcp-agent`). Tool components that run an operator-configured program import the optional host interface [`wit/wasmcp-program.wit`](../../wit/wasmcp-program.wit) (`wasmcp:program@0.1.0`, interface `programs`); agent components cannot import it.

Responsibilities are split strictly across three artifacts ([`constitution.md`](../../constitution.md)):

- **Component `get-tools()` (Single Source of Truth):** authoritative source of tool names, descriptions, Draft 2020-12 JSON Schemas (`inputSchema`, optional `outputSchema`), and intrinsic safety hints mapped 1:1 to MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
- **Component manifests (`*.toml`):** declare scoped capabilities, resource limits, host config keys, and tightening-only policy overrides—never weakening component safety hints.
- **Project-local `.wasmcp.toml`:** merges with `~/.wasmcp/` strictly via **least-privilege intersection** and can never escalate global host limits, widen database modes, or spawn host subprocesses.

## Operator-Configured Programs

A tool component can import `wasmcp:program@0.1.0` to ask the host to run an operator-configured program ([ADR 0014](../adr/0014-operator-configured-programs.md)). The program runs **outside** the WASM sandbox with the rights of the OS user. `wasmcp` limits *how* it is called, not *what* it does.

- **Two parties must agree:** the component manifest declares the program name and its operations in `[[permissions.process.programs]]` using fixed argument lists with typed placeholders (`choice`, `pattern`, `text`). The host builds every argument list and refuses `--dangerously-skip-permissions` at install and load. Separately, the operator maps the program name to an absolute executable path in `[programs.<name>]` of `~/.wasmcp/config.toml` and names the component IDs allowed to invoke it. Without both, every call is refused. `.wasmcp.toml`, profiles, topologies, and tool arguments can never add or change a program, and `permissions.process.execute` remains refused.
- **Path verification:** the configured executable path is checked before each run (and by `wasmcp doctor`) and is not digest-pinned; symlinks are followed and `wasmcp doctor` reports the resolved target.
- **Isolation limits:** no shell; child runs in its own process group with working directory set to `--workspace` (required); cleared environment containing only `PATH`, `HOME`, explicit `inherit_env` entries (`WASMCP_*` refused), and `WASMCP_PROGRAM_DEPTH=1`; timeout, cancellation, normal exit, and host exit terminate the whole process group via `rustix` 1.x `kill_process_group` ([ADR 0015](../adr/0015-process-group-termination.md)); `stdout` (`1 MiB`) and `stderr` (`64 KiB`) are bounded, truncated, and redacted; exceeding `max_parallel` returns a retryable `busy` error; a host started inside a program run starts no further programs. Dry runs refuse every program call ([ADR 0010](../adr/0010-host-enforced-dry-runs.md)).
- **Visibility:** any component declaring a program receives risk class `L4`. `wasmcp install` and `wasmcp info` print each operation and its argument list; `wasmcp doctor` prints a `programs:` line and fails if a mapped path is missing or not executable. Every run emits `program.run` telemetry (program, operation, duration, exit code, status) without parameter values or output.

For exact `[programs.<name>]` keys and defaults, see [Host Configuration Reference (`[programs.<name>]`)](../reference/config-host.md#programsname).

## Access Levels of Tools of Other Servers

A remote MCP server (`[remote_mcp.*]`), Legacy STDIO bridge (`[legacy_stdio.*]`), or remote A2A peer (`[remote_a2a.*]`) can claim that its tools or skills are `read_only`. `wasmcp` does not rely on that claim ([ADR 0017](../adr/0017-access-levels-of-other-servers.md)):

- **Default ceiling:** without explicit operator configuration, tools of other servers count as `mutating`, or as `destructive` if the server itself claims `destructive`. They are therefore excluded under `--read-only-mode` and under connections or profiles with `max_access_level = "read_only"`.
- **Operator controls:** set `trust_annotations = true` in a server table to accept the server's `read_only` claims, or set individual entries in `access_levels` (keyed by unprefixed server tool name or A2A skill ID; quote names containing dots, e.g. `"files.read" = "read_only"`). `access_levels` takes precedence over `trust_annotations`.
- **Startup notices and profile checks:** `WARN` `access_claims_ignored` lists tools whose `read_only` claim was promoted to `mutating`; `WARN` `access_levels_unmatched` lists `access_levels` entries matching no tool. If a read-only profile names a promoted tool in `enabled_tools`, `wasmcp` refuses to start and names the tool. With `--shadow`, calls to promoted tools are only recorded, and `require_approval_for = ["mutating"]` applies to them.
- **Strict server-table parsing:** an unknown key in `[remote_mcp.<name>]`, `[legacy_stdio.<name>]`, or `[remote_a2a.<name>]` (such as a misspelled option) stops startup.
- **Strict manifest parsing:** component manifests refuse unknown keys in every table (top level, `[permissions]` and its sub-tables, `[limits]`, `[config]`, `[tool_overrides.<tool>]`), at `install`, `validate`, `sign`, and when an installed manifest is loaded (ADR 0019).
- **A2A `a2a_send_message` skill-level enforcement:**
  - Calling `a2a_send_message` with `skill` requires the level of that skill; hidden or unknown skills are refused even in a dry run, and profiles using `enabled_tools` must list the skill's tool as well.
  - Calling `a2a_send_message` without `skill` (free text) or continuing a task with `task_id` requires the **highest level among the skills** of the agent—including skills hidden by the connection's `max_access_level`—because free text can reach any of them.
  - If an agent's skills could not be read at startup (or any skill has a blank ID or surrounding whitespace), messages to it count as `destructive` and no skill can be named until the next start.
  - The effective level applies everywhere: `--read-only-mode`, profile `max_access_level`, `--shadow`, `require_approval_for`, and HITL approvals. Because `wasmcp call` cannot supply an approval, approval-bound messages require `wasmcp serve`.
- **Trust boundary:** `wasmcp` does not inspect what a remote server's tool actually executes. Trust only servers you control or have audited.

For the full server schemas, precedence rules, and pagination limits, see [Remote Servers Reference](../reference/remote-servers.md), [Connect a Remote MCP Server](../how-to/connect-remote-mcp.md), [Bridge a Legacy STDIO MCP Server](../how-to/bridge-legacy-stdio.md), and [Connect A2A Agents](../how-to/connect-a2a-agents.md).

## Project-Local Configuration (`.wasmcp.toml`)

A repository's `.wasmcp.toml` is treated as **untrusted input** and validated against installed component manifests before `wasmcp serve`, `wasmcp call`, or `wasmcp list` starts, as well as by `wasmcp doctor --workspace <dir>` and `wasmcp validate <dir>/.wasmcp.toml`:

- **Config allowlist:** only keys explicitly declared in a component manifest's `[config].workspace_overridable_keys` may be set from `.wasmcp.toml`. Credentials, endpoints, and mode switches are host-only and rejected by `wasmcp validate` and `wasmcp install` if declared as overridable (host-only suffixes: `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`).
- **No secret references:** values starting with `secret:`, `env:`, or `keychain:` are refused in `.wasmcp.toml`, even for overridable keys.
- **Database narrowing only:** `[components.<id>].databases` may only rebind a SQLite alias already declared in the manifest to a path inside `$WORKSPACE/`, and may only keep or narrow the host mode (`read_write` → `read_only`, never the reverse). PostgreSQL entries are never accepted from `.wasmcp.toml`.
- **Fail-closed strict schema:** any unknown table, key, or database field, unknown component, non-overridable key, secret reference, undeclared alias, path escape, or mode widening stops startup with an error naming the component, key/alias, and `.wasmcp.toml`.
- **Profile precedence and no-profile notice:** `--profile` → host `default_profile` (`~/.wasmcp/config.toml`) → workspace `default_profile` (`.wasmcp.toml`) → none ([ADR 0006](../adr/0006-policy-without-active-profile.md)). Profile names resolve exclusively among host-defined profiles in `~/.wasmcp/profiles/`. Without an active profile, `wasmcp serve` emits one `INFO` `policy.no_profile` event naming the highest reachable access level, and `wasmcp doctor` reports the active default profile (or "no profile active") and fails if a configured default profile does not exist.

Because a repository's `.wasmcp.toml` is untrusted input, built-in components allowlist only non-sensitive behavioral defaults (such as default model names or `default_branch`)—never credentials, endpoints, or access-mode switches. See [Built-in Component `workspace_overridable_keys`](../reference/config-workspace.md#built-in-component-workspace_overridable_keys) for the per-component table.

For the full `.wasmcp.toml` and profile schemas, see [Workspace Configuration Reference](../reference/config-workspace.md) and [Profiles and Topologies Reference](../reference/profiles-and-topologies.md).

## Host Resource Limits vs. Workspace Execution Limits

`wasmcp` separates two distinct `[limits]` namespaces so an untrusted repository can tighten per-call budgets without changing host-wide protections:

- **Host resource bounds (`~/.wasmcp/config.toml` `[limits]`):** host-only bounds on in-memory stores (pending approvals, scoped sessions, MCP HTTP sessions, A2A tasks), idle/retention windows, the `--shadow` ring buffer, sweeper interval, bridged frame sizes (`max_frame_bytes`, default `4 MiB`), and external server `tools/list` pagination (`max_tool_list_pages` default `100`, `max_tools_per_server` default `1000`) ([ADR 0011](../adr/0011-host-resource-bounds.md), [ADR 0018](../adr/0018-tool-list-pages-of-other-servers.md)). Every key has a default; unknown keys, zero values, and out-of-range values stop startup. A workspace `.wasmcp.toml` cannot set or override these host-level keys.
- **Workspace execution caps (`.wasmcp.toml` `[limits]`):** accepts only the four per-invocation caps (`timeout_ms`, `max_memory_mb`, `max_fuel`, `max_output_bytes`) and merges them with component manifest or remote-server limits via strict `min(base, workspace)` so a repository can only tighten execution budgets.

See [Host Configuration Reference (`[limits]`)](../reference/config-host.md#limits) and [Workspace Configuration Reference (`[limits]`)](../reference/config-workspace.md#limits-workspacelimits) for all keys, defaults, and ranges.

## Built-in and Reference Components

`wasmcp` ships 13 built-in and reference components grouped into four categories:

- **Core local & database components:** `filesystem`, `git` (pure-Rust `gitoxide`, loose + packed objects with deltas, `.gitignore` and `.git/info/exclude`), `sqlite` (`wasmcp-sqlite-tool`, default `read_only`), `postgres` (`wasmcp-postgres-tool`, local TCP & Cloud TLS, default `read_only`), and `memory` (state-only `/state` capability with active-session delete guard).
- **HTTP model & agent connectors (`wasmcp-http-tool`):** `opencode-connect`, `claude-connect`, `ollama-connect`, `omlx-connect`, and `openrouter-connect`—all using `wasmcp:tool@0.4.0` secret handles (`secret-headers`) and concrete loopback ports (other ports/hosts via `--allow-outbound`).
- **Operator-configured program connector:** `agy-connect` 0.3.0 runs the `agy` CLI through `[programs.agy]` in `~/.wasmcp/config.toml` ([ADR 0014](../adr/0014-operator-configured-programs.md)), with no outbound network and no component config keys (`agy_ask`, `agy_edit`, `agy_list_models`; risk class `L4`). See [`components/agy-connect/README.md`](../../components/agy-connect/README.md).
- **Reference components:** `ref-agent` (`kind = "agent"`, `wasmcp:agent@0.2.0` local sub-agent isolation) and `ref-ts` (TypeScript component built via `@bytecodealliance/componentize-js` proving language-independent WIT portability).

See [`components/README.md`](../../components/README.md) for the full component catalog, tool tables, egress allowlists, and authoring guide.
