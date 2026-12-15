---
status: active
---

# Constitution — wasmcp (`wasmc`)

This constitution defines the permanent, system-wide rules of `wasmcp`. Feature-specific requirements, tasks, and acceptance criteria belong in PRDs (`docs/prd/`), Tech Specs (`docs/design/`), and Plans (`docs/plans/`). Every change to a rule in this constitution must reference an ADR in `docs/adr/`.

## Architektur/Layering

1. **Unidirectional Runtime Pipeline:** Execution flows strictly downward through distinct layers:
   `CLI (crates/wasmcp-cli)` / `Protocol Frontends (crates/wasmcp-mcp)` → `Policy & Guardrail Layer (crates/wasmcp-policy)` → `Dispatcher & Tool Manager (crates/wasmcp-dispatcher)` → `Wasmtime Runtime Engine & Registry (crates/wasmcp-runtime)` → `WASM Tool Components (components/)` across `wit/`.
   Lower layers must never depend on upper layers; `crates/wasmcp-telemetry` is a cross-cutting dependency usable by any host crate without reverse dependencies.
2. **WIT as Sole Component ABI:** All tool components target WASI Preview 2 (`wasm32-wasip2`) and implement the `wit/` contracts (`wasmcp:tool` / `wasmcp-tool`, or `wasmcp-sqlite-tool` for host-managed SQLite). Guest SDK crates (`crates/wasmcp-sdk`) must remain independent of host runtime crates.
3. **Component as Single Source of Truth for Tool Metadata:** `get-tools()` exported by the WASM component is the authoritative source of tool names, descriptions, JSON Schemas (`inputSchema`, optional `outputSchema`), and intrinsic safety hints (`access_level`, `idempotent`, `open_world`, `supports_dry_run`, `requires_approval`). Manifests (`*.toml`) declare scoped capabilities, resource limits, host config keys, and tightening-only policy overrides—never weakening component safety hints.
4. **Fresh-Store Execution Isolation:** The runtime reuses a shared Wasmtime `Engine` and pre-compiled AOT `Component` cache (`*.cwasm`), while creating and destroying a fresh `Store` and `Instance` per tool invocation so no guest linear memory or transient state leaks across calls or agents.
5. **STDIO Framing Purity:** Over STDIO transport, `stdout` is reserved exclusively for newline-delimited compact JSON-RPC 2.0 frames. All structured telemetry, diagnostics, and warnings are written exclusively to `stderr`.
6. **Least-Privilege Workspace Configuration Merge:** Project-local `.wasmcp.toml` files may further restrict capabilities, profiles, or limits within `--workspace`, but must never escalate beyond host-approved global security boundaries in `~/.wasmcp/`.
7. **Host-Enforced Database Capabilities:** Database-backed built-in components (e.g., `sqlite.wasm`) delegate SQL execution to the host `wasmcp:sqlite` interface so native read-only connections, query timeouts, and path scoping are enforced by the host.

## Security

1. **Deny by Default:** No WASM component receives filesystem, outbound network, database, persistent state, process execution, or secret access unless explicitly declared in its manifest, permitted by host configuration, and, when an Agent Profile is active, allowed by that profile. Without an active profile, tool-level restriction is limited to mandatory HITL for `destructive` and `requires_approval` tools (Security §5); this default is recorded in ADR 0006. Process execution (`permissions.process.execute`) is disabled by default.
2. **SHA-256 Binary Integrity Pinning:** Every installed component binary is pinned by its SHA-256 digest in `~/.wasmcp/registry.lock` at install time and verified before loading or execution.
3. **Deterministic Input, Output & Resource Guardrails:** Every `tools/call` must pass strict JSON Schema validation rejecting unknown ("zombie") parameters (`additionalProperties: false` by default). Execution enforces Wasmtime fuel budgets, linear memory caps (`StoreLimits`), wall-clock timeouts via Epoch Interruption + async host timeout (wired to MCP `notifications/cancelled`), and deterministic post-execution truncation at `max_output_bytes`.
4. **Hard Role Separation via Agent Profiles:** Agent Profiles enforce tool visibility (`tools/list`) and invocation (`tools/call`) deterministically at the runtime layer. `enabled_tools` and `disabled_tools` are mutually exclusive per profile; defining both, referencing unknown tools, or allowing tools above `max_access_level` is a load-time error.
5. **Tamper-Resistant Human-in-the-Loop (HITL) Escalation:** Tools marked `destructive` or `requires_approval` must never execute silently under restricted profiles. They return a structured `ApprovalRequiredError` with a short-lived cryptographic `approval_id` bound to tool name, canonical input JSON, active profile, nonce, and expiry; confirmation occurs strictly out-of-band and is verified on re-execution.
6. **Credential Isolation & Automatic Redaction:** Secrets and host configuration come exclusively from host-managed config (`0600` permissions). They reach a component only through the scoped `wasmcp:config` WIT import, or are inserted by the host into its own capabilities without the component seeing them (ADR 0013), and are never exposed to LLM prompts, tool arguments, or tool schemas. Structured logs and errors must pass automatic secret and PII redaction before serialization or persistence.

## Strikte Regeln

1. **Non-Fatal Tool Error Containment:** Guest traps, panics, OOMs, timeouts, resource exhaustion, validation failures, permission denials, and HITL stops must never crash or terminate the `wasmcp` host runtime. Tool-level failures return structured MCP tool results (`isError: true`) with explicit `retryable` classification; protocol-level failures return standard JSON-RPC 2.0 error responses.
2. **Target Platform & Toolchain Parity:** Host crates and `wasm32-wasip2` components must compile cleanly on macOS (Apple Silicon `aarch64-apple-darwin`) and Linux (`x86_64`, `aarch64`).
3. **Zero-Warning Quality Gate:** Every code change must pass `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` with zero warnings and without weakening or skipping security-boundary tests.
4. **Spec-Driven Traceability & Governance:** Changes follow the binding precedence `constitution.md` → `docs/adr/` → `docs/design/` → `docs/prd/` → `docs/plans/`. Every acceptance criterion is linked directly above its test (`// <slug> AC-<n>: ...`). All work lands via Issue → feature branch → Pull Request; humans decide ADR acceptance, baselines, and merges.
