# Strategic Roadmap — wasmcp as a Local Agent Platform

> **Snapshot:** This is a non-normative snapshot reviewed against v0.4.0; for later releases (v0.5.0, v0.6.0, …) see [CHANGELOG.md](../../CHANGELOG.md).

Non-normative strategy note (like `v10-concept-checklist.md`). It records the long-term direction and maps each strategic idea to its current state, so that only reviewed items are promoted into `docs/requirements.md`, PRDs, and ADRs. Sources: owner notes "Wasmc — Strategische Komponenten-Roadmap" and "PostgreSQL in der wasmcp-Architektur" (2026-12-11), reviewed against v0.4.0 on 2026-12-16.

## Vision

> Not "MCP in WASM", but a local, capability-secured runtime platform for tools, agents, and agent-to-agent communication: a *Local Agent Operating System*.

Building blocks: WebAssembly Components, Wasmtime, WIT, capability security, policy enforcement, agent isolation, reproducible execution, full observability. Local-first stays the default (requirements §19.1): every platform service must work embedded on a single machine without an external daemon or database; networked backends are optional.

## Status legend

| Status | Meaning |
|---|---|
| **exists** | Implemented in v0.4.0 |
| **v1.0** | Tracked in `v10-concept-checklist.md` |
| **post-1.0** | Listed under requirements §22 "Future Directions" |
| **deferred** | Deliberately not planned; reason given |

## Mapping of the component roadmap

| # | Idea | Status | Adjustment / note |
|---|---|---|---|
| 1 | Capability-based security, deny-all default | exists | Manifest `permissions.*` with `$WORKSPACE`-scoped paths, host:port egress, DB aliases, state. Adjustment: a uniform capability notation (`filesystem.read:$WORKSPACE/src`, `postgres.read:crm`) for `wasmcp info`, install prompts, and audit events; manifests stay TOML. |
| 2 | Policy engine (resource rules, ABAC; Rego/Cedar/DSL) | v1.0 | Checklist §1 (`allow`/`deny`/`escalate`). Adjustment: rules may match **tool arguments** (e.g. path globs on `path` parameters) in addition to tool names; per-file enforcement *inside* the guest is not possible with WASI preopens, so directory scoping stays the hard boundary. Start with an own TOML rule format; evaluate `cedar-policy` (Rust-native) in an ADR before adopting it. OPA/Rego is deferred (Go runtime, sidecar). |
| 3 | WIT-first tool definition, schemas generated from WIT | deferred | Conflicts with Constitution Architecture §3 (`get-tools()` with JSON Schema as single source of truth) and the generic `call-tool` ABI. Rust SDK already generates schemas via `schemars`, so there is no duplication for component authors. Revisit post-1.0 as "typed WIT worlds with generated JSON Schema" — requires an ADR and a constitution change. |
| 4 | Tool registry (`wasmcp install github/search`) | v1.0 | Checklist §3 (registry federation, OCI). Package = `component.wasm` + `manifest.toml` + WIT + signature. |
| 5 | Signed components (Sigstore, Cosign, x509, corporate CA) | exists / v1.0 | Ed25519 and manifest-bound payload v2 exist (v0.4.0, ADR 0005). v1.0: pluggable verifiers (Ed25519 key list, Sigstore/cosign for OCI, x509 chain to a corporate CA) and a `wasmcp verify <artifact>` command. |
| 6 | Agent runtime, agents as WASM components | exists | `AgentTool` and `wit/wasmcp-agent.wit` (v0.3); role topologies via topology manifests. |
| 7 | A2A protocol (Task, Result, Event, Artifact, Stream) | exists | A2A gateway and bridge (v0.3) follow the A2A spec (Task, Message, Artifact, SSE). Agent→agent calls inside one runtime go through the dispatcher, without an LLM in the loop. |
| 8, 19 | Shared artifact store, artifact-centric architecture | post-1.0 | New platform service. Adjustment: content-addressed (SHA-256) store with typed metadata (`Specification`, `SourceCode`, `TestResult`, …) and version/relation links; embedded backend first (filesystem CAS + SQLite index), PostgreSQL optional. Exposed to components through a new host interface (`wasmcp:artifacts`) with capabilities, not through raw DB access. Needs PRD + ADR. |
| 9 | Workflow engine (planner → architect → coder → reviewer → tester) | post-1.0 | Topology manifests and DAG validation exist; execution with checkpoints is requirements §12.2. A workflow engine builds on checkpointing, the artifact store, and leases (checklist §3). |
| 10, 20 | Event bus, event-sourced runtime | v1.0 (partial) | Telemetry events exist (stderr). Adjustment: one versioned event schema with several sinks — stderr, the hash-chained audit log (checklist §2), OTLP, and a local subscription endpoint (SSE). Full event sourcing (state rebuilt from events) stays post-1.0. |
| 11 | Full observability (OTel, Prometheus, Jaeger) | v1.0 | Checklist §2 covers OTLP; add a Prometheus `/metrics` endpoint on the admin port. |
| 12 | Deterministic replay (`wasmcp replay <run>`) | v1.0 | Checklist §2. Adjustment: LLM and network responses are not deterministic, so replay means re-executing components against **recorded host-call results** (HTTP, DB, config, clock, random), not re-running the outside world. |
| 13 | Secret vault, secrets never leave the runtime | exists | Implemented (v0.4.0): encrypted host secret store (WCFG container from `wasm_config-mgr`) and **secret handles** (ADR 0007, ADR 0013): components reference a secret, and the host inserts it into outbound requests, so the guest never sees the value. Frozen `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0` components can still read their secrets until v1.0. |
| 14 | OCI distribution (`wasmcp pull ghcr.io/...`) | v1.0 | Checklist §3. |
| 15, 22 | IDE integration, local agent mesh (`wasmcpd`) | v1.0 | Clients can already register wasmcp as an MCP server (e.g. `opencode mcp add`). OpenCode's Agent Client Protocol (`opencode acp`, ACP over stdio) is a candidate for an additional frontend. Adjustment: a daemon mode serving several clients (Claude, OpenCode, agy, VS Code, Zed, Cursor, …) over a user-private Unix socket, plus a thin STDIO shim (`wasmcp connect`) for clients that only spawn STDIO servers. Prerequisites: client identity and sessions (ADR 0003, checklist §1 RBAC), approvals channel (requirements §10.2 layer 5). |
| 16 | Capability graph (capabilities with dependencies) | post-1.0 | Builds on topology capability-overlap validation (v0.3) and on #18. |
| 17 | Agent identity (ID, public key, role, capabilities, policy set) | v1.0 | Checklist §1 RBAC principals; Ed25519 key infrastructure exists (signing). |
| 18 | Capability delegation (attenuation only) | v1.0 | Adjustment: delegation can only **narrow** capabilities (attenuation), never widen them; a sub-agent's effective set is the intersection of the delegated set and its own manifest/profile. Token format (e.g. Biscuit) to be decided in an ADR. |
| 21 | Trust levels L0–L4 | exists / v1.0 | Adjustment: computed **risk class** per component exists (v0.4.0), derived from its manifest (L0 no capabilities/read-only … L2 workspace + network … L4 process/host access, e.g. Legacy STDIO bridge per ADR 0004), shown in `wasmcp list/info` and at install. Named "risk class" to keep it distinct from the autonomy ladder in checklist §1 (progressive trust) and from tool `access_level`. |
| 23 | Agent cluster / single agent fabric across machines | post-1.0 | Requirements §19.2 (control plane vs. worker plane). Needs a networked coordination backend (see PostgreSQL below) and mTLS (ADR 0003 follow-up). |

