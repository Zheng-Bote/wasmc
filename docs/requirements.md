# Requirements Specification

# wasmcp

## Multi-Agent-Ready MCP & A2A Runtime and Tool Ecosystem based on WebAssembly Components

- **Version:** 0.3 (MVP + Multi-Agent MCP/A2A Architecture & Hardening)
- **Status:** Draft
- **Author:** Robert
- **Architectural Reference:** Adapted from *Design Multi-Agent AI Systems Using MCP and A2A* (Gigi Sayfan, 2026)

---

# 1. Vision

`wasmcp` is a lightweight, secure, cross-platform, local-first runtime for **Model Context Protocol (MCP)** tools and **multi-agent AI workloads**, built on **WebAssembly Components (WASI Preview 2)** and **Wasmtime**.

The project aims to provide:

- Standards-compliant MCP tool execution (JSON-RPC 2.0)
- Hard, capability-based security (replacing prompt-only and OS-user boundaries)
- Portable, language-independent tool packaging (`*.wasm`)
- Role- and agent-scoped tool profiles (`read_only` vs. `mutating` / `destructive`)
- Deterministic runtime guardrails (schema validation, resource metering, timeouts, circuit breakers, and Human-in-the-Loop escalation)
- Glass-box observability (structured tracing, raw tool execution logs, and automatic redaction)
- Simplified local-first deployment with a clean architectural path to **multi-agent orchestration** and the **Agent-to-Agent (A2A)** protocol

Instead of launching separate, full-privilege OS processes for each MCP server—or relying on fragile prompt instructions to enforce agent boundaries—`wasmcp` executes tools (and, in future releases, composable middleware and sub-agent components) as isolated WebAssembly Components inside a shared Wasmtime runtime.

---

# 2. Problem Statement

Current MCP servers and multi-agent AI frameworks are typically distributed as ad-hoc Python, Node.js, Go, Rust, or shell processes. As documented in real-world multi-agent deployments, this architecture causes critical engineering and security problems:

- **Full-Privilege Local STDIO Servers:** Local STDIO MCP servers inherit *all* OS permissions of the launching user, creating severe blast-radius and data-exfiltration risks when running third-party tools.
- **Runtime & Packaging Fragility:** Language-specific runtimes, dependency conflicts, and brittle file-extension dispatch (`.py`, `.sh`, `.js`) complicate deployment and reproducibility.
- **Prompt-Only Agent Boundaries:** Multi-agent teams (e.g., separating a read-only *Analyzer* from a mutating *Fixer*) often rely solely on system prompts rather than hard runtime capability enforcement.
- **Configuration Gap in MCP SDKs:** Standard MCP servers lack a uniform mechanism for host-managed configuration and secret injection, risking credential leakage into LLM prompts, tool arguments, or logs.
- **Subprocess & Async Event-Loop Friction:** Managing external MCP/A2A client processes creates lifecycle leaks, sync/async event-loop clashes, and high connection/startup overhead.
- **Expanded Failure Surface in Multi-Agent Systems:** Hallucinated tool arguments ("zombie parameters"), runaway retry loops, self-DoS via expensive queries, cascading timeouts, and black-box debugging across chained tool/agent calls.

`wasmcp` addresses these issues through:

- **WebAssembly Components & WASI Preview 2:** Single-artifact, language-agnostic components with linear-memory isolation and microsecond instantiation.
- **Wasmtime Capability Sandboxing & Metering:** Deny-by-default WASI capabilities, CPU fuel limits, memory caps, and wall-clock timeouts.
- **Declarative Profiles & Runtime Guardrails:** Enforced allowlists/denylists, strict JSON Schema validation, dry-run/HITL hooks, and structured error/trace semantics.
- **Unified Tool & Protocol Abstraction:** Local WASM tools in MVP, scaling seamlessly to remote MCP servers, local sub-agent components (`AgentTool`), and remote A2A agents (`A2ATool`).

---

# 3. Goals

## 3.1 Primary Goals (MVP — v0.1)

Provide a production-quality local runtime capable of:

- Hosting MCP-compatible tools dynamically loaded as WASM Components (WASI Preview 2)
- Implementing the full MCP JSON-RPC 2.0 tool lifecycle (`initialize` with protocol version negotiation, `notifications/initialized`, `tools/list` with JSON Schema `inputSchema`, optional `outputSchema`, and standard MCP `ToolAnnotations`, `tools/call`, plus `notifications/cancelled`) over STDIO
- Enforcing deny-by-default, **scoped** WASI capability security, SHA-256 binary integrity pinning, and deterministic resource limits (wall-clock timeout with Epoch Interruption, memory, fuel, and `max_output_bytes`)
- Treating the WASM Component (`get-tools()`) as the **Single Source of Truth** for tool metadata while manifests govern capabilities, limits, and host policy overrides
- Supporting declarative **Agent Profiles** (`enabled_tools` / `disabled_tools` and `read_only` vs. `mutating` enforcement) and project-local `.wasmcp.toml` workspace configuration
- Enforcing strict pre-execution **JSON Schema validation** (rejecting unknown/zombie parameters), **output-size truncation** (preventing context-window blowups), tamper-resistant HITL approval tokens, and returning **non-fatal structured tool errors** so LLM agents can self-correct
- Injecting scoped per-component configuration and secrets from the host without exposing them to LLM context
- Emitting structured, correlation-ID-linked observability logs with automatic secret/PII redaction
- Supporting macOS (Apple Silicon) and Linux (`x86_64`, `ARM64`)

## 3.2 Secondary Goals (Multi-Agent & A2A Platform — Post-MVP)

Provide the architectural foundation for:

- **Dual-Protocol Runtime (MCP + A2A):** Streamable HTTP MCP transport (`2026-07-28` and `2025-11-25`) for structured tool/API calls alongside **A2A (JSON-RPC 2.0 + SSE)** for stateful, coarse-grained inter-agent delegation (`/.well-known/agent-card.json`)
- **Unified Tool Abstraction:** Aggregating local WASM tools, remote MCP tools, local sub-agent components (`AgentTool`), and remote A2A agent skills (`A2ATool`) behind one catalog
- **Composable Wasm Middleware:** Pluggable interceptor components for compliance/alignment guardrails, HITL approval workflows, circuit breakers, PII redaction, and runtime conflict/lock management
- **Session Management & Durable State:** Short-TTL scoped sessions, Admin API, memory/checkpointing components, and idempotent workflow recovery
- **Distributed Operations & Ecosystem:** Signed components, remote/OCI registries, control-plane vs. worker-plane cluster deployment, OpenTelemetry distributed tracing, and enterprise policy governance

These secondary goals inform the MVP interfaces and data models, but their implementation is explicitly out of scope for v0.1.

---

# 4. Non-Goals (MVP — v0.1)

The following capabilities are explicitly excluded from the v0.1 MVP:

- A2A server/client runtime and SSE streaming gateway (slated for v0.3)
- Remote MCP transport / Streamable HTTP server & client proxy (slated for v0.2)
- Built-in LLM provider abstraction or autonomous agent loop (hosts such as Claude, Cursor, AI-6, or external orchestrators drive the LLM loop in MVP)
- Admin API and multi-tenant session server (slated for v0.3)
- Remote registry, tool marketplace, and OCI image distribution
- UI application (web or chat frontend)
- MCP Resources, MCP Prompts, and MCP Sampling (tools-first focus; resources and prompts can be exposed as standard tools where needed)
- Authentication providers / enterprise RBAC engine
- Cluster / multi-node execution and persistent runtime daemons
- Windows support

---

# 5. Target Platforms

## Supported (MVP)

### macOS
- Apple Silicon (`arm64`)
- macOS 15+

### Linux
- `x86_64`
- `aarch64` (ARM64)

## Future
- Windows
- BSD
- OCI component artifacts / container deployment (Kubernetes explicitly deferred beyond v1.0)

---

# 6. Architecture Overview

## 6.1 MVP Runtime Architecture (v0.1)

```text
           MCP Client / Agent Host
                     │
         (JSON-RPC 2.0 over STDIO)
                     ▼
             wasmcp-mcp-server
                     │
                     ▼
     Policy, Profile & Guardrail Layer
  (Agent Profile filter, JSON Schema check,
   access-level gate, timeout/rate guards)
                     │
                     ▼
         Dispatcher & Tool Manager
   (Manifest resolution, tool routing,
    structured trace/span correlation)
                     │
                     ▼
          Wasmtime Runtime Engine
 (Fresh Store, WASI P2 Capabilities, Fuel &
  Memory limits, Scoped Config Injection)
                     │
      ┌──────────────┼──────────────┬──────────────┐
      ▼              ▼              ▼              ▼
  fs.wasm        git.wasm     sqlite.wasm    memory.wasm
```

## 6.2 Multi-Agent Dual-Protocol Target Architecture (Post-MVP)

In multi-agent systems, **MCP** handles fine-grained, structured tool execution while **A2A** handles coarse-grained, stateful delegation between autonomous agents. `wasmcp` is designed to evolve cleanly into this dual-protocol substrate:

```text
                    External Users / Clients / Peer Agents
                       │                             │
          (MCP: STDIO / Streamable HTTP)    (A2A: JSON-RPC 2.0 + SSE,
                       │                     /.well-known/agent-card.json)
                       ▼                             ▼
        ┌──────────────────────────────────────────────────────────┐
        │                  wasmcp Protocol Gateway                 │
        │        MCP Frontend │ A2A Gateway │ Admin/Session API    │
        └────────────────────────────┬─────────────────────────────┘
                                     ▼
        ┌──────────────────────────────────────────────────────────┐
        │          Composable Guardrail & Middleware Pipeline      │
        │  Auth/Session │ Schema & Policy │ HITL Gate │ Telemetry  │
        └────────────────────────────┬─────────────────────────────┘
                                     ▼
        ┌──────────────────────────────────────────────────────────┐
        │           Unified Dispatcher & Tool Manager              │
        │  Profile Filtering (enabled_tools / disabled_tools)      │
        ├─────────────┬──────────────┬──────────────┬──────────────┤
        ▼             ▼              ▼              ▼
  Local WASM     Remote MCP     Local Agent    Remote A2A
  Components     Proxies        Components     Skill Proxies
  (Wasmtime)    (Streamable    (AgentTool)     (A2ATool via
                  HTTP)                        Host Pump)
```

---

# 7. Core Components

## 7.1 Protocol Frontends

### MCP Frontend (MVP)
Responsibilities:
- Full MCP Data Layer over **JSON-RPC 2.0**:
  - `initialize` (with protocol version negotiation and server capability advertisement) for the versions up to `2025-11-25`
  - MCP `2026-07-28` over STDIO and Streamable HTTP (ADR 0016): `server/discover`, and protocol version and client capabilities in `_meta` of every request instead of `initialize`. The era is decided per request; an incomplete request is refused with `-32602`, an unsupported version with `-32022`. Approvals stay out-of-band: `inputResponses` never count as an approval
  - `notifications/initialized` (one-way notification; no response emitted)
  - `notifications/cancelled` (cancels in-flight tool execution via Wasmtime Epoch Interruption and async host abort). It reaches only calls of the same STDIO connection or the same HTTP session; over HTTP without `Mcp-Session-Id` it has no effect. An HTTP client that disconnects cancels its running call (ADR 0016)
  - Session of a call: with a scoped session token always the session of the token, and another `_meta.session_id` is refused with `-32602`; otherwise `_meta.session_id`, then the session of the transport (ADR 0016)
  - `tools/list` (returning `name`, `description`, JSON Schema `inputSchema`, optional `outputSchema`, and standard MCP **`ToolAnnotations`** mapped 1:1 from WIT metadata: `readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`)
  - `tools/call` (returning MCP `content` blocks, optional `structuredContent` matching `outputSchema`, and `isError` flags)
  - Standard JSON-RPC error responses (`-32601` Method not found, `-32602` Invalid params / Unknown tool)
