use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use tokio::sync::Notify;
use wasmcp_telemetry::{
    EventType, LogLevel, Redactor, SecretString, TelemetryEvent, TelemetrySink,
};
use wasmtime::component::{Component, Linker};
use wasmtime::{
    Config, Engine, InstanceAllocationStrategy, PoolingAllocationConfig, Store, Trap,
    UpdateDeadline,
};

use crate::abi_v03::ToolAbi;
use crate::bindings::WasmcpHostTool;
use crate::bindings::agent_bindings::WasmcpAgent;
use crate::bindings::agent_bindings::wasmcp::agent::types as agent_wit_types;
use crate::bindings::program_bindings::WasmcpProgramHost;
use crate::bindings::tool_v03_bindings::WasmcpHostTool as WasmcpHostToolV03;
use crate::bindings::wasmcp::tool::types as wit_types;
use crate::error::RuntimeError;
use crate::host::{AbortReason, HostState, HostStateConfig};
use crate::http::HostHttpClient;
use crate::manifest::{
    AccessLevel, ComponentKind, ComponentManifest, PostgresMode, SqliteDatabasePermission,
    SqliteMode, SqlitePermissions, ToolMetadata, is_plain_config_key,
};
use crate::postgres::{ScopedPostgresDb, resolve_postgres_databases};
use crate::program::{ProgramHost, ProgramScope};
use crate::registry::{LockedComponent, Registry, compute_sha256_hex};
use crate::signing::{SIGNATURE_V1_DEPRECATION, SignatureStatus};
use crate::sqlite::{ScopedSqliteDb, resolve_sqlite_databases};
use crate::wasi::{
    OutboundAllowEntry, build_dry_run_wasi_ctx, build_scoped_wasi_ctx,
    build_zero_capability_wasi_ctx, parse_outbound_allowlist,
};

const EPOCH_TICK_INTERVAL: Duration = Duration::from_millis(10);
const INSTALL_INSPECT_TIMEOUT: Duration = Duration::from_secs(10);
const INSTALL_INSPECT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
const INSTALL_INSPECT_FUEL: u64 = 150_000_000;

/// Wasmtime Instance Pooling allocator parameters (`docs/requirements.md` §12.1 & §22).
///
/// Pooling pre-allocates virtual-memory slots for fast concurrent instantiation while still
/// creating and destroying a fresh `Store` + `Instance` per invocation (zero state leakage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolingConfig {
    /// Maximum number of concurrent component instances in the pool.
    pub max_concurrent_instances: u32,
    /// Maximum linear memory size (in MiB) reserved per instance slot.
    pub max_memory_mb_per_instance: usize,
    /// Maximum linear memories per component instance.
    pub max_memories_per_instance: u32,
    /// Maximum tables per component instance.
    pub max_tables_per_instance: u32,
    /// Maximum elements per table slot.
    pub max_table_elements: usize,
}

impl Default for PoolingConfig {
    fn default() -> Self {
        Self {
            max_concurrent_instances: 16,
            max_memory_mb_per_instance: 64,
            max_memories_per_instance: 4,
            max_tables_per_instance: 8,
            max_table_elements: 100_000,
        }
    }
}