## PostgreSQL in the architecture

| Role | Status | Adjustment / note |
|---|---|---|
| Metadata store (registry, profiles, topology metadata) | post-1.0 | `registry.lock` and TOML files stay the local source of truth; a PostgreSQL mirror is only useful for multi-node registries (#23) and must keep the SHA-256/signature checks of ADR 0005. |
| PostgreSQL as tool | exists | `components/postgres` (v0.3.1). Credentials are already **not** in the tool: the host executes SQL through `wasmcp:postgres` (Constitution Architecture §7). A raw `postgres-provider.wasm` that holds credentials and exports `query(sql)` is therefore not adopted. |
| Provider responsibilities (pooling, credentials, retry, policy, logging, metrics) | partly exists / v1.0 | The owner's "postgres provider" responsibilities belong in the **host** implementation of `wasmcp:postgres`, which already handles credentials (host config), policy (read-only transactions, `statement_timeout`, aliases), and redacted logging. Missing: **connection pooling** per alias (today every call opens a new connection and TLS handshake), retry of transient connection errors with backoff (requirements §12.2), and per-alias metrics (latency, errors, pool usage) in the unified event stream. A pooling crate is a new dependency and needs an ADR. |
| PostgreSQL as capability (`postgres.read:crm`, `postgres.write:staging`) | exists | `[permissions.postgres] databases = [{ alias, mode }]`; the host chooses connection, user, and rights. Adjustment: show it in the uniform capability notation (#1). |
| Artifact store | post-1.0 | Optional backend of the artifact store (#8); embedded default stays filesystem CAS + SQLite. |
| Event store | v1.0 / post-1.0 | Optional sink for the event stream and audit log (#10); local default stays JSONL/SQLite. |
| Agent memory store, pgvector | post-1.0 | `components/memory` exists with component-private state. Adjustment: optional PostgreSQL + `pgvector` backend for shared, semantically searchable memory; tenant/agent scoping through capabilities, not table conventions. |
| Coordination layer (queues, workflow state, leases, locks) | post-1.0 | Single-node leases are in-process (checklist §3). PostgreSQL (row locks / advisory locks) becomes the backend only for multi-node operation (#23). |

**Owner's phasing and how it maps:** short term PostgreSQL as tool + artifact store; mid term + event store + agent memory; long term the persistent backbone (metadata, events, memory, vectors, coordination). wasmcp follows this order for the **PostgreSQL backends**, but each service gets its embedded default first, so that the single-binary local mode (requirements §19.1) keeps working: artifact store → event/audit store → shared memory with `pgvector` → coordination for multi-node.

**Principle:** PostgreSQL becomes an optional, pluggable backend behind host-side storage traits (artifacts, events, memory, coordination), never a mandatory dependency. Components reach these services through host interfaces and capabilities, never with their own credentials. Decision on the storage abstraction requires an ADR.

## Open points for the owner

- Which post-1.0 items (artifact store, workflow engine) should move ahead of v1.0 items?