- Lifecycle Notifications (Post-MVP / v0.2+):
  - `notifications/progress` for long-running tool invocations and A2A tasks
  - `notifications/tools/list_changed` for dynamic registry updates and hot-reload
- Transport (MVP): **STDIO** using newline-delimited compact JSON (single-line framing; stderr reserved exclusively for structured diagnostics/logs).
- Transport (Post-MVP): Streamable HTTP (`2026-07-28` and `2025-11-25`) for remote/networked servers. With `2026-07-28` there is no session and `Mcp-Session-Id` is ignored; `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name` and the `Mcp-Param-*` headers must match the body, otherwise the request is refused with HTTP 400 and `-32020` (ADR 0016).

### A2A Gateway & Admin API (Post-MVP)
- **A2A Protocol Endpoint** (dedicated port, e.g. `:9999`): serves `GET /.well-known/agent-card.json` (discovery & health probe) and `POST /` (JSON-RPC 2.0 + SSE streaming + task lifecycle).
- **Admin & Session API** (isolated port, e.g. `:9998`): manages time-bounded scoped sessions (`POST /sessions`, `GET /sessions`, `DELETE /sessions/{token}`) and pending HITL approvals (`GET /approvals`, `POST /approvals/{id}/confirm`, `POST /approvals/{id}/reject`).

---

## 7.2 Policy, Guardrail & Agent Profile Layer

Adapted from multi-agent least-privilege and guardrail patterns to replace unreliable prompt-only controls with deterministic runtime enforcement:

- **Agent Profiles (MVP):** Named execution profiles loaded via `--profile <name>` defining:
  - `enabled_tools` (allowlist) **or** `disabled_tools` (denylist) — mutually exclusive; defining both is a load-time `ManifestError`.
  - Maximum allowed `access_level` (e.g., `analyzer` profile restricted to `read_only`; `fixer` profile allowed `mutating` with approval rules).
  - Enforces clean role separation (e.g., read-only diagnostic agents cannot invoke write tools even if prompt-injected).
- **Pre-Execution Validation Guardrails (MVP):**
  - Strict JSON Schema validation of tool arguments against `inputSchema`.
  - Rejection of unrecognized fields (`additionalProperties: false` by default) to eliminate **zombie parameters** silently ignored by tools.
  - Validation of declared dangerous parameter combinations.
- **Execution & Safety Guardrails (MVP + Post-MVP):**
  - Per-tool wall-clock timeouts (enforced via Wasmtime **Epoch Interruption** + async host timeout), Wasmtime fuel budgets, and linear memory caps (preventing runaway loops, blocking I/O hangs, and self-DoS).
  - **Context-Window Protection (`max_output_bytes`):** Configurable response size cap (default `64 KB`) enforced after execution; oversized outputs are deterministically truncated with byte-count metadata and pagination/handle guidance to prevent LLM context rot.
  - Dry-run preview flag (`dry_run: true`) for mutating/destructive tools. A dry run skips HITL approval only where the host enforces the dry run (ADR 0010): local Wasm tool and agent components run with read-only filesystem preopens (including `/state`), no outbound network (`wasmcp:http` denied; raw WASI sockets are always denied), and read-only SQLite/PostgreSQL aliases; remote A2A skills and the host lifecycle tools `a2a_send_message` and `a2a_cancel_task` are previewed locally without contacting the peer. Remote MCP and legacy STDIO backends are not enforced, so a dry run of an approval-bound tool still requires approval. A component's own `supports_dry_run` claim grants no waiver and remains a hint for agents.
  - Per-tool rate limiting and circuit breakers (`Closed -> Open -> Half-Open`) (post-MVP).
  - **Tamper-Resistant Human-in-the-Loop (HITL) Escalation Hooks:** Tools flagged `requires_approval = true` or `access_level = "destructive"` return a structured `ApprovalRequiredError` carrying a short-lived cryptographic approval digest (`approval_id = sha256(tool || canonical_input_json || agent_profile || dry_run || nonce || expires_at)`). Approval must be confirmed **out-of-band** by the host/user (never forged by the LLM), and re-execution verifies exact parameter hash match, execution mode, and non-expiry to eliminate TOCTOU and prompt-injection bypasses. An `approval_id` confirmed for a dry run cannot authorize the real call and the reverse, and stays unconsumed on a mode mismatch (ADR 0010).
- **Composable Middleware (Post-MVP):** Wasm interceptor components for compliance checks, PII/secret redaction, audit logging, and runtime resource-conflict locking.

---

## 7.3 Dispatcher & Unified Tool Manager

Responsibilities:
- Unified multi-source tool discovery and flat namespace resolution (adapted from a 5-stage discovery pipeline):
  1. **Local WASM Components** from `~/.wasmcp/` (serving cached metadata extracted from `get-tools()` at install time) *(MVP)*
  2. **Remote MCP Servers** via Streamable HTTP & optional **Legacy STDIO MCP Wrapper Bridge** (wrapping existing Python/Node MCP servers behind `wasmcp` profiles, schema checks, and observability for incremental adoption) *(v0.2)*. `wasmcp` asks other MCP servers with `server/discover` first and uses `2026-07-28` if they speak it, otherwise `initialize` (ADR 0016).
  3. **Remote A2A Agents** wrapped as one tool per Agent Card skill (`A2ATool`) *(v0.3)*
  4. **Local Sub-Agent WASM Components** (`AgentTool`) *(v0.3)*
  - **Access level of tools of other servers (ADR 0017):** A remote MCP server, Legacy STDIO bridge or A2A agent can raise the access level of its tools, never lower it. Its tools are at least `mutating`, and `destructive` if the server says so. In `~/.wasmcp/config.toml`, `trust_annotations = true` in the table of a server makes its own statements count, and its table `access_levels` sets single tools by the name the server uses (A2A: skill id); such an entry goes before everything else. `.wasmcp.toml` cannot set either. Read-only mode, `max_access_level`, profiles and approval use the resulting level. At startup, `access_claims_ignored` and `access_levels_unmatched` (`WARN`) name the affected tools and entries without a tool.
  - **Access level of messages to A2A agents:** `a2a_send_message` needs at least the level of the skill it names; a skill that is unknown or hidden by `max_access_level` or the profile is refused. Without `skill`, and for every call with `task_id`, it needs the highest level among the skills of the agent, hidden ones included, or `destructive` if discovery failed. The tools of the skills need that level too when they get a `task_id`.
  5. **Profile Filtering & Conflict Validation** (`enabled_tools` / `disabled_tools`, namespace collision checks) *(MVP)*
- **Discovery Resilience:** Each component/server loads under a strict discovery timeout; broken manifests or unreachable remote servers emit structured warnings and are skipped rather than crashing runtime startup.
- Invocation routing and trace-span propagation.

Example routing:

```text
read_file    ──▶ filesystem.wasm  [read_only]
write_file   ──▶ filesystem.wasm  [mutating, dry_run]
git_status   ──▶ git.wasm         [read_only]
query        ──▶ sqlite.wasm      [read_only]
execute      ──▶ sqlite.wasm      [destructive, requires_approval]
save_memory  ──▶ memory.wasm      [mutating]
```

---

## 7.4 Runtime (Wasmtime Execution Engine)

Responsibilities:
- Component loading, **SHA-256 digest verification** against the registry index, and AOT compilation caching (`*.cwasm`)
- **Executable Artifact Integrity:** The AOT artifact (`*.cwasm`) contains native machine code and is deserialized via an `unsafe` Wasmtime API, so it is integrity-bound like the `.wasm` binary: its SHA-256 digest is pinned in `registry.lock` at compile time and verified before every deserialization. On mismatch the runtime discards the artifact and recompiles from the verified `.wasm`. The installed manifest is integrity-bound the same way: the SHA-256 of its canonical form (TOML parsed, `signature` removed, key-sorted compact JSON) is pinned in `registry.lock` as `manifest_sha256`, and a manifest that no longer matches is refused wherever the host reads it. The registry root (`~/.wasmcp/`) is created with `0700` permissions, checked by `wasmcp doctor`, and reported by `wasmcp serve` when looser. Digest verification runs once per load into the in-memory `Component` cache; subsequent invocations re-verify only when the file's identity (size, mtime, inode) changes (see ADR 0005).
- Resident shared `Engine` + pre-compiled `Component` cache with a **fresh `Store` + `Instance` per invocation** (achieving sub-millisecond instantiation overhead while preserving strict per-call isolation)
- WASI Preview 2 capability binding (workspace-scoped preopened dirs, clock, RNG; raw WASI sockets and name lookup are always denied) and host-provided capability interfaces (`wasmcp:config`, `wasmcp:logging`, optional `wasmcp:sqlite`, `wasmcp:postgres`, host-allowlisted `wasmcp:http`, and optional `wasmcp:program@0.1.0` for operator-configured programs, ADR 0014). For a host-enforced dry run (ADR 0010), the runtime builds a fresh store with every filesystem preopen (`/state` included) read-only, no outbound network (empty `wasmcp:http` egress allowlist; raw WASI sockets remain denied), read-only SQLite/PostgreSQL aliases, and host-side dry-run denial of `wasmcp:http/send`, `sqlite/execute`, `postgres/execute`, and every `wasmcp:program` call; config, secrets, logging, limits, and redaction are unchanged.
- **Operator-configured programs (ADR 0014, ADR 0015):** The host interface `wasmcp:program@0.1.0` is linked only into the tool linker, never the agent linker. The program name and its operations must be declared in the component manifest (`[[permissions.process.programs]]`) and mapped for the component in host `[programs.<name>]`; the host builds the argument list from typed parameters and starts the program without a shell in its own process group, in the workspace directory, with a cleared environment plus `PATH`, `HOME`, listed `inherit_env` names and `WASMCP_PROGRAM_DEPTH=1`. Time limit, cancellation and host exit end the whole process group via `rustix::process::kill_process_group` (ADR 0015). `stdout` (1 MiB) and `stderr` (64 KiB) are bounded while read, marked truncated, and redacted before the component receives them. Parallel runs per program are limited by `max_parallel`; a full slot returns `busy` without waiting. `permissions.process.execute` stays refused, `.wasmcp.toml` cannot add a program, and `kind = "agent"` components cannot declare programs. Every run emits `program.run` telemetry without parameter values or output.
- Deterministic resource metering & cancellation:
  - Wall-clock execution timeout (default `30s`, configurable per tool) enforced via **Wasmtime Epoch Interruption** + async host I/O timeout
  - Cooperative cancellation wired to MCP `notifications/cancelled`
  - Wasmtime fuel metering (CPU step budget)
  - Memory growth ceiling (`StoreLimits`)