impl PoolingConfig {
    /// Validates instance pooling configuration bounds.
    pub fn validate(&self) -> Result<(), RuntimeError> {
        if self.max_concurrent_instances == 0 {
            return Err(RuntimeError::Manifest(
                "pooling `max_concurrent_instances` must be at least 1".to_owned(),
            ));
        }
        if self.max_memory_mb_per_instance == 0 {
            return Err(RuntimeError::Manifest(
                "pooling `max_memory_mb_per_instance` must be at least 1 MiB".to_owned(),
            ));
        }
        if self.max_memories_per_instance == 0 {
            return Err(RuntimeError::Manifest(
                "pooling `max_memories_per_instance` must be at least 1".to_owned(),
            ));
        }
        if self.max_tables_per_instance == 0 {
            return Err(RuntimeError::Manifest(
                "pooling `max_tables_per_instance` must be at least 1".to_owned(),
            ));
        }
        if self.max_table_elements < 1024 {
            return Err(RuntimeError::Manifest(
                "pooling `max_table_elements` must be at least 1024".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Top-level `RuntimeEngine` configuration (defaults to on-demand allocation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineConfig {
    /// Optional Wasmtime Instance Pooling configuration (`None` = on-demand allocator).
    pub pooling: Option<PoolingConfig>,
}

/// Cooperative cancellation handle wired to Wasmtime Epoch Interruption and async select.
#[derive(Debug, Clone, Default)]
pub struct CancellationHandle {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancellationHandle {
    /// Creates an active, uncancelled handle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation immediately.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Returns true if cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Resolves when cancellation is signalled on this handle.
    pub async fn cancelled(&self) {
        // Created before the check: a signal between the check and the wait is not lost.
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

/// Invocation trace and profile metadata passed into guest `call-tool`.
#[derive(Debug, Clone)]
pub struct InvocationContext {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub correlation_id: Option<String>,
    pub session_id: Option<String>,
    pub agent_profile: Option<String>,
    pub dry_run: bool,
}

impl From<&InvocationContext> for wit_types::InvocationContext {
    fn from(ctx: &InvocationContext) -> Self {
        Self {
            trace_id: ctx.trace_id.clone(),
            span_id: ctx.span_id.clone(),
            session_id: ctx.session_id.clone(),
            agent_profile: ctx.agent_profile.clone(),
            dry_run: ctx.dry_run,
        }
    }
}

/// Full input to `RuntimeEngine::call_tool`.
#[derive(Debug)]
pub struct ExecutionRequest<'a> {
    pub registry: &'a Registry,
    pub component_id: String,
    pub tool_name: String,
    pub input_json: String,
    pub context: InvocationContext,
    pub workspace_dir: Option<PathBuf>,
    pub host_config: HashMap<String, SecretString>,
    pub cancel: CancellationHandle,
    /// Validated project-local SQLite narrowing (`.wasmcp.toml`, requirements §7.5 rule 4):
    /// may rebind a declared alias inside `$WORKSPACE` and lower its mode, never raise it.
    pub sqlite_overrides: Vec<SqliteDatabasePermission>,
}

/// Successful tool execution result with runtime resource metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionResult {
    pub output_json: String,
    pub duration_ms: u64,
    pub fuel_consumed: u64,
}

/// File identity used to decide whether a verified component must be re-verified.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    len: u64,
    modified: Option<SystemTime>,
    inode: u64,
}

impl FileIdentity {
    fn of(path: &std::path::Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            inode,
        })
    }

    /// Identities of `.wasm`, `.cwasm`, manifest and the signer policy (`trusted_keys.toml`):
    /// a changed policy re-runs the signature check on the next call, also in a running server.
    fn of_component(registry: &Registry, locked: &LockedComponent) -> [Option<Self>; 4] {
        [
            Self::of(&registry.resolve_path(&locked.wasm_file)),
            Self::of(&registry.resolve_path(&locked.cwasm_file)),
            Self::of(&registry.resolve_path(&locked.manifest_file)),
            Self::of(&registry.resolve_path(crate::signing::TRUSTED_KEYS_FILENAME)),
        ]
    }
}

/// A component whose digests were verified when it entered the cache.
struct LoadedComponent {
    locked: LockedComponent,
    manifest: ComponentManifest,
    component: Component,
    identity: [Option<FileIdentity>; 4],
}

/// Shared Wasmtime execution engine with AOT component caching and fresh-store per-call isolation.
pub struct RuntimeEngine {
    engine: Engine,
    linker: Linker<HostState>,
    /// Links only WASI and `wasmcp:agent`: agents have no host HTTP or database access.
    agent_linker: Linker<HostState>,
    http_client: Arc<HostHttpClient>,
    programs: Arc<ProgramHost>,
    pooling_enabled: bool,
    loaded: RwLock<HashMap<String, LoadedComponent>>,
    verified_loads: AtomicU64,
    telemetry: Arc<dyn TelemetrySink>,
    ticker_alive: Arc<AtomicBool>,
    ticker_thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for RuntimeEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeEngine")
            .field("pooling_enabled", &self.pooling_enabled)
            .field("engine_fingerprint", &self.engine_fingerprint())
            .finish_non_exhaustive()
    }
}

impl Drop for RuntimeEngine {
    fn drop(&mut self) {
        self.ticker_alive.store(false, Ordering::SeqCst);
        if let Some(handle) = self.ticker_thread.take() {
            let _ = handle.join();
        }
    }
}

impl RuntimeEngine {
    /// Initializes a shared Wasmtime `Engine` using the default on-demand allocator,
    /// Component Model, fuel metering, and a dedicated Epoch Interruption ticker thread.
    pub fn new(telemetry: Arc<dyn TelemetrySink>) -> Result<Self, RuntimeError> {
        Self::with_config(EngineConfig::default(), telemetry)
    }

    /// Initializes a shared Wasmtime `Engine` with explicit `EngineConfig` (supporting
    /// optional Wasmtime Instance Pooling while keeping fresh-`Store` isolation per call).
    pub fn with_config(
        engine_cfg: EngineConfig,
        telemetry: Arc<dyn TelemetrySink>,
    ) -> Result<Self, RuntimeError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(true);
        config.epoch_interruption(true);

        let pooling_enabled = if let Some(pool_cfg) = engine_cfg.pooling {
            pool_cfg.validate()?;
            let mut pool = PoolingAllocationConfig::new();
            let slots = pool_cfg.max_concurrent_instances;
            let mem_bytes = pool_cfg
                .max_memory_mb_per_instance
                .saturating_mul(1024 * 1024);
            pool.total_component_instances(slots);
            pool.total_core_instances(slots.saturating_mul(8));
            pool.total_memories(slots.saturating_mul(pool_cfg.max_memories_per_instance));
            pool.max_memories_per_component(pool_cfg.max_memories_per_instance);
            pool.max_memories_per_module(pool_cfg.max_memories_per_instance);
            pool.max_memory_size(mem_bytes);
            pool.total_tables(slots.saturating_mul(pool_cfg.max_tables_per_instance));
            pool.max_tables_per_component(pool_cfg.max_tables_per_instance);
            pool.max_tables_per_module(pool_cfg.max_tables_per_instance);
            pool.table_elements(pool_cfg.max_table_elements);
            pool.total_stacks(slots);
            config.allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
            true
        } else {
            false
        };

        let engine = Engine::new(&config)
            .map_err(|e| RuntimeError::Load(format!("failed to create Wasmtime engine: {e}")))?;

        let mut linker = Linker::<HostState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .map_err(|e| RuntimeError::Load(format!("failed to add WASI P2 to linker: {e}")))?;
        WasmcpHostTool::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| RuntimeError::Load(format!("failed to add wasmcp WIT to linker: {e}")))?;
        WasmcpHostToolV03::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| {
            RuntimeError::Load(format!(
                "failed to add wasmcp:tool@0.3.0 WIT to linker: {e}"
            ))
        })?;
        WasmcpProgramHost::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| {
            RuntimeError::Load(format!("failed to add wasmcp:program WIT to linker: {e}"))
        })?;
        let mut agent_linker = Linker::<HostState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut agent_linker)
            .map_err(|e| RuntimeError::Load(format!("failed to add WASI P2 to linker: {e}")))?;
        WasmcpAgent::add_to_linker::<HostState, wasmtime::component::HasSelf<HostState>>(
            &mut agent_linker,
            |state| state,
        )
        .map_err(|e| {
            RuntimeError::Load(format!("failed to add wasmcp:agent WIT to linker: {e}"))
        })?;

        let http_client = Arc::new(HostHttpClient::new()?);

        let ticker_alive = Arc::new(AtomicBool::new(true));
        let ticker_flag = Arc::clone(&ticker_alive);
        let ticker_engine = engine.clone();
        let ticker_thread = thread::Builder::new()
            .name("wasmcp-epoch-ticker".to_owned())
            .spawn(move || {
                while ticker_flag.load(Ordering::Relaxed) {
                    thread::sleep(EPOCH_TICK_INTERVAL);
                    ticker_engine.increment_epoch();
                }
            })
            .map_err(|e| RuntimeError::Load(format!("failed to spawn epoch ticker thread: {e}")))?;

        Ok(Self {
            engine,
            linker,
            agent_linker,
            http_client,
            programs: Arc::default(),
            pooling_enabled,
            loaded: RwLock::new(HashMap::new()),
            verified_loads: AtomicU64::new(0),
            telemetry,
            ticker_alive,
            ticker_thread: Some(ticker_thread),
        })
    }

    /// Enables the programs of the host configuration (ADR 0014). Without this call every
    /// program run is refused.
    #[must_use]
    pub fn with_programs(mut self, programs: ProgramHost) -> Self {
        self.programs = Arc::new(programs);
        self
    }

    /// Returns `true` if this engine was configured with Wasmtime Instance Pooling.
    #[must_use]
    pub fn is_pooling_enabled(&self) -> bool {
        self.pooling_enabled
    }

    /// Returns a deterministic SHA-256 hex fingerprint identifying Wasmtime AOT compatibility.
    #[must_use]
    pub fn engine_fingerprint(&self) -> String {
        let mut hasher = Sha256Hasher(Sha256::new());
        self.engine
            .precompile_compatibility_hash()
            .hash(&mut hasher);
        hex::encode(hasher.0.finalize())
    }

    /// Compiles raw `.wasm` component bytes into a Wasmtime `Component`.
    pub fn compile_component(&self, wasm_bytes: &[u8]) -> Result<Component, RuntimeError> {
        Component::new(&self.engine, wasm_bytes)
            .map_err(|e| RuntimeError::Load(format!("invalid WASM component binary: {e}")))
    }

    /// Instantiates `component` in a zero-capability sandbox and calls `get-tools()`.
    pub async fn inspect_tools_zero_cap(
        &self,
        component: &Component,
        component_id: &str,
    ) -> Result<Vec<ToolMetadata>, RuntimeError> {
        let abi = ToolAbi::detect(component)?;
        let wasi = build_zero_capability_wasi_ctx();
        let abort_reason = Arc::new(Mutex::new(None));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + INSTALL_INSPECT_TIMEOUT;

        let host_state = HostState::new(
            wasi,
            HostStateConfig {
                max_memory_bytes: INSTALL_INSPECT_MEMORY_BYTES,
                scoped_config: HashMap::new(),
                secret_keys: HashSet::new(),
                secrets_readable: false,
                sqlite_dbs: HashMap::new(),
                postgres_dbs: HashMap::new(),
                http_client: Arc::clone(&self.http_client),
                outbound_allowlist: Vec::new(),
                programs: ProgramScope::default(),
                dry_run: false,
                redactor: Redactor::new(),
                telemetry: Arc::clone(&self.telemetry),
                trace_id: "install".to_owned(),
                span_id: "get-tools".to_owned(),
                component_id: component_id.to_owned(),
                tool_name: "get-tools".to_owned(),
                deadline,
                cancel_flag,
                abort_reason: Arc::clone(&abort_reason),
            },
        );

        let mut store = Store::new(&self.engine, host_state);
        configure_store_guardrails(&mut store, INSTALL_INSPECT_FUEL)?;

        let fut = async {
            let failed = |e| {
                map_wasmtime_error(e, &abort_reason, INSTALL_INSPECT_TIMEOUT.as_millis() as u64)
            };
            match abi {
                ToolAbi::V04 => {
                    WasmcpHostTool::instantiate_async(&mut store, component, &self.linker)
                        .await
                        .map_err(failed)?
                        .wasmcp_tool_tool()
                        .call_get_tools(&mut store)
                        .await
                        .map_err(failed)
                }
                ToolAbi::V03 => {
                    WasmcpHostToolV03::instantiate_async(&mut store, component, &self.linker)
                        .await
                        .map_err(failed)?
                        .wasmcp_tool_tool()
                        .call_get_tools(&mut store)
                        .await
                        .map_err(failed)
                        .map(|tools| tools.into_iter().map(Into::into).collect())
                }
            }
        };

        let raw_tools = tokio::time::timeout(INSTALL_INSPECT_TIMEOUT, fut)
            .await
            .map_err(|_| RuntimeError::Timeout {
                timeout_ms: INSTALL_INSPECT_TIMEOUT.as_millis() as u64,
            })??;

        Ok(raw_tools.into_iter().map(ToolMetadata::from).collect())
    }

    /// Instantiates a `wasmcp:agent` component in a zero-capability sandbox and calls `get-info()`
    /// to synthesize its authoritative `AgentTool` `ToolMetadata` entry.
    pub async fn inspect_agent_zero_cap(
        &self,
        component: &Component,
        component_id: &str,
    ) -> Result<ToolMetadata, RuntimeError> {
        let abort_reason = Arc::new(Mutex::new(None));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wasi = build_zero_capability_wasi_ctx();
        let host_state = HostState::new(
            wasi,
            HostStateConfig {
                max_memory_bytes: INSTALL_INSPECT_MEMORY_BYTES,
                scoped_config: HashMap::new(),
                secret_keys: HashSet::new(),
                secrets_readable: false,
                sqlite_dbs: HashMap::new(),
                postgres_dbs: HashMap::new(),
                http_client: Arc::clone(&self.http_client),
                outbound_allowlist: Vec::new(),
                programs: ProgramScope::default(),
                dry_run: false,
                redactor: Redactor::new(),
                telemetry: Arc::clone(&self.telemetry),
                trace_id: "install".to_owned(),
                span_id: "inspect-agent".to_owned(),
                component_id: component_id.to_owned(),
                tool_name: "get-info".to_owned(),
                deadline: Instant::now() + INSTALL_INSPECT_TIMEOUT,
                cancel_flag,
                abort_reason: Arc::clone(&abort_reason),
            },
        );

        let mut store = Store::new(&self.engine, host_state);
        configure_store_guardrails(&mut store, INSTALL_INSPECT_FUEL)?;

        let fut = async {
            let instance =
                WasmcpAgent::instantiate_async(&mut store, component, &self.agent_linker)
                    .await
                    .map_err(|e| {
                        map_wasmtime_error(
                            e,
                            &abort_reason,
                            INSTALL_INSPECT_TIMEOUT.as_millis() as u64,
                        )
                    })?;
            instance
                .wasmcp_agent_agent()
                .call_get_info(&mut store)
                .await
                .map_err(|e| {
                    map_wasmtime_error(e, &abort_reason, INSTALL_INSPECT_TIMEOUT.as_millis() as u64)
                })
        };

        let info = tokio::time::timeout(INSTALL_INSPECT_TIMEOUT, fut)
            .await
            .map_err(|_| RuntimeError::Timeout {
                timeout_ms: INSTALL_INSPECT_TIMEOUT.as_millis() as u64,
            })??;

        let access_level = parse_agent_access_level(&info.access_level)?;
        let description = if info.role.trim().is_empty() {
            info.description
        } else {
            format!("[Agent:{}] {}", info.role.trim(), info.description)
        };

        Ok(ToolMetadata {
            name: info.name,
            description,
            input_schema: agent_tool_input_schema(),
            output_schema: Some(agent_tool_output_schema()),
            access_level,
            idempotent: access_level == AccessLevel::ReadOnly,
            open_world: false,
            supports_dry_run: info.supports_dry_run,
            requires_approval: info.requires_approval,
        })
    }

    /// Executes `call-tool` in a fresh Wasmtime `Store` + `Instance` with full SHA-256
    /// verification, scoped WASI P2 capabilities, scoped config/secret injection,
    /// fuel/memory/Epoch-Interruption limits, cooperative cancellation, and redacted telemetry.
    pub async fn call_tool(
        &self,
        req: ExecutionRequest<'_>,
    ) -> Result<ExecutionResult, RuntimeError> {
        self.execute_invocation(req, ComponentKind::Tool).await
    }

    /// Executes `wasmcp:agent/invoke` in a fresh Wasmtime `Store` + `Instance` with the same
    /// SHA-256 pinning, WASI P2 sandbox, scoped config, limits, and redacted telemetry as `call_tool`.
    pub async fn call_agent(
        &self,
        req: ExecutionRequest<'_>,
    ) -> Result<ExecutionResult, RuntimeError> {
        self.execute_invocation(req, ComponentKind::Agent).await
    }

    async fn execute_invocation(
        &self,
        req: ExecutionRequest<'_>,
        expected_kind: ComponentKind,
    ) -> Result<ExecutionResult, RuntimeError> {
        let start = Instant::now();
        let (locked, manifest, component) = self.load_component(req.registry, &req.component_id)?;

        let tool_abi = match expected_kind {
            ComponentKind::Tool => Some(ToolAbi::detect(&component)?),
            ComponentKind::Agent => None,
        };
        let limits = manifest.effective_limits(&req.tool_name);
        let (scoped_config, mut redactor) =
            build_scoped_config_and_redactor(&manifest, &req.host_config)?;
        let mut sqlite_dbs = resolve_sqlite_databases(
            &apply_sqlite_overrides(&manifest.permissions.sqlite, &req.sqlite_overrides)?,
            req.workspace_dir.as_deref(),
        )?;
        let mut postgres_dbs = resolve_postgres_databases(
            &manifest.permissions.postgres,
            &req.host_config,
            &mut redactor,
        )?;
        let mut outbound_allowlist =
            parse_outbound_allowlist(&manifest.permissions.network.outbound)?;
        let dry_run = req.context.dry_run;
        if dry_run {
            restrict_for_dry_run(&mut sqlite_dbs, &mut postgres_dbs, &mut outbound_allowlist);
        }

        let state_dir = if manifest.permissions.state.enabled {
            Some(req.registry.component_state_dir(&req.component_id))
        } else {
            None
        };
        let wasi = if dry_run {
            build_dry_run_wasi_ctx(
                &manifest.permissions,
                req.workspace_dir.as_deref(),
                state_dir.as_deref(),
            )?
        } else {
            build_scoped_wasi_ctx(
                &manifest.permissions,
                req.workspace_dir.as_deref(),
                state_dir.as_deref(),
            )?
        };

        let tool_access = locked
            .tools
            .iter()
            .find(|t| t.name == req.tool_name)
            .map(|t| t.access_level.as_str().to_owned());

        let mut invoke_event = TelemetryEvent::new(
            LogLevel::Info,
            EventType::ToolInvoke,
            req.context.trace_id.clone(),
            req.context.span_id.clone(),
            "started",
        );
        invoke_event.parent_span_id = req.context.parent_span_id.clone();
        invoke_event.correlation_id = req.context.correlation_id.clone();
        invoke_event.session_id = req.context.session_id.clone();
        invoke_event.agent_profile = req.context.agent_profile.clone();
        invoke_event.component = Some(req.component_id.clone());
        invoke_event.tool = Some(req.tool_name.clone());
        invoke_event.access_level = tool_access.clone();
        self.telemetry.emit_with_redactor(&invoke_event, &redactor);

        if req.cancel.is_cancelled() {
            let err = RuntimeError::Cancelled("cancelled before execution".to_owned());
            self.emit_error_event(&req, &tool_access, start, 0, &err, &redactor);
            return Err(err);
        }

        let timeout = Duration::from_millis(limits.timeout_ms);
        let deadline = Instant::now() + timeout;
        let abort_reason = Arc::new(Mutex::new(None));

        let host_state = HostState::new(
            wasi,
            HostStateConfig {
                max_memory_bytes: limits.max_memory_mb.saturating_mul(1024 * 1024),
                scoped_config,
                secret_keys: manifest.config.secret_keys.iter().cloned().collect(),
                secrets_readable: tool_abi != Some(ToolAbi::V04),
                sqlite_dbs,
                postgres_dbs,
                http_client: Arc::clone(&self.http_client),
                outbound_allowlist,
                programs: ProgramScope {
                    host: Arc::clone(&self.programs),
                    declared: manifest.permissions.process.programs.clone(),
                    component_id: req.component_id.clone(),
                    workspace_dir: req.workspace_dir.clone(),
                    dry_run,
                },
                dry_run,
                redactor: redactor.clone(),
                telemetry: Arc::clone(&self.telemetry),
                trace_id: req.context.trace_id.clone(),
                span_id: req.context.span_id.clone(),
                component_id: req.component_id.clone(),
                tool_name: req.tool_name.clone(),
                deadline,
                cancel_flag: req.cancel.flag(),
                abort_reason: Arc::clone(&abort_reason),
            },
        );

        let mut store = Store::new(&self.engine, host_state);
        configure_store_guardrails(&mut store, limits.max_fuel)?;

        let wit_ctx: wit_types::InvocationContext = (&req.context).into();
        let tool_name_for_call = req.tool_name.clone();
        let input_json_for_call = req.input_json.clone();
        let cancel_handle = req.cancel.clone();
        let agent_msg_opt = match expected_kind {
            ComponentKind::Tool => None,
            ComponentKind::Agent => Some(build_agent_message(&req.context, &req.input_json)?),
        };

        let call_result = tokio::select! {
            biased;
            () = cancel_handle.cancelled() => {
                Err(RuntimeError::Cancelled("cancelled via cancellation handle".to_owned()))
            }
            timed = tokio::time::timeout(timeout, async {
                match expected_kind {
                    ComponentKind::Tool => {
                        let failed = |e| map_wasmtime_error(e, &abort_reason, limits.timeout_ms);
                        let guest_res = if tool_abi == Some(ToolAbi::V03) {
                            WasmcpHostToolV03::instantiate_async(&mut store, &component, &self.linker)
                                .await
                                .map_err(failed)?
                                .wasmcp_tool_tool()
                                .call_call_tool(
                                    &mut store,
                                    &wit_ctx.into(),
                                    &tool_name_for_call,
                                    &input_json_for_call,
                                )
                                .await
                                .map_err(failed)?
                                .map_err(Into::into)
                        } else {
                            WasmcpHostTool::instantiate_async(&mut store, &component, &self.linker)
                                .await
                                .map_err(failed)?
                                .wasmcp_tool_tool()
                                .call_call_tool(
                                    &mut store,
                                    &wit_ctx,
                                    &tool_name_for_call,
                                    &input_json_for_call,
                                )
                                .await
                                .map_err(failed)?
                        };
                        match guest_res {
                            Ok(output_json) => Ok(output_json),
                            Err(tool_err) => Err(RuntimeError::Invocation {
                                code: tool_err.code,
                                message: tool_err.message,
                                retryable: tool_err.retryable,
                            }),
                        }
                    }
                    ComponentKind::Agent => {
                        let agent_msg = agent_msg_opt.expect("agent message built");
                        let instance =
                            WasmcpAgent::instantiate_async(&mut store, &component, &self.agent_linker)
                                .await
                                .map_err(|e| {
                                    map_wasmtime_error(e, &abort_reason, limits.timeout_ms)
                                })?;
                        let guest_res = instance
                            .wasmcp_agent_agent()
                            .call_invoke(&mut store, &agent_msg)
                            .await
                            .map_err(|e| {
                                map_wasmtime_error(e, &abort_reason, limits.timeout_ms)
                            })?;
                        match guest_res {
                            Ok(output_json) => Ok(output_json),
                            Err(agent_err) => Err(RuntimeError::Invocation {
                                code: agent_err.code,
                                message: agent_err.message,
                                retryable: agent_err.retryable,
                            }),
                        }
                    }
                }
            }) => {
                match timed {
                    Ok(inner) => inner,
                    Err(_) => Err(RuntimeError::Timeout { timeout_ms: limits.timeout_ms }),
                }
            }
        };

        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = limits.max_fuel.saturating_sub(remaining_fuel);
        drop(store);

        let duration_ms = start.elapsed().as_millis() as u64;

        match call_result {
            Ok(output_json) => {
                let mut complete_event = TelemetryEvent::new(
                    LogLevel::Info,
                    EventType::ToolComplete,
                    req.context.trace_id.clone(),
                    req.context.span_id.clone(),
                    "ok",
                );
                complete_event.parent_span_id = req.context.parent_span_id.clone();
                complete_event.correlation_id = req.context.correlation_id.clone();
                complete_event.session_id = req.context.session_id.clone();
                complete_event.agent_profile = req.context.agent_profile.clone();
                complete_event.component = Some(req.component_id.clone());
                complete_event.tool = Some(req.tool_name.clone());
                complete_event.access_level = tool_access;
                complete_event.duration_ms = Some(duration_ms);
                complete_event.fuel_consumed = Some(fuel_consumed);
                self.telemetry
                    .emit_with_redactor(&complete_event, &redactor);

                Ok(ExecutionResult {
                    output_json,
                    duration_ms,
                    fuel_consumed,
                })
            }
            Err(err) => {
                self.emit_error_event(&req, &tool_access, start, fuel_consumed, &err, &redactor);
                // The caller is an agent or a remote client, so it gets no more than the log.
                Err(err.redacted(&redactor))
            }
        }
    }

    fn emit_error_event(
        &self,
        req: &ExecutionRequest<'_>,
        tool_access: &Option<String>,
        start: Instant,
        fuel_consumed: u64,
        err: &RuntimeError,
        redactor: &Redactor,
    ) {
        let mut event = TelemetryEvent::new(
            LogLevel::Error,
            EventType::ErrorOccurred,
            req.context.trace_id.clone(),
            req.context.span_id.clone(),
            err.category(),
        );
        event.parent_span_id = req.context.parent_span_id.clone();
        event.correlation_id = req.context.correlation_id.clone();
        event.session_id = req.context.session_id.clone();
        event.agent_profile = req.context.agent_profile.clone();
        event.component = Some(req.component_id.clone());
        event.tool = Some(req.tool_name.clone());
        event.access_level = tool_access.clone();
        event.duration_ms = Some(start.elapsed().as_millis() as u64);
        event.fuel_consumed = Some(fuel_consumed);
        event.message = Some(err.to_string());
        self.telemetry.emit_with_redactor(&event, redactor);
    }

    /// Number of full verifications (digest checks) performed so far; a cache hit does not
    /// count. Exposed for diagnostics and tests (ADR 0005 decision 2).
    #[must_use]
    pub fn verified_loads(&self) -> u64 {
        self.verified_loads.load(Ordering::Relaxed)
    }

    /// Returns the verified lock entry, manifest and compiled component for `component_id`.
    ///
    /// Digests are checked when the component enters the in-memory cache; later calls only
    /// `stat` the three files and re-verify if the lock entry or a file identity changed
    /// (ADR 0005 decisions 1–2).
    fn load_component(
        &self,
        registry: &Registry,
        component_id: &str,
    ) -> Result<(LockedComponent, ComponentManifest, Component), RuntimeError> {
        let current = registry.get(component_id)?.ok_or_else(|| {
            RuntimeError::Load(format!("component `{component_id}` is not installed"))
        })?;
        // Identity is taken before any read: a change during verification forces a re-check.
        let identity = FileIdentity::of_component(registry, &current);
        if let Ok(guard) = self.loaded.read()
            && let Some(hit) = guard.get(component_id)
            && hit.locked == current
            && hit.identity == identity
        {
            return Ok((
                hit.locked.clone(),
                hit.manifest.clone(),
                hit.component.clone(),
            ));
        }

        let verified = registry.verify_component_artifacts(component_id)?;
        if verified.signature == SignatureStatus::V1Deprecated {
            self.emit_security_warning(
                component_id,
                EventType::SecuritySignatureDeprecated,
                "signature_deprecated",
                SIGNATURE_V1_DEPRECATION,
            );
        }
        let manifest = verified.manifest;
        let mut locked = verified.locked;
        let fingerprint = self.engine_fingerprint();
        // Pinned only from the manifest text that was just verified and parsed (never a second
        // read), and only if the entry has no manifest digest yet (v0.3 migration).
        let manifest_pin = match &locked.manifest_sha256 {
            Some(_) => None,
            None => Some(crate::manifest::canonical_manifest_sha256(
                &verified.manifest_raw,
            )?),
        };
        let verified_cwasm = if locked.engine_fingerprint == fingerprint {
            registry.verify_cwasm(&locked)?
        } else {
            None
        };
        let mut identity = identity;
        let component = match (verified_cwasm, &locked.cwasm_sha256) {
            (Some(bytes), Some(cwasm_sha256)) => {
                let component = self.deserialize_verified_cwasm(&bytes)?;
                if manifest_pin.is_some() {
                    locked = registry.pin_artifact_digests(
                        component_id,
                        cwasm_sha256.clone(),
                        manifest_pin,
                        fingerprint,
                    )?;
                    self.emit_security_warning(
                        component_id,
                        EventType::SecurityArtifactRepinned,
                        "artifact_repinned",
                        "the registry entry had no manifest digest; pinned the digest of the verified manifest",
                    );
                    identity = FileIdentity::of_component(registry, &locked);
                }
                component
            }
            _ => {
                // A mere engine upgrade recompiles silently; everything else is reported.
                let reason = if locked.cwasm_sha256.is_none() || manifest_pin.is_some() {
                    Some("migrating a v0.3 registry entry: digests were not pinned")
                } else if locked.engine_fingerprint != fingerprint {
                    None
                } else {
                    Some("AOT artifact missing or digest mismatch")
                };
                let component = self.compile_component(&verified.wasm_bytes)?;
                let serialized = component.serialize().map_err(|e| {
                    RuntimeError::Load(format!(
                        "failed to serialize AOT artifact for `{component_id}`: {e}"
                    ))
                })?;
                registry.write_cache_artifact(&locked, &serialized)?;
                locked = registry.pin_artifact_digests(
                    component_id,
                    compute_sha256_hex(&serialized),
                    manifest_pin,
                    fingerprint,
                )?;
                if let Some(reason) = reason {
                    self.emit_security_warning(
                        component_id,
                        EventType::SecurityArtifactRepinned,
                        "artifact_repinned",
                        &format!(
                            "{reason}; recompiled the AOT artifact from the verified .wasm and pinned its digest"
                        ),
                    );
                }
                identity = FileIdentity::of_component(registry, &locked);
                component
            }
        };

        self.verified_loads.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.loaded.write() {
            guard.insert(
                component_id.to_owned(),
                LoadedComponent {
                    locked: locked.clone(),
                    manifest: manifest.clone(),
                    component: component.clone(),
                    identity,
                },
            );
        }
        Ok((locked, manifest, component))
    }

    fn emit_security_warning(
        &self,
        component_id: &str,
        event_type: EventType,
        name: &str,
        message: &str,
    ) {
        let digest = compute_sha256_hex(
            format!("{component_id}|{message}|{:?}", SystemTime::now()).as_bytes(),
        );
        let mut event = TelemetryEvent::new(
            LogLevel::Warn,
            event_type,
            digest.get(..32).unwrap_or(&digest),
            digest.get(32..48).unwrap_or(&digest),
            name,
        );
        event.component = Some(component_id.to_owned());
        event.message = Some(message.to_owned());
        self.telemetry.emit(&event);
    }

    /// Deserializes a host-compiled `.cwasm` artifact previously produced by `Component::serialize()`.
    #[allow(unsafe_code)]
    fn deserialize_verified_cwasm(&self, cwasm_bytes: &[u8]) -> Result<Component, RuntimeError> {
        // SAFETY: callers pass only bytes returned by `Registry::verify_cwasm`, i.e. bytes whose
        // SHA-256 equals the `cwasm_sha256` this host pinned when it compiled the artifact from a
        // verified `.wasm`, and only when the pinned `engine_fingerprint` equals this `Engine`'s.
        // Anything else is recompiled from the verified `.wasm` instead (ADR 0005).
        unsafe { Component::deserialize(&self.engine, cwasm_bytes) }
            .map_err(|e| RuntimeError::Load(format!("failed to deserialize AOT artifact: {e}")))
    }
}

