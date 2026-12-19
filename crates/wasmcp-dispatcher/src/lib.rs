pub mod a2a;
mod access;
pub mod frame;
pub mod legacy_stdio;
mod modern;
pub mod remote_mcp;
mod secret_refs;
mod tool_pages;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use wasmcp_policy::{
    AgentProfile, ApprovalStore, CircuitBreakerConfig, CircuitBreakerRegistry, CircuitState,
    DEFAULT_APPROVAL_TTL, HostLimits, PolicyError, RateLimitConfig, RateLimiterRegistry,
    RecordOutcome, ShadowRecord, ShadowRecorder, Sweep, WorkspaceConfig, canonicalize_json,
    merge_limits, truncate_output, validate_tool_input,
};
use wasmcp_runtime::{
    AccessLevel, CancellationHandle, ComponentKind, ComponentManifest, ConfigSpec,
    ExecutionRequest, InvocationContext, Limits, ProgramConfig, ProgramHost, Registry,
    RiskAssessment, RiskClass, RuntimeEngine, RuntimeError, ToolMetadata,
};
use wasmcp_telemetry::{
    EventType, LogLevel, SecretString, TelemetryEvent, TelemetrySink, resource_limit_event,
};

pub use a2a::{
    A2aBridge, A2aCallResult, A2aClient, A2aClientError, A2aDiscovery, A2aErrorKind,
    A2aSendRequest, A2aTaskRecord, A2aTaskTracker, AGENT_CARD_PATH, AgentCapabilities, AgentCard,
    AgentSkill, DiscoveredA2aSkill, RemoteA2aServerConfig, TERMINAL_TASK_STATES,
    a2a_lifecycle_tool_specs,
};
pub use access::AccessNotices;
pub use legacy_stdio::{
    DiscoveredLegacyTool, LegacyCallResult, LegacyStdioClient, LegacyStdioServerConfig,
};
pub use remote_mcp::{
    DiscoveredRemoteTool, MCP_SESSION_ID_HEADER, REMOTE_MCP_PROTOCOL_VERSION, RemoteCallResult,
    RemoteDiscovery, RemoteMcpClient, RemoteMcpServerConfig,
};
pub use secret_refs::SECRETS_KEY_ENV;
pub use tool_pages::ToolListLimits;

/// Host-managed component configuration, secrets, remote MCP, legacy STDIO bridges, and remote A2A peers (`~/.wasmcp/config.toml`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfigFile {
    /// Host-wide default Agent Profile; takes precedence over a workspace `default_profile`
    /// (ADR 0006 decision 3, requirements §7.5 rule 6).
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub components: BTreeMap<String, HashMap<String, SecretString>>,
    #[serde(default)]
    pub remote_mcp: BTreeMap<String, RemoteMcpServerConfig>,
    #[serde(default)]
    pub legacy_stdio: BTreeMap<String, LegacyStdioServerConfig>,
    #[serde(default)]
    pub remote_a2a: BTreeMap<String, RemoteA2aServerConfig>,
    /// Programs that named components may run (ADR 0014). Only this file can add one.
    #[serde(default)]
    pub programs: BTreeMap<String, ProgramConfig>,
    /// Host-only resource bounds (`[limits]`, ADR 0011).
    #[serde(default)]
    pub limits: HostLimits,
    /// Secret store settings (`[secrets]`, ADR 0007).
    #[serde(default)]
    pub secrets: SecretsConfig,
}

/// `[secrets]` in `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretsConfig {
    /// Absolute path of the master key file (default `<registry>/secrets.key`).
    #[serde(default)]
    pub key_file: Option<PathBuf>,
}

impl HostConfigFile {
    /// Parses and validates a `config.toml` document.
    pub fn parse_toml(raw: &str) -> Result<Self, DispatcherError> {
        // The parser quotes the source line, and serde quotes the offending value. Both may be
        // a plaintext secret, so only the line and texts without values are reported.
        let invalid = |e: &toml::de::Error, message: &str| {
            let line = e
                .span()
                .and_then(|span| raw.get(..span.start))
                .map_or(1, |before| before.matches('\n').count() + 1);
            DispatcherError::Policy(PolicyError::Manifest(format!(
                "invalid host config.toml (line {line}): {message}"
            )))
        };
        let doc: toml::Value = toml::from_str(raw).map_err(|e| invalid(&e, "not valid TOML"))?;
        secret_refs::check_positions(&doc)?;
        let parsed: Self = toml::from_str(raw).map_err(|e| {
            let message = e.message();
            let names_only =
                message.starts_with("missing field") || message.starts_with("unknown field");
            invalid(
                &e,
                if names_only {
                    message
                } else {
                    "a value has the wrong type or is not allowed here"
                },
            )
        })?;
        parsed.limits.validate()?;
        if let Some(path) = &parsed.secrets.key_file
            && !path.is_absolute()
        {
            return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                "invalid host config.toml: `secrets.key_file` must be an absolute path, got `{}`",
                path.display()
            ))));
        }
        for (name, program) in &parsed.programs {
            program
                .validate(name)
                .map_err(|e| DispatcherError::Policy(PolicyError::Manifest(e.to_string())))?;
        }
        for (name, remote) in &parsed.remote_mcp {
            remote.validate(name)?;
        }
        for (name, legacy) in &parsed.legacy_stdio {
            legacy.validate(name)?;
        }
        for (name, a2a_cfg) in &parsed.remote_a2a {
            a2a_cfg.validate(name)?;
        }
        Ok(parsed)
    }

    /// Returns the configured programs in the form the engine needs.
    ///
    /// # Errors
    /// Returns an error for an invalid entry.
    pub fn program_host(&self) -> Result<ProgramHost, DispatcherError> {
        ProgramHost::new(&self.programs).map_err(DispatcherError::Runtime)
    }

    /// Loads `<registry_root>/config.toml` if present, returning an empty config otherwise.
    pub fn load_optional(registry_root: &Path) -> Result<Self, DispatcherError> {
        let path = registry_root.join("config.toml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path)
            .map(SecretString::from)
            .map_err(|e| {
                DispatcherError::Policy(PolicyError::Manifest(format!(
                    "failed to read `{}`: {e}",
                    path.display()
                )))
            })?;
        Self::parse_toml(&raw)
    }
}

/// Unified dispatcher error covering unknown tools, policy rejections, and runtime errors.
#[derive(Debug, Error)]
pub enum DispatcherError {
    #[error("unknown tool `{0}`")]
    UnknownTool(String),

    #[error(transparent)]
    Policy(#[from] PolicyError),

    #[error(transparent)]
    Runtime(#[from] RuntimeError),

    #[error("A2A error: {message}")]
    A2a { message: String, retryable: bool },
}

impl DispatcherError {
    /// Returns the standardized error category name from `docs/requirements.md` §13.2.
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self {
            Self::UnknownTool(_) => "UnknownToolError",
            Self::Policy(e) => e.category(),
            Self::Runtime(e) => e.category(),
            Self::A2a { .. } => "A2AError",
        }
    }

    /// Formats a structured non-fatal error JSON payload suitable for MCP `isError: true`.
    #[must_use]
    pub fn to_structured_json(&self) -> Value {
        match self {
            Self::Policy(PolicyError::ApprovalRequired(challenge)) => serde_json::json!({
                "error_category": "ApprovalRequiredError",
                "message": self.to_string(),
                "retryable": false,
                "approval": challenge,
            }),
            Self::Policy(PolicyError::CircuitOpen {
                tool,
                retry_after_ms,
            }) => serde_json::json!({
                "error_category": "CircuitOpenError",
                "tool": tool,
                "message": self.to_string(),
                "retry_after_ms": retry_after_ms,
                "retryable": true,
            }),
            Self::Policy(PolicyError::RateLimited {
                tool,
                retry_after_ms,
            }) => serde_json::json!({
                "error_category": "ResourceLimitError",
                "tool": tool,
                "message": self.to_string(),
                "retry_after_ms": retry_after_ms,
                "retryable": true,
            }),
            Self::Runtime(RuntimeError::Invocation {
                code,
                message,
                retryable,
            }) => serde_json::json!({
                "error_category": "InvocationError",
                "code": code,
                "message": message,
                "retryable": retryable,
            }),
            Self::Runtime(RuntimeError::Timeout { timeout_ms }) => serde_json::json!({
                "error_category": "TimeoutError",
                "message": self.to_string(),
                "timeout_ms": timeout_ms,
                "retryable": true,
            }),
            Self::Policy(PolicyError::ResourceLimit { store, limit }) => serde_json::json!({
                "error_category": "ResourceLimitError",
                "store": store,
                "limit": limit,
                "message": self.to_string(),
                "retryable": true,
            }),
            Self::A2a { message, retryable } => serde_json::json!({
                "error_category": "A2AError",
                "message": message,
                "retryable": retryable,
            }),
            other => serde_json::json!({
                "error_category": other.category(),
                "message": other.to_string(),
                "retryable": false,
            }),
        }
    }
}

/// Origin backend for a catalog tool entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSource {
    /// Local WASI Preview 2 WASM component executed in Wasmtime.
    LocalWasm,
    /// Local WASI Preview 2 sub-agent component (`wasmcp:agent@0.2.0`, `AgentTool`).
    LocalAgent,
    /// Remote Streamable HTTP MCP server proxied by the dispatcher.
    RemoteMcp {
        server_name: String,
        remote_tool_name: String,
    },
    /// Host-authorized Legacy STDIO MCP subprocess wrapped behind `wasmcp` guardrails.
    LegacyStdio {
        server_name: String,
        remote_tool_name: String,
    },
    /// Remote A2A agent skill proxied as an `A2ATool` entry.
    RemoteA2a {
        server_name: String,
        skill_id: String,
    },
    /// Host-managed A2A task lifecycle tool (`a2a_list_tasks`, `a2a_task_status`, `a2a_send_message`, `a2a_cancel_task`).
    A2aLifecycle,
}