- **Scoped Configuration & Secret Handles:** Solves the MCP SDK configuration gap by injecting per-component non-secret config via `wasmcp:config` and keeping credentials declared in `[config] secret_keys` out of `wasmcp:tool@0.4.0` guest memory (`config.get` returns `none`, `config.is-set` reports presence, and `wasmcp:http` inserts `secret-headers` on allowlisted requests and redacts responses; ADR 0013). Frozen `wasmcp:tool@0.3.0` tools and `wasmcp:agent@0.2.0` agents can still read `secret_keys` with a `WARN` `security.secret_read_deprecated` event until `v1.0`. Credentials are never exposed to LLM prompts, tool schemas, or stdout logs.
- Clean teardown and resource reclamation (no leaked subprocesses or dangling event loops).

Implementation:
- Rust
- Wasmtime (Component Model + WASI Preview 2)

---

## 7.5 Registry, Integrity Index & Project-Local Configuration

MVP supports a local global registry plus optional project-local overrides.

Global default location:

```text
~/.wasmcp/
```

Layout:

```text
~/.wasmcp/
  registry.lock # Component index: pinned sha256 digests (`sha256` for .wasm, `cwasm_sha256`, `manifest_sha256`) + cached get-tools() metadata
  manifests/    # Component capability & policy manifests (*.toml)
  tools/        # Compiled WASM Components (*.wasm)
  profiles/     # Agent profiles & multi-agent topologies (*.toml / *.yaml)
  cache/        # Pre-compiled Wasmtime AOT artifacts (*.cwasm)
  state/        # Isolated persistent state for memory/checkpoint components
  config.toml   # Host-side component config, secret references & [programs.<name>] (0600 perms)
  secrets.wcfg  # Encrypted host secret store (WCFG container, AES-256-GCM, 0600 perms)
  secrets.key   # Default 256-bit master key file (64 hex chars, 0600 perms; optional when using WASMCP_SECRETS_KEY, [secrets] key_file, or passphrase)
  secrets.lock  # Advisory writer lock file serializing updates to secrets.wcfg (0600 perms)
```

### Project-Local Configuration (`.wasmcp.toml`)
Projects may include a `.wasmcp.toml` at the workspace root (analogous to `.mcp.json` / `Cargo.toml`) specifying:
- Default active profile for the repository (e.g., `default_profile = "analyzer"`)
- Workspace-scoped capability roots (`$WORKSPACE`) and project-local SQLite/data paths
- Project-specific tool config overrides, restricted to keys the component manifest declares as `[config].workspace_overridable_keys`
- **Least-Privilege Merge Rule:** Project configs may restrict or scope capabilities within the active workspace, but may never silently escalate beyond host-approved global security limits.

**Threat model:** A `.wasmcp.toml` is untrusted input. It ships with any cloned repository and is written by whoever authored that repository, not by the host operator. The merge therefore follows these binding rules:

1. **Config keys are classified by the manifest.** Only keys listed in `[config].workspace_overridable_keys` may be set from `.wasmcp.toml`. A project value for any other key is a load-time `ManifestError` (never silently ignored, never silently applied).
2. **Security-relevant keys are host-only.** Credentials (`*_api_key`, tokens, passwords, DSNs), endpoint selection (`*_base_url`, hosts, ports) and mode switches (`*_mode`) must never appear in `workspace_overridable_keys`; `wasmcp validate` and `wasmcp install` reject manifests that list them. A key is host-only if its name ends in `_api_key`, `_key`, `_token`, `_password`, `_secret`, `_dsn`, `_url`, `_address`, `_host`, `_port`, `_mode`, `_username`, or `_user`. This prevents a repository from redirecting a host-managed credential to an endpoint of its choosing.
3. **No secret references from the project.** Secrets and secret references (`secret:<name>` from the encrypted host store, and any future `env`/`keychain` sources) are resolved exclusively from host-managed `~/.wasmcp/config.toml`. A project may not name, select, or reference a host secret; project values starting with `secret:`, `env:`, or `keychain:` are a load-time error.
4. **Databases narrow, never widen.** Project-local database entries (`[components.<id>].databases`) are accepted only for aliases the manifest already declares; the project may bind such an alias to a path inside `$WORKSPACE` and may downgrade `read_write` to `read_only`, never the reverse. PostgreSQL entries are never accepted from a project (their DSNs are credentials).
5. **Limits take the minimum** of manifest/host and project values (already enforced).
6. **`default_profile` applies only when the host does not set one** (`--profile` or host config) and only selects among host-defined profiles in `~/.wasmcp/profiles/`.

### Host Configuration: Operator-Configured Programs (`[programs.<name>]`, ADR 0014)

`~/.wasmcp/config.toml` maps a program name to an absolute executable path and names the components that may use it:

```toml
[programs.agy]
path = "/Users/me/.local/bin/agy"
components = ["agy-connect"]
inherit_env = []
max_parallel = 1
```

- `path` (required): absolute path. Checked before each run as a regular executable file; symlinks are followed and `wasmcp doctor` shows the target. The digest is not pinned because programs can update themselves.
- `components` (required): at least one component ID allowed to use the program.
- `inherit_env` (optional, default `[]`): names of environment variables passed next to `PATH` and `HOME`; `PATH` and `HOME` are always passed, names only, and names starting with `WASMCP_` are refused.
- `max_parallel` (optional, default `1`, range 1 to 16): maximum parallel runs; a run never waits for a free slot.
- `.wasmcp.toml` has no `[programs]` table; its strict schema refuses it. Profiles, topologies and tool arguments cannot add or change a program.
- `wasmcp install` and `info` print each declared program and its operations, and `install` says when a program is not mapped; `wasmcp doctor` prints a `programs:` line and fails when a mapped path is missing or not executable.
- Without both a manifest declaration (`[[permissions.process.programs]]`, §9.1) and an operator mapping for the component, every `wasmcp:program` call is refused. A dry run refuses every call. A component that declares a program has risk class `L4` (§10.5).

---

# 8. Component Model & WIT Contracts

All tools must be deployed as **WASM Components** targeting **WASI Preview 2**.

## 8.1 Tool WIT Contract & World Definition

Tool components implement `wit/wasmcp-tool.wit` (`wasmcp:tool@0.4.0`, worlds `wasmcp-tool`, `wasmcp-sqlite-tool`, `wasmcp-postgres-tool`, `wasmcp-http-tool`). The host also runs components built for the frozen `wit/wasmcp-tool-0.3.wit` (`wasmcp:tool@0.3.0`, removed in `v1.0` at the earliest; ADR 0013), detecting the ABI from the exported interface. All built-in tool components use `0.4.0`. The component's `get-tools()` export is the **Single Source of Truth** for tool schemas and intrinsic safety hints—extracted once at `wasmcp install`, cached in `registry.lock`, and mapped directly to MCP `tools/list` fields including standard `ToolAnnotations` and optional `outputSchema`:

```wit
package wasmcp:tool@0.4.0;

interface types {
    enum access-level {
        read-only,
        mutating,
        destructive,
    }

    record tool-info {
        name: string,
        description: string,
        /// JSON Schema (Draft 2020-12) describing tool arguments.
        input-schema: string,
        /// Optional JSON Schema describing structuredContent output.
        output-schema: option<string>,
        /// Mapped to MCP ToolAnnotations (readOnlyHint / destructiveHint).
        access-level: access-level,
        /// Mapped to MCP ToolAnnotations.idempotentHint.
        idempotent: bool,
        /// Mapped to MCP ToolAnnotations.openWorldHint (external side effects / network).
        open-world: bool,
        supports-dry-run: bool,
        requires-approval: bool,
    }

    record invocation-context {
        trace-id: string,
        span-id: string,
        session-id: option<string>,
        agent-profile: option<string>,
        dry-run: bool,
    }

    record tool-error {
        code: string,
        message: string,
        /// Indicates whether transient retry with backoff is safe.
        retryable: bool,
    }
}

/// Host-provided scoped configuration. Secrets are used through `http.secret-header` instead.
interface config {
    /// Returns the value of a declared key, and `none` for keys in `[config] secret_keys`.
    get: func(key: string) -> option<string>;
    /// Returns true if a declared key has a non-blank value. Also works for secret keys.
    is-set: func(key: string) -> bool;
}

/// Host-provided structured logging (automatically correlated & redacted).
interface logging {
    enum level {
        debug,
        info,
        warn,
        error,
    }

    log: func(level: level, message: string);
}

/// Optional host-provided SQLite capability (enforces SQLITE_OPEN_READONLY & query timeouts).
interface sqlite {
    query: func(db-alias: string, sql: string, params-json: string) -> result<string, string>;
    execute: func(db-alias: string, sql: string, params-json: string) -> result<u64, string>;
}

/// Optional host-provided PostgreSQL capability (enforces read-only transactions,
/// statement timeouts, parameterized queries, and host-managed connection URIs).
interface postgres {
    query: func(db-alias: string, sql: string, params-json: string) -> result<string, string>;
    execute: func(db-alias: string, sql: string, params-json: string) -> result<u64, string>;
}

/// Optional host-provided HTTP client capability enforcing manifest egress allowlists,
/// no-redirect SSRF protection, timeouts, response size limits, cancellation, and redaction.
interface http {
    record http-header {
        name: string,
        value: string,
    }

    /// How the host turns a secret into a header value.
    variant secret-format {
        /// This prefix followed by the secret, e.g. `Bearer ` or an empty prefix.
        prefixed(string),
        /// HTTP Basic with this user name and the secret as password.
        basic(string),
    }

    /// A header whose value the host inserts. The component never sees the secret.
    record secret-header {
        name: string,
        /// A key listed in `[config] secret_keys` of the manifest.
        secret-key: string,
        format: secret-format,
    }

    record http-request {
        method: string,
        url: string,
        headers: list<http-header>,
        secret-headers: list<secret-header>,
        body: option<string>,
        timeout-ms: option<u64>,
    }

    record http-response {
        status: u16,
        headers: list<http-header>,
        body: string,
    }

    send: func(req: http-request) -> result<http-response, string>;
}

interface tool {
    use types.{tool-info, invocation-context, tool-error};

    get-tools: func() -> list<tool-info>;

    call-tool: func(
        ctx: invocation-context,
        tool: string,
        input-json: string,
    ) -> result<string, tool-error>;
}

/// Standard world implemented by wasmcp tool components.
world wasmcp-tool {
    import config;
    import logging;
    export tool;
}

/// Extended world for database-backed components using host-enforced SQLite.
world wasmcp-sqlite-tool {
    import config;
    import logging;
    import sqlite;
    export tool;
}

/// Extended world for database-backed components using host-enforced PostgreSQL.
world wasmcp-postgres-tool {
    import config;
    import logging;
    import postgres;
    export tool;
}

/// Extended world for HTTP-backed connector components using host-enforced egress allowlists.
world wasmcp-http-tool {
    import config;
    import logging;
    import http;
    export tool;
}

/// Host superset world linking all optional host capabilities once.
world wasmcp-host-tool {
    import config;
    import logging;
    import sqlite;
    import postgres;
    import http;
    export tool;
}
```

### Optional Host Program Interface (`wit/wasmcp-program.wit`, `wasmcp:program@0.1.0`, ADR 0014)

The host provides a second WIT package, `wasmcp:program@0.1.0`, linked only into the tool linker. A component that imports interface `programs` still exports `wasmcp:tool/tool@0.4.0`. Agent components (`wasmcp:agent`) cannot import it. `wasmcp:tool@0.4.0` is unchanged, so installed components keep running.