fn configure_store_guardrails(
    store: &mut Store<HostState>,
    max_fuel: u64,
) -> Result<(), RuntimeError> {
    store.limiter(|state| &mut state.limits);
    store
        .set_fuel(max_fuel)
        .map_err(|e| RuntimeError::Load(format!("failed to set fuel budget: {e}")))?;
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(|store_ctx| {
        let state = store_ctx.data();
        if state.is_cancelled() {
            if let Ok(mut guard) = state.abort_reason.lock() {
                *guard = Some(AbortReason::Cancelled);
            }
            return Err(wasmtime::Error::msg("wasmcp:cancelled"));
        }
        if Instant::now() >= state.deadline {
            if let Ok(mut guard) = state.abort_reason.lock() {
                *guard = Some(AbortReason::Timeout);
            }
            return Err(wasmtime::Error::msg("wasmcp:timeout"));
        }
        Ok(UpdateDeadline::Yield(1))
    });
    Ok(())
}

fn build_scoped_config_and_redactor(
    manifest: &ComponentManifest,
    host_config: &HashMap<String, SecretString>,
) -> Result<(HashMap<String, SecretString>, Redactor), RuntimeError> {
    for required in &manifest.config.required_keys {
        if !host_config.contains_key(required) {
            return Err(RuntimeError::Manifest(format!(
                "missing required host config key `{required}` for component `{}`",
                manifest.id
            )));
        }
    }

    let mut scoped = HashMap::new();
    let mut redactor = Redactor::new();
    for (k, v) in host_config {
        if manifest.config.is_declared(k) {
            scoped.insert(k.clone(), v.clone());
            if !is_plain_config_key(k) {
                redactor.register_secret(v.clone());
                // Connectors and secret headers use the value without surrounding whitespace.
                if v.trim().len() != v.len() {
                    redactor.register_secret(v.trim());
                }
            }
        }
    }
    Ok((scoped, redactor))
}

