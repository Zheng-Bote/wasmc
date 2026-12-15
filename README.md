# wasmcp (`wasmc`)

[![CI](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/ci.yml)
[![SDD](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml/badge.svg)](https://github.com/Zheng-Bote/wasmc/actions/workflows/sdd.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
![Rust 2024](https://img.shields.io/badge/Rust-2024%20%7C%20WASI%20Preview%202-orange.svg)

[![M8ven Score](https://m8ven.ai/badge/mcp/zheng-bote-wasmc-dyzuyj?v=e7f52e05dfb00a6ff8bd03c76619914e)](https://m8ven.ai/mcp/zheng-bote-wasmc-dyzuyj?s=readme)

**Multi-Agent-Ready MCP & A2A Runtime and Tool Ecosystem based on WebAssembly Components and Wasmtime.**

`wasmcp` is a lightweight, secure, cross-platform, local-first runtime for **Model Context Protocol (MCP)** tools and **multi-agent AI workloads**. Instead of spawning full-privilege OS subprocesses for each MCP server—or relying on fragile prompt instructions to enforce agent boundaries—`wasmcp` executes portable `*.wasm` tool components inside a shared Rust/Wasmtime runtime with hard capability sandboxing, deterministic guardrails, and glass-box observability.

> [!NOTE]
> **Release Status:** **`v0.3.1` released** — builds on the dual-protocol **MCP + A2A** `v0.3.0` baseline with host-enforced **PostgreSQL** (`wasmcp:postgres`, local TCP & Cloud TLS, `components/postgres`), deny-by-default `read_only` + opt-in `--db-mode` and 7 fine-grained tools for both **PostgreSQL & SQLite**, the built-in **OpenRouter** connector (`components/openrouter-connect`), unified **Cloud & Local** support across all 5 HTTP connectors (`--allow-outbound`), and full component guides ([`components/README.md`](components/README.md)). See [`CHANGELOG.md`](CHANGELOG.md).

---

## Table of Contents

- [Why `wasmcp`?](#why-wasmcp)
- [Architecture](#architecture)
- [Security & Defense-in-Depth](#security--defense-in-depth)
- [Component Model & Single Source of Truth](#component-model--single-source-of-truth)
- [Built-in & Reference Components (`v0.3.1`)](#built-in--reference-components-v031)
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

Traditional local STDIO MCP servers ship as ad-hoc Python, Node.js, Go, or shell processes that inherit **all OS permissions** of the launching user and mix tool execution with brittle runtime environments. `wasmcp` replaces that model with:

- **Hard Capability Sandboxing:** Deny-by-default WASI Preview 2 permissions (workspace-scoped filesystem preopens, component-scoped `/state`, host-allowlisted outbound network via `wasmcp:http` with raw WASI sockets denied, host-enforced read-only-by-default SQLite & PostgreSQL with opt-in write modes, no process execution).
- **Portable Polyglot Components:** Language-independent WebAssembly Components (`*.wasm`, verified in both Rust and TypeScript) pinned via SHA-256 digests and AOT-cached (`*.cwasm`), with optional Wasmtime Instance Pooling (`--pooling`).
- **Runtime-Enforced Role Separation & Operational Guardrails:** Declarative **Agent Profiles** (`enabled_tools` / `disabled_tools`, `max_access_level`), global read-only **Kill Switch** (`--read-only-mode`), per-tool **Circuit Breakers**, **Rate Limiters**, **Tool Shadowing** (`--shadow`), strict JSON Schema zombie-parameter rejection, `max_output_bytes` truncation, and tamper-resistant Human-in-the-Loop (HITL) approval tokens.
- **Unified Multi-Backend Federation:** Serve local WASM components, remote Streamable HTTP MCP servers (`[remote_mcp.*]`), and wrapped legacy Python/Node STDIO MCP servers (`[legacy_stdio.*]`) through one uniform MCP STDIO or Streamable HTTP (`2025-11-25`) endpoint.
- **Glass-Box Observability:** Structured, trace/span-correlated JSON telemetry emitted strictly to `stderr` (keeping `stdout` pure for STDIO JSON-RPC 2.0 framing) with automatic secret and PII redaction.

---

## Architecture

Each tool invocation flows strictly downward through isolated layers. Local WASM components run inside a **fresh Wasmtime `Store` + `Instance`** backed by a shared `Engine` (on-demand or pooled) and pre-compiled AOT `Component` cache (`*.cwasm`). Full architecture documentation lives in [`docs/arc42.md`](docs/arc42.md).

```mermaid
flowchart TD
    Client["MCP Client / Peer A2A Agent / Admin Control Plane"]
    MCP["crates/wasmcp-mcp<br/>MCP (STDIO & Streamable HTTP) · A2A Gateway (Agent Card + SSE) · Admin API (/sessions)"]
    Policy["crates/wasmcp-policy<br/>Profiles · Topologies · Sessions · Circuit Breaker · Rate Limit · Shadow · Schema · HITL"]
    Dispatch["crates/wasmcp-dispatcher<br/>Unified Catalog (Local Tool/Agent, Remote MCP, Legacy STDIO, Remote A2A + Lifecycle)"]
    Runtime["crates/wasmcp-runtime<br/>Wasmtime 51 (On-Demand/Pooling) · SHA-256 + Ed25519 · Fresh Store · WASI P2 · SQLite, PostgreSQL & HTTP"]
    Remote["Remote MCP & A2A Peers<br/>(Streamable HTTP / JSON-RPC)"]
    Legacy["Legacy STDIO Bridge<br/>(Python / Node Subprocesses)"]
    Comps["components/{filesystem,git,sqlite,postgres,memory,agy,opencode,claude,ollama,omlx,openrouter,ref-agent,ref-ts}"]

    Client --> MCP --> Policy --> Dispatch
    Dispatch --> Runtime --> Comps
    Dispatch --> Remote
    Dispatch --> Legacy
```

---

## Security & Defense-in-Depth

| Layer | Mechanism | Enforcement Point |
|---|---|---|
| **1. Scoped WASI & Integrity** | SHA-256 pinning of `.wasm`, AOT `.cwasm` and canonical manifest in `~/.wasmcp/registry.lock`, verified on load into the component cache (a tampered `.cwasm` is recompiled, never executed; a modified manifest is refused); `0700` registry root checked by `wasmcp doctor`; explicit `$WORKSPACE` & `/state` preopens, egress `host:port` allowlists for `wasmcp:http` (validated by `validate`/`sign`/`install`; concrete loopback ports in built-in connectors, overridable via `--allow-outbound`), `process.execute = false` | Install & `wasmcp-runtime` |
| **2. Role Separation & Kill Switch** | Named Agent Profiles (`--profile <name>`) with mutually exclusive `enabled_tools` / `disabled_tools`, `max_access_level`, plus runtime `--read-only-mode` kill switch | Load-time, `wasmcp-policy` & `wasmcp-dispatcher` |
| **3. Resource & Resilience Guardrails** | Strict JSON Schema (`additionalProperties: false`), per-tool Circuit Breakers & Rate Limiters, Tool Shadowing (`--shadow`), fuel/memory/Epoch timeouts (`notifications/cancelled`), `max_output_bytes` truncation | `wasmcp-policy`, `wasmcp-dispatcher` & `wasmcp-runtime` |
| **4. Credential Isolation & HTTP Hardening** | Encrypted host secret store (`wasmcp-secrets`, `secrets.wcfg`, `secret:<name>` references) with `SecretString` memory/Debug hygiene; manifest `[config] secret_keys` and `wasmcp:tool@0.4.0` `secret-headers` (`prefixed`, `basic`) insert credentials into allowlisted `wasmcp:http` requests without exposing them to guest memory (`config.get` returns `none`, `config.is-set` checks presence, responses and errors are redacted); `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0` still read `secret_keys` with `WARN` `security.secret_read_deprecated` until v1.0; host-injected config, remote `bearer_token`, and legacy `secrets` are redacted via `Redactor`; fail-closed non-loopback listeners with `subtle` constant-time Bearer auth (`--mcp-bearer-token`, `--a2a-bearer-token`, `--admin-bearer-token`), `1 MiB` body limit (`413`), `Origin` DNS-rebinding guard (`403 Forbidden`); host-only `[legacy_stdio.*]` opt-in (`WASMCP_SECRETS_KEY` blocked from `inherit_env`) | `wasmcp-secrets`, `wasmcp-runtime`, `wasmcp-dispatcher`, `wasmcp-mcp`, `wasmcp-telemetry` |
| **5. Tamper-Resistant HITL** | `destructive` / `requires_approval` tools return `ApprovalRequiredError` with short-lived single-use SHA-256 `approval_id` (256-bit CSPRNG nonce, fail-closed) that an operator confirms or rejects out-of-band (Admin API `GET /approvals`, `POST /approvals/{id}/confirm`, `POST /approvals/{id}/reject`, or `wasmcp approvals list \| confirm \| reject` over the per-process Unix socket `<registry>/run/approvals-<pid>.sock`); a rejection is final for that call, and the agent's own MCP channel can never decide. Approvals are bound to the execution mode (dry run vs. real; ADR 0010) | `wasmcp-policy` & `wasmcp-dispatcher` |
| **6. Non-Fatal Containment** | Guest traps, panics, OOMs, timeouts, legacy subprocess crashes, and policy denials return MCP `isError: true` with `retryable` metadata—never crashing the host runtime | `wasmcp-runtime`, `wasmcp-dispatcher` & `wasmcp-mcp` |

- **Host resource bounds (ADR 0011):** Host-side in-memory stores (approvals, scoped sessions, MCP HTTP sessions, A2A tasks) and the shadow recorder are bounded by host-only `[limits]` in `~/.wasmcp/config.toml`; a full store refuses with a retryable `ResourceLimitError` without evicting existing entries, one periodic sweeper removes expired entries, and bridged peer frames and STDIO lines are capped at `max_frame_bytes` (default `4 MiB`) so an oversized frame emits `resource.limit_reached` and cannot exhaust host memory.

---

## Component Model & Single Source of Truth

All tool components target WASI Preview 2 and implement [`wit/wasmcp-tool.wit`](wit/wasmcp-tool.wit) (`wasmcp:tool@0.4.0`, worlds `wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-postgres-tool`, `wasmcp-http-tool`). The host also runs components built for the frozen [`wit/wasmcp-tool-0.3.wit`](wit/wasmcp-tool-0.3.wit) (`wasmcp:tool@0.3.0`); removal of `0.3.0` is planned for `v1.0` at the earliest. All built-in tool components use `0.4.0`. Local sub-agent components (`kind = "agent"`) implement [`wit/wasmcp-agent.wit`](wit/wasmcp-agent.wit) (`wasmcp:agent@0.2.0`, world `wasmcp-agent`):

- **Component `get-tools()`** is the authoritative **Single Source of Truth** for tool names, descriptions, Draft 2020-12 JSON Schemas (`inputSchema`, optional `outputSchema`), and intrinsic safety hints mapped 1:1 to MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`).
- **Component Manifests (`*.toml`)** declare scoped capabilities, resource limits, host config keys, and tightening-only policy overrides—never weakening component safety hints.
- **Project-Local `.wasmcp.toml`** merges with `~/.wasmcp/` strictly via **least-privilege intersection** and may never silently escalate global host limits or spawn legacy subprocesses.

### Project-Local Configuration (`.wasmcp.toml`)

A repository's `.wasmcp.toml` is treated as untrusted input and validated against installed component manifests before `wasmcp serve` or `wasmcp call` starts (and checked by `wasmcp doctor --workspace <dir>`):

- **Config allowlist:** Only keys listed in a component manifest's `[config].workspace_overridable_keys` may be set from `.wasmcp.toml`. Credentials, endpoints, and mode switches are host-only and rejected by `wasmcp validate` and `wasmcp install` if listed as overridable (suffixes: `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, `_user`).
- **No secret references:** Values starting with `secret:`, `env:`, or `keychain:` are refused in `.wasmcp.toml`, even for overridable keys.
- **Databases narrow only:** `[components.<id>].databases` may only rebind a SQLite alias already declared by the component manifest to a path inside `$WORKSPACE/`, and may only keep or lower the host mode (`read_write` → `read_only`, never the reverse). PostgreSQL entries are not accepted from `.wasmcp.toml`.
- **Fail-closed validation:** Any violation (unknown component, non-overridable key, secret reference, undeclared alias, path outside `$WORKSPACE/`, or mode widening) stops `wasmcp serve` and `wasmcp call` with an error naming the component, key/alias, and `.wasmcp.toml`.
- **Strict schema & CLI validation:** Unknown tables, keys, and database fields are rejected; `wasmcp validate <dir>/.wasmcp.toml` checks the file against installed manifests when a registry exists (or runs static checks only otherwise).
- **Profile precedence:** `--profile` → host `default_profile` in `~/.wasmcp/config.toml` → workspace `default_profile` in `.wasmcp.toml` → none. Profile names resolve exclusively among host-defined profiles in `~/.wasmcp/profiles/`.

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

The other keys (`max_scoped_sessions`, `max_mcp_http_sessions`, `mcp_http_session_idle_secs`, `max_a2a_tasks`, `a2a_terminal_task_retention_secs`, `a2a_active_task_retention_secs`, `max_shadow_records`, `sweep_interval_secs`) control the corresponding stores, retention, shadow ring buffer, and sweep interval; see `docs/adr/0011-host-resource-bounds.md` for defaults and bounds.

Built-in component `workspace_overridable_keys`:

| Component | `workspace_overridable_keys` |
|---|---|
| `agy-connect` | `agy_default_model` |
| `claude-connect` | `claude_default_model`, `anthropic_version` |
| `git` | `default_branch` |
| `ollama-connect` | `ollama_default_model`, `ollama_embed_model` |
| `omlx-connect` | `omlx_default_model`, `omlx_embed_model`, `omlx_rerank_model` |
| `openrouter-connect` | `openrouter_default_model`, `openrouter_embed_model`, `openrouter_app_name` |
| `ref-agent` | `agent_persona` |
| `ref-ts` | `greeting_prefix` |
| `filesystem`, `memory`, `opencode-connect`, `postgres`, `sqlite` | *(none)* |

---

## Built-in & Reference Components (`v0.3.1`)

See [`components/README.md`](components/README.md) for the full component catalog, Cloud/Local configuration details, and a step-by-step guide to building your own components.

| Component | Language | Tools | Access Levels & Notes |
|---|---|---|---|
| [`components/filesystem`](components/filesystem) | Rust | `read_file`, `list_directory`, `write_file` | `read_only` / `mutating` (`supports_dry_run`), scoped to `$WORKSPACE` |
| [`components/git`](components/git) | Rust | `git_status`, `git_log`, `git_diff` | `read_only`, `idempotent`; pure-Rust `gitoxide` (`gix-object`/`gix-hash`/`flate2`, `no-mmap`) |
| [`components/sqlite`](components/sqlite) | Rust | `tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute` | Default `mode = "read_only"` (opt-in `--db-mode main=read_write`); `insert`/`update` (`mutating`, `dry_run`), `delete`/`execute` (`destructive`, HITL); targets `wasmcp-sqlite-tool` |
| [`components/postgres`](components/postgres) | Rust | `pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute` | Local TCP & Cloud TLS (`rustls`), default `mode = "read_only"` (opt-in `--db-mode main=read_write`); `pg_insert`/`pg_update` (`mutating`, `dry_run`), `pg_delete`/`pg_execute` (`destructive`, HITL); targets `wasmcp-postgres-tool` |
| [`components/memory`](components/memory) | Rust | `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, `delete_session` | State-only `/state` capability; `delete_session` is `destructive` + HITL + guest `ACTIVE_SESSION_GUARD` |
| [`components/agy-connect`](components/agy-connect) | Rust | `agy_list_conversations`, `agy_get_conversation`, `agy_create_conversation`, `agy_update_conversation`, `agy_delete_conversation` | `wasmcp-http-tool` Local & Cloud Connect HTTP+JSON; ships `outbound = []` (`--allow-outbound 127.0.0.1:<port>` or `<host:port>` required); `agy_delete_conversation` is `destructive` + HITL |
| [`components/opencode-connect`](components/opencode-connect) | Rust | `opencode_list_sessions`, `opencode_get_session`, `opencode_get_messages`, `opencode_wait_session`, `opencode_list_permissions`, `opencode_create_session`, `opencode_send_prompt`, `opencode_set_model`, `opencode_interrupt_session`, `opencode_reply_permission`, `opencode_delete_session` | `wasmcp-http-tool` Local (`127.0.0.1:49374`) & Cloud (`--allow-outbound`) OpenCode V2 REST + Bearer/Basic Auth via `secret-headers`; `opencode_reply_permission` and `opencode_delete_session` require HITL |
| [`components/claude-connect`](components/claude-connect) | Rust | `claude_list_models`, `claude_send_message`, `claude_count_tokens` | `wasmcp-http-tool` Cloud (`api.anthropic.com:443`) & Local (`127.0.0.1:11434`, other ports/proxies via `--allow-outbound`); `claude_send_message` supports `dry_run` |
| [`components/ollama-connect`](components/ollama-connect) | Rust | `ollama_list_models`, `ollama_list_running`, `ollama_show_model`, `ollama_embed`, `ollama_chat`, `ollama_pull_model`, `ollama_delete_model` | `wasmcp-http-tool` Local (`127.0.0.1:11434`) & Cloud (`ollama.com:443`, other ports/proxies via `--allow-outbound`) Ollama REST API; `ollama_delete_model` is `destructive` + HITL |
| [`components/omlx-connect`](components/omlx-connect) | Rust | `omlx_list_models`, `omlx_model_status`, `omlx_load_model`, `omlx_unload_model`, `omlx_chat`, `omlx_embed`, `omlx_rerank` | `wasmcp-http-tool` Local (`127.0.0.1:8000`, other ports/hosts via `--allow-outbound`) oMLX OpenAI-compatible API; `omlx_load_model`, `omlx_unload_model`, and `omlx_chat` support `dry_run` |
| [`components/openrouter-connect`](components/openrouter-connect) | Rust | `openrouter_list_models`, `openrouter_get_key_info`, `openrouter_get_generation`, `openrouter_embeddings`, `openrouter_chat` | `wasmcp-http-tool` Cloud (`openrouter.ai:443`) & Local (`127.0.0.1:11434`, other ports/proxies via `--allow-outbound`) OpenAI-compatible gateway; `openrouter_chat` supports `dry_run` |
| [`components/ref-agent`](components/ref-agent) | Rust | `triage_subagent` | Local `AgentTool` (`kind = "agent"`, `world wasmcp-agent`) proving `wasmcp:agent@0.2.0` isolation |
| [`components/ref-ts`](components/ref-ts) | TypeScript | `ts_inspect_text`, `ts_format_note` | Non-Rust reference component via `@bytecodealliance/componentize-js` proving unmodified WIT portability |

---

## Quick Start

```bash
# 1. Build the host CLI and built-in wasm32-wasip2 components
cargo build --release -p wasmcp-cli
for comp in filesystem git sqlite postgres memory agy-connect opencode-connect claude-connect ollama-connect omlx-connect openrouter-connect ref-agent; do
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
./target/release/wasmcp call git_status --input '{}' --workspace .
./target/release/wasmcp call save_memory --input '{"key":"k","value":"v"}' --session-id demo --shadow

# 4. Launch MCP server over STDIO (default) or Streamable HTTP 2025-11-25
./target/release/wasmcp serve --workspace .
./target/release/wasmcp serve --transport http --host 127.0.0.1 --port 8080 --workspace . --pooling
```

---

## CLI Reference

```bash
wasmcp serve [--transport stdio|http] [--host 127.0.0.1] [--port 8080] \
             [--mcp-bearer-token <key>] [--insecure-bind] \
             [--a2a-port 9999] [--a2a-host 127.0.0.1] [--a2a-bearer-token <key>] \
             [--agent-name wasmcp] \
             [--admin-port 9998] [--admin-host 127.0.0.1] [--admin-bearer-token <key>] \
             [--require-session-token] [--profile <name>] [--workspace <dir>] \
             [--read-only-mode] [--shadow] [--pooling] [--pool-size <n>] [--session-id <id>]
wasmcp call <tool> --input '<json>' [--profile <name>] [--workspace <dir>] \
            [--dry-run] [--read-only-mode] [--shadow] [--pooling] [--pool-size <n>] \
            [--session-id <id>] [--registry <dir>]
wasmcp install <component.wasm> [--manifest <manifest.toml>] \
               [--allow-outbound <HOST:PORT>]... [--db-mode <ALIAS=read_only|read_write>]... \
               [--registry <dir>]
wasmcp remove <component-id> [--registry <dir>]
wasmcp list [--profile <name>] [--workspace <dir>] [--registry <dir>]
wasmcp info <component-id> [--registry <dir>]
wasmcp validate <manifest-profile-or-topology-path> [--registry <dir>]
wasmcp doctor [--workspace <dir>] [--pooling] [--pool-size <n>] [--registry <dir>]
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

`wasmcp sign` produces `wasmcp-v2` signatures over the binary **and** the canonical manifest (everything except `signature`), so a signed component's capabilities cannot be widened by editing its manifest. Older `wasmcp-v1` signatures (binary only) still install with a deprecation warning while `trusted_keys.toml` sets `require_signed = false`, and are rejected when it sets `require_signed = true`; re-sign them with `wasmcp sign`. The binding to the publisher is enforced only with `require_signed = true` and a trusted key; independently of that, a component installed with a `wasmcp-v2` signature is never replaced by an unsigned or v1-signed manifest of the same id unless it is removed first. A change to `trusted_keys.toml` takes effect on the next call, also in a running `wasmcp serve`.

`wasmcp validate`, `wasmcp sign`, and every `wasmcp install` (with or without `--allow-outbound`) refuse invalid `permissions.network.outbound` entries; loading already-installed components intentionally skips that check so one bad manifest cannot stop `wasmcp serve`, while invocation still refuses it. `wasmcp validate` also prints a hint when a manifest declares a credential-shaped key (`_key`, `_token`, `_password`, `_secret`) outside `[config] secret_keys`. Built-in connectors ship concrete loopback ports (`11434` for `ollama-connect`, `claude-connect`, `openrouter-connect`; `8000` for `omlx-connect`; `49374` for `opencode-connect`; `[]` for `agy-connect`, whose `agy_address` port changes; cloud endpoints unchanged). Another local port requires `wasmcp install ... --allow-outbound 127.0.0.1:<port>` (named alongside `host:port` in egress refusals); loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) stay valid for development manifests and `--allow-outbound`. Already-installed components keep their manifest until reinstalled.

### Component Risk Classes

`wasmcp` computes a risk class (`L0`–`L4`) on demand from the installed manifest's permissions (including install overrides such as `--allow-outbound` and `--db-mode`). The highest matching class applies:

| Class | Meaning | Rule |
|---|---|---|
| `L0` | isolated | none of the permissions below |
| `L1` | reads local data | filesystem read, a `read_only` SQLite database, or private persistent state |
| `L2` | changes data or uses the network | filesystem write, a `read_write` SQLite database, any PostgreSQL database, or outbound network |
| `L3` | can pass data on | a network target (outbound network or a PostgreSQL database) together with any other data access: filesystem, SQLite, private state, or another PostgreSQL database |
| `L4` | runs outside the sandbox | process execution, or a Legacy STDIO bridge (ADR 0004) |

Where classes are shown:
- `wasmcp install` prints `risk: <class> (<meaning>): <reasons>` from the installed manifest.
- `wasmcp info <component-id>` prints the same assessment on its `risk:` line.
- `wasmcp list` prints the class in a new fourth tab-separated column before the description (`<tool>\t<component>\t[<access level>]\t<class>\t<description>`). Local components use their installed manifest, Legacy STDIO bridges show `L4`, and remote MCP/A2A servers (and A2A lifecycle tools) show `-`.

Limits:
- **Enforces nothing:** the class changes no permission, policy, or approval rule.
- **Says nothing about trust:** it shows what a component may do at most, not whether its code or publisher is trustworthy.
- **Configuration is not included:** a component can read a credential that is not protected by `secret_keys`, whatever its class.
- **Remote servers show `-`:** the host does not know the permissions of remote MCP or A2A servers.

Example `wasmcp info filesystem` output:

```text
component: filesystem
version:   0.1.0
sha256:    bc41735627f68e23cfbbda568f371edab717a0e6ba3af23167f6b23ccdb8deb5
cwasm:     cache/filesystem-bc41735627f68e23.cwasm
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
- **Public endpoints:** `GET /healthz` (status, version, tool count, read-only flag) and the A2A Agent Card (`/.well-known/agent-card.json`, lists skills) stay unauthenticated by design; they execute nothing. Embedders using `wasmcp-mcp` directly must call `check_exposure` themselves; the fail-closed rule is enforced by `wasmcp serve`.
- **TLS:** Native TLS is not built in; terminate TLS at a reverse proxy for non-loopback deployments (`wasmcp doctor` prints this reminder).

---

## Target Platforms

- **macOS:** Apple Silicon (`aarch64-apple-darwin`, macOS 15+)
- **Linux:** `x86_64` and `ARM64` (`aarch64`)

---

## Workspace Layout

```text
.
├── constitution.md           # Highest-ranking permanent system rules
├── sdd.config.yaml           # SDD profiles, layers, thresholds, and test globs
├── rust-toolchain.toml       # Pinned Rust stable toolchain + wasm32-wasip2 target
├── Cargo.toml                # Cargo workspace root (Rust 2024, workspace lints)
├── CHANGELOG.md              # Release history
├── wit/
│   ├── wasmcp-tool.wit       # Canonical wasmcp:tool@0.4.0 WIT contracts
│   ├── wasmcp-tool-0.3.wit   # Frozen wasmcp:tool@0.3.0 compatibility WIT contract
│   └── wasmcp-agent.wit      # Canonical wasmcp:agent@0.2.0 local AgentTool WIT contract
├── crates/
│   ├── wasmcp-cli/           # `wasmcp` CLI binary entrypoint (serve, call, install, validate, doctor, approvals, secrets, keygen, sign)
│   ├── wasmcp-mcp/           # MCP STDIO & Streamable HTTP, A2A Gateway (Agent Card + SSE), Admin & Session API
│   ├── wasmcp-policy/        # Profiles, Topologies (DAG/Overlap), Sessions, Circuit Breaker, Rate Limit, Shadow, HITL
│   ├── wasmcp-dispatcher/    # Unified catalog (Tool/Agent WASM + Remote MCP + Legacy STDIO + Remote A2A), routing
│   ├── wasmcp-runtime/       # Wasmtime 51 (on-demand & pooling), SHA-256 + Ed25519 signing, WASI P2, SQLite, PostgreSQL & HTTP
│   ├── wasmcp-secrets/       # Host-only encrypted secret store (WCFG, AES-256-GCM, Argon2id, zeroize)
│   ├── wasmcp-telemetry/     # Structured JSON stderr telemetry, SecretString & automatic redaction
│   └── wasmcp-sdk/           # Guest Rust SDK & #[wasmcp_tool] proc-macro crate
├── components/
│   ├── README.md             # Tabular component catalog & custom component authoring guide
│   ├── filesystem/           # Built-in filesystem.wasm + manifest.toml
│   ├── git/                  # Built-in git.wasm + manifest.toml
│   ├── sqlite/               # Built-in sqlite.wasm + manifest.toml (default read_only, 7 tools)
│   ├── postgres/             # Built-in postgres.wasm + manifest.toml (Local TCP & Cloud TLS, default read_only, 7 tools)
│   ├── memory/               # Built-in memory.wasm + manifest.toml (state-only)
│   ├── agy-connect/          # Built-in Antigravity ConversationService connector (Local & Cloud)
│   ├── opencode-connect/     # Built-in OpenCode V2 HTTP connector (Local & Cloud)
│   ├── claude-connect/       # Built-in Anthropic Claude API connector (Cloud & Local)
│   ├── ollama-connect/       # Built-in Ollama REST API connector (Local & Cloud)
│   ├── omlx-connect/         # Built-in oMLX local model server connector (port 8000)
│   ├── openrouter-connect/   # Built-in OpenRouter gateway connector (Cloud & Local)
│   ├── ref-agent/            # Built-in local AgentTool reference component (wasmcp-agent)
│   └── ref-ts/               # TypeScript reference component (@bytecodealliance/componentize-js)
└── docs/
    ├── requirements.md       # Full product vision & v0.3 requirements specification
    ├── arc42.md              # Architecture documentation (arc42)
    ├── adr/                  # Architectural Decision Records
    └── archive/              # Archived PRDs, Tech Specs, and Plans per release
```

---

## Development & Verification

### Prerequisites

- Rust toolchain (`rustup` automatically picks up [`rust-toolchain.toml`](rust-toolchain.toml): `stable`, `rustfmt`, `clippy`, and `wasm32-wasip2`)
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

See [`AGENTS.md`](AGENTS.md) for the issue → branch → PR workflow and test traceability conventions (`// <slug> AC-<n>: ...`).

---

## Roadmap

- **v0.1.0 (Released):** Local STDIO MCP server, `wasmcp:tool@0.3.0` WIT contract, Wasmtime fresh-store + AOT `.cwasm` runtime, SHA-256 pinning, Agent Profiles & `.wasmcp.toml`, JSON Schema & `max_output_bytes` guardrails, HITL tokens, redacted `stderr` telemetry, Rust SDK, and `filesystem.wasm` / `git.wasm` / `sqlite.wasm`.
- **v0.2.0 (Released):** Circuit Breakers, Rate Limiters, Runtime Read-Only Kill Switch, Tool Shadowing (`--shadow`), persistent `memory.wasm`, Streamable HTTP MCP transport (`2025-11-25`) + lifecycle notifications, Remote MCP Server Proxy, Legacy STDIO MCP Wrapper Bridge, optional Wasmtime Instance Pooling (`--pooling`), and TypeScript reference component (`components/ref-ts`).
- **v0.2.1 (Released):** Host-enforced `wasmcp:http` WIT capability (`world wasmcp-http-tool`, SSRF no-redirect egress allowlisting, deadline/cancellation/size caps) and four built-in `wasm32-wasip2` agent & model connectors (`agy-connect`, `opencode-connect`, `claude-connect`, `ollama-connect`).
- **v0.3.0 (Released):** Native A2A Gateway (`/.well-known/agent-card.json`, JSON-RPC 2.0 + SSE), host-managed `A2ATool` & task lifecycle bridge, `wasmcp:agent@0.2.0` local `AgentTool` components (`components/ref-agent`), declarative multi-agent topology static validation (DAG cycles & capability overlaps), isolated Admin & Session API (two-layer Bearer + `session_token` auth), and pure-Rust Ed25519 component signing (`wasmcp keygen` / `wasmcp sign` / `trusted_keys.toml`).
- **v0.3.1 (Released):** Host-enforced `wasmcp:postgres` (`world wasmcp-postgres-tool`, local TCP & Cloud TLS) and built-in `components/postgres`, deny-by-default `read_only` + opt-in `wasmcp install --db-mode` and 7 granular tools for both PostgreSQL & SQLite, built-in `components/openrouter-connect`, unified Cloud & Local support across all 5 HTTP connectors (`--allow-outbound`), and complete component guides (`components/README.md`).
- **v1.0:** Enterprise RBAC & policy governance, OTLP tracing & deterministic trace replay, runtime TTL resource leases, hot-reload, and OCI component distribution (Kubernetes deployment blueprints explicitly out of scope for v1.0).

Full roadmap and architecture details live in [`docs/requirements.md`](docs/requirements.md).

---

## License

Licensed under the [Apache License 2.0](LICENSE).