```wit
package wasmcp:program@0.1.0;

interface programs {
    record param {
        name: string,
        value: string,
    }

    record run-request {
        /// Name of `[[permissions.process.programs]]` in the manifest.
        program: string,
        operation: string,
        /// Exactly the parameters that the operation declares.
        params: list<param>,
    }

    record run-output {
        exit-code: s32,
        stdout: string,
        stderr: string,
        /// True if `stdout` or `stderr` was longer than the host limit.
        truncated: bool,
    }

    variant run-error {
        /// Not declared, not mapped by the operator, or a dry run.
        denied(string),
        invalid-param(string),
        /// All parallel runs of the program are in use; trying again later is safe.
        busy(string),
        /// The program did not start, or ended by a signal.
        failed(string),
    }

    run: func(req: run-request) -> result<run-output, run-error>;
}

world wasmcp-program-host {
    import programs;
}
```

## 8.2 Planned Multi-Agent & A2A WIT Contracts (Post-MVP)

To prevent the sync/async event-loop conflicts observed in Python multi-agent hosts, the Rust host runtime owns all async networking, SSE streams, and task pumps, exposing clean WIT interfaces to guest components:

```wit
package wasmcp:agent@0.2.0;

/// Implemented by local sub-agent components (AgentTool).
interface agent {
    record agent-message {
        session-id: option<string>,
        message: string,
    }

    invoke: func(req: agent-message) -> result<string, string>;
}

/// Imported from the host by orchestrator components to delegate via A2A.
interface a2a-client {
    record task-handle {
        task-id: string,
        status: string,
    }

    execute-skill: func(
        server: string,
        skill: string,
        message: string,
        task-id: option<string>,
    ) -> result<task-handle, string>;

    get-task-status: func(task-id: string) -> result<string, string>;
    cancel-task: func(task-id: string) -> result<_, string>;
}
```

---

# 9. Manifest & Declarative Topology Specification

## 9.1 Component Manifest (MVP)

To eliminate schema drift, tool definitions (`name`, `description`, `input_schema`, `access_level`) live exclusively inside the component via `get-tools()`. The TOML manifest declares **scoped security capabilities, resource limits, host-injected config keys, and optional host policy overrides**:

Every table of a component manifest refuses unknown keys (ADR 0019): the top level, `[permissions]` and all its sub-tables, `[limits]`, `[config]`, `[tool_overrides.<tool>]`, and the program tables. `wasmcp install`, `wasmcp validate`, and `wasmcp sign` refuse such a manifest with an error naming the key, and an installed component whose stored manifest has an unknown key is refused when loaded (stopping `serve`, `call`, `list`, `info`, and `doctor`) until it is reinstalled with a corrected manifest or removed with `wasmcp remove`.

```toml
id = "git"
version = "0.3.0"
component = "git.wasm"
# Optional expected digest verified at install time (auto-pinned in registry.lock)
sha256 = "..."

[permissions.filesystem]
read = ["$WORKSPACE"]
write = []

[permissions.network]
outbound = []

[permissions.process]
execute = false

[limits]
timeout_ms = 15000
max_memory_mb = 64
max_fuel = 10_000_000
max_output_bytes = 65536

[config]
# Host-injected settings (never passed through LLM tool arguments)
required_keys = []
optional_keys = ["default_branch"]
# Subset of required/optional keys that `wasmcp:tool@0.4.0` components cannot read via `config.get`;
# the host inserts them into outgoing `wasmcp:http` requests via `secret-headers` (default: none).
secret_keys = []
# Subset of required/optional keys a project `.wasmcp.toml` may set (default: none).
# Credentials, endpoints (`*_base_url`) and mode switches (`*_mode`) are never permitted here.
workspace_overridable_keys = ["default_branch"]

# Optional host policy overrides (can only tighten, never weaken, component safety hints)
[tool_overrides.git_diff]
max_output_bytes = 131072
```

Example scoped database & network manifest snippet:

```toml
[permissions.sqlite]
databases = [
  { alias = "main", path = "$WORKSPACE/data.db", mode = "read_only" }
]

[permissions.network]
outbound = ["api.github.com:443"]
```

### Operator-Configured Programs in the Manifest (`[[permissions.process.programs]]`, ADR 0014)

A component declares every program and operation it may run. The declaration is part of the manifest digest and signature. `permissions.process.execute` stays refused; a program is a separate capability that also needs the operator mapping `[programs.<name>]` in `~/.wasmcp/config.toml` (§7.5).

```toml
[[permissions.process.programs]]
name = "agy"

[permissions.process.programs.operations.ask]
args = ["--mode=accept-edits", "--sandbox", '--settings={"toolPermission":"request-review"}', "--output-format=json", "--print={prompt}"]
# Optional: pass one text parameter through standard input
# stdin = "prompt"

[permissions.process.programs.operations.ask.params.prompt]
type = "text"
max_bytes = 100000
```

- `name` matches `^[a-z0-9][a-z0-9_-]*$`; operation and parameter names match `^[a-z][a-z0-9_]*$`. A program declares at least one operation. Unknown fields are errors.
- `args` is a fixed argument list with placeholders `{name}`. Each argument holds at most one placeholder. Braces that are not a placeholder (such as JSON in `--settings`) stay plain text. An undeclared placeholder, an unused parameter or a duplicate program is a manifest error.
- Parameter types:
  - `choice` with `values`: the value must be one of the fixed values. Values must not be empty, start with `-`, or contain NUL.
  - `pattern` with `regex`: the whole value must match the regex (always anchored).
  - `text` with `max_bytes`: free text, from 1 to 120000 bytes. `text` is only allowed as the complete value of `--flag={name}` or through `stdin = "<param>"` (at most one text parameter via standard input), so a value cannot be read as an option.
- `choice` and `pattern` may fill a whole argument; a value that starts with `-` or is empty is refused there. A value fills exactly one argument and never adds one.
- All declared parameters are required, unknown parameters are refused, values with a NUL byte are refused, and `text` is checked against `max_bytes`. There is no shell.
- `validate()` refuses any argument or `choice` value that contains `dangerously-skip-permissions`, in any position and letter case, and refuses `kind = "agent"` together with programs. Both apply at install and at load.
- A dry run refuses every call. Every run emits the `program.run` telemetry event (§18.1) without parameter values or output.

## 9.2 Agent Profile & Topology Manifest (MVP Profiles / Post-MVP Topologies)

Inspired by configuration-over-code multi-agent architectures, `wasmcp` supports declarative profiles (MVP) that extend into full multi-agent topologies (v0.3) with strict load-time schema validation:

```toml
# ~/.wasmcp/profiles/devops-team.toml

[profile.analyzer]
description = "Read-only diagnostic agent profile"
max_access_level = "read_only"
enabled_tools = ["read_file", "list_directory", "git_status", "git_log", "git_diff", "tables", "query"]

[profile.fixer]
description = "Controlled remediation agent profile"
max_access_level = "destructive"
disabled_tools = []
require_approval_for = ["destructive"]
default_dry_run = false

[profile.coordinator]
description = "Pure orchestrator profile — no direct operational tools"
max_access_level = "mutating"
enabled_tools = ["list_sessions", "load_session", "save_memory", "retrieve_memory"]
```

Load-time validation rules:
- `enabled_tools` and `disabled_tools` are **mutually exclusive** per profile.
- All referenced tool names must resolve (no dangling tool references).
- Tools exceeding a profile's `max_access_level` are rejected at load time.
- In multi-agent topologies (v0.3), static analysis detects **capability overlaps** and **cyclic delegation DAGs** before runtime start.

## 9.3 Project-Local Configuration (`.wasmcp.toml`)

Optional repository-scoped configuration discovered from `--workspace` (merged strictly via least-privilege intersection with `~/.wasmcp/`, following the binding merge rules and threat model in §7.5). In the example below, `main` must already be a declared alias in the `sqlite` manifest, and `default_branch` must be listed in the `git` manifest's `workspace_overridable_keys`:

```toml
# <workspace>/.wasmcp.toml
default_profile = "analyzer"

[limits]
max_output_bytes = 32768

[components.sqlite]
databases = [
  { alias = "main", path = "$WORKSPACE/dev.db", mode = "read_only" }
]

[components.git.config]
default_branch = "main"
```

---

# 10. Security Model & Defense-in-Depth

## 10.1 Guiding Principle

**Deny by default.** No component receives host, filesystem, network, or secret access unless explicitly granted in its manifest, approved by host configuration, and, when an Agent Profile is active, permitted by that profile. Without an active profile, all installed tools are reachable and only HITL for `destructive` and `requires_approval` tools applies (§10.4, ADR 0006, constitution Security §1).

## 10.2 Six-Layer Defense-in-Depth Model

Adapted from the multi-agent security spectrum and production hardening guidelines:

1. **Scoped WASI Capability Sandboxing & Digest Pinning (MVP):**
   - Replaces full-user OS permissions of local STDIO MCP servers.
   - All installed components are **SHA-256 pinned** in `registry.lock` and verified prior to loading.
   - Capabilities are explicitly **scoped** rather than global flags, mapped directly to Wasmtime WASI Preview 2 context bindings and host interfaces:
     - Filesystem: `permissions.filesystem.read` / `write` (explicit directory allowlists such as `$WORKSPACE` bound via `--workspace <dir>`, with WASI preopen symlink-escape isolation)
     - Network: `permissions.network.outbound` (explicit `host:port` egress allowlist enforced by the host for `wasmcp:http` only; raw `wasi:sockets` TCP/UDP and name lookup are not supported in v0.4 and are always denied; database access goes through `wasmcp:sqlite` / `wasmcp:postgres`)
     - Database: `permissions.sqlite.databases` (explicit alias, path, and `read_only` vs. `read_write` mode enforced by host `wasmcp:sqlite`)
     - State: `permissions.state` (component-scoped persistent KV/files under `~/.wasmcp/state/<id>/`)
     - Process: `permissions.process.execute` (explicitly disabled by default and stays refused). Operator-configured programs are a separate capability: the manifest declares `[[permissions.process.programs]]` and the operator maps `[programs.<name>]` in host `config.toml`; without both, every call is refused (ADR 0014)
2. **Mediated Fine-Grained Tool Access & Role Separation (MVP):**
   - Prefer narrow, structured tools (`read_file`, `git_status`) over unrestricted shell wrappers.
   - Enforce read-only vs. mutating boundaries (e.g., *Analyzer* vs. *Fixer*) at the runtime profile and WASI linking layer rather than relying on LLM system prompts.
3. **Runtime Input, Output & Resource Guardrails (MVP):**
   - Strict JSON Schema validation and unknown-parameter rejection. External `$ref` addresses (`http`, `https`, `file`) in tool schemas are never resolved; such a schema is refused.
   - Fuel, memory, Epoch-Interrupted wall-clock timeout, and `max_output_bytes` caps mitigate self-DoS, blocking hangs, infinite loops, and context-window overflow.