/// Catalog entry binding a tool's authoritative metadata to its owning component/server and limits.
#[derive(Debug, Clone)]
pub struct RegisteredTool {
    pub component_id: String,
    pub metadata: ToolMetadata,
    pub effective_limits: Limits,
    pub source: ToolSource,
    /// Risk class of the owning component. `None` for remote servers, whose permissions the host
    /// does not know.
    pub risk_class: Option<RiskClass>,
}

/// Whether `FRAME_TOO_LARGE` from a tool of `source` is the host's own measurement: the clients of
/// remote MCP servers and A2A agents set it when a body exceeds `max_frame_bytes`. Legacy STDIO
/// bridges report their own frames, and a local component or agent may return any code
/// (ADR 0011 decision 4).
fn host_sets_frame_code(source: &ToolSource) -> bool {
    // Every variant is named, so a new source needs a decision here.
    match source {
        ToolSource::RemoteMcp { .. } | ToolSource::RemoteA2a { .. } | ToolSource::A2aLifecycle => {
            true
        }
        ToolSource::LocalWasm | ToolSource::LocalAgent | ToolSource::LegacyStdio { .. } => false,
    }
}

/// Whether the host itself guarantees that a dry run of `tool` has no external effect, which is
/// the only ground on which a dry run may skip the HITL approval (ADR 0010 decision 1). The
/// tool's own `supports_dry_run` claim is not trusted, except for host-defined lifecycle tools.
#[must_use]
pub fn host_enforces_dry_run(tool: &RegisteredTool) -> bool {
    match tool.source {
        // The runtime reduces the capabilities of every dry-run invocation (ADR 0010 decision 2).
        ToolSource::LocalWasm | ToolSource::LocalAgent => true,
        // The dispatcher answers with a local preview and never contacts the peer.
        ToolSource::RemoteA2a { .. } => true,
        // Host-authored metadata: only tools the host previews locally claim dry-run support.
        ToolSource::A2aLifecycle => tool.metadata.supports_dry_run,
        // The remote side decides what a dry run does; the host cannot enforce it.
        ToolSource::RemoteMcp { .. } | ToolSource::LegacyStdio { .. } => false,
    }
}

#[derive(Debug, Clone)]
enum ToolBackend {
    LocalWasm,
    LocalAgent,
    RemoteMcp(Arc<RemoteMcpClient>),
    LegacyStdio(Arc<LegacyStdioClient>),
    RemoteA2a {
        client: Arc<A2aClient>,
        bridge: Arc<A2aBridge>,
    },
    A2aLifecycle(Arc<A2aBridge>),
}

#[derive(Debug, Clone)]
struct CatalogEntry {
    registered: RegisteredTool,
    backend: ToolBackend,
}

/// Operational guardrail settings applied by `Dispatcher`.
#[derive(Debug, Clone)]
pub struct GuardrailConfig {
    /// Per-tool circuit breaker configuration (`Some(default)` by default).
    pub circuit_breaker: Option<CircuitBreakerConfig>,
    /// Optional per-tool token-bucket rate limiter configuration.
    pub rate_limit: Option<RateLimitConfig>,
    /// Initial global read-only kill switch state (`false` by default).
    pub read_only_mode: bool,
    /// When `true`, `mutating` and `destructive` tool calls are recorded as no-ops without
    /// invoking the underlying WASM component or remote MCP server.
    pub shadow_mode: bool,
}

impl Default for GuardrailConfig {
    fn default() -> Self {
        Self {
            circuit_breaker: Some(CircuitBreakerConfig::default()),
            rate_limit: None,
            read_only_mode: false,
            shadow_mode: false,
        }
    }
}

/// Construction parameters for `Dispatcher`.
pub struct DispatcherConfig {
    pub registry: Registry,
    pub engine: Arc<RuntimeEngine>,
    pub profile: Option<AgentProfile>,
    pub workspace_dir: Option<PathBuf>,
    pub workspace_config: Option<WorkspaceConfig>,
    pub host_config: HostConfigFile,
    pub approval_store: Arc<ApprovalStore>,
    pub guardrails: GuardrailConfig,
    pub telemetry: Arc<dyn TelemetrySink>,
}

impl fmt::Debug for DispatcherConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DispatcherConfig")
            .field("registry", &self.registry)
            .field("profile", &self.profile)
            .field("workspace_dir", &self.workspace_dir)
            .field("guardrails", &self.guardrails)
            .finish_non_exhaustive()
    }
}

/// Tool invocation request submitted to `Dispatcher::invoke`.
#[derive(Debug, Clone)]
pub struct DispatchRequest {
    pub request_id: Option<String>,
    pub tool_name: String,
    pub arguments: Value,
    pub dry_run: bool,
    pub approval_id: Option<String>,
    pub trace_id: Option<String>,
    pub parent_span_id: Option<String>,
    pub session_id: Option<String>,
}

/// Successful tool invocation result after output-cap guardrail enforcement.
#[derive(Debug, Clone)]
pub struct DispatchOutput {
    pub text: String,
    pub structured_content: Option<Value>,
    pub truncated: bool,
    pub original_bytes: usize,
    pub duration_ms: u64,
    pub fuel_consumed: u64,
}

/// Unified Tool Manager and execution pipeline orchestrating Policy → Runtime/Proxy → Output Cap.
pub struct Dispatcher {
    registry: Registry,
    engine: Arc<RuntimeEngine>,
    profile: Option<AgentProfile>,
    workspace_dir: Option<PathBuf>,
    workspace_config: Option<WorkspaceConfig>,
    /// Manifest `[config]` per installed component, for the project-local config merge.
    component_config_specs: HashMap<String, ConfigSpec>,
    host_config: HostConfigFile,
    approval_store: Arc<ApprovalStore>,
    telemetry: Arc<dyn TelemetrySink>,
    full_catalog: BTreeMap<String, CatalogEntry>,
    /// Highest access level among the skills of each A2A agent.
    a2a_levels: HashMap<String, AccessLevel>,
    visible_tools: Vec<RegisteredTool>,
    read_only_mode: AtomicBool,
    shadow_mode: bool,
    shadow_recorder: Arc<ShadowRecorder>,
    circuit_breakers: Option<CircuitBreakerRegistry>,
    rate_limiter: Option<RateLimiterRegistry>,
    tools_changed_tx: broadcast::Sender<()>,
}

impl fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dispatcher")
            .field("profile", &self.profile.as_ref().map(|p| &p.name))
            .field("total_tools", &self.full_catalog.len())
            .field("visible_tools", &self.visible_tools.len())
            .field("read_only_mode", &self.is_read_only_mode())
            .field("shadow_mode", &self.shadow_mode)
            .finish_non_exhaustive()
    }
}

struct DiscoveredRemoteBatch {
    client: Arc<RemoteMcpClient>,
    tools: Vec<DiscoveredRemoteTool>,
}

struct DiscoveredLegacyBatch {
    client: Arc<LegacyStdioClient>,
    tools: Vec<DiscoveredLegacyTool>,
}

struct DiscoveredA2aBatch {
    client: Arc<A2aClient>,
    skills: Vec<DiscoveredA2aSkill>,
    highest: AccessLevel,
}