fn map_wasmtime_error(
    err: wasmtime::Error,
    abort_reason: &Arc<Mutex<Option<AbortReason>>>,
    timeout_ms: u64,
) -> RuntimeError {
    if let Ok(guard) = abort_reason.lock() {
        match *guard {
            Some(AbortReason::Cancelled) => {
                return RuntimeError::Cancelled("interrupted via Wasmtime epoch".to_owned());
            }
            Some(AbortReason::Timeout) => {
                return RuntimeError::Timeout { timeout_ms };
            }
            Some(AbortReason::MemoryLimit) => {
                return RuntimeError::ResourceLimit("linear memory limit exceeded".to_owned());
            }
            None => {}
        }
    }

    if let Some(trap) = err.downcast_ref::<Trap>() {
        return match trap {
            Trap::OutOfFuel => RuntimeError::ResourceLimit("fuel budget exhausted".to_owned()),
            Trap::Interrupt => RuntimeError::Timeout { timeout_ms },
            other => RuntimeError::GuestTrap(other.to_string()),
        };
    }

    let msg = format!("{err:#}");
    let lower = msg.to_ascii_lowercase();
    if lower.contains("out of fuel") || lower.contains("all fuel consumed") {
        return RuntimeError::ResourceLimit(msg);
    }
    if lower.contains("memory")
        && (lower.contains("limit")
            || lower.contains("cannot grow")
            || lower.contains("allocation")
            || lower.contains("oom"))
    {
        return RuntimeError::ResourceLimit(msg);
    }
    if lower.contains("wasmcp:cancelled") {
        return RuntimeError::Cancelled(msg);
    }
    if lower.contains("wasmcp:timeout") {
        return RuntimeError::Timeout { timeout_ms };
    }

    RuntimeError::GuestTrap(msg)
}