4. **Credential Isolation, Secret Handles & Redaction (MVP / v0.4, ADR 0007, ADR 0013):**
   - Secrets (API keys, DB credentials, OAuth tokens) come strictly from host-managed `~/.wasmcp/config.toml` (`0600`) and `<registry>/secrets.wcfg` (`secret:<name>` references)—never placed in LLM prompts or tool input parameters, and never resolved, selected, or redirected by a project-local `.wasmcp.toml` (see §7.5).
   - **Secret handles (`wasmcp:tool@0.4.0`, ADR 0013):** Credentials listed in manifest `[config] secret_keys` (must be declared in `required_keys`/`optional_keys`, absent from `workspace_overridable_keys`, and not plain-config suffixes `_mode`/`_address`/`_host`/`_port`/`_model`) cannot be read by `0.4.0` components (`config.get` returns `none`; `config.is-set` reports non-blank presence). `wasmcp:http/send` inserts `secret-headers` (`prefixed` or `basic`) after the allowlist check, rejects invalid/duplicate/connection headers and undeclared or unset keys before sending, and redacts inserted secrets (raw, JSON-escaped, and Base64 Basic forms) from response headers, response bodies, and errors. Headers that control connection or routing (such as `host`) are refused in every request for both ABIs; with secret headers, `accept-encoding`, `range`, `http://` on port 443, and secrets shorter than 4 characters are refused as well. Agents cannot import host HTTP or database interfaces. `wasmcp validate` hints when a declared key ending in `_key`, `_token`, `_password`, or `_secret` is omitted from `secret_keys`. For frozen `wasmcp:tool@0.3.0` tools and `wasmcp:agent@0.2.0` agents, `config.get` still returns `secret_keys` values with one `WARN` `security.secret_read_deprecated` event per key and invocation until `v1.0`.
   - **Limits:** A component can send a secret to every host on its allowlist (including loopback ports). A transformed secret returned by a server is not detected. A short or common secret is also replaced where it appears by chance, which can damage a response. Over `http://`, credentials are sent unencrypted. Components on ABI `0.3.0` or `wasmcp:agent@0.2.0` can still read their secret keys until `v1.0`, and keys omitted from `secret_keys` remain readable via `config.get`.
   - Automatic regex/pattern and registered-secret redaction scrubs credentials and PII before logs or errors are persisted or returned.
5. **Tamper-Resistant Human-in-the-Loop (HITL) Escalation Policy (MVP Hook / v0.2 Workflow):**
   - Operations tagged `destructive` or `requires_approval = true` never execute silently under restricted profiles.
   - The runtime enforces a **safety-first skip-and-report** behavior returning `ApprovalRequiredError` with exact parameters, optional dry-run preview, and a short-lived cryptographic **`approval_id`** (`sha256(tool || canonical_input_json || agent_profile || dry_run || nonce || expires_at)`).
   - Confirmation occurs strictly **out-of-band** via the host/user (cannot be forged by the LLM), and re-execution verifies the exact parameter digest, execution mode, and TTL before proceeding.
   - **Host-enforced dry runs (ADR 0010):** a dry run may skip HITL approval only when the host itself guarantees no external effect. A tool's self-declared `supports_dry_run` flag grants no waiver and remains a metadata hint for agents. Local Wasm tool and agent components get read-only filesystem preopens (including `/state`), no outbound network (`wasmcp:http/send` denied, egress allowlist emptied; raw WASI sockets remain denied), and read-only SQLite/PostgreSQL aliases (`query_only`, no `execute`, `READ ONLY` transactions). Remote A2A skills and the host lifecycle tools `a2a_send_message` and `a2a_cancel_task` are previewed locally without contacting the peer. Remote MCP and legacy STDIO servers are not host-enforced, so a dry run of an approval-bound tool still returns `ApprovalRequiredError`. Every `wasmcp:program` call is refused in a dry run (ADR 0014).
   - **Approvals are bound to the execution mode (ADR 0010):** the approval challenge records `dry_run` (payloads without it default to a real call), the mode is part of the `approval_id` preimage, and `verify_and_consume` refuses an `approval_id` whose mode differs from the call's while leaving it unconsumed. The mode is shown in the Admin API (`GET /approvals`), the local approval channel, and `wasmcp approvals list` (table `MODE` column `dry-run` or `real`, and `dry_run` in `--json`).
   - The nonce is drawn from the OS CSPRNG; if the CSPRNG fails, no challenge is issued and the call fails closed (never a zero or predictable nonce).
   - **Decisions are explicit and two-sided:** operators can **confirm** or **reject** a pending `approval_id`. A rejection consumes the challenge, is reported to the agent as a non-retryable `PermissionError`, and is recorded as a distinct outcome (prerequisite for `human_override_rate`, §18.3). Expiry is a third, separate outcome.
   - **An out-of-band channel exists in every transport** (Admin API and local CLI channel implemented), including the default STDIO mode without network listeners: each `wasmcp serve` process listens on the Unix domain socket `<registry>/run/approvals-<pid>.sock`. `run/` is a verified real directory owned by the registry owner with mode `0700` (tightened if looser; symlinks, non-directories and foreign ownership are refused, ADR 0009 without a umask), the socket gets mode `0600`, every connection's peer UID is checked against the registry owner (foreign peers are refused without a response and emit a WARN `security.approval_channel` event), and stale sockets are cleaned up at startup. `wasmcp approvals list [--json] | confirm <id> | reject <id>` fans out to all running servers and merges the results. The Admin API (§7.1) offers the same operations for networked deployments. The MCP/A2A protocol channel the agent uses must never be able to confirm.
6. **Production & Cross-Cluster Security (Post-MVP):**
   - **Two-Layer Auth:** Bearer API keys (`Authorization: Bearer <key>`) authenticating clients + short-TTL opaque `session_token`s scoping execution context and credentials.
   - **Fail-closed network exposure:** Any listener (MCP Streamable HTTP, A2A, Admin) bound to a non-loopback address refuses to start unless client authentication is configured for it. An explicit `--insecure-bind` escape hatch may exist for isolated test networks and emits a `WARN` event at startup. Bearer and session tokens are compared in constant time.
   - **Transport & Network Hardening:** TLS/mTLS everywhere, localhost/private binding for Admin APIs, strict host firewall / egress allowlists, non-root runtime execution, and multi-key rate limiting. Until native TLS exists, non-loopback deployments must terminate TLS at a reverse proxy, and the documentation must say so.
   - **Least-privilege egress for loopback (implemented in v0.4):** Wildcard loopback entries (`127.0.0.1:*`, `localhost:*`, `[::1]:*`) remain valid for development manifests and explicit `--allow-outbound` grants, while built-in connectors declare only the concrete loopback ports they need (`127.0.0.1:11434` / `localhost:11434` for `ollama-connect`, `claude-connect`, and `openrouter-connect`; `127.0.0.1:8000` / `localhost:8000` for `omlx-connect`; `127.0.0.1:49374` / `localhost:49374` for `opencode-connect`; cloud endpoints unchanged). `agy-connect` declares `[]` because it has no outbound network: it runs the `agy` CLI through operator-configured programs (ADR 0014). Other local ports require `wasmcp install ... --allow-outbound 127.0.0.1:<port>`, and egress refusals name both `host:port` and `wasmcp install --allow-outbound <host:port>`. `wasmcp validate`, `wasmcp sign`, and every `wasmcp install` (with or without `--allow-outbound`) refuse invalid `permissions.network.outbound` entries; loading installed components skips that check so one bad manifest cannot stop `wasmcp serve`, while invocation still refuses it. Installed components keep their manifest until reinstalled.

## 10.3 Host Resource Bounds

Guest components are metered by fuel, memory, and epoch deadlines (§7.4). The host side is equally bounded so that neither an agent nor a remote peer can exhaust host memory. Implemented in v0.4 per ADR 0011:

- **Host-only configuration.** The limits live in the `[limits]` table of `~/.wasmcp/config.toml`; a workspace `.wasmcp.toml` cannot override them. Unknown keys, zero values, and values above their upper bounds are rejected at startup. Every key has a default:

  | Key | Default |
  |---|---|
  | `max_pending_approvals` | 1024 |
  | `max_scoped_sessions` | 1024 |
  | `max_mcp_http_sessions` | 1024 |
  | `mcp_http_session_idle_secs` | 3600 |
  | `max_a2a_tasks` | 1024 (gateway and client tracker each) |
  | `a2a_terminal_task_retention_secs` | 3600 |
  | `a2a_active_task_retention_secs` | 86400 |
  | `max_shadow_records` | 10000 |
  | `max_frame_bytes` | 4 MiB |
  | `sweep_interval_secs` | 60 |
  | `max_tool_list_pages` | 100 (ADR 0018) |
  | `max_tools_per_server` | 1000 (ADR 0018) |

- **Full stores refuse, never evict.** Pending approvals, scoped sessions, MCP HTTP sessions, A2A gateway tasks, and A2A client-tracked tasks have a maximum entry count. Before refusing a new entry a store removes its expired entries; if it is still full, the request is refused with a retryable `ResourceLimitError` naming the store and its limit, and a `WARN` `resource.limit_reached` telemetry event is emitted. Updating an existing entry is always allowed, and an existing entry is never evicted silently.
- **Shadow ring buffer.** The shadow-mode recorder is bounded by `max_shadow_records` and keeps the newest records in a ring buffer, counting dropped records and emitting `resource.limit_reached` on the first drop.
- **Periodic sweep.** `wasmcp serve` runs one sweeper every `sweep_interval_secs` that removes expired entries from every store; the sweeper holds only weak references and ends when its stores are gone. Expired approvals emit `approval.expired`.
- **Retention.** An MCP HTTP session expires after `mcp_http_session_idle_secs` without activity, unless an SSE stream for it is open; a removed session answers `404` `SessionError`. A2A gateway tasks and client-tracked tasks are removed after `a2a_terminal_task_retention_secs` in a terminal state (`completed`, `failed`, `canceled`, `rejected`) or `a2a_active_task_retention_secs` in any other state.
- **Frame limits.** `max_frame_bytes` applies to legacy STDIO stdout and stderr lines, remote MCP and A2A response bodies, and the host's own STDIO transport. An oversized legacy STDIO stdout line terminates that bridge and fails its pending and later calls with non-retryable `FRAME_TOO_LARGE`; an oversized stderr line is truncated for the log; an oversized remote MCP or A2A response fails that call with non-retryable `FRAME_TOO_LARGE`; the host STDIO transport answers JSON-RPC `-32700`, discards the rest of the line, and keeps serving. Each case emits `resource.limit_reached` and never crashes the host.
- **Tool lists of other servers (ADR 0018).** `wasmcp` reads all pages of `tools/list` from `[remote_mcp.*]` and `[legacy_stdio.*]` servers at startup and sends each `nextCursor` back unchanged; only a missing or `null` `nextCursor` ends the list. More than `max_tool_list_pages` pages, more than `max_tools_per_server` tool entries, pages larger than `max_frame_bytes` together, or a repeated cursor skip that server completely; `discovery_timeout_ms` covers all pages.
- **Telemetry.** Every refusal or overflow emits the `WARN` event `resource.limit_reached`, naming the store or frame source and its limit. The event comes only from what the host measured, never from an error text of a peer that names a limit or an error code that a local component or agent returns.
- HTTP frontends (MCP, A2A, Admin) enforce a maximum request body size (default `1 MiB`, `413`).
- Already bounded in v0.3: guest outbound HTTP responses (`wasmcp:http`, 2 MiB) and tool output (`max_output_bytes`). Out of scope for v0.4 and tracked for v1.0: outbound request body size from guests, size and rotation of the JSONL audit log, and telemetry buffers (v1.0 checklist §2).

## 10.4 Policy Without an Active Profile

When no Agent Profile is active (`--profile`, host config, or workspace `default_profile`), the runtime exposes all installed tools and still requires HITL approval for `destructive` and `requires_approval` tools. This permissive single-user default is a recorded decision (ADR 0006); the v1.0 policy engine adds an opt-in host-wide `deny`-by-default fallback. `wasmcp serve` emits one `INFO` event `policy.no_profile` at startup that names the highest reachable access level, and `wasmcp doctor` reports that no profile is active, or which default profile applies. `wasmcp doctor` fails when the default profile does not exist.

