---
feature: v02-pooling-and-multilang-ref
status: archived
archive-after:
touches:
  - .gitignore
  - .github/workflows/ci.yml
  - crates/wasmcp-runtime/**
  - crates/wasmcp-mcp/**
  - crates/wasmcp-cli/**
  - components/ref-ts/**
release: v0.2.0
---

# Tech Spec — Optional Instance Pooling & Multi-Language Reference Component (`v02-pooling-and-multilang-ref`)

Implements [`docs/prd/v02-pooling-and-multilang-ref.md`](../prd/v02-pooling-and-multilang-ref.md) for Issue #19. [`constitution.md`](../../../constitution.md) takes strict precedence; this specification refines and never weakens constitutional guarantees.

## Architecture

### 1. Wasmtime Instance Pooling (`crates/wasmcp-runtime`)

Wasmtime's `PoolingAllocationConfig` pre-allocates virtual-memory slots for component instances, linear memories, tables, and async fiber stacks. Every tool invocation **still creates and destroys a fresh `Store` + `Instance`**, preserving 100% of `constitution.md` Layering #4 (zero cross-invocation memory or state leakage) while avoiding per-call `mmap`/`munmap` overhead:

```text
  RuntimeEngine::with_config(EngineConfig { pooling: Some(PoolingConfig) }, telemetry)
        │
        ├── InstanceAllocationStrategy::Pooling(PoolingAllocationConfig)
        │     • total_component_instances = max_concurrent_instances
        │     • total_core_instances      = max_concurrent_instances * 4
        │     • total_memories            = max_concurrent_instances * max_memories_per_instance
        │     • max_memories_per_component= max_memories_per_instance
        │     • max_memory_size           = max_memory_mb_per_instance * 1 MiB
        │     • total_tables              = max_concurrent_instances * max_tables_per_instance
        │     • max_tables_per_component  = max_tables_per_instance
        │     • table_elements            = max_table_elements
        │     • total_stacks              = max_concurrent_instances
        └── Fresh Store + Instance per call (zero memory bleed, full StoreLimits/fuel/epoch parity)
```

Note on AOT `.cwasm` caching: `RuntimeEngine::engine_fingerprint()` hashes `engine.precompile_compatibility_hash()`. If pooling affects compilation metadata, `Registry` automatically recompiles the `.cwasm` cache for that fingerprint cleanly without invalidating SHA-256 verification.

### 2. Multi-Language TypeScript Reference Component (`components/ref-ts`)

Proves `wit/wasmcp-tool.wit` (`package wasmcp:tool@0.3.0; world wasmcp-tool;`) is genuinely language-agnostic:

```text
  components/ref-ts/src/index.ts (TypeScript)
        │  tsc (compile TS -> ESM JS)
        ▼
  components/ref-ts/dist/index.js
        │  @bytecodealliance/componentize-js (SpiderMonkey + WIT bindgen against ../../wit/wasmcp-tool.wit)
        ▼
  target/wasm-components/wasmcp_ref_ts.wasm (WASI Preview 2 Component)
        │  wasmcp install --manifest components/ref-ts/manifest.toml
        ▼
  RuntimeEngine (on-demand OR pooling) + Dispatcher + McpServer
```

Note on SpiderMonkey memory & install fuel: A `componentize-js` SpiderMonkey component initializes a JS runtime inside WASM linear memory (~16–32 MB) and executes JS bytecode for `get-tools()` / `call-tool()`. Therefore:
- `components/ref-ts/manifest.toml` declares `max_memory_mb = 64`, `max_fuel = 100_000_000`, `timeout_ms = 10000`, zero filesystem/network/process permissions, and `optional_keys = ["greeting_prefix"]`.
- `INSTALL_INSPECT_MEMORY_BYTES` in `crates/wasmcp-runtime/src/engine.rs` should comfortably accommodate non-Rust language runtimes (e.g., `64 * 1024 * 1024` instead of `32 MiB`) and `INSTALL_INSPECT_FUEL` accommodates JS `get-tools()` (we will measure exact fuel consumed by `wasmcp_ref_ts.wasm` during implementation and set a tight, safe cap!).

## Interfaces

### 1. `crates/wasmcp-runtime/src/engine.rs` & `lib.rs`

- `PoolingConfig` (`Debug`, `Clone`, `PartialEq`, `Eq`):
  - `pub max_concurrent_instances: u32` (default `16`, must be `>= 1`)
  - `pub max_memory_mb_per_instance: usize` (default `64`, must be `>= 1`)
  - `pub max_memories_per_instance: u32` (default `2`, must be `>= 1`)
  - `pub max_tables_per_instance: u32` (default `4`, must be `>= 1`)
  - `pub max_table_elements: usize` (default `100_000`, must be `>= 1024`)
  - `pub fn validate(&self) -> Result<(), RuntimeError>`
- `EngineConfig` (`Debug`, `Clone`, `Default`, `PartialEq`, `Eq`):
  - `pub pooling: Option<PoolingConfig>` (default `None` — on-demand allocator)
- `RuntimeEngine`:
  - `pub fn new(telemetry: Arc<dyn TelemetrySink>) -> Result<Self, RuntimeError>` (delegates to `with_config(EngineConfig::default(), telemetry)`)
  - `pub fn with_config(config: EngineConfig, telemetry: Arc<dyn TelemetrySink>) -> Result<Self, RuntimeError>`
  - `pub fn is_pooling_enabled(&self) -> bool`
- Re-export `EngineConfig`, `PoolingConfig` from `crates/wasmcp-runtime/src/lib.rs`.

### 2. `crates/wasmcp-cli/src/main.rs`

- Global or per-subcommand flags on `Serve`, `Call`, and `Doctor`:
  - `--pooling` (`bool`, default `false`): enables Wasmtime Instance Pooling.
  - `--pool-size <u32>` (optional, overrides `PoolingConfig::max_concurrent_instances`, implies `--pooling` if explicitly specified or pairs with `--pooling`).
- `wasmcp doctor`: prints `engine: ok (allocator=on-demand|pooling, fingerprint=...)`.

### 3. `components/ref-ts`

Exports 2 tools targeting `world wasmcp-tool` (`../../wit/wasmcp-tool.wit`):

| Tool | Access Level | Idempotent | Dry Run | Behavior |
|---|---|---|---|---|
| `ts_inspect_text` | `read_only` | `true` | `false` | Counts words, lines, bytes; reads optional `wasmcp:config/get("greeting_prefix")`; emits structured log via `wasmcp:logging/log`; returns permanent `ToolError` if `text` is empty, retryable `ToolError` if `simulate_transient: true`. |
| `ts_format_note` | `mutating` | `true` | `true` | Formats a note using `ctx.session_id` & `ctx.dry_run`, returns `{ formatted, dry_run, session_id, applied }` and tracks a module-level counter `call_count` to prove fresh-`Store` isolation (always `1` across invocations!). |

## Data Model

No persistent schema changes. `components/ref-ts/manifest.toml` uses the existing `ComponentManifest` TOML schema with deny-by-default empty permissions and `optional_keys = ["greeting_prefix"]`.

## Acceptance Criteria Traceability

| AC | Implementation | Tests |
|---|---|---|
| AC-1 | `crates/wasmcp-runtime/src/engine.rs` (`EngineConfig`, `PoolingConfig`, `with_config`) | `crates/wasmcp-runtime/tests/pooling_test.rs` (`test_pooling_config_validation_and_engine_init`) |
| AC-2 | `crates/wasmcp-runtime/src/engine.rs` (pooled `Store` isolation & guardrails) | `crates/wasmcp-runtime/tests/pooling_test.rs` (`test_pooled_engine_concurrent_fresh_store_isolation_and_guardrails`) |
| AC-3 | `crates/wasmcp-cli/src/main.rs` (`--pooling`, `--pool-size`) | `crates/wasmcp-cli/tests/cli_smoke_test.rs` (`test_cli_pooling_flags_doctor_and_call`) |
| AC-4 | `components/ref-ts/{src/index.ts,build.mjs,manifest.toml,package.json}` | `crates/wasmcp-mcp/tests/multilang_ref_e2e_test.rs` (`test_typescript_reference_component_metadata_and_wit_imports`) |
| AC-5 | `components/ref-ts`, `crates/wasmcp-runtime`, `crates/wasmcp-mcp` | `crates/wasmcp-mcp/tests/multilang_ref_e2e_test.rs` (`test_typescript_component_e2e_ondemand_and_pooled_guardrails`) |
| AC-6 | `.github/workflows/ci.yml`, `.gitignore` | CI workflow + `cargo fmt`, `cargo clippy`, `cargo test --workspace`, `sdd lint`, `sdd gate pre-merge` |

## Security

- **Fresh-Store Isolation Preserved (`constitution.md` Layering #4):** Wasmtime Instance Pooling pre-allocates clean virtual-memory slots only; every invocation creates and drops a fresh `Store` + `Instance`, verified directly by module-state counter isolation tests in both Rust and TypeScript components.
- **Deny by Default (`constitution.md` Security #1):** `components/ref-ts/manifest.toml` grants zero filesystem, network, state, SQLite, or process capabilities.
- **Redacted Host Logging & Config Injection (`constitution.md` Security #6):** `components/ref-ts` reads secrets/config exclusively via `wasmcp:config/get` and logs via `wasmcp:logging/log`, automatically correlated and redacted by the host.
- **No Additional `unsafe` Code:** `PoolingAllocationConfig` uses Wasmtime's safe Rust API (`Config::allocation_strategy`); zero new `unsafe` lines are introduced.

## Open Questions

- None. All design choices align with `constitution.md`, ADRs `0001`/`0002`, and `docs/requirements.md` v0.3.