struct Sha256Hasher(Sha256);

impl Hasher for Sha256Hasher {
    fn finish(&self) -> u64 {
        0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

fn parse_agent_access_level(raw: &str) -> Result<AccessLevel, RuntimeError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read_only" | "read-only" | "readonly" => Ok(AccessLevel::ReadOnly),
        "mutating" => Ok(AccessLevel::Mutating),
        "destructive" => Ok(AccessLevel::Destructive),
        other => Err(RuntimeError::Manifest(format!(
            "agent `get-info()` returned invalid access_level `{other}` (expected read_only, mutating, or destructive)"
        ))),
    }
}

fn agent_tool_input_schema() -> String {
    serde_json::to_string(&serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["message"],
        "properties": {
            "message": { "type": "string", "description": "Task instruction or message sent to the local sub-agent" },
            "session_id": { "type": "string", "description": "Optional isolated session identifier override for this invocation" },
            "context": { "type": "object", "additionalProperties": true, "description": "Optional structured JSON context handed to the sub-agent" }
        }
    }))
    .expect("agent input schema json")
}

fn agent_tool_output_schema() -> String {
    serde_json::to_string(&serde_json::json!({
        "type": "object",
        "additionalProperties": true
    }))
    .expect("agent output schema json")
}

fn build_agent_message(
    ctx: &InvocationContext,
    input_json: &str,
) -> Result<agent_wit_types::AgentMessage, RuntimeError> {
    let val: serde_json::Value = serde_json::from_str(input_json)
        .map_err(|e| RuntimeError::Serialization(format!("invalid AgentTool input JSON: {e}")))?;
    let message = val
        .get("message")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            RuntimeError::Serialization("AgentTool input missing string `message`".to_owned())
        })?
        .to_owned();
    let session_id = val
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| ctx.session_id.clone());
    let context_json = match val.get("context") {
        Some(c) if !c.is_null() => Some(serde_json::to_string(c).map_err(|e| {
            RuntimeError::Serialization(format!("failed to encode agent context: {e}"))
        })?),
        _ => None,
    };

    Ok(agent_wit_types::AgentMessage {
        session_id,
        trace_id: ctx.trace_id.clone(),
        span_id: ctx.span_id.clone(),
        agent_profile: ctx.agent_profile.clone(),
        dry_run: ctx.dry_run,
        message,
        context_json,
    })
}