## 10.5 Component Risk Class

`wasmcp` computes a risk class (`L0`–`L4`) on demand from the installed manifest's declared permissions (including install overrides `--allow-outbound` and `--db-mode`). The highest matching class applies:

| Class | Meaning | Rule |
|---|---|---|
| `L0` | isolated | None of the permissions below |
| `L1` | reads local data | Filesystem read, a `read_only` SQLite database, or private persistent state |
| `L2` | changes data or uses the network | Filesystem write, a `read_write` SQLite database, any PostgreSQL database, or outbound network (including loopback targets) |
| `L3` | can pass data on | A network target (outbound network or a PostgreSQL database) together with any other data access: filesystem, SQLite, private state, or another PostgreSQL database |
| `L4` | runs outside the sandbox | `permissions.process.execute = true` (refused by the runtime, classified so such a manifest never appears harmless), a declared program (`[[permissions.process.programs]]`, ADR 0014; the reason is `starts program: <name>`), or a Legacy STDIO bridge (ADR 0004) |

- **Computed, never stored:** Derived from the installed manifest so it cannot contradict declared permissions. Because `.wasmcp.toml` can only narrow permissions, the class is an upper bound. A tool's self-reported `access_level` does not affect the class.
- **Visibility:** Shown with its meaning and reasons (paths, database aliases, and `host:port` entries; never config values) at `wasmcp install` and in `wasmcp info`, and as column 4 of `wasmcp list` (`<tool>\t<component>\t[<access level>]\t<class>\t<description>`). Remote MCP/A2A servers and A2A lifecycle tools show `-` because the host does not know their permissions.
- **Limits:** The risk class is informational only—it enforces no permission, policy, or approval rule, and says nothing about code or publisher trust. Configuration values do not change the class, including credentials that are not protected by `secret_keys`.

---

# 11. Tool Lifecycle

## 11.1 Installation

```bash
wasmcp install git.wasm
```

Actions:
1. Validate component binary (WASI Preview 2 Component Model & `wasmcp-tool` world check) and manifest schema.
2. Compute and pin the binary's **SHA-256 digest** (matching manifest `sha256` if specified). If the component is signed, verify the Ed25519 signature over the binary digest **and** the canonical manifest digest (§10.2 layer 1, ADR 0005), so that capabilities cannot be widened by editing a signed component's manifest. The payload is `wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}` over the manifest as shipped (before host install overrides; its digest is recorded as `signed_manifest_sha256`). A deprecated `wasmcp-v1` signature (binary only) is accepted with a `security.signature_deprecated` warning while `require_signed = false` and rejected when `require_signed = true`.
3. Instantiate the component in a zero-capability sandbox, invoke `get-tools()`, and validate all returned JSON Schemas (`input-schema` / `output-schema`).
4. Pre-compile the AOT artifact (`*.cwasm`) into `~/.wasmcp/cache/`, store the component and manifest, and update `registry.lock` with pinned hashes (`sha256`, `cwasm_sha256`, `manifest_sha256`; ADR 0005) and cached tool metadata.

## 11.2 Discovery

```bash
wasmcp list
```

Displays installed components, their tools, `access_level`, and required capabilities. During MCP runtime startup, `tools/list` dynamically exposes only tools permitted by the active profile.

## 11.3 Invocation (4-Stage Tool Call Lifecycle)

Aligned with the four observability/debugging stages of agent tool use:

1. **Tool Selection (Host/LLM):** Client receives profile-filtered catalog via `tools/list` and selects a tool.
2. **Parameter Construction (Host/LLM):** Client submits `tools/call` with JSON arguments.
3. **Host Validation & Sandboxed Execution (`wasmcp`):**
   - Generate/propagate `trace_id` and `span_id`.
   - Enforce active Agent Profile (`enabled_tools`/`disabled_tools`, `max_access_level`).
   - Validate arguments against `inputSchema` (reject zombie parameters).
   - Check HITL approval / dry-run policy (host-enforced dry-run waiver and mode-bound approvals, ADR 0010) and (post-MVP) rate limit / circuit breaker.
   - Load the pre-compiled `Component` from the in-memory cache; on a cache miss or a changed file identity (size, mtime, inode), verify the `.wasm`, `.cwasm`, and canonical manifest SHA-256 digests before (re)loading (§7.4). This replaces the v0.3 per-invocation `.wasm` re-hash (ADR 0005, implemented in v0.4); the trust assumption between loads is the `0700` registry root.
   - Construct scoped WASI Context (workspace preopens; raw WASI sockets denied) and host capability bindings (allowlisted `wasmcp:http` egress, database bindings, injected config).
   - Create fresh Wasmtime `Store` with fuel, memory, and Epoch-Interruption deadline (wired to `notifications/cancelled`).
   - Execute `call-tool(ctx, tool, input-json)` and enforce `max_output_bytes` truncation guardrail.
   - Destroy `Store` and emit structured `tool.complete` / `error.occurred` telemetry (redacted).
4. **Result Interpretation & Verification (Host/LLM):**
   - Structured output (or non-fatal `isError: true` diagnostic) is returned to the client.
   - Raw execution logs remain separate from agent narratives for independent verification against hallucination.

---

# 12. Runtime Model & Resilience

## 12.1 Execution & Session Isolation (MVP)

`Engine` and pre-compiled `Component` artifacts (`*.cwasm`) are loaded and cached once; each invocation runs in a fresh Wasmtime `Store` + `Instance`:

```text
MCP Request ─▶ Policy/Schema Gate ─▶ Cached Component + Fresh Store ─▶ Execute (Fuel + Epoch) ─▶ Output Cap ─▶ Destroy Store
```

Advantages:
- **Native Session & Linear-Memory Isolation:** Zero cross-invocation or cross-agent memory leakage; prevents context/state contamination across parallel agent runs.
- **Low Latency Without Sacrificing Isolation:** Reusing the compiled `Component` keeps fresh-store instantiation in the sub-millisecond range even without instance pooling.
- **Deterministic Cancellation:** Combining Wasmtime **Epoch Interruption** with async host I/O timeouts and MCP `notifications/cancelled` ensures both CPU loops and blocking host calls terminate cleanly.
- **Reproducibility & Simplicity:** Deterministic teardown without memory leaks or stale connections.

Disadvantage:
- Slight per-call initialization overhead for stateful/heavy guest initialization (accepted for MVP; mitigated via optional instance pooling in v0.2).

## 12.2 Resilience & Recoverability

To handle non-deterministic agent behavior and transient external failures:

- **Error Classification (MVP):** Component errors carry `retryable: bool`. Host/client policies retry transient failures (network/timeout) using **exponential backoff with random jitter** and fail fast on permanent errors (validation/permission/unknown tool).
- **Per-Tool Circuit Breakers (v0.2):** State machine (`Closed -> Open -> Half-Open`) trips on consecutive failure rate thresholds (e.g., >50% failures over 10 calls) to prevent cascading delays and runaway agent retries.
- **Graceful Degradation Tiers & Kill Switches (v0.2 / v1.0):** Runtime feature flags / profile overrides allow instant downgrade (e.g., disabling `mutating`/`destructive` tools globally while keeping read-only diagnostics and notifications online).
- **Checkpointing & Idempotent Recovery (v0.2 / v0.3):** Long-running multi-agent workflows persist checkpoints (`workflow_id`, `correlation_id`, completed steps, deduplication tokens) to durable state; `idempotent = true` metadata enables safe replay without duplicate side effects.

---

# 13. Error Handling

## 13.1 Requirements

- Deterministic, structured error responses
- Never crash the `wasmcp` runtime or terminate the host process due to guest traps, panics, or OOMs
- **Non-Fatal Tool Execution Semantics:** Tool execution failures (`InvocationError`, `ValidationError`, `PermissionError`, `ApprovalRequiredError`, `TimeoutError`) are returned to the MCP client as structured MCP tool error results (`isError: true`) rather than aborting the MCP session—allowing the calling LLM agent to inspect the error and self-correct.
- **Protocol-Level Errors:** Malformed JSON-RPC requests, unknown methods (`-32601`), unknown tools (`-32602`), or expired sessions (`-32002`, post-MVP) return standard JSON-RPC 2.0 error objects.

## 13.2 Error Categories

```text
ManifestError          # Invalid component/profile manifest or mutually exclusive filters
LoadError              # Missing or invalid WASM Component binary
IntegrityError         # Component SHA-256 digest mismatch against registry.lock
ValidationError        # JSON Schema mismatch, missing required field, or unknown/zombie parameter
PermissionError        # Denied WASI capability or tool blocked by active Agent Profile
ApprovalRequiredError  # Destructive/restricted operation requires out-of-band HITL confirmation
CancelledError         # Invocation cancelled via MCP notifications/cancelled (Epoch Interruption)
TimeoutError           # Execution exceeded configured wall-clock limit
ResourceLimitError     # Exceeded Wasmtime fuel budget, memory cap, or rate limit
CircuitOpenError       # Tool circuit breaker is currently open (post-MVP)
RuntimeError           # Wasmtime trap, OOM, or guest panic safely contained
InvocationError        # Tool-reported domain error (with retryable flag)
SerializationError     # Malformed JSON payload or UTF-8 boundary failure
SessionError           # Missing, revoked, or expired session token (post-MVP)
A2AError               # Remote A2A discovery, transport, or task lifecycle error (post-MVP)
```

---

# 14. Multi-Agent Architecture & A2A Integration (Post-MVP Design)

While v0.1 focuses on single-node MCP tool execution, `wasmcp`'s interfaces are explicitly architected to support production multi-agent systems combining **MCP** and **A2A**:

## 14.1 Dual-Protocol Division of Responsibility

| Concern | Protocol | Role in `wasmcp` |
|---|---|---|
| Structured tool & API invocation | **MCP** (STDIO / Streamable HTTP) | Deterministic, schema-validated access to files, Git, SQLite, Slack/comms, memory stores |
| Autonomous agent delegation | **A2A** (JSON-RPC 2.0 + SSE) | Coarse-grained, stateful, natural-language task delegation across specialized or remote agents |

## 14.2 Unified Tool & Agent Abstraction

Following the late-binding indirection pattern, orchestrators interact with four underlying execution types through one uniform tool catalog:

1. **Local WASM Tool** — direct in-process Component Model execution
2. **Remote MCP Tool** — proxied over Streamable HTTP
3. **`AgentTool`** — local sub-agent WASM component with isolated session, system prompt, and scoped profile (so sub-agent tool loops never bloat the parent's context window)
4. **`A2ATool`** — auto-generated per skill discovered from a remote Agent Card (`<server>_<skill>`), accepting `{ message, task_id? }`

## 14.3 Supported Orchestration Topologies

`wasmcp` profiles, isolated stores, and A2A task primitives support all six multi-agent orchestration patterns:
- **Sequential:** Disjoint per-stage profiles (`collector` -> `processor` -> `visualizer`) with validated handoff schemas.
- **Parallel:** Concurrent isolated component instances with fan-in synthesis or validator/judge arbitration.
- **Hierarchical:** Pure `Coordinator` profile (memory + delegation tools only) delegating to specialized `Analyzer` (read-only), `Fixer` (mutating + HITL), `Validator`, and `Notifier` (comms MCP) agents.
- **Event-Driven:** Asynchronous pub/sub triggers backed by trace-correlated structured events.
- **Collaborative:** Peer negotiation constrained by hard interaction-turn caps and conflict guards.
- **Hybrid:** Combinations such as hierarchical control with event-driven alerts and parallel verification.

## 14.4 A2A Protocol Integration (v0.3)

- **Core Primitives:** Agent Card (`GET /.well-known/agent-card.json` declaring `capabilities`, `preferredTransport: "JSONRPC"`, `securitySchemes`, and `skills`), `Task` (`task_id`), `Message`, `Part` (`text`, `file`, `data`), and `Artifact`.
- **Communication Modes:** Synchronous JSON-RPC request/response, real-time SSE streaming for long-running tasks, and asynchronous push notifications.
- **Host-Managed Async Bridge:** The Rust runtime manages remote `A2AClient` registries, background task streaming (`MessagePump`), and non-blocking execution, automatically exposing task lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`).

## 14.5 Context Engineering, State Isolation & Conflict Prevention

- **Session Isolation:** Each agent/component instance maintains an isolated session and linear memory; cross-cycle state and deduplication use explicit external memory tools (`memory.wasm`) with periodic cycle resets to prevent context rot and token overflow.
- **Context Layering Guidance:** Host orchestrators integrating `wasmcp` should order prompt/context layers from most stable to most volatile (`permanent -> project -> session -> dynamic`) to preserve KV/prefix caching, and stamp inter-agent handoff data with **TTLs** to prevent stale-state (TOCTOU) actions.
- **Conflict Resolution & Deadlock Prevention:**
  - Priority precedence hierarchy: `Security > Compliance > Business Logic > Automation`.
  - Deploy-time static checks for overlapping write capabilities and cyclic delegation DAGs.
  - Runtime **TTL-expiring exclusive resource leases** and optimistic concurrency version checks to prevent race conditions and permanent lockouts on agent crash.

---

# 15. Built-in Example Components

All built-in components demonstrate strict JSON Schemas, narrow single-purpose tools, and explicit `access_level` annotations for read-only vs. mutating role separation.

## 15.1 `filesystem.wasm`
- `read_file` (`read_only`, `idempotent`)
- `list_directory` (`read_only`, `idempotent`)
- `write_file` (`mutating`, `supports_dry_run`)

## 15.2 `git.wasm`
Preferred backend: `gitoxide` (compiled for `wasm32-wasip2` with `default-features = false`, single-threaded, `no-mmap` WASI-compatible feature set)
- `git_status` (`read_only`, `idempotent`)
- `git_log` (`read_only`, `idempotent`)
- `git_diff` (`read_only`, `idempotent`)

## 15.3 `sqlite.wasm`
Preferred architecture: targets `wasmcp-sqlite-tool`, delegating SQL execution to the host-provided `wasmcp:sqlite` capability interface so the host enforces native `SQLITE_OPEN_READONLY`, query timeouts, and path scoping (avoiding fragile POSIX `fcntl` file-locking in WASI C builds and preventing SQL `PRAGMA`/`ATTACH` write bypasses).
- `tables` (`read_only`, `idempotent`)
- `query` (`read_only`, `idempotent` — host-enforced read-only connection)
- `execute` (`destructive`, `supports_dry_run`, `requires_approval`)

## 15.4 `memory.wasm` (Session & Cross-Cycle State — MVP Optional / v0.2 Built-in)
Focused single-purpose memory tools enabling multi-agent state persistence and operation deduplication without context bloat:
- `list_sessions` (`read_only`, `idempotent`)
- `load_session` (`read_only`, `idempotent`)
- `get_session_id` (`read_only`, `idempotent`)
- `delete_session` (`destructive` — includes runtime guard forbidding deletion of the active session)
- `save_memory` (`mutating`, `idempotent`)
- `retrieve_memory` (`read_only`, `idempotent`)

## 15.5 Multi-Language Reference Component (Post-MVP / v0.2)
A minimal reference tool implemented in a non-Rust language (e.g., Go via TinyGo or TypeScript via `jco`) targeting `wasmcp-tool` to continuously validate true language-independence of the WIT contract and tooling.

## 15.6 `agy-connect.wasm` (Operator-Configured Program, ADR 0014)
Connector for the Antigravity CLI `agy` (version 0.3.0). It imports `wasmcp:program@0.1.0`, uses no filesystem, network, state or component config keys, and needs `[programs.agy]` in `~/.wasmcp/config.toml` with a workspace. Its risk class is `L4`.
- `agy_ask` (`mutating`): read files of the workspace and the web; cannot change files or run shell commands.
- `agy_edit` (`mutating`, `requires_approval`): also change files of the workspace; cannot run shell commands.
- `agy_list_models` (`read_only`, `idempotent`): list the models `agy` offers.

---

# 16. SDK & Testing Support

## Language
Rust only for MVP (additional languages supported via standard WASI Preview 2 / WIT toolchains post-MVP).

## Goals
Minimize boilerplate and enforce schema/safety discipline at compile time:
- Automatic WIT binding generation (`wasmcp-tool` world)
- Automatic `get-tools()` metadata & JSON Schema generation (`input_schema` / optional `output_schema`) from strongly typed Rust structs (`schemars`) — maintaining the component as Single Source of Truth
- Capability & limits manifest scaffolding (`*.toml`)
- Built-in testing utilities:
  - Isolated unit/integration harness simulating scoped WASI capabilities, `wasmcp:config`, and resource limits
  - **Tool Shadowing** mode (v0.2): replaces destructive tools with no-op shadow recorders during dev/staging runs to validate agent tool chains safely

Example:

```rust
#[derive(Deserialize, JsonSchema)]
struct GitStatusInput {
    path: String,
}

#[derive(Serialize, JsonSchema)]
struct GitStatusOutput {
    branch: String,
    dirty: bool,
    changed_files: Vec<String>,
}

#[wasmcp_tool(
    description = "Get repository status",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn git_status(input: GitStatusInput) -> Result<GitStatusOutput, ToolError> {
    // ...
}
```

---

# 17. Command Line Interface

## Required Commands (MVP)

### Start MCP Server
```bash
wasmcp serve [--profile <name>] [--workspace <dir>]
```

### Direct Tool Invocation (Local Testing & Dry-Run)
```bash
wasmcp call <tool> --input '<json>' [--profile <name>] [--workspace <dir>] [--dry-run]
```
Invokes a tool directly through the full policy, schema, sandbox, and observability pipeline without requiring an external MCP client.

### Install Component
```bash
wasmcp install <component.wasm> [--manifest <manifest.toml>]
```

### Remove Component
```bash
wasmcp remove <component-id>
```

### List Components & Tools
```bash
wasmcp list [--profile <name>]
```

### Inspect Component
```bash
wasmcp info <component-id>
```

### Validate Manifests & Profiles
```bash
wasmcp validate <manifest-or-profile-path>
```
Checks TOML/JSON Schema validity, scoped capability declarations (`permissions.network.outbound`, `[config] secret_keys`, printing a hint for credential-shaped keys ending in `_key`, `_token`, `_password`, or `_secret` outside `secret_keys`), mutually exclusive `enabled_tools`/`disabled_tools`, and (v0.3) delegation DAG cycles / capability overlaps.

### Runtime & Registry Diagnostics
```bash
wasmcp doctor [--workspace <dir>]
```
Verifies Wasmtime engine support, registry permissions (`0700` root; at most `0600` for `config.toml`, `secrets.wcfg`, and `secrets.key`), `registry.lock` SHA-256 component and `.cwasm` integrity, profile consistency, `secret:<name>` resolution (reporting unresolvable references by field and name, never values), presence of all required host config keys/secrets, and a `programs:` line that names each configured program path and its allowed components, lists declared programs that are not enabled, and fails when a mapped path is missing or not executable (ADR 0014).

### Local Out-of-Band Approvals (Unix)
```bash
wasmcp approvals list [--json]
wasmcp approvals confirm <id>
wasmcp approvals reject <id>
```
Talks to the per-process approval socket `<registry>/run/approvals-<pid>.sock` of every running `wasmcp serve` process and merges the results. `list` prints pending approvals with the server PID; `confirm` and `reject` fan out to all running servers and exit non-zero when no server accepts the decision. Unix only; on other platforms the Admin API (`--admin-port`) must be used.

### Encrypted Secret Store (ADR 0007, ADR 0012)
```bash
wasmcp secrets init [--passphrase]
wasmcp secrets set <name>
wasmcp secrets list
wasmcp secrets rm <name>
```
Manages the encrypted host secret store (`<registry>/secrets.wcfg`, `WCFG` container, AES-256-GCM with 34-byte authenticated header, Argon2id profile 1 for passphrases, mode `0600`, atomic writes serialized via `secrets.lock`). `init` creates an empty store using `WASMCP_SECRETS_KEY` if set, otherwise generating a `0600` key file (`[secrets] key_file` if configured as an absolute path, or `<registry>/secrets.key`), or prompting twice on a terminal for a passphrase of at least 12 characters with `--passphrase`; it never overwrites an existing store or key file. `set <name>` reads the value via a hidden terminal prompt (`rpassword`, ADR 0012) or standard input (never as a CLI argument). `list` prints secret names in alphabetical order only, never values. `rm <name>` removes a secret and errors if the name is unknown.

## Planned Commands (Post-MVP)
- `wasmcp serve --transport http --port 8080 --a2a-port 9999 --admin-port 9998`
- `wasmcp test <component> [--shadow]` (sandboxed execution & tool shadowing)
- `wasmcp replay <trace-id>` (deterministic trace replay for debugging)

---

# 18. Observability, Tracing & Debugging ("Glass Box")

## 18.1 Structured Telemetry & Span Hierarchy (MVP)

All runtime logs are emitted to `stderr` (preserving `stdout` exclusively for STDIO JSON-RPC framing) using a SemVer-versioned JSON schema aligned with OpenTelemetry tracing semantics:

Log levels: `INFO`, `WARN`, `ERROR`

Standardized event taxonomy:
- `tool.invoke`
- `tool.complete`
- `policy.deny`
- `policy.no_profile`
- `guardrail.trigger`
- `approval.requested`
- `approval.confirmed`
- `approval.rejected`
- `approval.expired`
- `security.secret_read_deprecated`
- `program.run`
- `error.occurred`

Example structured event:

```json
{
  "schema_version": "1.0.0",
  "timestamp": "2026-12-10T15:00:00Z",
  "level": "INFO",
  "event_type": "tool.complete",
  "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
  "span_id": "00f067aa0ba902b7",
  "parent_span_id": "b7ad6b7169203331",
  "correlation_id": "req-91a4c",
  "session_id": "sess-0194",
  "agent_profile": "analyzer",
  "component": "git",
  "tool": "git_status",
  "access_level": "read_only",
  "duration_ms": 14,
  "fuel_consumed": 42810,
  "status": "ok"
}
```

## 18.2 Anti-Hallucination & Privacy Controls

- **Raw Execution Log Separation:** Tool inputs, outputs, and statuses are recorded independently of agent summaries so evaluators and operators can verify claimed actions against ground-truth execution logs.
- **Automatic Redaction:** Secrets, Bearer tokens, and configurable PII patterns are redacted at the instrumentation layer before serialization.

## 18.3 Metrics, KPIs & Debugging Workflows (Post-MVP)

- **Core Metrics:** Tool call success/error/timeout rates, latency percentiles (`p50`/`p95`/`p99`), fuel & memory consumption, guardrail/HITL trigger counts, `task_success_rate`, `human_override_rate`, `tokens_per_task`, `total_cost_usd` (with optional `max_cost_per_task_usd` task budget caps), and circuit-breaker activations.
- **Tamper-Evident Audit Chain:** Optional append-only hash-chained audit log (`prev_hash` / SHA-256 `self_hash` from `GENESIS`) with offline verification (`wasmcp audit verify`) covering policy decisions, trust transitions, HITL outcomes (confirmed / rejected / expired), and tool invocations. Because a writer of the log file could recompute the whole chain, the chain head is periodically anchored outside the log: signed with the host Ed25519 key and/or exported to an external sink (ADR 0005).
- **OpenTelemetry Export:** OTLP export for Jaeger, Grafana Tempo, Datadog, or LangSmith correlation alongside parent LLM spans.
- **Debugging Workflows:** Deterministic **trace replay**, comparative diffing of successful vs. failed tool chains, and **tool shadowing** for safe staging validation.

---

# 19. Deployment & Operations

## 19.1 Local-First Deployment (MVP)
- Single statically linked binary (`wasmcp`) plus local `~/.wasmcp/` component registry.
- Zero external daemon dependencies; launched on demand by MCP hosts over STDIO.

## 19.2 Production Multi-Agent Deployment Model (Post-MVP)

Adapted from dual-cluster multi-agent production patterns:

- **Control-Plane vs. Worker-Plane Separation:** Orchestrator/coordinator runtimes run in an isolated control plane, communicating over A2A/MCP with worker-plane `wasmcp` runtimes co-located with target environments—minimizing blast radius and keeping the control plane operational during worker outages.
- **Single-Leader Execution:** Autonomous/proactive multi-agent loops run as single active replicas or use leader election to prevent duplicate operations and concurrent remediation races.
- **Dual-Port Service Layout & Health Probes:**
  - Protocol port (`MCP` / `A2A`) with `GET /healthz` and `GET /.well-known/agent-card.json` serving as liveness and readiness probes.
  - Isolated Admin API port for session lifecycle management (bound privately to localhost / internal interfaces).
- **Service Discovery Tiers:** Static config (dev/standalone) -> DNS / reverse proxy with mTLS -> Dynamic capability registry.
- **Hardened Runtime Baseline:** Non-root execution, OS-level secret/keychain integration or `0600` host configs, and strict outbound allowlists. *(Kubernetes-specific manifests/operators are explicitly out of scope for v1.0.)*

---

# 20. Packaging

Artifacts:

```text
wasmcp
filesystem.wasm
git.wasm
sqlite.wasm
memory.wasm
```

Distribution:
- GitHub Releases
- Cargo Install
- Homebrew Tap (future)
- OCI Component Artifacts (future)

---

# 21. Success Criteria (MVP — v0.1)

The MVP is considered complete when:

- MCP-compatible clients can connect over STDIO and complete the JSON-RPC 2.0 lifecycle (`initialize`, `notifications/initialized`, `tools/list` with `inputSchema` & `ToolAnnotations`, `tools/call`, and `notifications/cancelled`)
- WASM Components (`wasmcp-tool` / WASI Preview 2) can be dynamically installed, SHA-256 pinned, AOT-cached, and loaded with `get-tools()` as Single Source of Truth
- Tool discovery respects active Agent Profiles (`enabled_tools` / `disabled_tools`, `max_access_level`) and project-local `.wasmcp.toml` configuration
- Pre-execution validation rejects malformed or unrecognized ("zombie") parameters with structured non-fatal errors, and post-execution guardrails enforce `max_output_bytes` truncation
- Scoped WASI capability restrictions, Epoch-Interrupted timeouts, memory caps, fuel limits, and tamper-resistant HITL approval tokens are enforced without crashing the host runtime
- Host-side config/secret injection (`wasmcp:config/store`) works without exposing secrets to LLM inputs or logs
- Structured, correlation-ID-tagged JSON logs are emitted to `stderr` with automatic redaction
- Developer CLI workflows (`wasmcp call`, `wasmcp validate`, `wasmcp doctor`) function reliably
- macOS (Apple Silicon) and Linux (`x86_64` / `ARM64`) support are verified
- Built-in example tools (`filesystem.wasm`, `git.wasm`, `sqlite.wasm`) are operational and tested

---

# 22. Future Roadmap

## Version 0.2 — Remote MCP, Guardrails, Bridge & State
- Streamable HTTP MCP transport (`2025-11-25`), remote MCP server proxying, and MCP lifecycle notifications (`notifications/progress`, `notifications/tools/list_changed`)
- **Legacy STDIO MCP Wrapper Bridge:** Optional adapter allowing existing Python/Node MCP servers to be wrapped behind `wasmcp` profiles, schema validation, `max_output_bytes`, HITL gates, and Glass-Box telemetry
- Composable Wasm guardrail middleware (circuit breakers, rate limiting, PII/compliance filters, interactive HITL approval workflows)
- `memory.wasm` built-in component and durable workflow checkpointing
- Multi-language reference component (Go/TinyGo or TypeScript/`jco`) validating WIT portability
- Optional instance pooling (complementing MVP AOT `.cwasm` caching for stateful/heavy components)
- Improved Rust SDK with **tool shadowing** and fault-injection test harnesses
- Optional MCP Resources and MCP Prompts support

## Version 0.3 — Multi-Agent & A2A Protocol
- Native **A2A Gateway** (`/.well-known/agent-card.json`, JSON-RPC 2.0, SSE streaming, push notifications)
- Host-managed async A2A bridge and auto-exposed task lifecycle tools (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`)
- Unified `AgentTool` (local WASM sub-agents) and `A2ATool` (remote A2A skill proxies)
- Declarative multi-agent topology manifests with static DAG cycle & capability-overlap validation
- Isolated Admin API with Bearer auth and short-TTL scoped sessions
- Component signing (Ed25519 over the binary digest, payload `wasmcp-v1`; replaced in v0.4 by `wasmcp-v2` over the binary and canonical manifest digests, ADR 0005) and remote component registry