/// Reads and parses the manifest of every component installed in `registry`, keyed by
/// component id.
///
/// # Errors
/// Returns [`DispatcherError`] if the registry cannot be listed or a manifest cannot be read
/// or parsed.
pub fn load_installed_manifests(
    registry: &Registry,
) -> Result<BTreeMap<String, ComponentManifest>, DispatcherError> {
    let mut manifests = BTreeMap::new();
    for locked in registry.list()? {
        // Digest-checked (ADR 0005): a modified manifest never drives workspace validation.
        let manifest = registry.load_verified_manifest(&locked)?;
        manifests.insert(locked.id, manifest);
    }
    Ok(manifests)
}

/// Validates the project-local `.wasmcp.toml` (if any) against the installed manifests
/// (requirements §7.5). Runs before any external discovery, so a rejected project config
/// causes no subprocess spawn and no outbound request.
fn validate_workspace(cfg: &DispatcherConfig) -> Result<(), DispatcherError> {
    if let Some(ws) = &cfg.workspace_config {
        ws.validate_against_manifests(&load_installed_manifests(&cfg.registry)?)?;
    }
    Ok(())
}

impl Dispatcher {
    /// Builds a synchronous local-only `Dispatcher` from the local `Registry`, checking
    /// namespace collisions and validating the active `AgentProfile` and guardrail configs.
    pub fn new(cfg: DispatcherConfig) -> Result<Self, DispatcherError> {
        cfg.host_config.ensure_resolved()?;
        Self::build_with_external(cfg, Vec::new(), Vec::new(), Vec::new(), BTreeMap::new())
    }