/// Applies validated project-local SQLite overrides to the manifest permissions: a matching
/// alias gets the project path and the narrower of both modes. An override for an undeclared
/// alias is an error, so an override can never add a database.
fn apply_sqlite_overrides(
    base: &SqlitePermissions,
    overrides: &[SqliteDatabasePermission],
) -> Result<SqlitePermissions, RuntimeError> {
    let mut effective = base.clone();
    for ov in overrides {
        let Some(db) = effective.databases.iter_mut().find(|d| d.alias == ov.alias) else {
            return Err(RuntimeError::Manifest(format!(
                "sqlite override for undeclared database alias `{}`",
                ov.alias
            )));
        };
        db.path.clone_from(&ov.path);
        if ov.mode == SqliteMode::ReadOnly {
            db.mode = SqliteMode::ReadOnly;
        }
    }
    Ok(effective)
}

/// Reduces the per-call capabilities of a host-enforced dry run (ADR 0010 decision 2): every
/// database alias becomes read-only and the HTTP egress allowlist is emptied, so the host
/// refuses each effect even if the guest ignores the `dry_run` flag.
fn restrict_for_dry_run(
    sqlite_dbs: &mut HashMap<String, ScopedSqliteDb>,
    postgres_dbs: &mut HashMap<String, ScopedPostgresDb>,
    outbound_allowlist: &mut Vec<OutboundAllowEntry>,
) {
    for db in sqlite_dbs.values_mut() {
        db.mode = SqliteMode::ReadOnly;
    }
    for db in postgres_dbs.values_mut() {
        db.mode = PostgresMode::ReadOnly;
    }
    outbound_allowlist.clear();
}

