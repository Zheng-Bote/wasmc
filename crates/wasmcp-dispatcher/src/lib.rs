use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use wasmcp_policy::{
    AgentProfile, ApprovalStore, CircuitBreakerConfig, CircuitBreakerRegistry, CircuitState,
    DEFAULT_APPROVAL_TTL, PolicyError, RateLimitConfig, RateLimiterRegistry, ShadowRecord,
    ShadowRecorder, WorkspaceConfig, canonicalize_json, merge_limits, truncate_output,
    validate_tool_input,
};
use wasmcp_runtime::{
    AccessLevel, CancellationHandle, ComponentManifest, ExecutionRequest, InvocationContext,
    Limits, Registry, RuntimeEngine, RuntimeError, ToolMetadata,
};
use wasmcp_telemetry::{EventType, LogLevel, TelemetryEvent, TelemetrySink};

/// Host-managed component configuration & secret file (`~/.wasmcp/config.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostConfigFile {
    #[serde(default)]
    pub components: BTreeMap<String, HashMap<String, String>>,
}

impl HostConfigFile {
    /// Loads `<registry_root>/config.toml` if present, returning an empty map otherwise.
    pub fn load_optional(registry_root: &Path) -> Result<Self, DispatcherError> {
        let path = registry_root.join("config.toml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path).map_err(|e| {
            DispatcherError::Policy(PolicyError::Manifest(format!(
                "failed to read `{}`: {e}",
                path.display()
            )))
        })?;
        toml::from_str(&raw).map_err(|e| {
            DispatcherError::Policy(PolicyError::Manifest(format!(
                "invalid host config.toml: {e}"
            )))
        })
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
}

impl DispatcherError {
    /// Returns the standardized error category name from `docs/requirements.md` §13.2.
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self {
            Self::UnknownTool(_) => "UnknownToolError",
            Self::Policy(e) => e.category(),
            Self::Runtime(e) => e.category(),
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
            other => serde_json::json!({
                "error_category": other.category(),
                "message": other.to_string(),
                "retryable": false,
            }),
        }
    }
}