## Version 0.4 — Security Hardening (Prerequisite for v1.0)
Closes the gaps between the v0.3 implementation and §7.5 / §10 before RBAC, tenancy, and the policy engine build on them:
- Least-privilege `.wasmcp.toml` merge with manifest-declared `workspace_overridable_keys`, host-only secrets/endpoints/modes, and project-local database alias narrowing (§7.5) (done)
- Fail-closed non-loopback listeners, new `--mcp-bearer-token` for MCP HTTP, and constant-time token comparison (§10.2 layer 6, ADR 0003) (done)
- `.cwasm` and manifest digest pinning with verify-on-load instead of per-call re-hashing, `0700` registry root, and signature payload covering the manifest digest (§7.4, §11.1, §11.3, ADR 0005) (done)
- Two-sided HITL decisions (confirm / reject), CSPRNG fail-closed nonces, and a local out-of-band CLI channel for STDIO mode over a Unix domain socket (`wasmcp approvals list | confirm | reject`, ADR 0008, ADR 0009) (done) (§10.2 layer 5)
- Host resource bounds for stores, request bodies, and bridged frames (§10.3, ADR 0011) (done)
- Concrete loopback ports in built-in connector manifests and outbound allowlist validation in `validate`/`sign`/`install` (§10.2 layer 6) (done); Linux `aarch64` added to the CI matrix (§5, §21) (done)
- Recorded decisions for the Legacy STDIO bridge as host-level process execution (ADR 0004) and for policy behavior without an active profile (ADR 0006) (done)
- Encrypted host secret store (`wasmcp-secrets`, adapted from `wasm_config-mgr`; `wasmcp secrets init | set | rm | list` with hidden terminal input via `rpassword`, ADR 0012), `secret:<name>` references in `config.toml`, `SecretString` memory/`Debug` hygiene, and constant-time token comparison via `subtle` (ADR 0007 decisions 1–3, 5) (done); manifest `[config] secret_keys`, `wasmcp:tool@0.4.0` secret handles (`config.is-set`, `secret-headers` with `prefixed`/`basic`, response redaction) next to frozen `wasmcp:tool@0.3.0`, `security.secret_read_deprecated` warnings, and migration of all built-in tool components and connectors (ADR 0007 decision 4, ADR 0013) (done)
- Computed risk class per component (L0–L4) at `wasmcp install` and in `wasmcp list`/`info` (§10.5) (done); `cargo deny` in CI (done); `ed25519-dalek` 3.x upgrade (RUSTSEC-2026-0620) (done)

## Version 1.0 — Enterprise Multi-Agent Platform (Local / Standalone / Self-Hosted)
- Enterprise policy engine (declarative `allow`/`deny`/`escalate` rules with `matched_rule_name` + `reason`, optional progressive trust & asymmetric auto-demotion preserving permanent HITL sovereignty boundaries), RBAC, and multi-user tenancy
- Full OpenTelemetry (OTLP) distributed tracing, tamper-evident hash-chained audit logs (`wasmcp audit verify`), KPI metrics (`task_success_rate`, `human_override_rate`, `tokens_per_task`, per-task cost budgets), and deterministic **trace replay**
- Graceful degradation tiers and runtime kill switches
- Runtime conflict detection with TTL-expiring exclusive resource leases
- Hot-reload, tool dependency graph, registry federation, and OCI component distribution support
- *(Explicitly excluded from v1.0: Kubernetes deployment blueprints / operators — deferred to Post-1.0; detailed concept checklist in [`docs/notes/v10-concept-checklist.md`](notes/v10-concept-checklist.md))*

## Future Directions (Post-1.0)
- **Artifact-Centric Platform:** content-addressed artifact store with typed metadata, versions, and relations, exposed through a capability-scoped `wasmcp:artifacts` host interface (embedded default, PostgreSQL optional).
- **Workflow Engine:** executable multi-agent workflows on top of topology manifests, checkpointing (§12.2), the artifact store, and resource leases.
- **Capability Graph:** capabilities with declared dependencies, enabling traceable delegation and inheritance.
- **Agent Cluster / Single Agent Fabric:** multi-node operation (§19.2) with a networked coordination backend (e.g. PostgreSQL leases/locks) and mTLS.
- **Shared Semantic Memory:** optional PostgreSQL + `pgvector` backend for `memory.wasm`, scoped per agent/tenant by capabilities.
- **Typed WIT Tool Worlds:** exploration of per-tool WIT interfaces with generated JSON Schema (requires an ADR and a change to Constitution Architecture §3).
- *(Strategy context and status of each idea: [`docs/notes/strategic-roadmap.md`](notes/strategic-roadmap.md))*
- **Multi-Modal Binary & Streaming Artifacts:** First-class WIT/A2A support for image, audio, video, and structured scientific/binary artifacts beyond `text/plain`.
- **World-Model & Simulation Pre-Execution Hooks:** Pluggable simulation/dry-run environments allowing agents to test action consequences before committing real-world mutations.
- **Collaborative & Adversarial Fan-Out Primitives:** Low-overhead WASM instance forking for parallel trajectory exploration and consensus/judge evaluation.
- **Autonomous Agent Economics & Budget Primitives:** Native token/cost spend-caps, cryptographic agent identities, verifiable receipts, and integration with emerging agent payment protocols (e.g., **AP2**).