#[cfg(test)]
mod dry_run_tests {
    use super::*;

    // dry-run-hitl-waiver AC-3: a dry run makes every SQLite and PostgreSQL alias read-only and empties the HTTP allowlist
    #[test]
    fn test_restrict_for_dry_run_reduces_every_capability() {
        let mut sqlite = HashMap::from([(
            "main".to_owned(),
            ScopedSqliteDb {
                path: PathBuf::from("/tmp/data.db"),
                mode: SqliteMode::ReadWrite,
            },
        )]);
        let mut postgres = HashMap::from([(
            "pg".to_owned(),
            ScopedPostgresDb {
                alias: "pg".to_owned(),
                config_key: "pg_url".to_owned(),
                connection_uri: None,
                mode: PostgresMode::ReadWrite,
            },
        )]);
        let mut allowlist = vec![OutboundAllowEntry {
            host: "127.0.0.1".to_owned(),
            port: Some(8080),
        }];
        restrict_for_dry_run(&mut sqlite, &mut postgres, &mut allowlist);
        assert!(sqlite.values().all(|db| db.mode == SqliteMode::ReadOnly));
        assert!(
            postgres
                .values()
                .all(|db| db.mode == PostgresMode::ReadOnly)
        );
        assert!(allowlist.is_empty());
    }
}
