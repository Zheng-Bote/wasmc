---
status: active
release: v0.3.1
---
<!--
Gliederung: arc42-Template 9.1, © Dr. Peter Hruschka, Dr. Gernot Starke und Mitwirkende, https://arc42.org
Lizenz: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0), https://creativecommons.org/licenses/by-sa/4.0/
-->

# Architecture Documentation — wasmcp (`wasmc`)

Structured according to the [arc42](https://arc42.org) 9.1 template (© Dr. Peter Hruschka, Dr. Gernot Starke and contributors, [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)). `release: v0.3.1` marks the current implemented baseline (`v0.1.0` MVP + `v0.2.0`/`v0.2.1` guardrails, Streamable HTTP, bridges, pooling, `wasmcp:http`, connectors + `v0.3.0` native A2A Gateway, `A2ATool` bridge, `wasmcp:agent@0.2.0` local `AgentTool`, static multi-agent topology validation, isolated Admin & Session API, Ed25519 component signing + `v0.3.1` host-enforced `wasmcp:postgres`, PostgreSQL & SQLite default `read_only` / opt-in `--db-mode` / 7 granular tools, `openrouter-connect`, and unified Cloud & Local connectors with `--allow-outbound`).

# 1. Introduction and Goals {#section-introduction-and-goals}

## Requirements Overview {#_requirements_overview}

`wasmcp` is a local-first, cross-platform dual-protocol **MCP + A2A** runtime that executes tools and local sub-agents as isolated WebAssembly Components (WASI Preview 2) inside a shared Rust/Wasmtime host—while federating remote Streamable HTTP MCP servers, legacy STDIO MCP servers, and remote A2A peer agents behind identical runtime guardrails. System-wide invariants live in [`constitution.md`](../constitution.md), full vision and roadmap in [`docs/requirements.md`](requirements.md), and archived feature specifications (`v0.1.0`, `v0.2.0`, `v0.2.1`, `v0.3.0`, and `v0.3.1`) under `docs/archive/`.

## Quality Goals {#_quality_goals}

1. **Capability-Based Security & Isolation:** Deny-by-default WASI Preview 2 permissions, SHA-256 binary integrity pinning + optional strict Ed25519 component signing (`trusted_keys.toml`), fresh linear memory per call (both on-demand and pooled), host-enforced default-read-only SQLite & PostgreSQL (`wasmcp:sqlite`, `wasmcp:postgres` with opt-in `--db-mode` and URI/password redaction), host-enforced outbound HTTP (`wasmcp:http`) with egress allowlisting (`--allow-outbound`) and SSRF no-redirect protection, host-only legacy bridge opt-in, two-layer Bearer + short-TTL `session_token` authentication, DNS-rebinding `Origin` protection, and tamper-resistant HITL approvals. Host-enforced dry runs extend the sandbox to previews (read-only preopens including `/state`, no outbound network, read-only SQLite/PostgreSQL) and approvals are bound to the execution mode (ADR 0010).
2. **Deterministic Containment & Operational Resilience:** Strict JSON Schema input validation (zero zombie parameters), per-tool Circuit Breakers (`CircuitOpenError`), per-tool Token-Bucket Rate Limiters (`ResourceLimitError`), global read-only Kill Switch, Tool Shadowing (`--shadow`), Wasmtime fuel/memory/Epoch-Interrupted timeouts, cooperative cancellation (`notifications/cancelled`), discovery timeout resilience, `max_output_bytes` truncation, and non-fatal MCP error reporting.
3. **Glass-Box Observability & STDIO Purity:** Compact JSON-RPC 2.0 frames exclusively on `stdout`; SemVer-versioned, trace-correlated, secret-redacted JSON telemetry exclusively on `stderr` (including drained legacy subprocess `stderr`).
4. **Cross-Language Portability & Ergonomics:** Single-artifact WASI Preview 2 components authored in Rust (`#[wasmcp_tool]`) or TypeScript (`@bytecodealliance/componentize-js`) implementing unmodified `wit/wasmcp-tool.wit`, running identically on macOS (Apple Silicon) and Linux (`x86_64`, `aarch64`).

## Stakeholders {#_stakeholders}

| Role | Expectation |
|---|---|
| MCP Clients / Agent Hosts | Standards-compliant STDIO and Streamable HTTP (`2025-11-25`) JSON-RPC 2.0 (`tools/list`, `tools/call`, `notifications/cancelled`, `notifications/progress`, `notifications/tools/list_changed`) without host crashes |
| AI Developers & Operators | Simple CLI (`install`, `validate`, `doctor`, `call --dry-run/--shadow`, `serve --transport http --pooling --read-only-mode`), reproducible profiles, and auditable `stderr` logs |
| Polyglot Tool Authors | Language-agnostic `wit/wasmcp-tool.wit` contract with Rust SDK (`wasmcp-sdk`) and TypeScript reference component (`components/ref-ts`) |
| Security Reviewers | Hard runtime role boundaries (`analyzer` vs. `fixer`), zero secret leakage into LLM prompts/logs, host-only legacy opt-in, and auditable `unsafe` boundaries |

# 2. Architecture Constraints {#section-architecture-constraints}

- **Language & Runtime:** Rust (`stable`, Edition 2024, MSRV 1.97), Wasmtime 51 (Component Model + WASI Preview 2 + optional `PoolingAllocationConfig`), WIT (`wasmcp:tool@0.3.0` + `wasmcp:agent@0.2.0`), bundled `rusqlite`, `tokio-postgres` + `tokio-postgres-rustls` (`rustls` + `webpki-roots`), `ed25519-dalek` 3 for pure-Rust signing, `aes-gcm` 0.11 + `argon2` 0.6 + `zeroize` 1 + `subtle` 2 for host secret storage and constant-time comparison, `rpassword` 7 in `wasmcp-cli` only for hidden terminal input (ADR 0012), `axum` 0.8 (HTTP/1.1) + `reqwest` 0.13 (`rustls` / `aws_lc_rs`, no OpenSSL), Node/TypeScript + `@bytecodealliance/componentize-js` for `components/ref-ts`.
- **Target Platforms (`v0.3.1`):** macOS Apple Silicon (`aarch64-apple-darwin`, macOS 15+) and Linux (`x86_64`, `aarch64`).
- **Local-First Default & Optional Backends:** Every core platform service must run embedded on a single machine without an external daemon or database (requirements §19.1). Networked frontends (Streamable HTTP, A2A, Admin API), remote MCP/A2A peers, and planned pluggable storage backends (e.g., optional PostgreSQL behind host-side storage traits for events, audit, memory, artifacts, or multi-node coordination) are strictly optional and never mandatory dependencies.
- **Constitutional Rules:** Unidirectional layering, `unsafe_code = "forbid"` across all crates except one audited AOT `.cwasm` deserialization helper in `wasmcp-runtime`, zero Clippy warnings (`-D warnings`), and SDD traceability (`sdd lint`, `sdd gate pre-merge`, `sdd gate pre-release`).

# 3. Context and Scope {#section-context-and-scope}

## Business Context {#_business_context}

```mermaid
flowchart LR
    Host["MCP Client / Agent Host"] -->|"STDIO or Streamable HTTP 2025-11-25"| WASMCP["wasmcp Runtime"]
    Operator["Developer / Operator"] -->|"CLI (install, call, serve, doctor, validate)"| WASMCP
    WASMCP -->|"Redacted JSON telemetry (stderr)"| Logs["Operator / Log Collector"]
    WASMCP -->|"Scoped $WORKSPACE, /state, SQLite & PostgreSQL"| Workspace["Local Workspace, State & DBs (Local/Cloud)"]
    WASMCP -->|"SHA-256 verified .wasm / .cwasm"| Registry["~/.wasmcp/ Registry"]
    WASMCP -->|"Streamable HTTP proxy"| Remote["Remote MCP Servers"]
    WASMCP -->|"Host-enforced wasmcp:http"| Agents["Antigravity / OpenCode / Claude / Ollama / OpenRouter APIs"]
    WASMCP -->|"Host-authorized STDIO bridge"| Legacy["Legacy Python/Node MCP Servers"]
```

## Technical Context {#_technical_context}

- **Protocol Frontends:**
  - **MCP STDIO & Streamable HTTP (`2025-11-25`):** Newline-delimited JSON-RPC 2.0 and single `/mcp` endpoint (`POST`/`GET`/`DELETE`, `Mcp-Session-Id`, `Origin` guard, `/healthz`, optional two-layer `SessionStore` enforcement).
  - **A2A Protocol Gateway:** Dedicated port serving `GET /.well-known/agent-card.json` and `POST /` (JSON-RPC 2.0 + SSE `message/send`, `message/stream`, `tasks/get`, `tasks/list`, `tasks/cancel`, HITL `input-required`, `Origin` guard, optional Bearer + `SessionStore` auth).
  - **Isolated Admin & Session API:** Dedicated localhost port (`POST/GET/DELETE /sessions`, `GET /approvals`, `POST /approvals/{id}/confirm`, `POST /approvals/{id}/reject`, `GET /healthz`) protected by mandatory Bearer API key + `Origin` guard.
- **Component ABIs:** `wit/wasmcp-tool.wit` (`wasmcp:tool@0.3.0`: `wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-postgres-tool`, `wasmcp-http-tool`, host superset `wasmcp-host-tool`) and `wit/wasmcp-agent.wit` (`wasmcp:agent@0.2.0`: `wasmcp-agent` for local `AgentTool` sub-agents).
- **Local Persistence:** `~/.wasmcp/` (`registry.lock`, `trusted_keys.toml`, `manifests/`, `tools/`, `profiles/`, `cache/*.cwasm`, `state/<component_id>/`, `config.toml` including `[secrets]`, `[limits]`, `[remote_mcp.*]`, `[legacy_stdio.*]`, `[remote_a2a.*]`, plus `secrets.wcfg`, `secrets.key`, and `secrets.lock`) merged via least-privilege intersection with optional `<workspace>/.wasmcp.toml`.

# 4. Solution Strategy {#section-solution-strategy}

- **Local-First Embedded Default with Optional Backends:** Ships as a single binary launched on demand over STDIO with local `~/.wasmcp/` persistence (JSONL/SQLite/filesystem) and zero external daemon dependencies. Optional networked listeners, remote MCP/A2A bridges, and planned pluggable storage backends (embedded default, PostgreSQL optional behind host-side storage traits) extend the runtime without imposing external infrastructure on single-machine use.
- **Shared Engine + Fresh Store (+ Optional Pooling):** Pre-compile verified `.wasm` components to `.cwasm` AOT artifacts and cache `Component` instances in memory while instantiating a fresh `Store` + `Instance` per invocation—optionally backed by Wasmtime `PoolingAllocationConfig` (`--pooling`) for low-overhead concurrent virtual-memory allocation without sacrificing zero-state isolation.
- **Component as Single Source of Truth:** Extract `get-tools()` metadata inside a zero-capability sandbox at `wasmcp install`, validate every Draft 2020-12 JSON Schema, pin SHA-256 + tool metadata in `registry.lock`, and allow manifests only to tighten safety hints.
- **Unified Defense-in-Depth Pipeline across All Backends:** Local WASM components, Remote Streamable HTTP MCP servers, and Legacy STDIO MCP bridges all traverse the same ordered guardrail pipeline: Kill Switch → Agent Profile → Rate Limiter → Circuit Breaker → JSON Schema Validation → Tool Shadowing → HITL Approval → Sandboxed/Proxied Execution → `max_output_bytes` Truncation.

# 5. Building Block View {#section-building-block-view}

## Whitebox Overall System {#_whitebox_overall_system}

```mermaid
flowchart TB
    CLI["crates/wasmcp-cli"] --> MCP["crates/wasmcp-mcp (STDIO + Streamable HTTP)"]
    CLI --> Dispatcher["crates/wasmcp-dispatcher"]
    CLI --> Secrets["crates/wasmcp-secrets (WCFG Store)"]
    MCP --> Dispatcher
    Dispatcher --> Policy["crates/wasmcp-policy"]
    Dispatcher --> Runtime["crates/wasmcp-runtime"]
    Dispatcher --> Remote["remote_mcp (Streamable HTTP Proxy)"]
    Dispatcher --> Legacy["legacy_stdio (STDIO Wrapper Bridge)"]
    Policy --> Runtime
    Runtime --> Telemetry["crates/wasmcp-telemetry"]
    Dispatcher --> Telemetry
    Runtime -->|"wit/wasmcp-tool.wit"| Components["components/{filesystem,git,sqlite,postgres,memory,ref-ts,agy-connect,opencode-connect,claude-connect,ollama-connect,openrouter-connect}"]
    Components --> SDK["crates/wasmcp-sdk (+ macros) / componentize-js"]
```

## Level 2 {#_level_2}

- **`crates/wasmcp-cli`:** `clap`-based entrypoint (`serve --transport stdio|http --a2a-port --admin-port --require-session-token --pooling --read-only-mode --shadow`, `call`, `install [--allow-outbound] [--db-mode]`, `remove`, `list`, `info`, `validate` [manifests including `permissions.network.outbound`, profiles, `.wasmcp.toml`, and `[topology]` DAG/overlap checks], `doctor` [including `secrets.wcfg`/`secrets.key` permissions and `secret:<name>` resolution], `approvals`, `secrets init | set | rm | list` [hidden terminal input via `rpassword` 7, ADR 0012], `keygen`, `sign` [also validates `permissions.network.outbound`]). Opens `wasmcp-secrets` only when `config.toml` contains `secret:<name>` references and seeds the process telemetry redactor with resolved values.
- **`crates/wasmcp-mcp`:** Async MCP STDIO (`lib.rs`) & Streamable HTTP (`http.rs`), native A2A Gateway (`a2a.rs`), isolated Admin & Session API (`admin.rs`), and listener exposure checks (`exposure.rs`). Non-loopback MCP HTTP and A2A listeners fail closed without client auth (`--mcp-bearer-token` / `--require-session-token` for MCP HTTP, `--a2a-bearer-token` for A2A, mandatory `--admin-bearer-token` for Admin; overridden only by `--insecure-bind` with a startup `WARN`), with constant-time Bearer token comparison and a `1 MiB` request body limit (`413`).
- **`crates/wasmcp-dispatcher`:** Unified multi-source tool catalog (`LocalWasm`, `LocalAgent`, `RemoteMcp`, `LegacyStdio`, `RemoteA2a`, `A2aLifecycle`), discovery timeout resilience, kill switch + shadow mode + rate limiter + circuit breaker orchestration, `A2aBridge`/`A2aTaskTracker`, `tools_changed` broadcast channel, cancellation tracking, and `secret_refs` (`HostConfigFile::resolve_secrets` lookup hook so the dispatcher stays independent of `wasmcp-secrets`, `ensure_resolved` check in `Dispatcher::new`/`new_async`, line-only `config.toml` parse errors without quoting source lines, and sensitive outbound `Authorization` headers). `host_enforces_dry_run` decides whether a dry run may skip HITL approval based on the backend (local Wasm/agent and remote A2A skills enforced; host A2A lifecycle tools only where host metadata says `supports_dry_run`; remote MCP and legacy STDIO never enforced; ADR 0010). `LegacyStdio` (`legacy_stdio`) is host-level, unsandboxed OS process execution (ADR 0004, accepted) declared exclusively in host-managed `~/.wasmcp/config.toml` with `env_clear()` + allowlist (refusing `WASMCP_SECRETS_KEY` in `inherit_env`) and `kill_on_drop`, wrapped behind `wasmcp` policy/schema/HITL/telemetry guardrails and bounded by `max_frame_bytes` on its stdout and stderr frames (ADR 0011).
- **`crates/wasmcp-policy`:** `profile`, `topology` (static DAG cycle/depth + write/tool capability overlap analysis), `session` (`SessionStore` short-TTL opaque tokens), `workspace`, `validation`, `output`, `hitl` (`ApprovalStore` with mode-bound challenges, ADR 0010), `secret_eq` (`subtle` constant-time SHA-256 token comparison, ADR 0007), `circuit_breaker`, `rate_limit`, and `shadow`.
- **`crates/wasmcp-runtime`:** `manifest` (`ComponentKind::Tool`/`Agent`, `PostgresPermissions`/`PostgresMode`, `validate_outbound`), `registry` (`registry.lock` + `.cwasm` + `InstallOptions`, validating `permissions.network.outbound` on every install, and `permission_problems` covering registry root, `config.toml`, `secrets.wcfg`, and `secrets.key`), `signing` (Ed25519 + `TrustedKeyStore`), `wasi` (scoped and dry-run contexts), `sqlite`, `postgres` (local TCP + Cloud TLS `rustls`, `BEGIN TRANSACTION READ ONLY`, `statement_timeout`, URI/password redaction), `http` (egress refusals naming `host:port` and `--allow-outbound`), `host`, `bindings` (`WasmcpHostTool` + `WasmcpAgent`), and `engine` (Wasmtime 51 on-demand or pooling + 10ms epoch ticker; dry-run capability reduction in `execute_invocation`, ADR 0010).
- **`crates/wasmcp-secrets`:** Host-only leaf crate (depends on no other `wasmcp-*` crate; never used by guests; adapted from `wasm_config-mgr`) implementing the `WCFG` encrypted container (`AES-256-GCM` with 34-byte header authenticated as AAD, `Argon2id` profile 1 [19 MiB, 2 iterations, 1 lane], random salt and nonce from workspace `getrandom`), `KeyMaterial` with `zeroize` and redacting `Debug`, key file validation (regular non-symlink `0600` file), and `SecretStoreFile` with `0600` atomic writes serialized by `<registry>/secrets.lock` (ADR 0007).
- **`crates/wasmcp-telemetry`:** `TelemetryEvent`, `EventType`, `SecretString` (`Zeroizing<String>` with `[REDACTED]` `Debug` and no `Display`), `Redactor`, `StderrSink`, `WriterSink`, `BufferSink`.
- **`crates/wasmcp-sdk` & `crates/wasmcp-sdk/macros`:** Guest-only `#[wasmcp_tool]`, `ToolRegistry`, and `schemars` Draft 2020-12 schema helpers.

## Level 3 {#_level_3}

- **`components/filesystem`:** `read_file`, `list_directory`, `write_file` (`dry_run` preview), scoped to `$WORKSPACE`.
- **`components/git`:** `git_status`, `git_log`, `git_diff` built on pure-Rust `gix-object`, `gix-hash`, and `flate2` (`no-mmap`, read-only).
- **`components/sqlite`:** Default `mode = "read_only"` (opt-in `--db-mode main=read_write`), 7 tools (`tables`, `describe_table`, `query`, `insert`, `update`, `delete`, `execute`) with lazy single-tool dispatch targeting `wasmcp-sqlite-tool`.
- **`components/postgres`:** Default `mode = "read_only"` (opt-in `--db-mode main=read_write`), Local TCP & Cloud TLS, 7 tools (`pg_tables`, `pg_describe_table`, `pg_query`, `pg_insert`, `pg_update`, `pg_delete`, `pg_execute`) with lazy single-tool dispatch targeting `wasmcp-postgres-tool`.
- **`components/memory`:** `get_session_id`, `list_sessions`, `load_session`, `save_memory`, `retrieve_memory`, `delete_session` (`destructive`, HITL-gated, guest `ACTIVE_SESSION_GUARD`), scoped exclusively to `/state`.
- **`components/agy-connect`:** Antigravity `ConversationService` Connect HTTP+JSON connector (ships `outbound = []` because `agy_address` is mandatory and its port changes; Local & Cloud via `--allow-outbound 127.0.0.1:<port>` or `<host:port>`; 5 tools) targeting `wasmcp-http-tool`.
- **`components/opencode-connect`:** OpenCode V2 HTTP Server connector (Local default `127.0.0.1:49374` / `localhost:49374`; other local ports & Cloud via `opencode_url` + `--allow-outbound`; Basic/Bearer Auth; 7 tools) targeting `wasmcp-http-tool`.
- **`components/claude-connect`:** Anthropic Claude connector (Cloud `api.anthropic.com:443` & Local default `127.0.0.1:11434` / `localhost:11434`; other local ports/proxies via `anthropic_base_url` + `--allow-outbound`; 3 tools) targeting `wasmcp-http-tool`.
- **`components/ollama-connect`:** Ollama REST API connector (Local default `127.0.0.1:11434` / `localhost:11434` & Cloud `ollama.com:443`; other local ports/proxies via `ollama_base_url` + `--allow-outbound`; optional Bearer auth; 7 tools) targeting `wasmcp-http-tool`.
- **`components/openrouter-connect`:** OpenRouter OpenAI-compatible gateway connector (Cloud `openrouter.ai:443` & Local default `127.0.0.1:11434` / `localhost:11434`; other local ports/proxies via `openrouter_base_url` + `--allow-outbound`; Bearer auth; `openrouter_list_models`, `openrouter_chat_completion`, `openrouter_get_key_info`, `openrouter_get_credits`) targeting `wasmcp-http-tool`.
- **`components/ref-agent`:** Reference local `AgentTool` (`kind = "agent"`, `triage_subagent`) implementing `wit/wasmcp-agent.wit` (`world wasmcp-agent`).
- **`components/ref-ts`:** TypeScript reference component (`ts_inspect_text`, `ts_format_note`) compiled via `@bytecodealliance/componentize-js` against `wit/wasmcp-tool.wit`.

# 6. Runtime View {#section-runtime-view}

```mermaid
sequenceDiagram
    actor Client as MCP Client (STDIO / HTTP)
    participant MCP as wasmcp-mcp
    participant Disp as wasmcp-dispatcher
    participant Pol as wasmcp-policy
    participant Backend as Runtime / Remote / Legacy

    Client->>MCP: tools/call (+ optional _meta.progressToken)
    MCP-->>Client: notifications/progress (0/100)
    MCP->>Disp: invoke(DispatchRequest)
    Disp->>Pol: Kill Switch -> Profile -> Rate Limit -> Circuit Breaker -> Schema -> Shadow/HITL
    Pol-->>Disp: permitted
    Disp->>Backend: Fresh-Store WASM / Remote HTTP / Legacy STDIO
    Backend-->>Disp: Result<output_json, error> (feeds Circuit Breaker)
    Disp->>Pol: truncate_output(max_output_bytes)
    Disp-->>MCP: DispatchOutput
    MCP-->>Client: notifications/progress (100/100)
    MCP-->>Client: JSON-RPC result (content, structuredContent?, isError)
```

# 7. Deployment View {#section-deployment-view}

## Infrastructure Level 1 {#_infrastructure_level_1}

```mermaid
flowchart LR
    subgraph LocalHost["Host (macOS ARM64 / Linux x86_64 & ARM64)"]
        MCPHost["MCP Clients / Orchestrators"] -->|"STDIO or HTTP :8080/mcp"| Bin["wasmcp binary"]
        Bin --> Reg[("~/.wasmcp/ registry, .cwasm cache & state/")]
        Bin --> WS[("Scoped $WORKSPACE directory")]
        Bin -.->|"Optional [legacy_stdio.*]"| Sub["Legacy STDIO MCP Subprocesses"]
    end
    Bin -.->|"Optional [remote_mcp.*]"| Net["Remote Streamable HTTP MCP Servers"]
```

## Infrastructure Level 2 {#_infrastructure_level_2}

- Runs either on-demand over STDIO (`wasmcp serve`, local-first default) or with optional network listeners (`--transport http` on `127.0.0.1:8080`, `--a2a-port`, `--admin-port`) with `GET /healthz`.
- **Network Listener Auth & TLS (ADR 0003, accepted):** All listeners default to loopback (`127.0.0.1`). Any MCP HTTP or A2A listener bound to a non-loopback address refuses to start before opening a socket unless client authentication is configured (`--mcp-bearer-token` / `--require-session-token` for MCP HTTP, `--a2a-bearer-token` for A2A; Admin always requires `--admin-bearer-token`), unless explicitly overridden with `--insecure-bind` (which emits a `WARN` `security.insecure_bind` event). Bearer tokens are compared in constant time, and all three HTTP listeners enforce a `1 MiB` request body limit (`413`). Native TLS/mTLS is deferred to a follow-up ADR; non-loopback deployments must terminate TLS at a reverse proxy (`wasmcp doctor` prints this reminder).
- **Legacy STDIO Bridge Trust Domain (ADR 0004, accepted):** Bridged Python/Node MCP servers run as host-level, unsandboxed child OS processes inheriting the host user's OS privileges—distinct from WASM `permissions.process.execute`, which stays disabled. They may be declared only in host-managed `~/.wasmcp/config.toml` (never in `.wasmcp.toml` or agent inputs); the host does not isolate their filesystem, network, or credentials, and telemetry tags their events with `source = legacy_stdio`.
- Optional `--pooling` enables Wasmtime's pre-allocated virtual-memory pool for concurrent invocations while keeping `.cwasm` artifacts keyed by SHA-256 and `engine_fingerprint`.

# 8. Cross-Cutting Concepts {#section-concepts}

- **Security & Secret Redaction:** Every value injected via `wasmcp:config`, remote `bearer_token`, or `[legacy_stdio.<name>.secrets]` is held as `SecretString` (`Zeroizing<String>` whose `Debug` prints `[REDACTED]` and which has neither `Display` nor `Serialize`) and, except for component keys ending in `_mode`, `_address`, `_host`, `_port` or `_model`, registered in the `Redactor` of the component, remote server or bridge it belongs to, alongside built-in Bearer/API-key/password regex patterns before any telemetry, `wasmcp:logging`, legacy `stderr`, or error payload is serialized. Values resolved from the secret store are also registered in the process-wide `StderrSink` redactor before the dispatcher starts. Outbound `Authorization` headers to remote MCP and A2A servers are marked sensitive, errors returned by components are redacted before they reach the caller, `config.toml` parse errors report the line number without quoting the source line or the value, and all bearer token comparisons use `subtle::ConstantTimeEq` over SHA-256 digests.
- **Outbound Egress Allowlists & Concrete Loopback Ports (requirements §10.2 layer 6, implemented in `v0.4`):** Built-in HTTP connectors declare only concrete loopback ports (`11434` for `ollama-connect`, `claude-connect`, `openrouter-connect`; `49374` for `opencode-connect`; `[]` for `agy-connect`, whose `agy_address` port changes), keeping cloud endpoints unchanged. Other local ports require `wasmcp install ... --allow-outbound 127.0.0.1:<port>` (named alongside `host:port` in `HostHttpClient` egress refusals); loopback wildcards (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) stay valid for development manifests and `--allow-outbound`. `ComponentManifest::validate_outbound` is enforced by `wasmcp validate`, `wasmcp sign`, and every `wasmcp install`, and deliberately omitted when loading already-installed manifests so one bad manifest cannot stop `wasmcp serve` (invocation still refuses it). Installed components keep their manifest until reinstalled.
- **Project-Local `.wasmcp.toml` Trust Boundary & Threat Model (requirements §7.5; implemented):** A project-local `.wasmcp.toml` is untrusted repository input validated fail-closed at startup and by `wasmcp doctor`: only keys listed in a manifest's `[config].workspace_overridable_keys` may be set (host-only suffixes for credentials, endpoints, and modes are rejected by `validate`/`install`), `secret:`/`env:`/`keychain:` values are refused, SQLite `databases` overrides may only narrow declared aliases inside `$WORKSPACE/` (never widening `read_only` to `read_write`; PostgreSQL entries are disallowed), resource limits take the minimum, and `default_profile` follows `--profile` → host `default_profile` → workspace `default_profile` → none among host profiles.
- **Artifact Integrity & Signing (ADR 0005, accepted; decisions 1–4 implemented in `v0.4`):** `registry.lock` pins `sha256`, `cwasm_sha256` and `manifest_sha256` (canonical manifest). Manifests whose digest no longer matches are refused (on the call path and when the dispatcher builds its catalog); `cwasm_sha256` is verified before every `unsafe` `Component::deserialize`, and a mismatching artifact is recompiled from the verified `.wasm`, re-pinned and reported (`security.artifact_repinned`). All digests are verified on cache load and re-verified only when file size, mtime or inode change. New registry roots are created `0700`; existing roots keep their mode, `wasmcp doctor` fails and `wasmcp serve` warns (`security.registry_permissions`) when the root is looser than `0700` or `config.toml`, `secrets.wcfg`, or `secrets.key` is looser than `0600`. `registry.lock` and `.cwasm` writes are atomic (unique temporary file, `fsync`, rename) and serialized by an advisory file lock. Decision 4 is implemented too: Ed25519 signatures use `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}` over the canonical manifest as shipped (`signed_manifest_sha256` in `registry.lock`, so host install overrides stay possible); `wasmcp-v1` signatures (binary only) are accepted with a `security.signature_deprecated` warning while `require_signed = false` and rejected when `require_signed = true`, and `wasmcp doctor` lists them. Still open: (in `v1.0`) anchor the planned hash-chained audit log with signed host Ed25519 checkpoints.
- **Human-in-the-Loop (HITL) Escalation & Out-of-Band Channel (requirements §10.2 layer 5; two-sided decisions, local channel, and mode binding implemented in `v0.4`, ADR 0008, ADR 0009, ADR 0010):** Tools tagged `destructive` or `requires_approval = true` return `ApprovalRequiredError` with a short-lived cryptographic `approval_id` (`sha256(tool || canonical_input_json || agent_profile || dry_run || nonce || expires_at)`, 256-bit OS CSPRNG nonce; if the CSPRNG fails no challenge is issued and the call is refused). Each challenge records the execution mode (`dry_run`); verification refuses a mode mismatch without consuming the approval, so a confirmation for a dry run never authorizes the real call and the reverse, and payloads without `dry_run` default to a real call (ADR 0010). Operators decide out of band via the Admin API (`GET /approvals`, `POST /approvals/{id}/confirm`, `POST /approvals/{id}/reject`) or, for STDIO deployments without network listeners, via `wasmcp approvals list [--json] | confirm <id> | reject <id>` over a per-process Unix domain socket `<registry>/run/approvals-<pid>.sock`; listings show the mode (`MODE` column `dry-run` or `real`, `dry_run` in JSON). `run/` is a verified `0700` directory owned by the registry owner (no umask, ADR 0009), the socket is `0600`, every connection checks the peer UID against the registry owner, stale sockets are cleaned up at startup, and the CLI fans out to all running servers. Endpoint creation failures and refused foreign peers emit a WARN `security.approval_channel` event; `ApprovalStore::decide` returns typed errors (`unknown`, `expired`, `conflict`, `unavailable`). A rejection is consumed by the agent's next call as a non-retryable `PermissionError`, expiry is a distinct third outcome, and each outcome is a telemetry event (`approval.confirmed`, `approval.rejected`, `approval.expired`). The agent's MCP/A2A channel exposes no approval operation.
- **Host-Enforced Dry Runs & Sandbox Reduction (requirements §10.2 layer 5; ADR 0010, accepted):** A tool's self-declared `supports_dry_run` metadata is only a hint for agents and grants no HITL waiver. A dry run skips approval only where the host guarantees no external effect: local Wasm tool and agent components get a fresh store with every filesystem preopen (including `/state`) read-only, no outbound network (`wasmcp:http/send` denied and egress allowlist emptied; raw WASI sockets and name lookup are always denied in and outside a dry run), explicitly denied `sqlite/execute` and `postgres/execute`, and read-only SQLite/PostgreSQL aliases (`query_only`, no `execute`, `READ ONLY` transactions); config, secrets, logging, limits, and redaction are unchanged. Remote A2A skills and the host lifecycle tools `a2a_send_message` and `a2a_cancel_task` are previewed locally on a dry run without contacting the peer; remote MCP and legacy STDIO dry runs are not host-enforced, so an approval-bound dry run still requires approval.
- **Host Resource Bounds (requirements §10.3, implemented in `v0.4`, ADR 0011):** Host memory is bounded independently of guest fuel, memory, and epoch limits. Host-only `[limits]` in `~/.wasmcp/config.toml` (not overridable from `.wasmcp.toml`) sets the maximum entry count of the approval, scoped-session, MCP HTTP session, A2A gateway task, and A2A client tracker stores, their idle and retention times, the shadow ring-buffer capacity, the periodic `sweep_interval_secs`, and `max_frame_bytes` (default `4 MiB`). A full store removes expired entries and then refuses with a retryable `ResourceLimitError`, never evicting live entries; the shadow recorder keeps the newest records in a ring buffer. One periodic sweeper with weak store references removes expired entries, including MCP HTTP sessions idle without an open SSE stream and A2A tasks past their terminal or active retention. Oversized bridged frames and STDIO lines emit `resource.limit_reached` and are handled per source: a legacy STDIO stdout overflow terminates that bridge (`FRAME_TOO_LARGE`), stderr is truncated, remote MCP/A2A responses fail the call (`FRAME_TOO_LARGE`), and the host STDIO transport answers `-32700` and continues. MCP, A2A, and Admin listeners keep their `1 MiB` request body limit (`413`).
- **Encrypted Host Secret Store & Secret Handles (ADR 0007, accepted; store, CLI, references, memory hygiene, and `subtle` implemented in `v0.4` with ADR 0012; secret handles planned):** Operators keep credentials encrypted at rest in `<registry>/secrets.wcfg` via the host-only `crates/wasmcp-secrets` crate (`WCFG` container, AES-256-GCM with 34-byte header authenticated as AAD, Argon2id profile 1 [19 MiB, 2 iterations, 1 lane], random salt/nonce via workspace `getrandom`, `zeroize` `KeyMaterial`, atomic `0600` writes serialized under `secrets.lock`) and manage them with `wasmcp secrets init [--passphrase] | set <name> | rm <name> | list` (hidden terminal input via `rpassword` 7 or standard input, never CLI arguments, ADR 0012). In `~/.wasmcp/config.toml`, `secret:<name>` resolves for `components.<id>.<key>` (refused for keys ending in `_mode`, `_address`, `_host`, `_port` or `_model`, which stay readable in logs and errors), `remote_mcp.<n>.bearer_token`, `remote_a2a.<n>.bearer_token`, and `[legacy_stdio.<n>.secrets]` using key sources in order: `WASMCP_SECRETS_KEY`, key file (optional absolute `[secrets] key_file` or default `<registry>/secrets.key`, regular non-symlink `0600` file), then interactive terminal passphrase (Argon2id stores only; a present but unusable source is an error). Unresolved references, references in other fields, and `WASMCP_SECRETS_KEY` in `legacy_stdio` `inherit_env` are refused; configurations without references need no store or key, and `wasmcp doctor` checks permissions and resolution. The store protects against copied files (backups, sync, dotfiles), not against a process of the same user that can read the key file or `WASMCP_SECRETS_KEY`, and host memory wiping cannot wipe copies inside WASM guests, HTTP headers, or child environments. **Planned (separate feature, ADR 0007 decision 4):** manifest `[config] secret_keys` and WIT `wasmcp:tool@0.4.0` secret handles (`secret-headers` on `interface http`) so the host injects credentials into allowlisted outbound requests without exposing secret values to guest memory (until then, components still receive resolved values via `wasmcp:config`; deprecation warning on `config.get` planned in `v0.4`, returning `none` in `v1.0`).
- **Policy Behavior Without an Active Profile (ADR 0006, accepted):** Amends constitution Security §1 (decision 0) so the profile condition applies only when an Agent Profile is active: capability-level deny-by-default always holds, while starting without `--profile` or `default_profile` exposes all installed tools and enforces HITL for `destructive` / `requires_approval` tools. Host-wide `default_profile` precedence (`--profile` → host `default_profile` → workspace `default_profile` → no profile) is implemented; startup `INFO` event `policy.no_profile` and the `wasmcp doctor` no-profile notice remain planned for `v0.4`, and `v1.0` adds opt-in `policy.fallback = "deny"`.
- **Non-Fatal Error Model:** Protocol errors return JSON-RPC error objects (`-32700`, `-32600`, `-32601`, `-32602`, `-32002` `SessionError`); all tool, policy, HITL, rate-limit, circuit-breaker, timeout, resource, and trap failures return MCP `isError: true` structured JSON with `retryable` metadata.
- **Cooperative Cancellation:** A dedicated 10ms OS epoch ticker thread ensures Wasmtime `epoch_deadline_callback` fires promptly for WASM guests, while `tokio::select!` propagates `notifications/cancelled` to remote HTTP and legacy STDIO backends.

# 9. Architecture Decisions {#section-design-decisions}

- [ADR 0001 — Tech Stack and Workspace Layout](adr/0001-tech-stack-and-workspace-layout.md) (`accepted`): Standardizes on Rust 2024, Wasmtime + WASI Preview 2, unidirectional crate-to-layer boundaries, workspace lints, and cross-platform CI.
- [ADR 0002 — Sandbox, Execution Isolation, and Capability Model](adr/0002-sandbox-and-capability-isolation.md) (`accepted`): Establishes cached `Engine`/`.cwasm` + fresh `Store` isolation, `get-tools()` as Single Source of Truth, Epoch/Fuel/Memory guardrails, host-enforced `wasmcp:sqlite`, and tamper-resistant HITL approvals.
- [ADR 0003 — Network Transports and Authentication](adr/0003-network-transports-and-authentication.md) (`accepted`): Approves `axum` (HTTP/1.1) + `reqwest`/`rustls`, requires fail-closed auth on non-loopback listeners with constant-time token comparison and body limits, and defers native TLS to reverse proxies / a follow-up ADR.
- [ADR 0004 — Legacy STDIO Bridge as Host-Level Process Execution](adr/0004-legacy-stdio-bridge-host-process-execution.md) (`accepted`): Separates host-level unsandboxed Legacy STDIO subprocesses from WASM `permissions.process.execute`, restricts configuration to host `~/.wasmcp/config.toml`, and defines host containment boundaries and frame limits.
- [ADR 0005 — Artifact Integrity: AOT Cache, Manifest Signing, and Audit Anchors](adr/0005-artifact-integrity-and-signing.md) (`accepted`): Extends `registry.lock` integrity pinning to `cwasm_sha256` and `manifest_sha256` alongside `sha256` (verifying all three on load and `cwasm_sha256` before `unsafe` deserialization), introduces manifest-bound `wasmcp-v2` Ed25519 signatures, enforces `0700` registry permissions, and specifies signed audit-chain checkpoints.
- [ADR 0006 — Policy Behavior Without an Active Agent Profile](adr/0006-policy-without-active-profile.md) (`accepted`): Amends constitution Security §1 (decision 0) so the profile condition applies only when an Agent Profile is active, records the local single-user default exposing all installed tools (with HITL on `destructive`/`requires_approval` tools) when no profile is active, adds startup visibility and host `default_profile` precedence, and defers opt-in `deny` fallback to `v1.0`.
- [ADR 0007 — Encrypted Host Secret Store and Secret Handles](adr/0007-encrypted-host-secret-store-and-secret-handles.md) (`accepted`): Introduces the host-only `crates/wasmcp-secrets` WCFG encrypted store (AES-256-GCM, Argon2id, `zeroize`, `subtle`), `secret:<name>` config references, and `wasmcp secrets` CLI (implemented in `v0.4`), plus manifest `secret_keys` and WIT `0.4.0` secret handles so guests never see secret values (planned).
- [ADR 0008 — Local Out-of-Band Approval Channel (Unix Domain Socket)](adr/0008-local-approval-channel.md) (`accepted`): Per-process user-private Unix socket under `<registry>/run/` (`0700`/`0600`, peer-UID check) for `wasmcp approvals list | confirm | reject`, so STDIO deployments get an out-of-band approval path the agent's channel cannot reach.
- [ADR 0009 — Approval Socket Permissions Without a umask](adr/0009-approval-socket-permissions-without-umask.md) (`accepted`): Replaces the umask clause of ADR 0008 decision 1 with a verified, non-symlink `0700` `run/` directory owned by the registry owner before binding and a `0600` socket immediately afterwards, with no `libc` and no `unsafe`.
- [ADR 0010 — Host-Enforced Dry Runs and Mode-Bound Approvals](adr/0010-host-enforced-dry-runs.md) (`accepted`): Waives HITL approval for a dry run only where the host enforces it — local Wasm/agent components run with read-only preopens (including `/state`), no outbound network, and read-only SQLite/PostgreSQL; remote A2A skills, `a2a_send_message` and `a2a_cancel_task` are previewed locally; remote MCP and legacy STDIO are never waived — and binds approval challenges to the execution mode (`dry_run`), refusing mismatches without consuming the token.
- [ADR 0011 — Host Resource Bounds for Stores and Bridged Frames](adr/0011-host-resource-bounds.md) (`accepted`): Bounds host-side in-memory stores with entry limits that refuse with a retryable `ResourceLimitError` and never evict, a ring-buffer shadow recorder, idle/retention expiry and one periodic sweeper, and a `max_frame_bytes` limit (default `4 MiB`) on legacy STDIO, remote MCP/A2A responses, and the host STDIO transport, configured host-only under `[limits]` in `~/.wasmcp/config.toml`.
- [ADR 0012 — Hidden Terminal Input for Passphrases and Secret Values](adr/0012-hidden-terminal-input.md) (`accepted`): Approves `rpassword` 7 in `wasmcp-cli` only for hidden terminal prompts in `wasmcp secrets` and for unlocking passphrase-protected stores, prompting only when standard input is a terminal.

# 10. Quality Requirements {#section-quality-scenarios}

## Quality Requirements Overview {#_quality_requirements_overview}

Verified automatically on every PR via `npm --prefix components/ref-ts ci && npm --prefix components/ref-ts run build`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (149 automated tests covering Rust & TypeScript WASM tools, host-enforced SQLite & PostgreSQL default read-only / opt-in write modes, local `AgentTool` sub-agents, host `wasmcp:http`, Antigravity/OpenCode/Claude/Ollama/OpenRouter Cloud+Local connectors, Streamable HTTP, A2A Gateway & `A2ATool` bridge, Admin & Session two-layer auth, Ed25519 component signing, static topology DAG/overlap validation, Remote MCP proxy, Legacy Python STDIO bridge, and Wasmtime pooling), `sdd lint`, and `sdd gate pre-merge`.

## Quality Scenarios {#_quality_scenarios}

| Goal | Scenario | Expected Behavior |
|---|---|---|
| Binary Integrity | Installed `.wasm` binary has 1 byte modified on disk | `RuntimeEngine::call_tool` rejects execution before load with `IntegrityError` |
| State Isolation | Rust or TypeScript component increments module counter across pooled concurrent calls | Every fresh `Store` returns `count == 1` |
| Cascading Failure Containment | Tool repeatedly traps or legacy subprocess crashes mid-call | Per-tool Circuit Breaker trips `Open` and short-circuits with `CircuitOpenError` (`retryable: true`) |
| Discovery Resilience | Configured remote HTTP or legacy STDIO server is unreachable or hangs | Emits structured `WARN` telemetry and skips broken source; local WASM tools remain operational |
| Active-Session Safety | Approved `delete_session` targets currently active session ID | `memory.wasm` rejects deletion with permanent `ACTIVE_SESSION_GUARD` error |
| DNS Rebinding Defense | Browser sends `POST /mcp` with untrusted `Origin: https://evil.example.com` | Streamable HTTP server rejects request with `403 Forbidden` |
| Outbound HTTP SSRF Defense | `wasmcp-http-tool` component requests unallowlisted host/port or receives `302` redirect | `HostHttpClient` rejects request before follow with egress/redirect error (naming `host:port` and `wasmcp install --allow-outbound <host:port>`) and redacts secrets |
| Component Supply-Chain Integrity | Unsigned or untrusted-key component installed when `trusted_keys.toml` sets `require_signed = true` | `Registry::install` and `verify_component` reject component with `IntegrityError` |
| Two-Layer Session Revocation | Operator revokes session via `DELETE /sessions/{id}` on Admin API | Subsequent MCP HTTP and A2A requests using that token fail immediately with `401` + JSON-RPC `-32002` (`SessionError`) |
| Static Topology Safety | Multi-agent topology declares cyclic delegation or overlapping `write_resources` | `wasmcp validate` fails non-zero before runtime startup with exact cycle path or overlap details |
| Database Read-Only & Secret Safety | Agent invokes `insert`/`pg_insert` against default-installed DB or triggers PostgreSQL connection error | Host blocks write under `mode = "read_only"` (`SQLITE_OPEN_READ_ONLY` / `BEGIN TRANSACTION READ ONLY`) and scrubs connection URIs/passwords from errors and telemetry |
| Workspace Config Least-Privilege | Repository `.wasmcp.toml` sets a host-only/non-overridable key, secret reference, or unknown table/field | Rejected fail-closed at parse/startup before any `legacy_stdio` subprocess spawn or remote MCP/A2A discovery |
| Fail-Closed Network Listeners | Operator binds MCP HTTP or A2A listener to a non-loopback address without authentication | `wasmcp serve` refuses to start before opening any socket; with `--insecure-bind` it starts and emits a `WARN` `security.insecure_bind` telemetry event |
| Executed-Artifact Integrity | Attacker overwrites `cache/*.cwasm` with another valid AOT artifact or widens an installed manifest | `.cwasm` digest mismatch: never deserialized, recompiled from the verified `.wasm`, re-pinned, `WARN` `security.artifact_repinned`; manifest digest mismatch: component refused with `IntegrityError` |
| Signed Capabilities | Attacker adds an `outbound` entry to a signed component's manifest before installation | The `wasmcp-v2` signature covers the canonical manifest digest and no longer verifies: `wasmcp install` fails with `IntegrityError`. Binding to the publisher is enforced only with `require_signed = true` and a trusted key; with `require_signed = false` the attacker could strip the signature, but a component already installed with a v2 signature is never replaced by an unsigned or v1-signed manifest without an explicit `wasmcp remove` |
| Operator Veto | An agent retries a destructive call that the operator rejected, or tries to approve its own call over MCP | The rejected `approval_id` fails once with a non-retryable `PermissionError` and is consumed; MCP exposes no approval method (`-32601`) and a self-supplied unconfirmed `approval_id` is refused |

# 11. Risks and Technical Debt {#section-technical-risks}

Open security and hardening gaps until `v0.4` is implemented (tracked in [`docs/requirements.md`](requirements.md) §22 "Version 0.4" and ADRs 0003–0007):

1. **Plaintext Host Secrets & Guest Memory Exposure (Partly Solved in `v0.4`; Secret Handles Open, ADR 0007):** Encrypted at-rest storage (`crates/wasmcp-secrets`, `secrets.wcfg`, `secret:<name>` references, `wasmcp secrets` CLI, `SecretString` memory/`Debug` hygiene, and `subtle` token comparison) is now implemented, protecting credentials against copied files, backups, and syncs (though a process of the same user with access to the key file or `WASMCP_SECRETS_KEY` can still decrypt the store). **Still open:** resolved secrets still enter guest linear memory via `wasmcp:config`; manifest `secret_keys` and WIT `wasmcp:tool@0.4.0` secret handles (`secret-headers`) remain planned for a separate feature (and `v1.0` deprecation removal).
2. **Native TLS / mTLS Termination Deferred (Follow-up ADR, ADR 0003):** Non-loopback listeners now enforce fail-closed authentication, constant-time Bearer checks, and `1 MiB` body limits, but native TLS/mTLS termination remains deferred to a follow-up ADR; non-loopback deployments must terminate TLS at a reverse proxy.

Ongoing design and roadmap items:

3. **Git Packfile Support in `components/git` (Low/Medium):** `git.wasm` reads loose Git objects and `packed-refs` purely in WASI Preview 2 without `mmap`; repositories heavily compacted into `.pack` files require pure-Rust packfile decoding in a future release.
4. **Legacy STDIO Subprocess Trust Boundary (ADR 0004, accepted):** Legacy Python/Node subprocesses run as unsandboxed host-level OS processes rather than WASM sandboxes; mitigated by host-only `config.toml` opt-in, `env_clear()`, `kill_on_drop(true)`, redacted `stderr` drain, and full `wasmcp` policy/schema/HITL/circuit-breaker guardrails.
5. **Enterprise & Standalone Multi-Agent Scale (Planned `v1.0`, gated on `v0.4`):** Enterprise policy engine, RBAC & multi-tenancy, hash-chained audit logs with signed anchors, OTLP distributed tracing + deterministic trace replay, TTL exclusive resource leases, hot-reload, and OCI component distribution are scoped for `v1.0` after `v0.4` hardening lands (Kubernetes deployment blueprints are explicitly excluded from `v1.0`).
6. **Dry-Run Semantic Limits (ADR 0010, accepted):** Host enforcement guarantees no external effect for local components (read-only preopens including `/state`, no outbound network, read-only SQLite/PostgreSQL), but it does not cover remote backends: an approval-bound dry run of a remote MCP or legacy STDIO tool still asks for approval and, once confirmed, executes as the remote side implements it; A2A skills, `a2a_send_message` and `a2a_cancel_task` are previewed locally, while the read-only `a2a_task_status` and `a2a_list_tasks` are not dry-run tools and simply read. Raw WASI sockets (`wasi:sockets` TCP connect/listen, UDP, and name lookup) are not supported for guest components in v0.4 and are explicitly denied in and outside a dry run; `permissions.network.outbound` governs only `wasmcp:http`, and database access goes through `wasmcp:sqlite` / `wasmcp:postgres`. A dry run still exposes a tool's read capabilities without HITL approval (reads remain governed by access levels and profiles), so it is not a confidentiality boundary.

# 12. Glossary {#section-glossary}

| Term | Definition |
|---|---|
| **MCP** | Model Context Protocol — JSON-RPC 2.0 protocol (`STDIO` / `Streamable HTTP 2025-11-25`) for structured tools |
| **WIT** | WebAssembly Interface Types — ABI specification language for the WebAssembly Component Model |
| **WASI Preview 2** | Capability-based WebAssembly System Interface standardized on the Component Model (`wasm32-wasip2`) |
| **Fresh Store** | Per-invocation Wasmtime `Store` + `Instance` created from a cached `Component` (on-demand or pooled) and destroyed after execution |
| **Tool Shadowing** | Dev/staging guardrail (`--shadow`) turning mutating/destructive invocations into recorded no-op responses |
| **HITL** | Human-in-the-Loop — out-of-band human confirmation bound via cryptographic `approval_id` |
