---
feature: mvp-wit-and-runtime
status: archived
archive-after:
touches:
  - wit/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-runtime/**
release: v0.1.0
---

# Tech Spec — MVP WIT Contract, Telemetry, Registry & Wasmtime Sandbox Runtime (`mvp-wit-and-runtime`)

Implements [`docs/prd/mvp-wit-and-runtime.md`](../prd/mvp-wit-and-runtime.md). [`constitution.md`](../../../constitution.md) and ADRs ([0001](../../adr/0001-tech-stack-and-workspace-layout.md), [0002](../../adr/0002-sandbox-and-capability-isolation.md)) take precedence; this Tech Spec refines them without relaxing any rule.

## Architecture

This feature adds the lowest three foundational layers of `wasmcp`:

1. **`wit/wasmcp-tool.wit`** — Sole ABI boundary (`package wasmcp:tool@0.3.0`) shared by the host (`wasmtime::component::bindgen!`) and `wasm32-wasip2` guest components (`wit_bindgen::generate!`).
2. **`crates/wasmcp-telemetry`** — Zero-runtime-dependency cross-cutting crate providing structured JSON `stderr` telemetry (`schema_version = "1.0.0"`) and secret/PII redaction. Usable by any host crate without reverse dependencies.
3. **`crates/wasmcp-runtime`** — Depends only on `wasmcp-telemetry` (never on `wasmcp-dispatcher`, `wasmcp-policy`, `wasmcp-mcp`, or `wasmcp-cli`). Modules:
   - `error` — Typed error hierarchy matching `docs/requirements.md` §13.2.
   - `manifest` — `ComponentManifest` TOML schema, validation, and tightening-only `tool_overrides` merge.
   - `registry` — `~/.wasmcp/` (or custom root) filesystem layout, `registry.lock` persistence, SHA-256 hashing/verification, zero-capability install-time `get-tools()` inspection + JSON Schema validation, and AOT `.cwasm` cache management.
   - `wasi` — Deny-by-default WASI Preview 2 `WasiCtx` builder with `$WORKSPACE` canonicalized preopens and host:port egress allowlist check.
   - `host` — Per-invocation `HostState` implementing `WasiView`, `StoreLimits`, `wasmcp:config`, and `wasmcp:logging` (wired to `Redactor` + `TelemetrySink`).
   - `engine` — Shared `wasmtime::Engine` (Component Model + async + fuel + Epoch Interruption + background ticker), compiled component cache, AOT `.cwasm` deserialization boundary, and fresh-store `call_tool()` execution with `CancellationToken` + wall-clock timeout.

### Dependency Choices (Verified Stable Crates)

- `wasmtime = "51.0.1"` (features: `component-model`, `async`, `cranelift`, `runtime`)
- `wasmtime-wasi = "51.0.1"`
- `tokio = "1.54.1"` (features: `rt-multi-thread`, `time`, `sync`, `macros`)
- `jsonschema = "0.65.0"` (validates `input-schema` / `output-schema` JSON Schema Draft 2020-12 at install time)
- `serde = "1.0"`, `serde_json = "1.0"`, `toml = "1.2"`, `sha2 = "0.11"`, `hex = "0.4"`, `thiserror = "2.0"`, `regex = "1"`
- Fixture guest component (test-only under `crates/wasmcp-runtime/tests/fixtures/test-tool`): `wit-bindgen = "0.61"` (compiled via `cargo build --target wasm32-wasip2`).

## Interfaces

### 1. WIT Contract (`wit/wasmcp-tool.wit`)

Matches `docs/requirements.md` §8.1 verbatim:

```wit
package wasmcp:tool@0.3.0;

interface types {
    enum access-level {
        read-only,
        mutating,
        destructive,
    }

    record tool-info {
        name: string,
        description: string,
        input-schema: string,
        output-schema: option<string>,
        access-level: access-level,
        idempotent: bool,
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
        retryable: bool,
    }
}

interface config {
    get: func(key: string) -> option<string>;
}

interface logging {
    enum level { debug, info, warn, error }
    log: func(level: level, message: string);
}

interface sqlite {
    query: func(db-alias: string, sql: string, params-json: string) -> result<string, string>;
    execute: func(db-alias: string, sql: string, params-json: string) -> result<u64, string>;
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

world wasmcp-tool {
    import config;
    import logging;
    export tool;
}

world wasmcp-sqlite-tool {
    import config;
    import logging;
    import sqlite;
    export tool;
}
```

### 2. Telemetry API (`crates/wasmcp-telemetry`)

- `TelemetryEvent`: serializes to compact single-line JSON with `schema_version: "1.0.0"`, `timestamp` (UTC RFC 3339), `level` (`INFO` | `WARN` | `ERROR` | `DEBUG`), `event_type` (`tool.invoke`, `tool.complete`, `policy.deny`, `guardrail.trigger`, `approval.requested`, `error.occurred`), `trace_id`, `span_id`, optional `parent_span_id`, `correlation_id`, `session_id`, `agent_profile`, `component`, `tool`, `access_level`, `duration_ms`, `fuel_consumed`, `status`, and optional `message`.
- `Redactor`:
  - Accepts registered literal secret values (min length >= 4) and replaces exact matches with `[REDACTED]`.
  - Applies built-in regex patterns scrubbing `Authorization: Bearer <token>`, `Bearer <token>`, common API tokens (`sk-...`, `ghp_...`, `gho_...`, `AKIA...`), and `password`/`secret`/`token`/`api_key` assignments (`key=value` / `"key": "value"`).
  - Applies redaction to every `TelemetryEvent` string field before serialization and to every `wasmcp:logging` guest message.
- `TelemetrySink: Send + Sync`:
  - `emit(&self, event: &TelemetryEvent)`: redacts and writes one newline-delimited JSON object.
  - `StderrSink`: writes strictly to `std::io::stderr()` (never `stdout`).
  - `BufferSink`: thread-safe in-memory `Vec<String>` sink for deterministic tests.

### 3. Runtime & Registry Public API (`crates/wasmcp-runtime`)

- `Registry::open(root: PathBuf) -> Result<Self, RuntimeError>` (ensures `manifests/`, `tools/`, `cache/`, `state/` subdirectories exist).
- `Registry::install(&self, engine: &RuntimeEngine, wasm_path: &Path, manifest_path: &Path) -> Result<InstalledComponent, RuntimeError>`:
  1. Parse and validate `ComponentManifest` (`id` matches `^[a-z0-9][a-z0-9_-]*$`, positive limits, no empty paths).
  2. Compute SHA-256 of `wasm_path`; if `manifest.sha256` is present, verify exact lowercase hex match (else `IntegrityError`).
  3. Compile component via `engine`; instantiate in a **zero-capability sandbox** (empty WASI context, no preopens, no network, no config, fixed install limits: `timeout_ms = 5_000`, `max_memory_mb = 32`, `max_fuel = 5_000_000`); invoke `get-tools()`.
  4. Validate non-empty unique tool names; validate every `input-schema` and optional `output-schema` compiles cleanly under `jsonschema::validator_for` (Draft 2020-12); reject invalid JSON/schemas with `ManifestError`.
  5. Apply & validate `manifest.tool_overrides` against extracted `tool-info`:
     - Reject any override weakening `access_level` (`destructive -> mutating/read_only` or `mutating -> read_only`), `requires_approval` (`true -> false`), or `open_world` (`true -> false`) with `ManifestError`.
     - Allow tightening safety hints and setting per-tool resource limits (`max_output_bytes`, `timeout_ms`, `max_fuel`).
  6. Write pre-compiled AOT bytes (`Component::serialize()`) to `<root>/cache/<id>-<sha256[..16]>.cwasm`, copy `.wasm` to `<root>/tools/<id>.wasm`, write manifest to `<root>/manifests/<id>.toml`, and atomically write `<root>/registry.lock` (write temp file + rename).
- `Registry::verify_component(&self, id: &str) -> Result<LockedComponent, RuntimeError>`: recomputes SHA-256 of `<root>/tools/<id>.wasm` and compares against `registry.lock`; returns `IntegrityError` on mismatch or missing binary.
- `Registry::list()`, `Registry::get(id)`, `Registry::remove(id)`.
- `RuntimeEngine::new(telemetry: Arc<dyn TelemetrySink>) -> Result<Self, RuntimeError>`:
  - Configures Wasmtime `Engine` with `wasm_component_model(true)`, `async_support(true)`, `consume_fuel(true)`, `epoch_interruption(true)`.
  - Spawns a lightweight epoch ticker (10ms tick interval) cleanly stopped on `Drop` via an `AtomicBool` / `AbortHandle`.
- `RuntimeEngine::call_tool(&self, req: ExecutionRequest) -> Result<ExecutionResult, RuntimeError>`:
  - `ExecutionRequest` carries: `registry`, `component_id`, `tool_name`, `input_json`, `invocation_context`, `workspace_dir: Option<PathBuf>`, `host_config: HashMap<String, String>`, `cancel: CancellationHandle`.
  - Steps:
    1. Verify component SHA-256 via `registry.verify_component(&req.component_id)` (`IntegrityError` on mismatch).
    2. Load `Component` from in-memory cache keyed by `(component_id, sha256)`, falling back to verified `.cwasm` AOT cache (only when `engine_fingerprint` matches current Wasmtime build; otherwise recompile from verified `.wasm` and refresh `.cwasm`).
    3. Validate all `manifest.config.required_keys` exist in `req.host_config` (else `ManifestError` / `ConfigError`); construct scoped config map containing ONLY `required_keys ∪ optional_keys`; register all injected values in invocation `Redactor`.
    4. Construct deny-by-default WASI P2 `WasiCtx`:
       - No `inherit_stdio`, `inherit_env`, `inherit_args`, or `inherit_network`.
       - Filesystem: resolve `$WORKSPACE` against `req.workspace_dir`, canonicalize both root and resolved path, verify `resolved.starts_with(canonical_workspace)` (reject traversal with `PermissionError`), preopen with `DirPerms::READ`/`FilePerms::READ` for `read` and `DirPerms::all()`/`FilePerms::all()` for `write`.
       - Network: denied unless `permissions.network.outbound` is non-empty, in which case attach `socket_addr_check` allowing only matching `host:port` targets.
       - Process execution: never exposed (WASI P2 has no process spawn interface; `permissions.process.execute == true` rejected in MVP with `PermissionError`).
    5. Create fresh `Store<HostState>` with `StoreLimits` (`max_memory_mb`), `set_fuel(max_fuel)`, and per-store `epoch_deadline_callback` checking `deadline: Instant` and `cancel: Arc<AtomicBool>` (returning `UpdateDeadline::Yield(1)` while active, or trapping with a tagged sentinel error when timed out or cancelled — guaranteeing one invocation's timeout/cancellation never disturbs concurrent invocations).
    6. Emit `tool.invoke`, execute `call-tool(ctx, tool, input_json)` under `tokio::select!` with timeout + cancellation notification, calculate `fuel_consumed = max_fuel - store.get_fuel().unwrap_or(0)`, drop `Store`, and emit `tool.complete` or `error.occurred`.
    7. Map Wasmtime errors deterministically:
       - `Trap::OutOfFuel` or memory limiter rejection → `RuntimeError::ResourceLimit`
       - Timeout sentinel / `tokio::time::Elapsed` → `RuntimeError::Timeout`
       - Cancellation sentinel → `RuntimeError::Cancelled`
       - Other Wasmtime trap / guest panic → `RuntimeError::GuestTrap`
       - Guest `Err(tool-error)` → `RuntimeError::Invocation { code, message, retryable }`

## Data Model

### `~/.wasmcp/registry.lock` (TOML, `version = 1`)

```toml
version = 1

[components.example]
version = "0.1.0"
sha256 = "<64-char lowercase hex>"
wasm_file = "tools/example.wasm"
manifest_file = "manifests/example.toml"
cwasm_file = "cache/example-<16-char-sha>.cwasm"
engine_fingerprint = "<wasmtime precompile compatibility hash hex>"

[[components.example.tools]]
name = "echo"
description = "Echo input"
input_schema = "{...}"
access_level = "read_only"
idempotent = true
open_world = false
supports_dry_run = false
requires_approval = false
```

### `manifest.toml`

Follows `docs/requirements.md` §9.1 with explicit typed sections: `permissions.filesystem`, `permissions.network`, `permissions.sqlite`, `permissions.state`, `permissions.process`, `limits`, `config`, and optional `tool_overrides.<tool_name>`.

## Acceptance Criteria Traceability

| AC | Implementation | Test (`crates/wasmcp-runtime/tests/` & `crates/wasmcp-telemetry/tests/`) |
|---|---|---|
| AC-1 | `wit/wasmcp-tool.wit`, `wasmtime::component::bindgen!`, `tests/fixtures/test-tool` (`wasm32-wasip2`) | `test_wit_contract_binds_and_lists_tools` |
| AC-2 | `registry::Registry::install` (zero-cap `get-tools()`, `jsonschema` check, SHA-256 pin, `.cwasm` AOT cache) | `test_install_pins_sha256_extracts_tools_and_caches_cwasm`, `test_install_rejects_invalid_json_schema` |
| AC-3 | `registry::Registry::verify_component` invoked before component load in `RuntimeEngine::call_tool` | `test_tampered_wasm_binary_returns_integrity_error` |
| AC-4 | `engine::RuntimeEngine::call_tool` fresh `Store` + `Instance` per call reusing cached `Component` | `test_fresh_store_isolates_guest_memory_across_calls` |
| AC-5 | `wasi::build_wasi_ctx` deny-by-default + canonicalized `$WORKSPACE` preopens | `test_wasi_deny_by_default_blocks_fs_and_allows_scoped_workspace` |
| AC-6 | `host::HostConfig` scoped to `required_keys`/`optional_keys`, pre-call required check | `test_scoped_config_injection_and_missing_required_key` |
| AC-7 | `engine` fuel budget, `StoreLimits`, Epoch Interruption callback + `CancellationHandle` | `test_fuel_limit_returns_resource_limit_error`, `test_memory_limit_returns_resource_limit_error`, `test_timeout_interrupts_infinite_loop`, `test_cancellation_aborts_running_tool` |
| AC-8 | `engine` error mapper separating Wasmtime traps from `types::ToolError` | `test_guest_trap_contained_as_runtime_error`, `test_domain_error_preserves_retryable_flag` |
| AC-9 | `crates/wasmcp-telemetry` (`TelemetryEvent`, `Redactor`, `StderrSink`) + `wasmcp:logging` host binding | `test_telemetry_emits_semver_json_and_redacts_secrets`, `test_guest_logging_is_correlated_and_redacted` |
| AC-10 | `manifest::validate_tool_overrides` tightening-only safety hint check | `test_tool_overrides_allow_tightening_and_reject_weakening` |

## Security

- **`unsafe` Containment:** Root workspace sets `unsafe_code = "forbid"`. Only `crates/wasmcp-runtime` overrides to `unsafe_code = "deny"` solely to allow a single private helper `deserialize_verified_cwasm()` calling `wasmtime::Component::deserialize()`, guarded by: (1) verified `.wasm` SHA-256 match against `registry.lock`, (2) verified `engine_fingerprint` match, and (3) fallback recompilation from verified `.wasm` on any mismatch or corruption.
- **Zero-Capability Install Sandbox:** `get-tools()` during `install` cannot read host files, access network, or read secrets; it runs with tight fuel/memory/timeout limits so malicious components cannot hang or probe the host at install time.
- **Symlink & Traversal Protection:** `$WORKSPACE` capability roots are canonicalized and preopened through WASI Preview 2 `DirPerms`/`FilePerms`, relying on Wasmtime's capability-based `cap-std` directory handles to block `..` and symlink escapes outside the preopened root.
- **Automatic Secret Redaction:** Every value injected via `wasmcp:config` is registered in the per-invocation `Redactor` so guest `wasmcp:logging` calls and runtime telemetry events cannot accidentally leak secrets to `stderr`.
- **STDIO Purity:** `wasmcp-telemetry` writes strictly to `stderr` (or an injected `Write` sink in tests); guest WASI stdout/stderr are captured/discarded and never inherit host `stdout`.

## Open Points

- `wasmcp:sqlite` host implementation (`rusqlite` / `SQLITE_OPEN_READONLY` + query timeout) is deferred to Feature 3 (`mvp-sdk-and-builtin-tools`) when `sqlite.wasm` is implemented; its WIT interface is declared now in `wit/wasmcp-tool.wit` so the package contract is stable from v0.3.0.
- `permissions.network.outbound` allowlist enforcement in WASI Preview 2 (`wasi:sockets` / `wasi:http`) will be covered with unit tests on the `socket_addr_check` predicate in this feature; outbound HTTP client tests (`wasi:http`) will expand when network-backed tools are added.
