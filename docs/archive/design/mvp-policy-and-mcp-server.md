---
feature: mvp-policy-and-mcp-server
status: archived
archive-after:
touches:
  - Cargo.toml
  - Cargo.lock
  - crates/wasmcp-policy/**
  - crates/wasmcp-dispatcher/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
release: v0.1.0
---

# Tech Spec — MVP Policy, Guardrails, Dispatcher, MCP STDIO Server & CLI (`mvp-policy-and-mcp-server`)

Implements [`docs/prd/mvp-policy-and-mcp-server.md`](../prd/mvp-policy-and-mcp-server.md). [`constitution.md`](../../../constitution.md) and ADRs ([0001](../../adr/0001-tech-stack-and-workspace-layout.md), [0002](../../adr/0002-sandbox-and-capability-isolation.md)) take precedence.

## Architecture

Enforces strict unidirectional crate dependencies matching `constitution.md`:

```text
crates/wasmcp-cli
   ├──▶ crates/wasmcp-mcp ──▶ crates/wasmcp-dispatcher
   ├──▶ crates/wasmcp-dispatcher
   │       ├──▶ crates/wasmcp-policy ──▶ crates/wasmcp-runtime (types/manifest only)
   │       ├──▶ crates/wasmcp-runtime
   │       └──▶ crates/wasmcp-telemetry
   ├──▶ crates/wasmcp-policy
   ├──▶ crates/wasmcp-runtime
   └──▶ crates/wasmcp-telemetry
```

No lower crate depends on any upper crate. All four new/updated crates inherit `unsafe_code = "forbid"` from root `Cargo.toml`.

### Dependency Additions

- `clap = { version = "4.6", features = ["derive"] }` (in `crates/wasmcp-cli` only)
- `uuid` or `rand`? To avoid unnecessary dependencies, trace/span IDs and HITL cryptographic nonces use `getrandom` (already in the dependency tree via `wasmtime`) or `sha2` + OS randomness (`getrandom = "0.4"`). Even cleaner: `getrandom` is already locked in `Cargo.lock`!

## Interfaces & Data Models

### 1. `crates/wasmcp-policy`

- **`PolicyError`** (`thiserror::Error`):
  - `Manifest(String)` — invalid profile/workspace TOML, mutually exclusive filters, dangling tool reference, tool exceeding `max_access_level`
  - `Permission(String)` — tool disallowed by active profile or access level
  - `Validation(String)` — invalid arguments JSON, schema violation, or unrecognized zombie parameter
  - `ApprovalRequired(ApprovalChallenge)` — destructive/restricted tool awaiting out-of-band HITL confirmation
- **Agent Profiles (`profile.rs`)**:
  - Parses TOML `[profile.<name>]` files (aligned with `docs/requirements.md` §9.2):
    ```rust
    pub struct AgentProfile {
        pub name: String,
        pub description: String,
        pub max_access_level: AccessLevel,
        pub enabled_tools: Option<Vec<String>>,
        pub disabled_tools: Option<Vec<String>>,
        pub require_approval_for: Vec<AccessLevel>,
        pub default_dry_run: bool,
    }
    ```
  - `validate_against_catalog(&self, tools: &[ToolMetadata]) -> Result<(), PolicyError>`:
    1. Rejects `enabled_tools.is_some() && disabled_tools.is_some()` (`ManifestError`).
    2. Verifies every tool in `enabled_tools` / `disabled_tools` exists in `tools` (`ManifestError`).
    3. Verifies every tool in `enabled_tools` has `tool.access_level <= self.max_access_level` (`ManifestError`).
  - `allows_tool(&self, tool: &ToolMetadata) -> bool`:
    - Must satisfy `tool.access_level <= self.max_access_level`.
    - If `enabled_tools` is set: tool must be in `enabled_tools`.
    - If `disabled_tools` is set: tool must NOT be in `disabled_tools`.
  - `requires_approval(&self, tool: &ToolMetadata) -> bool`:
    - `tool.requires_approval || tool.access_level == AccessLevel::Destructive || self.require_approval_for.contains(&tool.access_level)`.
- **Project-Local Workspace Config (`workspace.rs`)**:
  - `WorkspaceConfig` parsed from `<workspace>/.wasmcp.toml`:
    - `default_profile: Option<String>`
    - `limits: Option<WorkspaceLimits>` (`timeout_ms`, `max_memory_mb`, `max_fuel`, `max_output_bytes`)
    - `components: BTreeMap<String, WorkspaceComponentConfig>` (`config: HashMap<String, String>`, `databases: Vec<SqliteDatabasePermission>`)
  - `merge_limits(base: &Limits, project: Option<&WorkspaceLimits>) -> Limits`:
    - Takes `base.field.min(project.field)` for every present limit field (strict least-privilege intersection; never escalates).
- **Pre-Execution JSON Schema Validation (`validation.rs`)**:
  - `validate_tool_input(input_schema_json: &str, input_value: &serde_json::Value) -> Result<(), PolicyError>`:
    - Parses `input_schema_json`, recursively tightens object schemas without an explicit `additionalProperties` key by setting `"additionalProperties": false` (eliminating zombie parameters by default while respecting explicit schema opt-outs if ever authored).
    - Compiles Draft 2020-12 validator via `jsonschema::validator_for(&tightened_schema)` and collects human-readable validation error details into `PolicyError::Validation`.
- **Post-Execution Output Truncation (`output.rs`)**:
  - `truncate_output(raw: &str, max_bytes: usize) -> TruncatedOutput`:
    - If `raw.len() <= max_bytes`, returns `raw` untouched (`truncated = false`).
    - Otherwise slices on the largest valid UTF-8 char boundary `<= max_bytes`, sets `truncated = true`, records `original_bytes = raw.len()`, `returned_bytes`, and builds a deterministic JSON wrapper or annotated output string clearly informing the caller of truncation and original byte count.
- **Tamper-Resistant HITL Approval Store (`hitl.rs`)**:
  - `canonicalize_json(value: &serde_json::Value) -> String`: recursively sorts all JSON object keys and serializes compactly so equivalent JSON inputs always hash identically while any parameter modification changes the digest.
  - `ApprovalChallenge { approval_id, tool, agent_profile, canonical_input_json, expires_at_unix, reason }`.
  - `ApprovalStore` (thread-safe `Mutex<HashMap<String, PendingApproval>>`, default TTL `300s`, configurable for tests):
    - `issue(tool, input_value, agent_profile, ttl) -> ApprovalChallenge`: generates 16-byte CSPRNG nonce (`getrandom`), computes `approval_id = sha256(format!("{tool}|{canonical_input}|{profile}|{nonce_hex}|{expires_at_unix}"))`, stores `confirmed: false`.
    - `confirm(approval_id) -> Result<(), PolicyError>`: out-of-band host confirmation flipping `confirmed = true` (rejects unknown or expired IDs).
    - `verify_and_consume(approval_id, tool, input_value, agent_profile) -> Result<(), PolicyError>`: checks existence, `confirmed == true`, `now <= expires_at`, exact `tool`, exact `agent_profile`, exact `canonical_input_json`, and removes the entry on success (single-use; prevents replay & TOCTOU).

### 2. `crates/wasmcp-dispatcher`

- **`HostConfigFile`** (`~/.wasmcp/config.toml`, optional):
  - `[components.<id>]` key-value maps; merged with `.wasmcp.toml` `[components.<id>.config]` (workspace overrides component config keys, while component manifest `required_keys`/`optional_keys` still strictly gate what reaches the guest).
- **`DispatcherError`** (`thiserror::Error`):
  - `UnknownTool(String)` (mapped to JSON-RPC `-32602` in `wasmcp-mcp`)
  - `Policy(#[from] PolicyError)`
  - `Runtime(#[from] RuntimeError)`
- **`RegisteredTool`**: `{ component_id: String, metadata: ToolMetadata, effective_limits: Limits }`.
- **`Dispatcher`**:
  - Constructed from `Registry`, `Arc<RuntimeEngine>`, optional `AgentProfile`, optional `workspace_dir: PathBuf`, optional `WorkspaceConfig`, `HostConfigFile`, `ApprovalStore`, `Arc<dyn TelemetrySink>`.
  - `build_catalog()`: iterates `registry.list()`, rejects duplicate tool names across components with `ManifestError` (`AC-6`), validates active `AgentProfile` against the full catalog (`AC-1`), applies least-privilege `.wasmcp.toml` limits (`AC-2`), and caches the visible profile-filtered tool map.
  - `list_tools() -> Vec<RegisteredTool>`: returns only tools permitted by the active profile.
  - `invoke(req: DispatchRequest) -> Result<DispatchOutput, DispatcherError>`:
    1. Resolves tool in full catalog (`UnknownTool` if nonexistent; `PolicyError::Permission` + `policy.deny` telemetry if filtered out by active profile).
    2. Parses & validates `arguments` against `input_schema` (`PolicyError::Validation` + `guardrail.trigger` telemetry on zombie params / schema errors).
    3. Evaluates HITL policy: if `profile.requires_approval(tool)` (or `tool.requires_approval || tool.access_level == Destructive` when no profile is active) and not (`dry_run && tool.supports_dry_run`), checks optional `approval_id` via `ApprovalStore::verify_and_consume(...)`; if missing/invalid, issues a new `ApprovalChallenge`, emits `approval.requested` telemetry, and returns `PolicyError::ApprovalRequired(challenge)`.
    4. Tracks `CancellationHandle` in `in_flight: Mutex<HashMap<String, CancellationHandle>>` keyed by `request_id` (enabling `cancel_request(request_id)`).
    5. Calls `RuntimeEngine::call_tool(...)` with propagated `trace_id`/`span_id`, scoped `workspace_dir`, and merged `host_config`.
    6. Applies `truncate_output(&result.output_json, effective_limits.max_output_bytes)` (`guardrail.trigger` telemetry if truncated).
    7. Removes `request_id` from `in_flight` and returns `DispatchOutput { content, structured_content, truncated, original_bytes, duration_ms, fuel_consumed }`.

### 3. `crates/wasmcp-mcp`

- **Supported Protocol Versions:** `["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]`; negotiates highest compatible or echoes supported client version; defaults to `"2025-11-25"`.
- **Framing:** Reads newline-delimited UTF-8 lines from `AsyncBufRead`, writes compact single-line JSON + `\n` to `AsyncWrite` (`stdout` in `serve`, in-memory duplex streams in tests). Concurrent `tools/call` tasks run in `tokio::spawn` while the reader loop continues reading `notifications/cancelled` so in-flight calls can be cancelled immediately!
- **Methods:**
  - `initialize` → returns `{ protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "wasmcp", version } }`
  - `notifications/initialized` → updates initialized flag, emits NO response
  - `notifications/cancelled` → extracts `params.requestId` (string or integer normalized to key), calls `dispatcher.cancel_request(&key)`, emits NO response
  - `ping` → returns `{}`
  - `tools/list` → returns `{ tools: [ { name, description, inputSchema, outputSchema?, annotations: { readOnlyHint, destructiveHint, idempotentHint, openWorldHint } } ] }`
    - `readOnlyHint = (access_level == ReadOnly)`
    - `destructiveHint = (access_level == Destructive)`
    - `idempotentHint = tool.idempotent`
    - `openWorldHint = tool.open_world`
  - `tools/call` → expects `{ name, arguments?, _meta? }`:
    - Missing/non-string `name` or `UnknownTool` → JSON-RPC error `-32602`
    - Success → `{ content: [{ type: "text", text }], structuredContent?, isError: false }`
    - Policy (`Permission`, `Validation`, `ApprovalRequired`) or Runtime (`Timeout`, `Cancelled`, `ResourceLimit`, `GuestTrap`, `Invocation`, `Integrity`, `Manifest`, `Permission`) error → MCP tool result `{ content: [{ type: "text", text: <structured error JSON> }], isError: true }` (non-fatal; session stays open!)
  - Unknown method → JSON-RPC error `-32601`
  - Malformed JSON → JSON-RPC error `-32700`
  - Invalid JSON-RPC envelope (`jsonrpc != "2.0"` or missing `method`) → JSON-RPC error `-32600`

### 4. `crates/wasmcp-cli`

Implements all 8 MVP subcommands via `clap` (`#[derive(Parser)]`):
- `wasmcp serve [--profile <name>] [--workspace <dir>] [--registry <dir>]`
- `wasmcp call <tool> --input <json> [--profile <name>] [--workspace <dir>] [--dry-run] [--registry <dir>]`
- `wasmcp install <component.wasm> --manifest <manifest.toml> [--registry <dir>]`
- `wasmcp remove <component-id> [--registry <dir>]`
- `wasmcp list [--profile <name>] [--workspace <dir>] [--registry <dir>]`
- `wasmcp info <component-id> [--registry <dir>]`
- `wasmcp validate <path> [--registry <dir>]` (auto-detects component manifest, profile file, or `.wasmcp.toml` and validates it)
- `wasmcp doctor [--workspace <dir>] [--registry <dir>]` (verifies Wasmtime engine initialization, every installed component's SHA-256 against `registry.lock`, profile consistency, and presence of required host config keys)

Default registry path: `$WASMCP_HOME` if set, else `~/.wasmcp`.

## Acceptance Criteria Traceability

| AC | Implementation | Test |
|---|---|---|
| AC-1 | `wasmcp-policy::profile` (`AgentProfile`, `ProfileBundle`, `validate_against_catalog`, `allows_tool`) | `test_profile_validation_and_filtering` |
| AC-2 | `wasmcp-policy::workspace` (`WorkspaceConfig`, `merge_limits`) | `test_workspace_config_least_privilege_merge` |
| AC-3 | `wasmcp-policy::validation` (`validate_tool_input` with default `additionalProperties: false`) | `test_input_validation_rejects_zombie_parameters` |
| AC-4 | `wasmcp-policy::output` (`truncate_output` UTF-8 boundary + metadata) | `test_output_truncation_utf8_safe_with_metadata` |
| AC-5 | `wasmcp-policy::hitl` (`ApprovalStore`, `canonicalize_json`, SHA-256 `approval_id`) | `test_hitl_approval_lifecycle_and_tamper_resistance` |
| AC-6 | `wasmcp-dispatcher::Dispatcher` (namespace collision detection, routing, trace/span propagation) | `test_dispatcher_detects_collisions_and_routes_calls` |
| AC-7 | `wasmcp-mcp::McpServer` (`initialize`, `notifications/initialized`, `ping`, JSON-RPC errors, compact `stdout`) | `test_mcp_lifecycle_and_jsonrpc_errors` |
| AC-8 | `wasmcp-mcp` `tools/list` handler (`ToolAnnotations` 1:1 mapping + profile filter) | `test_mcp_tools_list_annotations_and_profile_filter` |
| AC-9 | `wasmcp-mcp` `tools/call` handler (`structuredContent`, non-fatal `isError: true`, `notifications/cancelled`) | `test_mcp_tools_call_non_fatal_errors_and_cancellation` |
| AC-10 | `wasmcp-cli` (`install`, `list`, `info`, `remove`, `validate`, `doctor`, `call`, `serve`) | `test_cli_end_to_end_commands` |

## Security

- All four crates (`wasmcp-policy`, `wasmcp-dispatcher`, `wasmcp-mcp`, `wasmcp-cli`) inherit `unsafe_code = "forbid"`.
- Agent Profile boundaries are enforced in `wasmcp-policy` & `wasmcp-dispatcher` before Wasmtime instantiation—prompt injection cannot invoke blocked tools.
- Out-of-band HITL confirmation (`ApprovalStore::confirm`) is never exposed as an MCP JSON-RPC method callable by the LLM; canonical parameter hashing blocks TOCTOU parameter swaps.
- `wasmcp-mcp` writes strictly compact single-line JSON-RPC frames to `stdout`; `StderrSink` emits redacted JSON telemetry exclusively to `stderr`.

## Open Points

- Interactive out-of-band HITL confirmation transport (e.g., terminal prompt or Admin API webhook) expands in v0.2/v0.3; in v0.1 MVP, `ApprovalStore` enforces the full cryptographic challenge/out-of-band confirmation/single-use verification protocol programmatically and returns structured `ApprovalRequiredError` over MCP.
- `wasmcp` CLI `install` supports `--manifest <path>` (or auto-discovers `<component_stem>.toml` next to `<component.wasm>` if `--manifest` is omitted).