    /// Builds a unified `Dispatcher` discovering local WASM components, configured remote
    /// Streamable HTTP MCP servers (`host_config.remote_mcp`), and host-authorized Legacy STDIO
    /// MCP bridges (`host_config.legacy_stdio`) with timeout resilience.
    ///
    /// Unreachable, crashing, or timed-out external servers emit a structured `WARN` telemetry
    /// event and are skipped rather than aborting startup.
    pub async fn new_async(cfg: DispatcherConfig) -> Result<Self, DispatcherError> {
        cfg.host_config.ensure_resolved()?;
        validate_workspace(&cfg)?;

        let mut remote_set: JoinSet<Result<DiscoveredRemoteBatch, (String, String)>> =
            JoinSet::new();

        let max_frame_bytes = cfg.host_config.limits.max_frame_bytes;
        let tool_list_limits = ToolListLimits::from(&cfg.host_config.limits);
        for (server_name, server_cfg) in &cfg.host_config.remote_mcp {
            let name_clone = server_name.clone();
            let cfg_clone = server_cfg.clone();
            let telemetry = Arc::clone(&cfg.telemetry);
            remote_set.spawn(async move {
                let client = match RemoteMcpClient::new(name_clone.clone(), cfg_clone) {
                    Ok(c) => Arc::new(
                        c.with_max_frame_bytes(max_frame_bytes)
                            .with_tool_list_limits(tool_list_limits),
                    ),
                    Err(e) => return Err((name_clone, e.to_string())),
                };
                match client.discover().await {
                    Ok(discovery) => {
                        for (tool, reason) in discovery.rejected {
                            let mut ev = TelemetryEvent::new(
                                LogLevel::Warn,
                                EventType::ErrorOccurred,
                                random_hex(16),
                                random_hex(8),
                                "remote_tool_rejected",
                            );
                            ev.component = Some(format!("remote:{name_clone}"));
                            ev.tool = Some(tool);
                            ev.message = Some(reason);
                            telemetry.emit_with_redactor(&ev, &client.redactor());
                        }
                        discovery.access.report(
                            telemetry.as_ref(),
                            &format!("remote:{name_clone}"),
                            &client.redactor(),
                        );
                        Ok(DiscoveredRemoteBatch {
                            client,
                            tools: discovery.tools,
                        })
                    }
                    Err(err_msg) => {
                        // From the structured error, never from the text (ADR 0011, ADR 0018).
                        if let Some((_, limit)) = client.limit_hit() {
                            telemetry.emit(&resource_limit_event(
                                &format!("remote:{name_clone}"),
                                limit,
                                err_msg.clone(),
                            ));
                        }
                        Err((name_clone, err_msg))
                    }
                }
            });
        }

        let mut legacy_set: JoinSet<Result<DiscoveredLegacyBatch, (String, String)>> =
            JoinSet::new();

        for (bridge_name, bridge_cfg) in &cfg.host_config.legacy_stdio {
            if !bridge_cfg.enabled {
                continue;
            }
            let name_clone = bridge_name.clone();
            let cfg_clone = bridge_cfg.clone();
            let telemetry_clone = Arc::clone(&cfg.telemetry);
            legacy_set.spawn(async move {
                match LegacyStdioClient::spawn_and_discover_with_limits(
                    name_clone.clone(),
                    cfg_clone,
                    telemetry_clone,
                    tool_list_limits,
                )
                .await
                {
                    Ok((client, tools)) => Ok(DiscoveredLegacyBatch { client, tools }),
                    Err(err_msg) => Err((name_clone, err_msg)),
                }
            });
        }

        let mut a2a_clients: BTreeMap<String, Arc<A2aClient>> = BTreeMap::new();
        let mut a2a_set: JoinSet<Result<DiscoveredA2aBatch, (String, String)>> = JoinSet::new();

        for (server_name, server_cfg) in &cfg.host_config.remote_a2a {
            let name_clone = server_name.clone();
            let cfg_clone = server_cfg.clone();
            match A2aClient::new(name_clone.clone(), cfg_clone) {
                Ok(client) => {
                    let client = Arc::new(
                        client.with_max_frame_bytes(cfg.host_config.limits.max_frame_bytes),
                    );
                    a2a_clients.insert(name_clone.clone(), Arc::clone(&client));
                    let telemetry = Arc::clone(&cfg.telemetry);
                    a2a_set.spawn(async move {
                        match client.discover().await {
                            Ok(discovery) => {
                                discovery.access.report(
                                    telemetry.as_ref(),
                                    &format!("a2a:{name_clone}"),
                                    &client.redactor(),
                                );
                                Ok(DiscoveredA2aBatch {
                                    client,
                                    skills: discovery.skills,
                                    highest: discovery.highest,
                                })
                            }
                            Err(err_msg) => {
                                // From the structured error, never from the text (ADR 0011).
                                if let Some((_, limit)) = client.limit_hit() {
                                    telemetry.emit(&resource_limit_event(
                                        &format!("a2a:{name_clone}"),
                                        limit,
                                        err_msg.clone(),
                                    ));
                                }
                                Err((name_clone, err_msg))
                            }
                        }
                    });
                }
                Err(e) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "a2a_discovery_skipped",
                    );
                    ev.component = Some(format!("a2a:{name_clone}"));
                    ev.message = Some(e.to_string());
                    cfg.telemetry.emit(&ev);
                }
            }
        }

        let mut remote_batches = Vec::new();
        while let Some(res) = remote_set.join_next().await {
            match res {
                Ok(Ok(batch)) => remote_batches.push(batch),
                Ok(Err((server_name, reason))) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "remote_discovery_skipped",
                    );
                    ev.component = Some(format!("remote:{server_name}"));
                    ev.message = Some(reason);
                    cfg.telemetry.emit(&ev);
                }
                Err(join_err) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "remote_discovery_skipped",
                    );
                    ev.message = Some(format!("remote discovery task error: {join_err}"));
                    cfg.telemetry.emit(&ev);
                }
            }
        }

        let mut legacy_batches = Vec::new();
        while let Some(res) = legacy_set.join_next().await {
            match res {
                Ok(Ok(batch)) => legacy_batches.push(batch),
                Ok(Err((bridge_name, reason))) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "legacy_discovery_skipped",
                    );
                    ev.component = Some(format!("legacy:{bridge_name}"));
                    ev.message = Some(reason);
                    cfg.telemetry.emit(&ev);
                }
                Err(join_err) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "legacy_discovery_skipped",
                    );
                    ev.message = Some(format!("legacy discovery task error: {join_err}"));
                    cfg.telemetry.emit(&ev);
                }
            }
        }

        let mut a2a_batches = Vec::new();
        while let Some(res) = a2a_set.join_next().await {
            match res {
                Ok(Ok(batch)) => a2a_batches.push(batch),
                Ok(Err((server_name, reason))) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "a2a_discovery_skipped",
                    );
                    ev.component = Some(format!("a2a:{server_name}"));
                    ev.message = Some(reason);
                    cfg.telemetry.emit(&ev);
                }
                Err(join_err) => {
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ErrorOccurred,
                        random_hex(16),
                        random_hex(8),
                        "a2a_discovery_skipped",
                    );
                    ev.message = Some(format!("A2A discovery task error: {join_err}"));
                    cfg.telemetry.emit(&ev);
                }
            }
        }

        // Sort deterministically by server name for reproducible catalog ordering.
        remote_batches.sort_by(|a, b| a.client.name().cmp(b.client.name()));
        legacy_batches.sort_by(|a, b| a.client.name().cmp(b.client.name()));
        a2a_batches.sort_by(|a, b| a.client.name().cmp(b.client.name()));
        Self::build_with_external(
            cfg,
            remote_batches,
            legacy_batches,
            a2a_batches,
            a2a_clients,
        )
    }

    fn build_with_external(
        cfg: DispatcherConfig,
        remote_batches: Vec<DiscoveredRemoteBatch>,
        legacy_batches: Vec<DiscoveredLegacyBatch>,
        a2a_batches: Vec<DiscoveredA2aBatch>,
        a2a_clients: BTreeMap<String, Arc<A2aClient>>,
    ) -> Result<Self, DispatcherError> {
        let circuit_breakers = match cfg.guardrails.circuit_breaker {
            Some(cb_cfg) => Some(CircuitBreakerRegistry::new(cb_cfg)?),
            None => None,
        };
        let rate_limiter = match cfg.guardrails.rate_limit {
            Some(rl_cfg) => Some(RateLimiterRegistry::new(rl_cfg)?),
            None => None,
        };

        let installed = cfg.registry.list()?;
        let mut full_catalog: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        let mut all_metadata: Vec<ToolMetadata> = Vec::new();
        let mut installed_manifests: BTreeMap<String, ComponentManifest> = BTreeMap::new();

        for locked in installed {
            // Digest-checked (ADR 0005): a modified manifest never reaches the catalog.
            let manifest = cfg.registry.load_verified_manifest(&locked)?;
            installed_manifests.insert(locked.id.clone(), manifest.clone());

            let risk_class = RiskAssessment::of(&manifest.permissions).class;
            for tool in locked.tools {
                if let Some(existing) = full_catalog.get(&tool.name) {
                    return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                        "tool namespace collision: `{}` is exported by both `{}` and `{}`",
                        tool.name, existing.registered.component_id, locked.id
                    ))));
                }
                let base_limits = manifest.effective_limits(&tool.name);
                let effective_limits = merge_limits(
                    &base_limits,
                    cfg.workspace_config
                        .as_ref()
                        .and_then(|wc| wc.limits.as_ref()),
                );
                all_metadata.push(tool.clone());
                let (source, backend) = match locked.kind {
                    ComponentKind::Tool => (ToolSource::LocalWasm, ToolBackend::LocalWasm),
                    ComponentKind::Agent => (ToolSource::LocalAgent, ToolBackend::LocalAgent),
                };
                full_catalog.insert(
                    tool.name.clone(),
                    CatalogEntry {
                        registered: RegisteredTool {
                            component_id: locked.id.clone(),
                            metadata: tool,
                            effective_limits,
                            source,
                            risk_class: Some(risk_class),
                        },
                        backend,
                    },
                );
            }
        }

        for batch in remote_batches {
            let server_name = batch.client.name().to_owned();
            let comp_id = format!("remote:{server_name}");
            let base_limits = Limits {
                timeout_ms: batch.client.config().call_timeout_ms,
                max_output_bytes: batch.client.config().max_output_bytes,
                ..Limits::default()
            };
            let effective_limits = merge_limits(
                &base_limits,
                cfg.workspace_config
                    .as_ref()
                    .and_then(|wc| wc.limits.as_ref()),
            );

            for discovered in batch.tools {
                let tool = discovered.metadata;
                if let Some(existing) = full_catalog.get(&tool.name) {
                    return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                        "tool namespace collision: `{}` is exported by both `{}` and `{}`",
                        tool.name, existing.registered.component_id, comp_id
                    ))));
                }
                all_metadata.push(tool.clone());
                full_catalog.insert(
                    tool.name.clone(),
                    CatalogEntry {
                        registered: RegisteredTool {
                            component_id: comp_id.clone(),
                            metadata: tool,
                            effective_limits: effective_limits.clone(),
                            source: ToolSource::RemoteMcp {
                                server_name: server_name.clone(),
                                remote_tool_name: discovered.remote_tool_name,
                            },
                            risk_class: None,
                        },
                        backend: ToolBackend::RemoteMcp(Arc::clone(&batch.client)),
                    },
                );
            }
        }

        for batch in legacy_batches {
            let server_name = batch.client.name().to_owned();
            let comp_id = format!("legacy:{server_name}");
            let base_limits = Limits {
                timeout_ms: batch.client.config().call_timeout_ms,
                max_output_bytes: batch.client.config().max_output_bytes,
                ..Limits::default()
            };
            let effective_limits = merge_limits(
                &base_limits,
                cfg.workspace_config
                    .as_ref()
                    .and_then(|wc| wc.limits.as_ref()),
            );

            for discovered in batch.tools {
                let tool = discovered.metadata;
                if let Some(existing) = full_catalog.get(&tool.name) {
                    return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                        "tool namespace collision: `{}` is exported by both `{}` and `{}`",
                        tool.name, existing.registered.component_id, comp_id
                    ))));
                }
                all_metadata.push(tool.clone());
                full_catalog.insert(
                    tool.name.clone(),
                    CatalogEntry {
                        registered: RegisteredTool {
                            component_id: comp_id.clone(),
                            metadata: tool,
                            effective_limits: effective_limits.clone(),
                            source: ToolSource::LegacyStdio {
                                server_name: server_name.clone(),
                                remote_tool_name: discovered.remote_tool_name,
                            },
                            // Host-level process outside the sandbox (ADR 0004).
                            risk_class: Some(RiskClass::L4),
                        },
                        backend: ToolBackend::LegacyStdio(Arc::clone(&batch.client)),
                    },
                );
            }
        }

        // Without a discovery result nothing is known about the agent.
        let mut a2a_levels: HashMap<String, AccessLevel> = a2a_clients
            .keys()
            .map(|name| (name.clone(), AccessLevel::Destructive))
            .collect();
        if !a2a_clients.is_empty() {
            let bridge = Arc::new(A2aBridge::with_limits(a2a_clients, &cfg.host_config.limits));

            for batch in a2a_batches {
                let server_name = batch.client.name().to_owned();
                let comp_id = format!("a2a:{server_name}");
                a2a_levels.insert(server_name.clone(), batch.highest);
                let base_limits = Limits {
                    timeout_ms: batch.client.config().call_timeout_ms,
                    max_output_bytes: batch.client.config().max_output_bytes,
                    ..Limits::default()
                };
                let effective_limits = merge_limits(
                    &base_limits,
                    cfg.workspace_config
                        .as_ref()
                        .and_then(|wc| wc.limits.as_ref()),
                );

                for discovered in batch.skills {
                    let tool = discovered.metadata;
                    if let Some(existing) = full_catalog.get(&tool.name) {
                        return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                            "tool namespace collision: `{}` is exported by both `{}` and `{}`",
                            tool.name, existing.registered.component_id, comp_id
                        ))));
                    }
                    all_metadata.push(tool.clone());
                    full_catalog.insert(
                        tool.name.clone(),
                        CatalogEntry {
                            registered: RegisteredTool {
                                component_id: comp_id.clone(),
                                metadata: tool,
                                effective_limits: effective_limits.clone(),
                                source: ToolSource::RemoteA2a {
                                    server_name: server_name.clone(),
                                    skill_id: discovered.skill_id,
                                },
                                risk_class: None,
                            },
                            backend: ToolBackend::RemoteA2a {
                                client: Arc::clone(&batch.client),
                                bridge: Arc::clone(&bridge),
                            },
                        },
                    );
                }
            }

            let lifecycle_limits = merge_limits(
                &Limits::default(),
                cfg.workspace_config
                    .as_ref()
                    .and_then(|wc| wc.limits.as_ref()),
            );
            for tool in a2a_lifecycle_tool_specs() {
                if let Some(existing) = full_catalog.get(&tool.name) {
                    return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                        "tool namespace collision: `{}` is exported by both `{}` and `a2a:bridge`",
                        tool.name, existing.registered.component_id
                    ))));
                }
                all_metadata.push(tool.clone());
                full_catalog.insert(
                    tool.name.clone(),
                    CatalogEntry {
                        registered: RegisteredTool {
                            component_id: "a2a:bridge".to_owned(),
                            metadata: tool,
                            effective_limits: lifecycle_limits.clone(),
                            source: ToolSource::A2aLifecycle,
                            risk_class: None,
                        },
                        backend: ToolBackend::A2aLifecycle(Arc::clone(&bridge)),
                    },
                );
            }
        }

        if let Some(profile) = &cfg.profile {
            profile.validate_against_catalog(&all_metadata)?;
        }

        let visible_tools: Vec<RegisteredTool> = full_catalog
            .values()
            .filter(|entry| {
                cfg.profile
                    .as_ref()
                    .is_none_or(|p| p.allows_tool(&entry.registered.metadata))
            })
            .map(|entry| entry.registered.clone())
            .collect();

        // Project-local `.wasmcp.toml` may only narrow host-approved behavior (requirements §7.5):
        // any violation aborts construction instead of being ignored or applied.
        if let Some(ws) = &cfg.workspace_config {
            ws.validate_against_manifests(&installed_manifests)?;
        }
        let component_config_specs: HashMap<String, ConfigSpec> = installed_manifests
            .into_iter()
            .map(|(id, m)| (id, m.config))
            .collect();

        let (tools_changed_tx, _) = broadcast::channel(16);
        let limits = cfg.host_config.limits;

        Ok(Self {
            registry: cfg.registry,
            engine: cfg.engine,
            profile: cfg.profile,
            workspace_dir: cfg.workspace_dir,
            workspace_config: cfg.workspace_config,
            component_config_specs,
            host_config: cfg.host_config,
            approval_store: cfg.approval_store,
            telemetry: cfg.telemetry,
            full_catalog,
            a2a_levels,
            visible_tools,
            read_only_mode: AtomicBool::new(cfg.guardrails.read_only_mode),
            shadow_mode: cfg.guardrails.shadow_mode,
            shadow_recorder: Arc::new(ShadowRecorder::with_capacity_limit(
                limits.max_shadow_records,
            )),
            circuit_breakers,
            rate_limiter,
            tools_changed_tx,
        })
    }

    /// Returns all tools permitted under the active Agent Profile and runtime kill-switch state.
    #[must_use]
    pub fn list_tools(&self) -> Vec<RegisteredTool> {
        if self.is_read_only_mode() {
            self.visible_tools
                .iter()
                .filter(|entry| entry.metadata.access_level == AccessLevel::ReadOnly)
                .cloned()
                .collect()
        } else {
            self.visible_tools.clone()
        }
    }

    /// The tool `name`, if `list_tools` would return it; without copying the catalog.
    #[must_use]
    pub fn find_tool(&self, name: &str) -> Option<&RegisteredTool> {
        let read_only = self.is_read_only_mode();
        self.visible_tools.iter().find(|entry| {
            entry.metadata.name == name
                && (!read_only || entry.metadata.access_level == AccessLevel::ReadOnly)
        })
    }

    /// Subscribes to catalog change notifications (used for MCP `notifications/tools/list_changed`).
    #[must_use]
    pub fn subscribe_tools_changed(&self) -> broadcast::Receiver<()> {
        self.tools_changed_tx.subscribe()
    }

    /// Broadcasts a tool catalog change notification to all active MCP subscribers.
    pub fn notify_tools_changed(&self) {
        let _ = self.tools_changed_tx.send(());
    }

    /// Returns the active Agent Profile name, if any.
    #[must_use]
    pub fn active_profile_name(&self) -> Option<&str> {
        self.profile.as_ref().map(|p| p.name.as_str())
    }

    /// Stores owned by the dispatcher that the periodic sweeper must visit (ADR 0011): the A2A
    /// task tracker, if A2A peers are configured.
    #[must_use]
    pub fn sweep_handles(&self) -> Vec<Arc<dyn Sweep>> {
        self.full_catalog
            .values()
            .find_map(|entry| match &entry.backend {
                ToolBackend::A2aLifecycle(bridge) | ToolBackend::RemoteA2a { bridge, .. } => {
                    Some(Arc::clone(bridge.tracker()) as Arc<dyn Sweep>)
                }
                _ => None,
            })
            .into_iter()
            .collect()
    }

    /// Returns the telemetry sink this dispatcher reports to.
    #[must_use]
    pub fn telemetry(&self) -> &Arc<dyn TelemetrySink> {
        &self.telemetry
    }

    /// Returns the host resource limits in effect (`[limits]`, ADR 0011).
    #[must_use]
    pub fn host_limits(&self) -> &HostLimits {
        &self.host_config.limits
    }

    /// Returns a reference to the out-of-band HITL approval store.
    #[must_use]
    pub fn approval_store(&self) -> &Arc<ApprovalStore> {
        &self.approval_store
    }

    /// Enables or disables the global read-only degradation kill switch at runtime,
    /// broadcasting `notifications/tools/list_changed` when the state changes.
    pub fn set_read_only_mode(&self, enabled: bool) {
        let prev = self.read_only_mode.swap(enabled, Ordering::SeqCst);
        if prev != enabled {
            self.notify_tools_changed();
        }
    }

    /// Returns `true` when global read-only kill switch mode is active.
    #[must_use]
    pub fn is_read_only_mode(&self) -> bool {
        self.read_only_mode.load(Ordering::SeqCst)
    }

    /// Returns `true` when tool shadowing mode (`--shadow`) is active.
    #[must_use]
    pub fn is_shadow_mode(&self) -> bool {
        self.shadow_mode
    }

    /// Returns a reference to the in-memory shadow invocation recorder.
    #[must_use]
    pub fn shadow_recorder(&self) -> &Arc<ShadowRecorder> {
        &self.shadow_recorder
    }

    /// Returns the current circuit breaker state for `tool`, if circuit breaking is enabled.
    #[must_use]
    pub fn circuit_state(&self, tool: &str) -> Option<CircuitState> {
        self.circuit_breakers.as_ref().map(|cb| cb.state(tool))
    }

    /// Runs a tool invocation that nobody can cancel; see [`Self::invoke_with_cancel`].
    pub async fn invoke(&self, req: DispatchRequest) -> Result<DispatchOutput, DispatcherError> {
        self.invoke_with_cancel(req, CancellationHandle::new())
            .await
    }

    /// `tool` with the access level that this call to an A2A agent needs, if that is higher than
    /// the level in the catalog; `Err` if the named skill is hidden or unknown.
    fn for_a2a_target(
        &self,
        tool: &RegisteredTool,
        arguments: &Value,
    ) -> Result<Option<RegisteredTool>, String> {
        // Blank means absent, as in `A2aClient::send_message`.
        let argument = |name: &str| {
            let text = arguments.get(name).and_then(Value::as_str);
            text.filter(|text| !text.trim().is_empty())
        };
        let (server, skill) = match &tool.source {
            ToolSource::RemoteA2a { server_name, .. } => (server_name.as_str(), None),
            ToolSource::A2aLifecycle if tool.metadata.name == "a2a_send_message" => {
                // Without a known server, the call fails later and sends nothing.
                match argument("server") {
                    Some(server) => (server, argument("skill")),
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let Some(highest) = self.a2a_levels.get(server).copied() else {
            return Ok(None);
        };

        let mut level = tool.metadata.access_level;
        if let Some(skill) = skill {
            let target = self.full_catalog.values().find(|entry| {
                matches!(
                    &entry.registered.source,
                    ToolSource::RemoteA2a { server_name, skill_id }
                        if server_name == server && skill_id == skill
                )
            });
            let allowed = target
                .map(|entry| &entry.registered.metadata)
                .filter(|skill| self.profile.as_ref().is_none_or(|p| p.allows_tool(skill)))
                .ok_or_else(|| {
                    // The name comes from the caller and ends up in the log.
                    let name: String = skill.chars().take(64).collect();
                    format!("skill {name:?} of A2A agent `{server}` is unknown or not permitted")
                })?;
            level = level.max(allowed.access_level);
        }
        // Free text can reach every skill, and a task may belong to any of them.
        let is_free_text = skill.is_none() && tool.source == ToolSource::A2aLifecycle;
        if is_free_text || argument("task_id").is_some() {
            level = level.max(highest);
        }
        if level == tool.metadata.access_level {
            return Ok(None);
        }
        let mut raised = tool.clone();
        raised.metadata.access_level = level;
        Ok(Some(raised))
    }

    /// Routes a tool invocation through kill switch, profile authorization, rate limiter,
    /// circuit breaker, JSON Schema validation, tool shadowing / HITL escalation,
    /// sandboxed Wasmtime or remote MCP execution, and output-size truncation.
    ///
    /// The caller keeps a clone of `cancel` and decides who may use it: request ids of
    /// different clients are not unique, so the dispatcher does not look calls up by id
    /// (ADR 0016 decision 6).
    pub async fn invoke_with_cancel(
        &self,
        req: DispatchRequest,
        cancel: CancellationHandle,
    ) -> Result<DispatchOutput, DispatcherError> {
        let trace_id = req.trace_id.unwrap_or_else(|| random_hex(16));
        let span_id = random_hex(8);
        let profile_name = self.profile.as_ref().map(|p| p.name.as_str());

        let Some(catalog_entry) = self.full_catalog.get(&req.tool_name) else {
            return Err(DispatcherError::UnknownTool(req.tool_name));
        };
        // The arguments count only for callers that may use the tool at all: a refusal by its own
        // level tells nothing about agents and their skills.
        let metadata = &catalog_entry.registered.metadata;
        let usable = (!self.is_read_only_mode() || metadata.access_level == AccessLevel::ReadOnly)
            && self
                .profile
                .as_ref()
                .is_none_or(|p| p.allows_tool(metadata));
        let target = if usable {
            self.for_a2a_target(&catalog_entry.registered, &req.arguments)
        } else {
            Ok(None)
        };
        let raised;
        let entry = match target {
            Ok(None) => &catalog_entry.registered,
            Ok(Some(tool)) => {
                raised = tool;
                &raised
            }
            Err(reason) => {
                let entry = &catalog_entry.registered;
                let mut ev = TelemetryEvent::new(
                    LogLevel::Warn,
                    EventType::PolicyDeny,
                    &trace_id,
                    &span_id,
                    "denied",
                );
                ev.agent_profile = profile_name.map(ToOwned::to_owned);
                ev.session_id = req.session_id.clone();
                ev.component = Some(entry.component_id.clone());
                ev.tool = Some(entry.metadata.name.clone());
                ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                ev.message = Some(reason.clone());
                self.telemetry.emit(&ev);
                return Err(DispatcherError::Policy(PolicyError::Permission(reason)));
            }
        };

        // 1. Global Kill Switch (read-only graceful degradation).
        if self.is_read_only_mode() && entry.metadata.access_level != AccessLevel::ReadOnly {
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::PolicyDeny,
                &trace_id,
                &span_id,
                "read_only_kill_switch",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
            ev.message = Some("tool blocked by global read-only kill switch".to_owned());
            self.telemetry.emit(&ev);

            return Err(DispatcherError::Policy(PolicyError::Permission(format!(
                "tool `{}` ({}) is blocked while global read-only mode is active",
                entry.metadata.name,
                entry.metadata.access_level.as_str()
            ))));
        }

        // 2. Agent Profile authorization.
        if let Some(profile) = &self.profile
            && !profile.allows_tool(&entry.metadata)
        {
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::PolicyDeny,
                &trace_id,
                &span_id,
                "denied",
            );
            ev.agent_profile = Some(profile.name.clone());
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
            ev.message = Some("tool blocked by active agent profile".to_owned());
            self.telemetry.emit(&ev);

            return Err(DispatcherError::Policy(PolicyError::Permission(format!(
                "tool `{}` is not permitted under profile `{}`",
                entry.metadata.name, profile.name
            ))));
        }

        // 3. Per-tool Rate Limiter.
        if let Some(limiter) = &self.rate_limiter
            && let Err(err) = limiter.try_acquire(&entry.metadata.name)
        {
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::GuardrailTrigger,
                &trace_id,
                &span_id,
                "rate_limited",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
            ev.message = Some(err.to_string());
            self.telemetry.emit(&ev);
            return Err(DispatcherError::Policy(err));
        }

        // 4. Per-tool Circuit Breaker pre-check.
        if let Some(cb) = &self.circuit_breakers
            && let Err(err) = cb.check(&entry.metadata.name)
        {
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::GuardrailTrigger,
                &trace_id,
                &span_id,
                "circuit_open",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
            ev.message = Some(err.to_string());
            self.telemetry.emit(&ev);
            return Err(DispatcherError::Policy(err));
        }

        // 5. Pre-execution JSON Schema validation (rejects zombie parameters by default).
        if let Err(err) = validate_tool_input(&entry.metadata.input_schema, &req.arguments) {
            if let Some(cb) = &self.circuit_breakers {
                cb.cancel_probe(&entry.metadata.name);
            }
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::GuardrailTrigger,
                &trace_id,
                &span_id,
                "validation_failed",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.message = Some(err.to_string());
            self.telemetry.emit(&ev);
            return Err(DispatcherError::Policy(err));
        }

        // 6. Tool Shadowing mode: intercept mutating/destructive invocations as recorded no-ops.
        if self.shadow_mode && entry.metadata.access_level != AccessLevel::ReadOnly {
            if let Some(cb) = &self.circuit_breakers {
                cb.cancel_probe(&entry.metadata.name);
            }
            let canonical_input = canonicalize_json(&req.arguments);
            let outcome = self.shadow_recorder.record(ShadowRecord {
                tool: entry.metadata.name.clone(),
                component_id: entry.component_id.clone(),
                access_level: entry.metadata.access_level,
                canonical_input,
                agent_profile: profile_name.map(ToOwned::to_owned),
                session_id: req.session_id.clone(),
                trace_id: trace_id.clone(),
            });
            if outcome == RecordOutcome::FirstDrop {
                self.telemetry.emit(&resource_limit_event(
                    "shadow_records",
                    self.shadow_recorder.capacity_limit(),
                    "shadow recorder full; dropping the oldest records",
                ));
            }

            let mut ev = TelemetryEvent::new(
                LogLevel::Info,
                EventType::GuardrailTrigger,
                &trace_id,
                &span_id,
                "tool_shadowed",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.session_id = req.session_id.clone();
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
            ev.message = Some("side-effecting tool intercepted in shadow mode".to_owned());
            self.telemetry.emit(&ev);

            let payload = serde_json::json!({
                "shadowed": true,
                "executed": false,
                "tool": entry.metadata.name,
                "component": entry.component_id,
                "access_level": entry.metadata.access_level.as_str(),
                "arguments": req.arguments,
            });
            let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
            let original_bytes = text.len();
            return Ok(DispatchOutput {
                text,
                structured_content: Some(payload),
                truncated: false,
                original_bytes,
                duration_ms: 0,
                fuel_consumed: 0,
            });
        }

        // 7. Dry-run & HITL approval check.
        let effective_dry_run =
            req.dry_run || self.profile.as_ref().is_some_and(|p| p.default_dry_run);
        let needs_approval = match &self.profile {
            Some(p) => p.requires_approval(&entry.metadata),
            None => {
                entry.metadata.requires_approval
                    || entry.metadata.access_level == AccessLevel::Destructive
            }
        };

        // The waiver rests on the host's enforcement, never on the tool's own claim (ADR 0010).
        if needs_approval && !(effective_dry_run && host_enforces_dry_run(entry)) {
            match req.approval_id.as_deref() {
                Some(token) => {
                    if let Err(err) = self.approval_store.verify_and_consume_for_mode(
                        token,
                        &entry.metadata.name,
                        &req.arguments,
                        profile_name,
                        effective_dry_run,
                    ) {
                        if let Some(cb) = &self.circuit_breakers {
                            cb.cancel_probe(&entry.metadata.name);
                        }
                        return Err(DispatcherError::Policy(err));
                    }
                }
                None => {
                    if let Some(cb) = &self.circuit_breakers {
                        cb.cancel_probe(&entry.metadata.name);
                    }
                    // Fails closed: without a CSPRNG nonce no challenge exists and the
                    // call is refused.
                    let challenge = self.approval_store.issue_for_mode(
                        &entry.metadata.name,
                        &req.arguments,
                        profile_name,
                        effective_dry_run,
                        DEFAULT_APPROVAL_TTL,
                        if effective_dry_run {
                            format!(
                                "dry run of tool `{}` ({}) requires out-of-band human approval: the host cannot enforce dry runs for this backend",
                                entry.metadata.name,
                                entry.metadata.access_level.as_str()
                            )
                        } else {
                            format!(
                                "tool `{}` ({}) requires out-of-band human approval",
                                entry.metadata.name,
                                entry.metadata.access_level.as_str()
                            )
                        },
                    )?;
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::ApprovalRequested,
                        &trace_id,
                        &span_id,
                        "approval_required",
                    );
                    ev.agent_profile = profile_name.map(ToOwned::to_owned);
                    ev.session_id = req.session_id.clone();
                    ev.component = Some(entry.component_id.clone());
                    ev.tool = Some(entry.metadata.name.clone());
                    ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                    ev.message = Some(format!("approval_id={}", challenge.approval_id));
                    self.telemetry.emit(&ev);
                    return Err(DispatcherError::Policy(PolicyError::ApprovalRequired(
                        Box::new(challenge),
                    )));
                }
            }
        }

        // 8. Dispatch to Local WASM Component, Remote MCP, Legacy STDIO Bridge, or Remote A2A Bridge.
        // Other servers see `span_id` as the request id: the id of our client is not unique
        // across clients.
        let exec_res: Result<(String, u64, u64), DispatcherError> =
            match (&entry.source, &catalog_entry.backend) {
                (
                    ToolSource::RemoteMcp {
                        remote_tool_name, ..
                    },
                    ToolBackend::RemoteMcp(client),
                ) => {
                    let redactor = client.redactor();
                    let mut invoke_ev = TelemetryEvent::new(
                        LogLevel::Info,
                        EventType::ToolInvoke,
                        &trace_id,
                        &span_id,
                        "started",
                    );
                    invoke_ev.parent_span_id = req.parent_span_id.clone();
                    invoke_ev.correlation_id = req.request_id.clone();
                    invoke_ev.session_id = req.session_id.clone();
                    invoke_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                    invoke_ev.component = Some(entry.component_id.clone());
                    invoke_ev.tool = Some(entry.metadata.name.clone());
                    invoke_ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                    self.telemetry.emit_with_redactor(&invoke_ev, &redactor);

                    let res = client
                        .call_tool(remote_tool_name, &req.arguments, &span_id, &cancel)
                        .await;
                    match &res {
                        Ok(ok) => {
                            let mut done_ev = TelemetryEvent::new(
                                LogLevel::Info,
                                EventType::ToolComplete,
                                &trace_id,
                                &span_id,
                                "ok",
                            );
                            done_ev.parent_span_id = req.parent_span_id.clone();
                            done_ev.correlation_id = req.request_id.clone();
                            done_ev.session_id = req.session_id.clone();
                            done_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            done_ev.component = Some(entry.component_id.clone());
                            done_ev.tool = Some(entry.metadata.name.clone());
                            done_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            done_ev.duration_ms = Some(ok.duration_ms);
                            self.telemetry.emit_with_redactor(&done_ev, &redactor);
                        }
                        Err(err) => {
                            let mut err_ev = TelemetryEvent::new(
                                LogLevel::Error,
                                EventType::ErrorOccurred,
                                &trace_id,
                                &span_id,
                                err.category(),
                            );
                            err_ev.parent_span_id = req.parent_span_id.clone();
                            err_ev.correlation_id = req.request_id.clone();
                            err_ev.session_id = req.session_id.clone();
                            err_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            err_ev.component = Some(entry.component_id.clone());
                            err_ev.tool = Some(entry.metadata.name.clone());
                            err_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            err_ev.message = Some(err.to_string());
                            self.telemetry.emit_with_redactor(&err_ev, &redactor);
                        }
                    }
                    res.map(|ok| (ok.output_json, ok.duration_ms, 0))
                        .map_err(DispatcherError::Runtime)
                }
                (
                    ToolSource::LegacyStdio {
                        remote_tool_name, ..
                    },
                    ToolBackend::LegacyStdio(client),
                ) => {
                    let redactor = client.redactor();
                    let mut invoke_ev = TelemetryEvent::new(
                        LogLevel::Info,
                        EventType::ToolInvoke,
                        &trace_id,
                        &span_id,
                        "started",
                    );
                    invoke_ev.parent_span_id = req.parent_span_id.clone();
                    invoke_ev.correlation_id = req.request_id.clone();
                    invoke_ev.session_id = req.session_id.clone();
                    invoke_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                    invoke_ev.component = Some(entry.component_id.clone());
                    invoke_ev.tool = Some(entry.metadata.name.clone());
                    invoke_ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                    self.telemetry.emit_with_redactor(&invoke_ev, &redactor);

                    let res = client
                        .call_tool(remote_tool_name, &req.arguments, &cancel)
                        .await;
                    match &res {
                        Ok(ok) => {
                            let mut done_ev = TelemetryEvent::new(
                                LogLevel::Info,
                                EventType::ToolComplete,
                                &trace_id,
                                &span_id,
                                "ok",
                            );
                            done_ev.parent_span_id = req.parent_span_id.clone();
                            done_ev.correlation_id = req.request_id.clone();
                            done_ev.session_id = req.session_id.clone();
                            done_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            done_ev.component = Some(entry.component_id.clone());
                            done_ev.tool = Some(entry.metadata.name.clone());
                            done_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            done_ev.duration_ms = Some(ok.duration_ms);
                            self.telemetry.emit_with_redactor(&done_ev, &redactor);
                        }
                        Err(err) => {
                            let mut err_ev = TelemetryEvent::new(
                                LogLevel::Error,
                                EventType::ErrorOccurred,
                                &trace_id,
                                &span_id,
                                err.category(),
                            );
                            err_ev.parent_span_id = req.parent_span_id.clone();
                            err_ev.correlation_id = req.request_id.clone();
                            err_ev.session_id = req.session_id.clone();
                            err_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            err_ev.component = Some(entry.component_id.clone());
                            err_ev.tool = Some(entry.metadata.name.clone());
                            err_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            err_ev.message = Some(err.to_string());
                            self.telemetry.emit_with_redactor(&err_ev, &redactor);
                        }
                    }
                    res.map(|ok| (ok.output_json, ok.duration_ms, 0))
                        .map_err(DispatcherError::Runtime)
                }
                (
                    ToolSource::RemoteA2a { skill_id, .. },
                    ToolBackend::RemoteA2a { client, bridge },
                ) => {
                    let redactor = client.redactor();
                    let mut invoke_ev = TelemetryEvent::new(
                        LogLevel::Info,
                        EventType::ToolInvoke,
                        &trace_id,
                        &span_id,
                        "started",
                    );
                    invoke_ev.parent_span_id = req.parent_span_id.clone();
                    invoke_ev.correlation_id = req.request_id.clone();
                    invoke_ev.session_id = req.session_id.clone();
                    invoke_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                    invoke_ev.component = Some(entry.component_id.clone());
                    invoke_ev.tool = Some(entry.metadata.name.clone());
                    invoke_ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                    self.telemetry.emit_with_redactor(&invoke_ev, &redactor);

                    let message = req
                        .arguments
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let task_id = req.arguments.get("task_id").and_then(Value::as_str);
                    let extra_args = req.arguments.get("arguments");

                    let res = if effective_dry_run {
                        let preview = serde_json::json!({
                            "dry_run": true,
                            "server": client.name(),
                            "skill": skill_id,
                            "task_id": task_id,
                            "message": message,
                            "arguments": extra_args,
                        });
                        Ok(A2aCallResult {
                            output_json: serde_json::to_string(&preview)
                                .unwrap_or_else(|_| "{}".to_owned()),
                            duration_ms: 0,
                        })
                    } else {
                        client
                            .send_message(
                                A2aSendRequest {
                                    skill_id: Some(skill_id),
                                    message,
                                    task_id,
                                    arguments: extra_args,
                                    request_id: &span_id,
                                },
                                &cancel,
                                bridge.tracker(),
                            )
                            .await
                    };

                    match &res {
                        Ok(ok) => {
                            let mut done_ev = TelemetryEvent::new(
                                LogLevel::Info,
                                EventType::ToolComplete,
                                &trace_id,
                                &span_id,
                                "ok",
                            );
                            done_ev.parent_span_id = req.parent_span_id.clone();
                            done_ev.correlation_id = req.request_id.clone();
                            done_ev.session_id = req.session_id.clone();
                            done_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            done_ev.component = Some(entry.component_id.clone());
                            done_ev.tool = Some(entry.metadata.name.clone());
                            done_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            done_ev.duration_ms = Some(ok.duration_ms);
                            self.telemetry.emit_with_redactor(&done_ev, &redactor);
                        }
                        Err(err) => {
                            let mut err_ev = TelemetryEvent::new(
                                LogLevel::Error,
                                EventType::ErrorOccurred,
                                &trace_id,
                                &span_id,
                                "A2AError",
                            );
                            err_ev.parent_span_id = req.parent_span_id.clone();
                            err_ev.correlation_id = req.request_id.clone();
                            err_ev.session_id = req.session_id.clone();
                            err_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            err_ev.component = Some(entry.component_id.clone());
                            err_ev.tool = Some(entry.metadata.name.clone());
                            err_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            err_ev.message = Some(err.message.clone());
                            self.telemetry.emit_with_redactor(&err_ev, &redactor);
                        }
                    }

                    res.map(|ok| (ok.output_json, ok.duration_ms, 0))
                        .map_err(A2aClientError::into_dispatcher_error)
                }
                (ToolSource::A2aLifecycle, ToolBackend::A2aLifecycle(bridge)) => {
                    let target_server = req.arguments.get("server").and_then(Value::as_str);
                    let redactor = bridge.redactor_for(target_server);
                    let mut invoke_ev = TelemetryEvent::new(
                        LogLevel::Info,
                        EventType::ToolInvoke,
                        &trace_id,
                        &span_id,
                        "started",
                    );
                    invoke_ev.parent_span_id = req.parent_span_id.clone();
                    invoke_ev.correlation_id = req.request_id.clone();
                    invoke_ev.session_id = req.session_id.clone();
                    invoke_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                    invoke_ev.component = Some(entry.component_id.clone());
                    invoke_ev.tool = Some(entry.metadata.name.clone());
                    invoke_ev.access_level = Some(entry.metadata.access_level.as_str().to_owned());
                    self.telemetry.emit_with_redactor(&invoke_ev, &redactor);

                    let res = bridge
                        .call_lifecycle_tool(
                            &entry.metadata.name,
                            &req.arguments,
                            effective_dry_run,
                            &span_id,
                            &cancel,
                        )
                        .await;

                    match &res {
                        Ok(ok) => {
                            let mut done_ev = TelemetryEvent::new(
                                LogLevel::Info,
                                EventType::ToolComplete,
                                &trace_id,
                                &span_id,
                                "ok",
                            );
                            done_ev.parent_span_id = req.parent_span_id.clone();
                            done_ev.correlation_id = req.request_id.clone();
                            done_ev.session_id = req.session_id.clone();
                            done_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            done_ev.component = Some(entry.component_id.clone());
                            done_ev.tool = Some(entry.metadata.name.clone());
                            done_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            done_ev.duration_ms = Some(ok.duration_ms);
                            self.telemetry.emit_with_redactor(&done_ev, &redactor);
                        }
                        Err(err) => {
                            let mut err_ev = TelemetryEvent::new(
                                LogLevel::Error,
                                EventType::ErrorOccurred,
                                &trace_id,
                                &span_id,
                                "A2AError",
                            );
                            err_ev.parent_span_id = req.parent_span_id.clone();
                            err_ev.correlation_id = req.request_id.clone();
                            err_ev.session_id = req.session_id.clone();
                            err_ev.agent_profile = profile_name.map(ToOwned::to_owned);
                            err_ev.component = Some(entry.component_id.clone());
                            err_ev.tool = Some(entry.metadata.name.clone());
                            err_ev.access_level =
                                Some(entry.metadata.access_level.as_str().to_owned());
                            err_ev.message = Some(err.message.clone());
                            self.telemetry.emit_with_redactor(&err_ev, &redactor);
                        }
                    }

                    res.map(|ok| (ok.output_json, ok.duration_ms, 0))
                        .map_err(A2aClientError::into_dispatcher_error)
                }
                _ => {
                    // Merge per-component host config (`config.toml` + `.wasmcp.toml`).
                    let mut merged_config = self
                        .host_config
                        .components
                        .get(&entry.component_id)
                        .cloned()
                        .unwrap_or_default();
                    // Only manifest-declared overridable keys are applied (validated at
                    // construction; filtered again here as defense in depth).
                    let (ws_config, sqlite_overrides) = match (
                        self.workspace_config.as_ref(),
                        self.component_config_specs.get(&entry.component_id),
                    ) {
                        (Some(wc), Some(spec)) => (
                            wc.overridable_config(&entry.component_id, spec),
                            wc.sqlite_overrides(&entry.component_id),
                        ),
                        _ => (Vec::new(), Vec::new()),
                    };
                    merged_config.extend(
                        ws_config
                            .into_iter()
                            .map(|(k, v)| (k, SecretString::from(v))),
                    );

                    let input_json = serde_json::to_string(&req.arguments).map_err(|e| {
                        DispatcherError::Runtime(RuntimeError::Serialization(e.to_string()))
                    })?;

                    let exec_req = ExecutionRequest {
                        registry: &self.registry,
                        component_id: entry.component_id.clone(),
                        tool_name: entry.metadata.name.clone(),
                        input_json,
                        context: InvocationContext {
                            trace_id: trace_id.clone(),
                            span_id: span_id.clone(),
                            parent_span_id: req.parent_span_id,
                            correlation_id: req.request_id.clone(),
                            session_id: req.session_id,
                            agent_profile: profile_name.map(ToOwned::to_owned),
                            dry_run: effective_dry_run,
                        },
                        workspace_dir: self.workspace_dir.clone(),
                        host_config: merged_config,
                        cancel,
                        sqlite_overrides,
                    };

                    let runtime_res = match &entry.source {
                        ToolSource::LocalAgent => self.engine.call_agent(exec_req).await,
                        _ => self.engine.call_tool(exec_req).await,
                    };
                    runtime_res
                        .map(|ok| (ok.output_json, ok.duration_ms, ok.fuel_consumed))
                        .map_err(DispatcherError::Runtime)
                }
            };

        // ADR 0011: report oversized peer frames and a full A2A task tracker. Only the clients of
        // remote MCP servers and A2A agents set FRAME_TOO_LARGE themselves; legacy bridges report
        // their own, and a local component may return any code, which is not a measurement.
        match &exec_res {
            Err(DispatcherError::Runtime(RuntimeError::Invocation { code, message, .. }))
                if code == frame::FRAME_TOO_LARGE && host_sets_frame_code(&entry.source) =>
            {
                self.telemetry.emit(&resource_limit_event(
                    &entry.component_id,
                    self.host_config.limits.max_frame_bytes,
                    message.clone(),
                ));
            }
            Err(DispatcherError::Policy(PolicyError::ResourceLimit { store, limit })) => {
                self.telemetry.emit(&resource_limit_event(
                    store,
                    *limit,
                    format!("refused tool `{}`", entry.metadata.name),
                ));
            }
            _ => {}
        }

        // Record execution outcome in per-tool circuit breaker (runtime & transient failures only).
        if let Some(cb) = &self.circuit_breakers {
            match &exec_res {
                Ok(_) => cb.record_success(&entry.metadata.name),
                Err(
                    DispatcherError::Runtime(
                        RuntimeError::Invocation {
                            retryable: false, ..
                        }
                        | RuntimeError::Cancelled(_),
                    )
                    | DispatcherError::A2a {
                        retryable: false, ..
                    },
                ) => {
                    cb.cancel_probe(&entry.metadata.name);
                }
                Err(_) => cb.record_failure(&entry.metadata.name),
            }
        }

        let (output_json, duration_ms, fuel_consumed) = exec_res?;

        // 9. Enforce post-execution `max_output_bytes` truncation guardrail.
        let truncated = truncate_output(&output_json, entry.effective_limits.max_output_bytes);
        if truncated.truncated {
            let mut ev = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::GuardrailTrigger,
                &trace_id,
                &span_id,
                "output_truncated",
            );
            ev.agent_profile = profile_name.map(ToOwned::to_owned);
            ev.component = Some(entry.component_id.clone());
            ev.tool = Some(entry.metadata.name.clone());
            ev.message = Some(format!(
                "truncated output from {} bytes to {} bytes",
                truncated.original_bytes, truncated.returned_bytes
            ));
            self.telemetry.emit(&ev);
        }

        let structured_content = if !truncated.truncated && entry.metadata.output_schema.is_some() {
            serde_json::from_str::<Value>(&truncated.text)
                .ok()
                .filter(Value::is_object)
        } else {
            None
        };

        Ok(DispatchOutput {
            text: truncated.text,
            structured_content,
            truncated: truncated.truncated,
            original_bytes: truncated.original_bytes,
            duration_ms,
            fuel_consumed,
        })
    }
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    let _ = getrandom::fill(&mut buf);
    hex::encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    // guest-frame-limit-event AC-2: FRAME_TOO_LARGE of a local component, a local agent or a Legacy STDIO bridge is not reported after the call
    #[test]
    fn only_remote_clients_set_the_frame_code() {
        let remote_mcp = ToolSource::RemoteMcp {
            server_name: "s".to_owned(),
            remote_tool_name: "t".to_owned(),
        };
        let legacy = ToolSource::LegacyStdio {
            server_name: "s".to_owned(),
            remote_tool_name: "t".to_owned(),
        };
        let a2a = ToolSource::RemoteA2a {
            server_name: "s".to_owned(),
            skill_id: "k".to_owned(),
        };
        assert!(host_sets_frame_code(&remote_mcp));
        assert!(host_sets_frame_code(&a2a));
        assert!(host_sets_frame_code(&ToolSource::A2aLifecycle));
        assert!(!host_sets_frame_code(&ToolSource::LocalWasm));
        assert!(!host_sets_frame_code(&ToolSource::LocalAgent));
        assert!(!host_sets_frame_code(&legacy));
    }
}
