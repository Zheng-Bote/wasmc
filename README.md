# wasmcp (`wasmc`)

[![CI](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml)
[![SDD](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
![Rust 2024](https://img.shields.io/badge/Rust-2024%20%7C%20WASI%20Preview%202-orange.svg)

[![M8ven Score](https://m8ven.ai/badge/mcp/zheng-bote-wasmc-dyzuyj?v=e7f52e05dfb00a6ff8bd03c76619914e)](https://m8ven.ai/mcp/zheng-bote-wasmc-dyzuyj?s=readme)

**Local-first runtime for Model Context Protocol (MCP) tools and A2A agents, built on WebAssembly Components and Wasmtime.**

`wasmcp` (`wasmc`) runs MCP tools and local sub-agents as portable `*.wasm` components (WASI Preview 2) in one shared Wasmtime host. It is for developers and operators who run MCP clients or multi-agent setups locally and want capability sandboxing, agent profiles, guardrails, and out-of-band HITL approvals instead of full-privilege OS subprocesses.

> [!NOTE]
> **Release status:** **Ready now: `v0.6.0`** (2026-12-18) — MCP `2026-07-28` next to `2025-11-25` over STDIO and Streamable HTTP (ADR 0016), all pages of the tool lists of other servers (ADR 0018), and `wasmtime` 51.0.2 with three security fixes. **Behaviour change:** tools of other servers count as `mutating` unless the operator trusts the server (ADR 0017), and an unknown key in a server table stops the start. Details: [`CHANGELOG.md`](CHANGELOG.md).
>
> Installed components keep running without a reinstall.

---

## Table of Contents

- [Why `wasmcp`?](#why-wasmcp)
- [Architecture](#architecture)
- [Security & Defense-in-Depth](#security--defense-in-depth)
- [Component Model & Single Source of Truth](#component-model--single-source-of-truth)
- [Built-in & Reference Components](#built-in--reference-components)
- [Quick Start](#quick-start)
- [CLI Reference](#cli-reference)
- [Target Platforms](#target-platforms)
- [Workspace Layout](#workspace-layout)
- [Development & Verification](#development--verification)
- [Spec-Driven Development (SDD) Governance](#spec-driven-development-sdd-governance)
- [Roadmap](#roadmap)
- [License](#license)

---

## Why `wasmcp`?

Local STDIO MCP servers often run as full-privilege Python, Node.js, Go, or shell processes with the launching user's OS permissions. `wasmcp` runs each tool component in an isolated Wasmtime store instead:

- **Capability sandboxing:** Deny-by-default WASI Preview 2 permissions: workspace-scoped filesystem preopens, component-scoped `/state`, host-allowlisted outbound network via `wasmcp:http` with raw WASI sockets denied, host-enforced read-only-by-default SQLite and PostgreSQL with opt-in write modes, and no process execution.
- **Portable components:** Language-independent WebAssembly Components (`*.wasm`, verified in Rust and TypeScript), pinned by SHA-256 and manifest digests and AOT-cached (`*.cwasm`), with optional Wasmtime Instance Pooling (`--pooling`).
- **Runtime-enforced roles and guardrails:** Agent Profiles (`enabled_tools` / `disabled_tools`, `max_access_level`), the global read-only kill switch (`--read-only-mode`), per-tool circuit breakers and rate limiters, tool shadowing (`--shadow`), JSON Schema validation that rejects unknown parameters, `max_output_bytes` truncation, and out-of-band HITL approvals bound to the execution mode.
- **Multi-backend federation:** Serve local WASM components, remote Streamable HTTP MCP servers (`[remote_mcp.*]`), host-authorized legacy Python/Node STDIO MCP servers (`[legacy_stdio.*]`), and remote A2A peers (`[remote_a2a.*]`) through one MCP STDIO or Streamable HTTP (`2026-07-28` and `2025-11-25`) endpoint, plus the A2A gateway.
- **Observability:** Structured, trace/span-correlated JSON telemetry on `stderr` (leaving `stdout` for STDIO JSON-RPC 2.0 frames), with automatic redaction of registered secrets and credential patterns.

---

## Architecture

Each tool invocation flows downward through isolated layers. Local WASM components run in a **fresh Wasmtime `Store` + `Instance`** backed by a shared `Engine` (on-demand or pooled) and a pre-compiled AOT `Component` cache (`*.cwasm`). Host secrets are resolved from `wasmcp-secrets` before dispatch; `wasmcp-telemetry` redacts JSON events on `stderr`. Full architecture documentation lives in [`docs/arc42.md`](docs/arc42.md).

```mermaid
flowchart TD
    Client["MCP Client / Peer A2A Agent / Admin Control Plane"]
    MCP["crates/wasmcp-mcp<br/>MCP (STDIO & Streamable HTTP) · A2A Gateway · Admin API (/sessions, /approvals)"]
    Policy["crates/wasmcp-policy<br/>Profiles · Topologies · Sessions · Circuit Breaker · Rate Limit · Shadow · Schema · HITL · Resource limits"]
    Dispatch["crates/wasmcp-dispatcher<br/>Unified Catalog (Local Tool/Agent, Remote MCP, Legacy STDIO, Remote A2A + Lifecycle)"]
    Runtime["crates/wasmcp-runtime<br/>Wasmtime 51 (On-Demand/Pooling) · ABI 0.3.0/0.4.0 · SHA-256 + Ed25519 · Fresh Store · WASI Preview 2 · SQLite, PostgreSQL & HTTP"]
    Secrets["crates/wasmcp-secrets<br/>Encrypted WCFG secret store · secret:<name> resolution"]
    Telemetry["crates/wasmcp-telemetry<br/>JSON stderr telemetry · redaction"]
    SDK["crates/wasmcp-sdk (+ macros)<br/>Guest Rust SDK"]
    Remote["Remote MCP & A2A Peers<br/>(Streamable HTTP / JSON-RPC)"]
    Legacy["Legacy STDIO Bridge<br/>(Python / Node Subprocesses)"]
    Comps["components/{filesystem,git,sqlite,postgres,memory,agy-connect,opencode-connect,claude-connect,ollama-connect,omlx-connect,openrouter-connect,ref-agent,ref-ts}"]

    Client --> MCP --> Policy --> Dispatch
    Dispatch --> Runtime --> Comps
    Comps -.-> SDK
    Dispatch --> Remote
    Dispatch --> Legacy
    Secrets --> Dispatch
    MCP -.-> Telemetry
    Policy -.-> Telemetry
    Dispatch -.-> Telemetry
    Runtime -.-> Telemetry
```

---

## Security & Defense-in-Depth

| Layer | Mechanism | Enforcement Point |
|---|---|---|
| **1. Scoped WASI & Integrity** | SHA-256 pinning of `.wasm`, AOT `.cwasm` and canonical manifest in `~/.wasmcp/registry.lock`, verified on load into the component cache (a tampered `.cwasm` is recompiled, never executed; a modified manifest is refused); `0700` registry root checked by `wasmcp doctor`; explicit `$WORKSPACE` & `/state` preopens, egress `host:port` allowlists for `wasmcp:http` (validated by `validate`/`sign`/`install`; concrete loopback ports in built-in connectors, overridable via `--allow-outbound`), `process.execute = false` (operator-configured programs are separate, declared in the manifest and mapped in host `config.toml`; ADR 0014) | Install & `wasmcp-runtime` |
| **2. Role Separation & Kill Switch** | Named Agent Profiles (`--profile <name>`) with mutually exclusive `enabled_tools` / `disabled_tools`, `max_access_level`, plus runtime `--read-only-mode` kill switch | Load-time, `wasmcp-policy` & `wasmcp-dispatcher` |
| **3. Resource & Resilience Guardrails** | Strict JSON Schema (`additionalProperties: false`), per-tool Circuit Breakers & Rate Limiters, Tool Shadowing (`--shadow`), fuel/memory/Epoch timeouts (`notifications/cancelled`), `max_output_bytes` truncation | `wasmcp-policy`, `wasmcp-dispatcher` & `wasmcp-runtime` |
| **4. Credential Isolation & HTTP Hardening** | Encrypted host secret store (`wasmcp-secrets`, `secrets.wcfg`, `secret:<name>` references) with `SecretString` memory/Debug hygiene; manifest `[config] secret_keys` and `wasmcp:tool@0.4.0` `secret-headers` (`prefixed`, `basic`) insert credentials into allowlisted `wasmcp:http` requests without exposing them to guest memory (`config.get` returns `none`, `config.is-set` checks presence, responses and errors are redacted); `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0` still read `secret_keys` with `WARN` `security.secret_read_deprecated` until v1.0; host-injected config, remote `bearer_token`, and legacy `secrets` are redacted via `Redactor`; fail-closed non-loopback listeners with `subtle` constant-time Bearer auth (`--mcp-bearer-token`, `--a2a-bearer-token`, `--admin-bearer-token`), `1 MiB` body limit (`413`), `Origin` DNS-rebinding guard (`403 Forbidden`); host-only `[legacy_stdio.*]` opt-in (`WASMCP_SECRETS_KEY` blocked from `inherit_env`) | `wasmcp-secrets`, `wasmcp-runtime`, `wasmcp-dispatcher`, `wasmcp-mcp`, `wasmcp-telemetry` |
| **5. Tamper-Resistant HITL** | `destructive` / `requires_approval` tools return `ApprovalRequiredError` with short-lived single-use SHA-256 `approval_id` (256-bit CSPRNG nonce, fail-closed) that an operator confirms or rejects out-of-band (Admin API `GET /approvals`, `POST /approvals/{id}/confirm`, `POST /approvals/{id}/reject`, or `wasmcp approvals list \| confirm \| reject` over the per-process Unix socket `<registry>/run/approvals-<pid>.sock`); a rejected approval cannot be confirmed and the agent's next call with it fails, and the agent's own MCP channel can never decide. Approvals are bound to the execution mode (dry run vs. real; ADR 0010) | `wasmcp-policy` & `wasmcp-dispatcher` |
| **6. Non-Fatal Containment** | Guest traps, panics, OOMs, timeouts, legacy subprocess crashes, and policy denials return MCP `isError: true` with `retryable` metadata—never crashing the host runtime | `wasmcp-runtime`, `wasmcp-dispatcher` & `wasmcp-mcp` |

- **Host resource bounds (ADR 0011):** Host-side in-memory stores (approvals, scoped sessions, MCP HTTP sessions, A2A tasks) and the shadow recorder are bounded by host-only `[limits]` in `~/.wasmcp/config.toml`. A full store refuses with a retryable `ResourceLimitError` without evicting existing entries; the shadow recorder is a ring buffer of the newest records that counts dropped records. One periodic sweeper removes expired entries, and bridged peer frames and STDIO lines are capped at `max_frame_bytes` (default `4 MiB`) so an oversized frame emits `resource.limit_reached` and cannot exhaust host memory.

---

## Component Model & Single Source of Truth

All tool components target WASI Preview 2 and implement [`wit/wasmcp-tool.wit`](wit/wasmcp-tool.wit) (`wasmcp:tool@0.4.0`, worlds `wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-postgres-tool`, `wasmcp-http-tool`). The host also runs components built for the frozen [`wit/wasmcp-tool-0.3.wit`](wit/wasmcp-tool-0.3.wit) (`wasmcp:tool@0.3.0`); removal of `0.3.0` is planned for `v1.0` at the earliest. All built-in tool components use `0.4.0`. Local sub-agent components (`kind = "agent"`) implement [`wit/wasmcp-agent.wit`](wit/wasmcp-agent.wit) (`wasmcp:agent@0.2.0`, world `wasmcp-agent`). Tool components that run an operator-configured program import the optional host interface [`wit/wasmcp-program.wit`](wit/wasmcp-program.wit) (`wasmcp:program@0.1.0`, interface `programs`); agent components cannot import it:

- **Component `get-tools()`** is the authoritative **Single Source of Truth** for tool names, descriptions, Draft 2020-12 JSON Schemas (`inputSchema`, optional `outputSchema`), and intrinsic safety hints mapped 1:1 to MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
- **Component Manifests (`*.toml`)** declare scoped capabilities, resource limits, host config keys, and tightening-only policy overrides—never weakening component safety hints.
- **Project-Local `.wasmcp.toml`** merges with `~/.wasmcp/` strictly via **least-privilege intersection** and may never silently escalate global host limits or spawn legacy subprocesses.

### Operator-Configured Programs (`~/.wasmcp/config.toml`)

A tool component can import `wasmcp:program@0.1.0` to run an operator-configured program (ADR 0014). The program runs outside the WASM sandbox with the rights of the user. `wasmcp` limits how it is called, not what it does.

- **Two parties must agree:** the component manifest declares the program name and its operations in `[[permissions.process.programs]]` (fixed argument lists with typed placeholders; the host builds every argument list and refuses `--dangerously-skip-permissions` at install and load). The operator maps the name to an absolute executable path in `[programs.<name>]` of `~/.wasmcp/config.toml` and names the components that may use it. Without both, every call is refused. `.wasmcp.toml`, profiles, topologies and tool arguments can never add or change a program. `permissions.process.execute` stays refused.
- **Host configuration:** `[programs.<name>]` has `path` (required, absolute), `components` (required, component IDs), `inherit_env` (default `[]`, names only; `WASMCP_*` refused) and `max_parallel` (default `1`, 1 to 16). The path is checked before each run and is not digest-pinned; symlinks are followed and `wasmcp doctor` shows the target.

```toml
[programs.agy]
path = "/Users/me/.local/bin/agy"
components = ["agy-connect"]
inherit_env = []
max_parallel = 1
```

- **Isolation limits:** no shell; own process group; cleared environment with only `PATH`, `HOME`, `inherit_env` and `WASMCP_PROGRAM_DEPTH=1`; working directory is the workspace; time limit, cancellation and host exit end the whole process group (`rustix` 1.x `kill_process_group`, ADR 0015); `stdout` and `stderr` are bounded (1 MiB and 64 KiB), truncated and redacted; a busy program returns a retryable error; a host started by a program run starts no further programs. A dry run refuses every program call (ADR 0010).
- **Visibility:** a component that declares a program has risk class `L4`. `wasmcp install` and `info` print each operation with its arguments; `wasmcp doctor` prints a `programs:` line and fails when a mapped path is missing or not executable. Every run emits the telemetry event `program.run` with program, operation, duration, exit code and status, without parameter values or output.

### Access Levels of Tools of Other Servers (`~/.wasmcp/config.toml`)

A remote MCP server, Legacy STDIO bridge or A2A agent can say that its tools are read-only. `wasmcp` does not rely on that: without further configuration, these tools count as `mutating`, or as `destructive` if the server says so (ADR 0017). They are therefore not available with `--read-only-mode` and in connections and profiles with `max_access_level = "read_only"`.

```toml
[remote_mcp.docs]
url = "https://docs.example.invalid/mcp"
trust_annotations = true          # use what the server says

[legacy_stdio.files]
command = "files-mcp"

[legacy_stdio.files.access_levels] # or set single tools yourself
read_file = "read_only"
purge = "destructive"
```

- `access_levels` uses the tool names of the server, without `tool_prefix` (A2A: skill ids), and goes before `trust_annotations`. Put names with a dot in quotes: `"files.read" = "read_only"`.
- At startup, the warning `access_claims_ignored` names the tools whose claim did not count. `access_levels_unmatched` names entries that match no tool.
- If a profile names such a tool in `enabled_tools` but allows only `read_only`, `wasmcp` does not start, and the error names the tool. One of the two settings solves this.
- With `--shadow`, calls of these tools are only recorded, and `require_approval_for = ["mutating"]` covers them.
- `a2a_send_message` needs the level of the skill it names. Without `skill`, it needs the highest level among the skills of the agent, because free text can reach all of them, also those that `max_access_level` of the connection hides. The same applies to every call that continues a task with `task_id`. This level counts everywhere: read-only mode and a profile with a lower `max_access_level` refuse the call, `--shadow` only records it, and it needs an approval if it is `destructive` or listed in `require_approval_for`.
- `wasmcp call` cannot take an approval. Calls that need one work only through `wasmcp serve`.
- A skill that `max_access_level` or the profile hides cannot be named in `a2a_send_message` either, not even in a dry run. If a profile uses `enabled_tools`, list the tool of the skill as well.
- If `wasmcp` could not read the skills of an agent at startup, messages to it are `destructive`, and no skill can be named until the next start. This also happens if a skill has a blank id or an id with surrounding spaces.
- An unknown key in a server table, for example a misspelled setting, stops the start.
- `wasmcp` does not check what a tool of another server really does. Trust only servers you know.

### Project-Local Configuration (`.wasmcp.toml`)

A repository's `.wasmcp.toml` is treated as untrusted input and validated against installed component manifests before `wasmcp serve`, `wasmcp call`, or `wasmcp list` starts; it is also checked by `wasmcp doctor --workspace <dir>` and `wasmcp validate <dir>/.wasmcp.toml`:

- **Config allowlist:** Only keys listed in a component manifest's `[config].workspace_overridable_keys` may be set from `.wasmcp.toml`. Credentials, endpoints, and mode switches are host-only and rejected by `wasmcp validate` and `wasmcp install` if listed as overridable (suffixes: `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`).
- **No secret references:** Values starting with `secret:`, `env:`, or `keychain:` are refused in `.wasmcp.toml`, even for overridable keys.
- **Databases narrow only:** `[components.<id>].databases` may only rebind a SQLite alias already declared by the component manifest to a path inside `$WORKSPACE/`, and may only keep or lower the host mode (`read_write` → `read_only`, never the reverse). PostgreSQL entries are not accepted from `.wasmcp.toml`.
- **Fail-closed validation:** Any violation (unknown component, non-overridable key, secret reference, undeclared alias, path outside `$WORKSPACE/`, or mode widening) stops `wasmcp serve`, `wasmcp call`, and `wasmcp list` with an error naming the component, key/alias, and `.wasmcp.toml`.
- **Strict schema & CLI validation:** Unknown tables, keys, and database fields are rejected; `wasmcp validate <dir>/.wasmcp.toml` checks the file against installed manifests when a registry exists (or runs static checks only otherwise).
- **Profile precedence:** `--profile` → host `default_profile` in `~/.wasmcp/config.toml` → workspace `default_profile` in `.wasmcp.toml` → none. Profile names resolve exclusively among host-defined profiles in `~/.wasmcp/profiles/`. Without an active profile, `wasmcp serve` emits one `INFO` `policy.no_profile` event with the highest reachable access level, and `wasmcp doctor` prints a `profile:` line naming the active default profile and its source or "no profile active". `wasmcp doctor` fails when the default profile does not exist, as `wasmcp serve` does.

Example `<workspace>/.wasmcp.toml`:

```toml
default_profile = "analyzer"

[components.ollama-connect.config]
ollama_default_model = "llama3.2"

[components.sqlite]
databases = [
  { alias = "main", path = "$WORKSPACE/dev.db", mode = "read_only" }
]
```

### Host Resource Limits (`~/.wasmcp/config.toml`)

Host resource bounds (ADR 0011) are configured in the `[limits]` table of `~/.wasmcp/config.toml`. Every key has a default; unknown keys, zero values, and out-of-range values are rejected at startup. A workspace `.wasmcp.toml` cannot override these limits:

```toml
[limits]
# Maximum frame size for legacy STDIO, remote MCP/A2A responses and STDIO input (default 4 MiB)
max_frame_bytes = 4194304
# Maximum live pending HITL approvals (default 1024)
max_pending_approvals = 1024
```

The other keys (`max_scoped_sessions`, `max_mcp_http_sessions`, `mcp_http_session_idle_secs`, `max_a2a_tasks`, `a2a_terminal_task_retention_secs`, `a2a_active_task_retention_secs`, `max_shadow_records`, `sweep_interval_secs`) control the corresponding stores, retention, shadow ring buffer, and sweep interval; see [ADR 0011](docs/adr/0011-host-resource-bounds.md) for defaults and bounds. `max_tool_list_pages` (default 100) and `max_tools_per_server` (default 1000) bound the paged tool lists of `[remote_mcp.*]` and `[legacy_stdio.*]` servers, together with `max_frame_bytes` for all pages; a server over a limit is skipped ([ADR 0018](docs/adr/0018-tool-list-pages-of-other-servers.md)).

Built-in component `workspace_overridable_keys`:

| Component | `workspace_overridable_keys` |
|---|---|
| `claude-connect` | `claude_default_model`, `anthropic_version` |
| `git` | `default_branch` |
| `ollama-connect` | `ollama_default_model`, `ollama_embed_model` |
| `omlx-connect` | `omlx_default_model`, `omlx_embed_model`, `omlx_rerank_model` |
| `openrouter-connect` | `openrouter_default_model`, `openrouter_embed_model`, `openrouter_app_name` |
| `ref-agent` | `agent_persona` |
| `ref-ts` | `greeting_prefix` |
| `agy-connect`, `filesystem`, `memory`, `opencode-connect`, `postgres`, `sqlite` | *(none)* |

---

## Built-in & Reference Components

See [`components/README.md`](components/README.md) for the full component catalog, Cloud/Local configuration details, and a step-by-step guide to building your own components.

> [!NOTE]
> **`agy-connect` 0.3.0:** works only through the `agy` CLI and needs a `[programs.agy]` entry in `~/.wasmcp/config.toml` (ADR 0014). It has no outbound network and no config keys; see [`components/agy-connect/README.md`](components/agy-connect/README.md).

| Component | Language | Tools | Access Levels & Notes |
|---|---|---|---|
| [`components/filesystem`](components/filesystem) | Rust | `read_file`, `list_directory`, `write_file` | `read_only` / `mutating` (`supports_dry_run`), scoped to `$WORKSPACE` |
| [`components/git`](components/git) | Rust | `git_status`, `git_log`, `git_diff` | `read_only`, `idempotent`; pure-Rust `gitoxide` (`gix-object`/`gix-hash`/`gix-ignore`/`flate2`, `no-mmap`); reads loose and packed objects with deltas and applies ignore rules from `.gitignore` and `.git/info/exclude` |
| [`components/sqlite`](components/sqlite) | Rust | `tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute` | Default `mode = "read_only"` (opt-in `--db-mode main=read_write`); `insert`/`update` (`mutating`, `dry_run`), `delete`/`execute` (`destructive`, HITL); targets `wasmcp-sqlite-tool` |
| [`components/postgres`](components/postgres) | Rust | `pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute` | Local TCP & Cloud TLS (`rustls`), default `mode = "read_only"` (opt-in `--db-mode main=read_write`); `pg_insert`/`pg_update` (`mutating`, `dry_run`), `pg_delete`/`pg_execute` (`destructive`, HITL); targets `wasmcp-postgres-tool` |
| [`components/memory`](components/memory) | Rust | `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, `delete_session` | State-only `/state` capability; `delete_session` is `destructive` + HITL + guest `ACTIVE_SESSION_GUARD` |
| [`components/agy-connect`](components/agy-connect) | Rust | `agy_ask`, `agy_edit`, `agy_list_models` | `wasmcp-tool` + `wasmcp:program@0.1.0`; runs the `agy` CLI through operator-configured program `[programs.agy]` (workspace required, no outbound network, no config keys, risk class `L4`); `agy_ask` is `mutating`, `agy_edit` is `mutating` + HITL, `agy_list_models` is `read_only` |
| [`components/opencode-connect`](components/opencode-connect) | Rust | `opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_wait_session`, `opencode_list_permissions`, `opencode_create_session`, `opencode_send_prompt`, `opencode_set_model`, `opencode_interrupt_session`, `opencode_reply_permission`, `opencode_delete_session` | `wasmcp-http-tool` Local (`127.0.0.1:49374`) & Cloud (`--allow-outbound`) OpenCode V2 REST + Bearer/Basic Auth via `secret-headers`; `opencode_reply_permission` and `opencode_delete_session` require HITL |
| [`components/claude-connect`](components/claude-connect) | Rust | `claude_list_models`, `claude_send_message`, `claude_count_tokens` | `wasmcp-http-tool` Cloud (`api.anthropic.com:443`) & Local (`127.0.0.1:11434`, other ports/proxies via `--allow-outbound`); `claude_send_message` supports `dry_run` |
| [`components/ollama-connect`](components/ollama-connect) | Rust | `ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model` | `wasmcp-http-tool` Local (`127.0.0.1:11434`) & Cloud (`ollama.com:443`, other ports/proxies via `--allow-outbound`) Ollama REST API; `ollama_delete_model` is `destructive` + HITL |
| [`components/omlx-connect`](components/omlx-connect) | Rust | `omlx_list_models`, `omlx_model_status`, `omlx_load_model`, `omlx_unload_model`, `omlx_chat`, `omlx_embed`, `omlx_rerank` | `wasmcp-http-tool` Local (`127.0.0.1:8000`, other ports/hosts via `--allow-outbound`) oMLX OpenAI-compatible API; `omlx_load_model`, `omlx_unload_model`, and `omlx_chat` support `dry_run` |
| [`components/openrouter-connect`](components/openrouter-connect) | Rust | `openrouter_list_models`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`, `openrouter_chat` | `wasmcp-http-tool` Cloud (`openrouter.ai:443`) & Local (`127.0.0.1:11434`, other ports/proxies via `--allow-outbound`) OpenAI-compatible gateway; `openrouter_chat` supports `dry_run` |
| [`components/ref-agent`](components/ref-agent) | Rust | `triage_subagent` | Local `AgentTool` (`kind = "agent"`, `world wasmcp-agent`) proving `wasmcp:agent@0.2.0` isolation |
| [`components/ref-ts`](components/ref-ts) | TypeScript | `ts_inspect_text`, `ts_format_note` | Non-Rust reference component via `@bytecodealliance/componentize-js` proving unmodified WIT portability |

---

## Quick Start

Prerequisites: `rustup` with the toolchain from [`rust-toolchain.toml`](rust-toolchain.toml), which includes `rustfmt`, `clippy`, and the `wasm32-wasip2` target. Use rustup's `cargo` (`$HOME/.cargo/bin/cargo`), not a system Cargo, so the target is used. If the target is missing, run `rustup target add wasm32-wasip2`.

All commands use the registry `~/.wasmcp` by default; add `--registry <dir>` (or set `WASMCP_HOME`) to use a temporary or separate registry.

```bash
# 1. Build the host CLI and the core wasm32-wasip2 components
cargo build --release -p wasmcp-cli
for comp in filesystem git sqlite memory; do
  cargo build --release --manifest-path "components/$comp/Cargo.toml" \
    --target wasm32-wasip2 --target-dir target/wasm-components
done

# Optional: build the TypeScript reference component
npm --prefix components/ref-ts ci && npm --prefix components/ref-ts run build

# 2. Install components (extracts get-tools(), pins SHA-256, caches AOT .cwasm)
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_filesystem.wasm --manifest components/filesystem/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_git.wasm --manifest components/git/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_sqlite.wasm --manifest components/sqlite/manifest.toml
./target/release/wasmcp install target/wasm-components/wasm32-wasip2/release/wasmcp_memory.wasm --manifest components/memory/manifest.toml

# 3. Verify integrity & invoke a tool directly (try --shadow or --pooling)
./target/release/wasmcp doctor --workspace . --pooling
./target/release/wasmcp list
./target/release/wasmcp call read_file --input '{"path":"LICENSE"}' --workspace .
./target/release/wasmcp call git_status --input '{}' --workspace .
./target/release/wasmcp call save_memory --input '{"key":"k","value":"v"}' --session-id demo --shadow

# 4. Launch MCP server over STDIO (default) or Streamable HTTP (both MCP 2026-07-28 and older)
./target/release/wasmcp serve --workspace .
./target/release/wasmcp serve --transport http --host 127.0.0.1 --port 8080 --workspace . --pooling
```

The other built-in and reference components build the same way with `--target wasm32-wasip2`; the catalog in [`components/README.md`](components/README.md) links each component's build and configuration guide.

Add `wasmcp serve` (STDIO, the default transport) to an MCP client configuration:

```json
{
  "mcpServers": {
    "wasmcp": {
      "command": "/absolute/path/to/wasmc/target/release/wasmcp",
      "args": ["serve", "--workspace", "/absolute/path/to/workspace"]
    }
  }
}
```

Use absolute paths. Add `"--registry", "<dir>"` to `args` if the registry is not `~/.wasmcp`.

---

## CLI Reference

Global option (before or after a subcommand): `--registry <dir>` (env `WASMCP_HOME`; default `~/.wasmcp`).

```bash
wasmcp serve [--transport stdio|http] [--host 127.0.0.1] [--port 8080] \
             [--mcp-bearer-token <key>] [--insecure-bind] \
             [--a2a-port <port>] [--a2a-host 127.0.0.1] [--a2a-bearer-token <key>] \
             [--agent-name wasmcp] [--agent-description <text>] \
             [--admin-port <port>] [--admin-host 127.0.0.1] [--admin-bearer-token <key>] \
             [--require-session-token] [--profile <name>] [--workspace <dir>] \
             [--read-only-mode] [--shadow] [--pooling] [--pool-size <n>] [--session-id <id>]
wasmcp call <tool> [--input '<json>'] [--profile <name>] [--workspace <dir>] \
            [--dry-run] [--read-only-mode] [--shadow] [--pooling] [--pool-size <n>] \
            [--session-id <id>]
wasmcp install <component.wasm> [--manifest <manifest.toml>] \
               [--allow-outbound <HOST:PORT>]... [--db-mode <ALIAS=read_only|read_write>]...
wasmcp remove <component-id>
wasmcp list [--profile <name>] [--workspace <dir>]
wasmcp info <component-id>
wasmcp validate <manifest-profile-or-topology-path>
wasmcp doctor [--workspace <dir>] [--pooling] [--pool-size <n>]
wasmcp keygen [--out <dir>]
wasmcp sign <component.wasm> --key <signing.key> [--manifest <manifest.toml>] [--in-place]
wasmcp approvals list [--json]
wasmcp approvals confirm <id>
wasmcp approvals reject <id>
wasmcp secrets init [--passphrase]
wasmcp secrets set <name>
wasmcp secrets list
wasmcp secrets rm <name>
```

`--mcp-bearer-token` reads `WASMCP_MCP_BEARER_TOKEN`, `--a2a-bearer-token` reads `WASMCP_A2A_BEARER_TOKEN`, and `--admin-bearer-token` reads `WASMCP_ADMIN_BEARER_TOKEN`. `wasmcp call` defaults `--input` to `{}`; `--manifest` on `install` and `sign` defaults to `<component_stem>.toml` next to the `.wasm` file.

`wasmcp sign` produces `wasmcp-v2` signatures over the binary **and** the canonical manifest (everything except `signature`), so a signed component's capabilities cannot be widened by editing its manifest. Older `wasmcp-v1` signatures (binary only) still install with a deprecation warning while `trusted_keys.toml` sets `require_signed = false`, and are rejected when it sets `require_signed = true`; re-sign them with `wasmcp sign`. A signed component must use a key listed in `trusted_keys.toml` whenever that file lists any key; `require_signed = true` also rejects unsigned components. Independently, a component installed with a `wasmcp-v2` signature is never replaced by an unsigned or v1-signed manifest of the same id unless it is removed first. A change to `trusted_keys.toml` takes effect on the next call, also in a running `wasmcp serve`.

`wasmcp validate`, `wasmcp sign`, and every `wasmcp install` (with or without `--allow-outbound`) refuse invalid `permissions.network.outbound` entries; loading already-installed components intentionally skips that check so one bad manifest cannot stop `wasmcp serve`, while invocation still refuses it. `wasmcp validate` also prints a hint when a manifest declares a credential-shaped key (`_key`, `_token`, `_password`, `_secret`) outside `[config] secret_keys`. Built-in HTTP connectors ship concrete loopback ports (`11434` for `ollama-connect`, `claude-connect`, `openrouter-connect`; `8000` for `omlx-connect`; `49374` for `opencode-connect`; cloud endpoints unchanged). `agy-connect` has `outbound = []` because it does not use `wasmcp:http`; it runs the `agy` CLI through operator-configured programs. Another local port requires `wasmcp install ... --allow-outbound 127.0.0.1:<port>` (named alongside `host:port` in egress refusals); loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) stay valid for development manifests and `--allow-outbound`. Already-installed components keep their manifest until reinstalled.

### Component Risk Classes

`wasmcp` computes a risk class (`L0`–`L4`) on demand from the installed manifest's permissions (including install overrides such as `--allow-outbound` and `--db-mode`). The highest matching class applies:

| Class | Meaning | Rule |
|---|---|---|
| `L0` | isolated | none of the permissions below |
| `L1` | reads local data | filesystem read, a `read_only` SQLite database, or private persistent state |
| `L2` | changes data or uses the network | filesystem write, a `read_write` SQLite database, any PostgreSQL database, or outbound network |
| `L3` | can pass data on | a network target (outbound network or a PostgreSQL database) together with another network target or any local data access (filesystem, SQLite, private state) |
| `L4` | runs outside the sandbox | process execution, a declared program (ADR 0014), or a Legacy STDIO bridge (ADR 0004) |

Where classes are shown:
- `wasmcp install` prints `risk: <class> (<meaning>): <reasons>` from the installed manifest.
- `wasmcp info <component-id>` prints the same assessment on its `risk:` line.
- `wasmcp list` prints the class in a new fourth tab-separated column before the description (`<tool>\t<component>\t[<access level>]\t<class>\t<description>`). Local components use their installed manifest, Legacy STDIO bridges show `L4`, and remote MCP/A2A servers (and A2A lifecycle tools) show `-`.

Limits:
- **Enforces nothing:** the class changes no permission, policy, or approval rule.
- **Says nothing about trust:** it shows what a component may do at most, not whether its code or publisher is trustworthy.
- **Configuration is not included:** a component can read a credential that is not protected by `secret_keys`, whatever its class.
- **Remote servers show `-`:** the host does not know the permissions of remote MCP or A2A servers.

Example `wasmcp info filesystem` output (the digest and CWASM name depend on the build):

```text
component: filesystem
version:   0.1.0
sha256:    <SHA-256 digest of the .wasm>
cwasm:     cache/filesystem-<first 16 hex characters of sha256>.cwasm
risk:      L2 (changes data or uses the network): filesystem read: $WORKSPACE; filesystem write: $WORKSPACE
limits:    timeout_ms=10000 max_memory_mb=64 max_fuel=20000000 max_output_bytes=65536
tools (3):
  - list_directory [read_only] (idempotent=true, open_world=false, dry_run=false, approval=false)
  - read_file [read_only] (idempotent=true, open_world=false, dry_run=false, approval=false)
  - write_file [mutating] (idempotent=true, open_world=false, dry_run=true, approval=false)
```

Example `wasmcp list` output (tab-separated, risk class in column 4 before the description):

```text
list_directory	filesystem	[read_only]	L2	List entries in a workspace directory
read_file	filesystem	[read_only]	L2	Read a UTF-8 file inside the scoped workspace
write_file	filesystem	[mutating]	L2	Write a UTF-8 file inside the scoped workspace (supports dry-run preview)
```

### Dry Runs and HITL (ADR 0010)

A dry run (`dry_run: true` / `--dry-run`) skips the HITL approval only when the host itself enforces the dry run. A tool's self-declared `supports_dry_run` metadata is only a hint for agents and grants no waiver.

- **Local Wasm tool and agent components:** every dry run runs in a fresh store with all filesystem preopens read-only (`/state` is mounted read-only only if it already exists; a dry run creates nothing), no outbound network (`wasmcp:http/send` denied and WASI sockets denied), and every SQLite/PostgreSQL alias read-only (`wasmcp:http/send`, `sqlite/execute`, and `postgres/execute` return an explicit dry-run denial). Config, secrets, logging, limits, and redaction are unchanged; a component that ignores the flag fails on its first write.
- **Remote A2A skills and the host lifecycle tools `a2a_send_message` and `a2a_cancel_task`:** a dry run is answered with a local preview and never contacts the peer.
- **Remote MCP servers and legacy STDIO servers:** never host-enforced; a dry run of an approval-bound tool still returns `ApprovalRequiredError` and, once approved, runs as the remote side implements it.

Approval challenges are bound to the execution mode: an `approval_id` confirmed for a dry run never authorizes the real call (and the reverse), a mode mismatch is refused while the approval stays unconsumed, and the Admin API, local channel, and `wasmcp approvals list` show the mode.

### Local HITL Approvals (Unix)

When a tool tagged `destructive` or `requires_approval` returns an `ApprovalRequiredError`, decide the `approval_id` out of band with the local CLI (STDIO deployments need no network listener):

```bash
# List pending approvals of every running wasmcp serve process (MODE column: dry-run | real; add --json for JSON)
wasmcp approvals list

# Confirm or reject one approval_id; the CLI fans out to all running servers
wasmcp approvals confirm <approval_id>
wasmcp approvals reject <approval_id>
```

Each `wasmcp serve` process listens on `<registry>/run/approvals-<pid>.sock`; `run/` is a verified `0700` directory owned by the registry owner, the socket is `0600`, and the peer UID is checked against the registry owner. `confirm` and `reject` exit non-zero when no server accepts the decision. **Unix only:** on Windows `wasmcp approvals` reports that the Admin API (`--admin-port`, `POST /approvals/{id}/confirm|reject`) must be used instead.

### Encrypted Secret Store (ADR 0007, ADR 0012)

Keep credentials encrypted at rest in `<registry>/secrets.wcfg` (`WCFG` container, AES-256-GCM with 34-byte authenticated header, mode `0600`, atomic updates under `secrets.lock`) and reference them from `~/.wasmcp/config.toml` as `"secret:<name>"`:

```bash
# Create an empty store (uses WASMCP_SECRETS_KEY if set, otherwise generates <registry>/secrets.key;
# pass --passphrase to protect it with an Argon2id terminal passphrase instead)
wasmcp secrets init

# Add or replace a secret (hidden prompt on a terminal, or standard input — never a CLI argument)
wasmcp secrets set openrouter_api_key
wasmcp secrets set example_remote_token < /path/to/token-file

# List secret names only (alphabetical order, never values) or remove a secret
wasmcp secrets list
wasmcp secrets rm example_remote_token
```

Reference stored secrets in `~/.wasmcp/config.toml` (allowed in `components.<id>.<key>` except keys ending in `_mode`, `_address`, `_host`, `_port` or `_model`, `remote_mcp.<n>.bearer_token`, `remote_a2a.<n>.bearer_token`, and `[legacy_stdio.<n>.secrets]`; a reference anywhere else or an unresolved reference stops startup, and configurations without references need no store or key):

```toml
[secrets]
# Optional: absolute path to a regular, non-symlink 0600 key file (default: <registry>/secrets.key)
# key_file = "/path/to/secrets.key"

[components.openrouter-connect]
openrouter_api_key = "secret:openrouter_api_key"

[remote_mcp.example]
url = "https://mcp.example.invalid/mcp"
bearer_token = "secret:example_remote_token"
```

- **Key sources (checked in order; a present but unusable source is an error, never a fallback):**
  1. `WASMCP_SECRETS_KEY` environment variable (64 hex characters; legacy STDIO bridges are blocked from inheriting it).
  2. Key file: `[secrets] key_file` (must be an absolute path) or default `<registry>/secrets.key` (64 hex characters, regular file, not a symlink, mode `0600`).
  3. Interactive passphrase on a terminal only (Argon2id, only for stores created with `init --passphrase`; unattended starts such as `wasmcp serve` launched by an MCP client cannot prompt).
- **Moving an existing plaintext value into the store:**
  1. Run `wasmcp secrets init` and back up the generated key file separately (keep it out of backups and syncs that contain `secrets.wcfg`).
  2. Store the value with `wasmcp secrets set <name>` (via hidden prompt or standard input).
  3. Replace the plaintext value in `~/.wasmcp/config.toml` with `"secret:<name>"`.
  4. Verify permissions and resolution with `wasmcp doctor`.
- **Scope and limits:** The store protects against copied files (backups, cloud or dotfile sync, copied `config.toml` or `secrets.wcfg` without the key). It does **not** protect against a process running as the same user that can read the key file or `WASMCP_SECRETS_KEY`. To keep credentials out of WASM guest memory as well, use secret handles below.

### Secret Handles & Tool ABI 0.4.0 (ADR 0007, ADR 0013)

The host runs components of `wasmcp:tool@0.4.0` (`wit/wasmcp-tool.wit`) and the frozen `wasmcp:tool@0.3.0` (`wit/wasmcp-tool-0.3.wit`). The host detects the ABI from the exported interface and refuses components exporting neither. Removal of `0.3.0` is planned for `v1.0` at the earliest. All built-in tool components use `0.4.0`.

- **Manifest `[config] secret_keys`:** Lists credential keys that the host keeps out of guest memory. Every entry must be declared in `required_keys` or `optional_keys`, must not be in `workspace_overridable_keys`, and must not end in `_mode`, `_address`, `_host`, `_port`, or `_model`. `wasmcp validate` prints a hint when a declared key ending in `_key`, `_token`, `_password`, or `_secret` is missing from `secret_keys`.
- **Guest config access:** For `0.4.0` components, `config.get(key)` returns `none` for keys in `secret_keys`, while `config.is-set(key)` reports whether a declared key has a non-blank value (`false` for undeclared keys). For `0.3.0` tools and `wasmcp:agent@0.2.0` agents, `config.get(key)` still returns the value and emits one `WARN` `security.secret_read_deprecated` event per key and invocation (naming the key, never the value).
- **Host-inserted `secret-headers`:** `wasmcp:http/send` accepts `secret-headers` on `http-request`. Each entry names a header, a key from `secret_keys`, and a `secret-format`: `prefixed(prefix)` (prefix plus trimmed secret, e.g. `"Bearer "` or `""`) or `basic(username)` (HTTP Basic; `:` in `username` is refused). The host inserts secret headers only after the allowlist check passes. Undeclared or unset keys, duplicate header names, invalid header names/values, and `host`, `content-length`, `transfer-encoding`, or `connection` are refused before sending with an error that contains no secret. Headers that control connection or routing (such as `host`) are refused in ordinary `headers` as well, for both ABIs; `accept-encoding` and `range` are refused together with secret headers.
- **Response redaction:** Before returning to the guest, the host replaces inserted secrets (including JSON-escaped forms and the Base64 Basic form; secrets shorter than 4 characters are refused) in response headers, response body, and errors.

**Limits:**
- A component can send a secret to every host on its allowlist (including loopback ports).
- A server that returns a transformed secret (for example reversed) is not detected.
- Over `http://` (refused on port 443), the credential is sent unencrypted.
- A short or common secret is also replaced where it appears by chance, which can damage a response. Use long random values.
- A component of ABI `0.3.0` (or `wasmcp:agent@0.2.0`) can still read its secrets until `v1.0`.
- A key not listed in `secret_keys` remains readable via `config.get`.

**Migration (component authors):**
1. List credential keys in `[config] secret_keys` in `manifest.toml`.
2. Switch the WIT target to `wit/wasmcp-tool.wit` (`wasmcp:tool@0.4.0`).
3. Replace `config.get` presence checks with `config.is-set`, move credential headers from `headers` to `secret-headers` (`prefixed` or `basic`), and remove guest-side secret scrubbing.

**Migration (operators):**
- Already-installed `0.3.0` components keep running with no change.
- Reinstall the built-in HTTP connectors (`wasmcp install`) to activate secret-handle protection.
- A custom manifest used with a `0.4.0` connector must declare its credentials in `[config] secret_keys`; otherwise the host refuses its `secret-headers` calls.

### Network Listeners & Authentication

- **Fail-closed non-loopback binds:** MCP Streamable HTTP (`--transport http`) and A2A (`--a2a-port`) default to `127.0.0.1` and refuse to start on any non-loopback address without client authentication (loopback = `127.0.0.0/8`, `::1`, and IPv4-mapped loopback). Configure `--mcp-bearer-token` or `--require-session-token` for MCP HTTP, and `--a2a-bearer-token` for A2A (the Admin API always requires `--admin-bearer-token`).
- **MCP Bearer token & two-layer auth:** `--mcp-bearer-token` (env `WASMCP_MCP_BEARER_TOKEN`) requires `Authorization: Bearer <token>` on `POST`/`GET`/`DELETE /mcp` (constant-time comparison). When a static Bearer token is configured alongside `--require-session-token`, pass the short-TTL session token in `X-Wasmcp-Session-Token`.
- **Isolated test override (`--insecure-bind`):** Permits unauthenticated non-loopback binds on isolated test networks only and emits a `WARN` `security.insecure_bind` telemetry event per listener at startup.
- **Request body limit:** MCP HTTP, A2A, and Admin listeners reject request bodies larger than `1 MiB` with `413 Payload Too Large` before parsing.
- **Public endpoints:** the MCP HTTP `GET /healthz` (status, version, tool count, read-only flag) and the A2A Agent Card (`/.well-known/agent-card.json`, lists skills) stay unauthenticated by design; they execute nothing. The Admin API `/healthz` requires the Admin Bearer token. Embedders using `wasmcp-mcp` directly must call `check_exposure` themselves; the fail-closed rule is enforced by `wasmcp serve`.
- **TLS:** Native TLS is not built in; terminate TLS at a reverse proxy for non-loopback deployments (`wasmcp doctor` prints this reminder).

---

## Target Platforms

- **macOS:** Apple Silicon (`aarch64-apple-darwin`, macOS 15+)
- **Linux:** `x86_64` and `ARM64` (`aarch64`)

### CI

- **CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)):** pull requests run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` on `ubuntu-latest` only, after building the TypeScript reference component. Pushes to `main` and manual runs run the same job on `ubuntu-latest`, `ubuntu-24.04-arm`, and `macos-15`. A new push to a pull request cancels the outdated PR run; runs on `main` are not cancelled.
- **SDD ([`.github/workflows/sdd.yml`](.github/workflows/sdd.yml)):** `sdd gate pre-merge` on pull requests; `sdd gate pre-release` on `release/**` pushes and manual runs.
- **Security ([`.github/workflows/security.yml`](.github/workflows/security.yml)):** Trivy filesystem scan, OSV-Scanner, `cargo audit`, `cargo deny`, and `govulncheck` (when `go.mod` exists) on pull requests, pushes to `main`, a weekly schedule, and manual runs.
- **Release SBOM ([`.github/workflows/release-sbom.yml`](.github/workflows/release-sbom.yml)):** generates CycloneDX and SPDX SBOMs on published releases or manual runs.

---

## Workspace Layout

```text
.
├── .github/workflows/        # CI, SDD, security, and release-sbom workflows
├── constitution.md           # Highest-ranking permanent system rules
├── sdd.config.yaml           # SDD profiles, layers, thresholds, and test globs
├── rust-toolchain.toml       # Pinned Rust stable toolchain + wasm32-wasip2 target
├── Cargo.toml                # Cargo workspace root (Rust 2024, workspace lints)
├── CHANGELOG.md              # Release history
├── wit/
│   ├── wasmcp-tool.wit       # Canonical wasmcp:tool@0.4.0 WIT contracts
│   ├── wasmcp-tool-0.3.wit   # Frozen wasmcp:tool@0.3.0 compatibility WIT contract
│   ├── wasmcp-agent.wit      # Canonical wasmcp:agent@0.2.0 local AgentTool WIT contract
│   └── wasmcp-program.wit    # wasmcp:program@0.1.0 operator-configured programs host interface
├── crates/
│   ├── wasmcp-cli/           # `wasmcp` CLI (serve, call, install, remove, list, info, validate, doctor, approvals, secrets, keygen, sign)
│   ├── wasmcp-mcp/           # MCP STDIO & Streamable HTTP, A2A Gateway, Admin & Session API, local approval IPC
│   ├── wasmcp-policy/        # Profiles, topologies, sessions, circuit breakers, rate limits, shadowing, schema, HITL approvals, host resource limits
│   ├── wasmcp-dispatcher/    # Unified catalog (local WASM tool/agent, remote MCP, legacy STDIO, remote A2A) and routing
│   ├── wasmcp-runtime/       # Wasmtime 51 (on-demand & pooling), tool ABI 0.3.0/0.4.0, SHA-256 + Ed25519, WASI Preview 2, SQLite/PostgreSQL/HTTP, risk classes
│   ├── wasmcp-secrets/       # Host-only encrypted secret store (WCFG, AES-256-GCM, Argon2id, zeroize)
│   ├── wasmcp-telemetry/     # Structured JSON stderr telemetry, SecretString, redaction
│   ├── wasmcp-sdk/           # Guest Rust SDK
│   └── wasmcp-sdk/macros/    # #[wasmcp_tool] proc-macro crate
├── components/
│   ├── README.md             # Tabular component catalog & custom component authoring guide
│   ├── filesystem/           # Built-in filesystem.wasm + manifest.toml
│   ├── git/                  # Built-in git.wasm + manifest.toml
│   ├── sqlite/               # Built-in sqlite.wasm + manifest.toml (default read_only, 7 tools)
│   ├── postgres/             # Built-in postgres.wasm + manifest.toml (Local TCP & Cloud TLS, default read_only, 7 tools)
│   ├── memory/               # Built-in memory.wasm + manifest.toml (state-only)
│   ├── agy-connect/          # Antigravity CLI connector via operator-configured program [programs.agy]
│   ├── opencode-connect/     # Built-in OpenCode V2 HTTP connector (Local & Cloud)
│   ├── claude-connect/       # Built-in Anthropic Claude API connector (Cloud & Local)
│   ├── ollama-connect/       # Built-in Ollama REST API connector (Local & Cloud)
│   ├── omlx-connect/         # Built-in oMLX local model server connector (port 8000)
│   ├── openrouter-connect/   # Built-in OpenRouter gateway connector (Cloud & Local)
│   ├── ref-agent/            # Built-in local AgentTool reference component (wasmcp-agent)
│   └── ref-ts/               # TypeScript reference component (@bytecodealliance/componentize-js)
└── docs/
    ├── requirements.md       # Full product vision & requirements specification
    ├── arc42.md              # Architecture documentation (arc42)
    ├── docs.json             # Context7 / docs7 navigation index
    ├── todo_review.md        # 3-stage review pipeline & security-gates process note
    ├── adr/                  # Architectural Decision Records (0001–0018)
    ├── design/               # Active feature technical specifications
    ├── prd/                  # Active feature PRDs and acceptance criteria
    ├── plans/                # Active implementation plans
    ├── notes/                # Non-normative planning notes (strategic roadmap, v1.0 checklist)
    ├── img/                  # Documentation images (e.g. business_context.png)
    └── archive/              # Archived PRDs, Tech Specs, and Plans of released versions
```

---

## Development & Verification

### Prerequisites

- Rust via [`rustup`](https://rustup.rs/) — use rustup's `cargo` (`$HOME/.cargo/bin/cargo`); [`rust-toolchain.toml`](rust-toolchain.toml) selects `stable`, `rustfmt`, `clippy`, and the `wasm32-wasip2` target needed for components. A system Cargo without that target cannot build components.
- Node.js & `npm` (for building the TypeScript reference component in `components/ref-ts`)
- Python 3 (for running the Legacy STDIO MCP bridge integration tests)
- [`sdd`](https://github.com/Zheng-Bote/sdd_studio) CLI for local specification & gate checks

### Local Quality Gates

```bash
npm --prefix components/ref-ts ci && npm --prefix components/ref-ts run build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
sdd lint
sdd gate pre-merge
```

---

## Spec-Driven Development (SDD) Governance

This project enforces Spec-Driven Development with automated CI gates ([`.github/workflows/sdd.yml`](.github/workflows/sdd.yml)). Precedence in case of conflict:

1. **[`constitution.md`](constitution.md)** — Permanent system-wide architecture, security, and strict rules
2. **[`docs/adr/`](docs/adr/)** — Architectural Decision Records
3. **[`docs/design/`](docs/design/)** — Feature Technical Specifications
4. **[`docs/prd/`](docs/prd/)** — Feature PRDs and Acceptance Criteria (`AC-<n>`)
5. **[`docs/plans/`](docs/plans/)** — Implementation Plans

Finished PRDs, Tech Specs, and Plans of released versions are in [`docs/archive/`](docs/archive/).

See [`AGENTS.md`](AGENTS.md) for the issue → branch → PR workflow and test traceability conventions (`// <slug> AC-<n>: ...`).

### Architectural Decision Records

All ADRs in [`docs/adr/`](docs/adr/) are accepted:

- [ADR 0001 — Tech Stack and Workspace Layout](docs/adr/0001-tech-stack-and-workspace-layout.md)
- [ADR 0002 — Sandbox, Execution Isolation, and Capability Model](docs/adr/0002-sandbox-and-capability-isolation.md)
- [ADR 0003 — Network Transports and Authentication](docs/adr/0003-network-transports-and-authentication.md)
- [ADR 0004 — Legacy STDIO Bridge as Host-Level Process Execution](docs/adr/0004-legacy-stdio-bridge-host-process-execution.md)
- [ADR 0005 — Artifact Integrity: AOT Cache, Manifest Signing, and Audit Anchors](docs/adr/0005-artifact-integrity-and-signing.md)
- [ADR 0006 — Policy Behavior Without an Active Agent Profile](docs/adr/0006-policy-without-active-profile.md)
- [ADR 0007 — Encrypted Host Secret Store and Secret Handles](docs/adr/0007-encrypted-host-secret-store-and-secret-handles.md)
- [ADR 0008 — Local Out-of-Band Approval Channel (Unix Domain Socket)](docs/adr/0008-local-approval-channel.md)
- [ADR 0009 — Approval Socket Permissions Without a umask](docs/adr/0009-approval-socket-permissions-without-umask.md)
- [ADR 0010 — Host-Enforced Dry Runs and Mode-Bound Approvals](docs/adr/0010-host-enforced-dry-runs.md)
- [ADR 0011 — Host Resource Bounds for Stores and Bridged Frames](docs/adr/0011-host-resource-bounds.md)
- [ADR 0012 — Hidden Terminal Input for Passphrases and Secret Values](docs/adr/0012-hidden-terminal-input.md)
- [ADR 0013 — Tool ABI 0.4.0 Next to 0.3.0 and Strict Secret Handles](docs/adr/0013-tool-abi-0-4-and-strict-secret-handles.md)
- [ADR 0014 — Operator-Configured Programs as a Host Capability](docs/adr/0014-operator-configured-programs.md)
- [ADR 0015 — `rustix` for Ending Process Groups](docs/adr/0015-process-group-termination.md)
- [ADR 0016 — MCP 2026-07-28 Next to 2025-11-25](docs/adr/0016-mcp-2026-07-28-dual-era.md)
- [ADR 0017 — The Operator Decides the Access Level of Tools of Other Servers](docs/adr/0017-access-levels-of-other-servers.md)
- [ADR 0018 — Reading All Pages of the Tool List of Other Servers](docs/adr/0018-tool-list-pages-of-other-servers.md)

---

## Roadmap

### Done

- **v0.6.0 (Released):** MCP `2026-07-28` next to `2025-11-25` for `wasmcp serve` over STDIO and Streamable HTTP and for remote MCP servers and Legacy STDIO bridges (`server/discover`, `_meta`, `Mcp-*` headers; ADR 0016; `wasmcp` asks other MCP servers with `server/discover` first and uses `2026-07-28` if they speak it, otherwise `initialize`), calls bound to their client, access levels of tools of other servers decided by the operator (`trust_annotations`, `access_levels`; ADR 0017), `a2a_send_message` with the level of the skill, all pages of `tools/list` within `max_tool_list_pages` and `max_tools_per_server` (ADR 0018), the call timeout for writes to Legacy STDIO servers, serial child starts on macOS, and `wasmtime` 51.0.2.
- **v0.5.1 (Released):** Security fix: the host never opens files or URLs because of a `$ref` in a tool schema.
- **v0.5.0 (Released):** Operator-configured programs (`wasmcp:program@0.1.0`, `[[permissions.process.programs]]`, `[programs.<name>]`, `program.run` telemetry; ADR 0014 and ADR 0015) and `agy-connect` 0.3.0 through the `agy` CLI (`agy_ask`, `agy_edit`, `agy_list_models`). The HTTP connector is removed. `wasmcp serve` (`policy.no_profile`) and `wasmcp doctor` show when no agent profile is active (ADR 0006).
- **v0.4.0 (Released):** Least-privilege `.wasmcp.toml` with manifest `workspace_overridable_keys`, fail-closed non-loopback listeners with `--mcp-bearer-token`, `.cwasm` and manifest digest pinning with manifest-bound `wasmcp-v2` signatures, two-sided HITL decisions with the local out-of-band approval channel (`wasmcp approvals`), the encrypted host secret store (`wasmcp secrets`, `secret:<name>` references), secret handles with tool ABI `wasmcp:tool@0.4.0` next to frozen `0.3.0`, host-enforced dry runs with mode-bound approvals, host resource limits (`[limits]`), component risk classes (`L0`–`L4`), the oMLX connector (`components/omlx-connect`), concrete loopback ports and strict connector base addresses, and the `git` component for cloned, packed and larger repositories with ignore rules. `agy-connect` is deprecated.
- **v0.1.0 (Released):** Local STDIO MCP server, `wasmcp:tool@0.3.0` WIT contract, Wasmtime fresh-store + AOT `.cwasm` runtime, SHA-256 pinning, Agent Profiles & `.wasmcp.toml`, JSON Schema & `max_output_bytes` guardrails, HITL tokens, redacted `stderr` telemetry, Rust SDK, and `filesystem.wasm` / `git.wasm` / `sqlite.wasm`.
- **v0.2.0 (Released):** Circuit Breakers, Rate Limiters, Runtime Read-Only Kill Switch, Tool Shadowing (`--shadow`), persistent `memory.wasm`, Streamable HTTP MCP transport (`2025-11-25`) + lifecycle notifications, Remote MCP Server Proxy, Legacy STDIO MCP Wrapper Bridge, optional Wasmtime Instance Pooling (`--pooling`), and TypeScript reference component (`components/ref-ts`).
- **v0.2.1 (Released):** Host-enforced `wasmcp:http` WIT capability (`world wasmcp-http-tool`, SSRF no-redirect egress allowlisting, deadline/cancellation/size caps) and four built-in `wasm32-wasip2` agent & model connectors (`agy-connect`, `opencode-connect`, `claude-connect`, `ollama-connect`).
- **v0.3.0 (Released):** Native A2A Gateway (`/.well-known/agent-card.json`, JSON-RPC 2.0 + SSE), host-managed `A2ATool` & task lifecycle bridge, `wasmcp:agent@0.2.0` local `AgentTool` components (`components/ref-agent`), declarative multi-agent topology static validation (DAG cycles & capability overlaps), isolated Admin & Session API (two-layer Bearer + `session_token` auth), and pure-Rust Ed25519 component signing (`wasmcp keygen` / `wasmcp sign` / `trusted_keys.toml`).
- **v0.3.1 (Released):** Host-enforced `wasmcp:postgres` (`world wasmcp-postgres-tool`, local TCP & Cloud TLS) and built-in `components/postgres`, deny-by-default `read_only` + opt-in `wasmcp install --db-mode` and 7 granular tools for both PostgreSQL & SQLite, built-in `components/openrouter-connect`, unified Cloud & Local support across all 5 HTTP connectors (`--allow-outbound`), and complete component guides (`components/README.md`).

### Next

- No feature is planned before v1.0; see *Later*.

### Later

- **v1.0:** Enterprise RBAC & policy governance, OTLP tracing & deterministic trace replay, runtime TTL resource leases, hot-reload, and OCI component distribution (Kubernetes deployment blueprints explicitly out of scope for v1.0).

Full roadmap and architecture details live in [`docs/requirements.md`](docs/requirements.md).

---

## License

Licensed under the [Apache License 2.0](LICENSE).