/// Catalog entry binding a tool's authoritative metadata to its owning component and limits.
#[derive(Debug, Clone)]
pub struct RegisteredTool {
    pub component_id: String,
    pub metadata: ToolMetadata,
    pub effective_limits: Limits,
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
    /// invoking the underlying WASM component.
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

/// Unified Tool Manager and execution pipeline orchestrating Policy → Runtime → Output Cap.
pub struct Dispatcher {
    registry: Registry,
    engine: Arc<RuntimeEngine>,
    profile: Option<AgentProfile>,
    workspace_dir: Option<PathBuf>,
    workspace_config: Option<WorkspaceConfig>,
    host_config: HostConfigFile,
    approval_store: Arc<ApprovalStore>,
    telemetry: Arc<dyn TelemetrySink>,
    full_catalog: BTreeMap<String, RegisteredTool>,
    visible_tools: Vec<RegisteredTool>,
    in_flight: Mutex<HashMap<String, CancellationHandle>>,
    read_only_mode: AtomicBool,
    shadow_mode: bool,
    shadow_recorder: Arc<ShadowRecorder>,
    circuit_breakers: Option<CircuitBreakerRegistry>,
    rate_limiter: Option<RateLimiterRegistry>,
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

impl Dispatcher {
    /// Builds a `Dispatcher` from the local `Registry`, checking namespace collisions and
    /// validating the active `AgentProfile` and guardrail configs against the catalog.
    pub fn new(cfg: DispatcherConfig) -> Result<Self, DispatcherError> {
        let circuit_breakers = match cfg.guardrails.circuit_breaker {
            Some(cb_cfg) => Some(CircuitBreakerRegistry::new(cb_cfg)?),
            None => None,
        };
        let rate_limiter = match cfg.guardrails.rate_limit {
            Some(rl_cfg) => Some(RateLimiterRegistry::new(rl_cfg)?),
            None => None,
        };

        let installed = cfg.registry.list()?;
        let mut full_catalog: BTreeMap<String, RegisteredTool> = BTreeMap::new();
        let mut all_metadata: Vec<ToolMetadata> = Vec::new();

        for locked in installed {
            let manifest_raw = fs::read_to_string(cfg.registry.resolve_path(&locked.manifest_file))
                .map_err(|e| {
                    DispatcherError::Runtime(RuntimeError::Manifest(format!(
                        "failed to read manifest for `{}`: {e}",
                        locked.id
                    )))
                })?;
            let manifest = ComponentManifest::parse_toml(&manifest_raw)?;

            for tool in locked.tools {
                if let Some(existing) = full_catalog.get(&tool.name) {
                    return Err(DispatcherError::Policy(PolicyError::Manifest(format!(
                        "tool namespace collision: `{}` is exported by both `{}` and `{}`",
                        tool.name, existing.component_id, locked.id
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
                full_catalog.insert(
                    tool.name.clone(),
                    RegisteredTool {
                        component_id: locked.id.clone(),
                        metadata: tool,
                        effective_limits,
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
                    .is_none_or(|p| p.allows_tool(&entry.metadata))
            })
            .cloned()
            .collect();

        Ok(Self {
            registry: cfg.registry,
            engine: cfg.engine,
            profile: cfg.profile,
            workspace_dir: cfg.workspace_dir,
            workspace_config: cfg.workspace_config,
            host_config: cfg.host_config,
            approval_store: cfg.approval_store,
            telemetry: cfg.telemetry,
            full_catalog,
            visible_tools,
            in_flight: Mutex::new(HashMap::new()),
            read_only_mode: AtomicBool::new(cfg.guardrails.read_only_mode),
            shadow_mode: cfg.guardrails.shadow_mode,
            shadow_recorder: Arc::new(ShadowRecorder::new()),
            circuit_breakers,
            rate_limiter,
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

    /// Returns the active Agent Profile name, if any.
    #[must_use]
    pub fn active_profile_name(&self) -> Option<&str> {
        self.profile.as_ref().map(|p| p.name.as_str())
    }

    /// Returns a reference to the out-of-band HITL approval store.
    #[must_use]
    pub fn approval_store(&self) -> &Arc<ApprovalStore> {
        &self.approval_store
    }

    /// Enables or disables the global read-only degradation kill switch at runtime.
    pub fn set_read_only_mode(&self, enabled: bool) {
        self.read_only_mode.store(enabled, Ordering::SeqCst);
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

    /// Cancels an in-flight tool invocation by its request ID (e.g., MCP `notifications/cancelled`).
    pub fn cancel_request(&self, request_id: &str) -> bool {
        if let Ok(guard) = self.in_flight.lock()
            && let Some(handle) = guard.get(request_id)
        {
            handle.cancel();
            return true;
        }
        false
    }

    /// Routes a tool invocation through kill switch, profile authorization, rate limiter,
    /// circuit breaker, JSON Schema validation, tool shadowing / HITL escalation,
    /// sandboxed Wasmtime execution, and output-size truncation.
    pub async fn invoke(&self, req: DispatchRequest) -> Result<DispatchOutput, DispatcherError> {
        let trace_id = req.trace_id.unwrap_or_else(|| random_hex(16));
        let span_id = random_hex(8);
        let profile_name = self.profile.as_ref().map(|p| p.name.as_str());

        let Some(entry) = self.full_catalog.get(&req.tool_name) else {
            return Err(DispatcherError::UnknownTool(req.tool_name));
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
            self.shadow_recorder.record(ShadowRecord {
                tool: entry.metadata.name.clone(),
                component_id: entry.component_id.clone(),
                access_level: entry.metadata.access_level,
                canonical_input,
                agent_profile: profile_name.map(ToOwned::to_owned),
                session_id: req.session_id.clone(),
                trace_id: trace_id.clone(),
            });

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

        if needs_approval && !(effective_dry_run && entry.metadata.supports_dry_run) {
            match req.approval_id.as_deref() {
                Some(token) => {
                    if let Err(err) = self.approval_store.verify_and_consume(
                        token,
                        &entry.metadata.name,
                        &req.arguments,
                        profile_name,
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
                    let challenge = self.approval_store.issue(
                        &entry.metadata.name,
                        &req.arguments,
                        profile_name,
                        DEFAULT_APPROVAL_TTL,
                        format!(
                            "tool `{}` ({}) requires out-of-band human approval",
                            entry.metadata.name,
                            entry.metadata.access_level.as_str()
                        ),
                    );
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

        // 8. Register cancellation handle for in-flight request.
        let cancel = CancellationHandle::new();
        if let Some(req_id) = &req.request_id
            && let Ok(mut guard) = self.in_flight.lock()
        {
            guard.insert(req_id.clone(), cancel.clone());
        }

        // 9. Merge per-component host config (`config.toml` + `.wasmcp.toml`).
        let mut merged_config = self
            .host_config
            .components
            .get(&entry.component_id)
            .cloned()
            .unwrap_or_default();
        if let Some(ws_comp) = self
            .workspace_config
            .as_ref()
            .and_then(|wc| wc.components.get(&entry.component_id))
        {
            for (k, v) in &ws_comp.config {
                merged_config.insert(k.clone(), v.clone());
            }
        }

        let input_json = serde_json::to_string(&req.arguments)
            .map_err(|e| DispatcherError::Runtime(RuntimeError::Serialization(e.to_string())))?;

        let exec_res = self
            .engine
            .call_tool(ExecutionRequest {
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
            })
            .await;

        if let Some(req_id) = &req.request_id
            && let Ok(mut guard) = self.in_flight.lock()
        {
            guard.remove(req_id);
        }

        // Record execution outcome in per-tool circuit breaker (runtime & transient failures only).
        if let Some(cb) = &self.circuit_breakers {
            match &exec_res {
                Ok(_) => cb.record_success(&entry.metadata.name),
                Err(
                    RuntimeError::Invocation {
                        retryable: false, ..
                    }
                    | RuntimeError::Cancelled(_),
                ) => {
                    cb.cancel_probe(&entry.metadata.name);
                }
                Err(_) => cb.record_failure(&entry.metadata.name),
            }
        }

        let result = exec_res?;

        // 10. Enforce post-execution `max_output_bytes` truncation guardrail.
        let truncated =
            truncate_output(&result.output_json, entry.effective_limits.max_output_bytes);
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
            duration_ms: result.duration_ms,
            fuel_consumed: result.fuel_consumed,
        })
    }
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    let _ = getrandom::fill(&mut buf);
    hex::encode(buf)
}
