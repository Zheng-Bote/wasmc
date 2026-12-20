mod approvals;
mod secrets;

use std::env;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Weak};
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::{
    A2aGateway, A2aGatewayConfig, AdminConfig, AdminServer, Exposure, ListenerKind, McpServer,
    StreamableHttpConfig, StreamableHttpServer, check_exposure, spawn_sweeper,
};
use wasmcp_policy::{
    AgentProfile, ApprovalStore, ProfileBundle, SessionStore, Sweep, TopologyManifest,
    WorkspaceConfig,
};
use wasmcp_runtime::{
    AccessLevel, ComponentManifest, EngineConfig, PoolingConfig, Registry, RiskAssessment,
    RiskClass, RuntimeEngine, SigningKeyPair, TrustedKeyStore, canonical_manifest_sha256,
    canonical_manifest_sha256_of_value, compute_sha256_hex, printable,
};
use wasmcp_telemetry::{
    EventType, LogLevel, Redactor, SecretString, StderrSink, TelemetryEvent, TelemetrySink,
};

#[derive(Debug, Parser)]
#[command(
    name = "wasmcp",
    version,
    about = "WebAssembly Component MCP Runtime (WASI Preview 2 + Wasmtime)"
)]
struct Cli {
    /// Override the component registry directory (defaults to $WASMCP_HOME or ~/.wasmcp).
    #[arg(long, global = true, env = "WASMCP_HOME")]
    registry: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

/// MCP server transport selection (`stdio` default, `http` for Streamable HTTP).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum TransportMode {
    Stdio,
    Http,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the MCP JSON-RPC 2.0 server (STDIO default or Streamable HTTP).
    Serve {
        /// Active Agent Profile name (resolved from <registry>/profiles/*.toml).
        #[arg(long)]
        profile: Option<String>,
        /// Workspace root bound to `$WORKSPACE` capabilities and `.wasmcp.toml`.
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Transport protocol (`stdio` or `http`).
        #[arg(long, value_enum, default_value_t = TransportMode::Stdio)]
        transport: TransportMode,
        /// Host IP address to bind when `--transport http` is selected.
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// TCP port to bind when `--transport http` is selected.
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Enable global read-only kill switch (blocks mutating and destructive tools).
        #[arg(long)]
        read_only_mode: bool,
        /// Enable tool shadowing mode (intercepts mutating/destructive tools as recorded no-ops).
        #[arg(long)]
        shadow: bool,
        /// Enable Wasmtime Instance Pooling allocator (preserves fresh-Store isolation).
        #[arg(long)]
        pooling: bool,
        /// Maximum concurrent pooled component instances (implies `--pooling`).
        #[arg(long)]
        pool_size: Option<u32>,
        /// Explicit MCP session identifier propagated to tool invocations (STDIO transport).
        #[arg(long)]
        session_id: Option<String>,
        /// Optional TCP port enabling the native A2A Protocol Gateway (`/.well-known/agent-card.json` + JSON-RPC 2.0 / SSE).
        #[arg(long)]
        a2a_port: Option<u16>,
        /// Host IP address to bind when `--a2a-port` is enabled.
        #[arg(long, default_value = "127.0.0.1")]
        a2a_host: String,
        /// Agent name advertised in the A2A Agent Card.
        #[arg(long, default_value = "wasmcp")]
        agent_name: String,
        /// Agent description advertised in the A2A Agent Card.
        #[arg(long, default_value = "wasmcp multi-agent WebAssembly runtime")]
        agent_description: String,
        /// Optional Bearer token required for A2A `POST /` requests.
        #[arg(long, env = "WASMCP_A2A_BEARER_TOKEN")]
        a2a_bearer_token: Option<String>,
        /// Optional isolated TCP port enabling the Admin & Session API (`POST/GET/DELETE /sessions`).
        #[arg(long)]
        admin_port: Option<u16>,
        /// Host IP address to bind when `--admin-port` is enabled (defaults to localhost).
        #[arg(long, default_value = "127.0.0.1")]
        admin_host: String,
        /// Mandatory Bearer API key protecting Admin API endpoints when `--admin-port` is enabled.
        #[arg(long, env = "WASMCP_ADMIN_BEARER_TOKEN")]
        admin_bearer_token: Option<String>,
        /// Require valid short-TTL scoped `session_token`s on HTTP MCP & A2A endpoints. On a
        /// non-loopback address it satisfies the exposure check for MCP HTTP only; the A2A
        /// gateway on a non-loopback `--a2a-host` still needs `--a2a-bearer-token`.
        #[arg(long)]
        require_session_token: bool,
        /// Static Bearer token required on every MCP Streamable HTTP request (`--transport http`).
        #[arg(long, env = "WASMCP_MCP_BEARER_TOKEN")]
        mcp_bearer_token: Option<String>,
        /// Allow MCP HTTP / A2A listeners on non-loopback addresses without client
        /// authentication (isolated test networks only; emits a WARN telemetry event).
        #[arg(long)]
        insecure_bind: bool,
    },
    /// Invoke a tool directly through policy, schema validation, and sandboxed runtime.
    Call {
        /// Tool name to invoke.
        tool: String,
        /// JSON arguments payload for the tool.
        #[arg(long, default_value = "{}")]
        input: String,
        /// Active Agent Profile name.
        #[arg(long)]
        profile: Option<String>,
        /// Workspace root directory.
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Request dry-run preview mode for mutating tools.
        #[arg(long)]
        dry_run: bool,
        /// Enable global read-only kill switch (blocks mutating and destructive tools).
        #[arg(long)]
        read_only_mode: bool,
        /// Enable tool shadowing mode (intercepts mutating/destructive tools as recorded no-ops).
        #[arg(long)]
        shadow: bool,
        /// Enable Wasmtime Instance Pooling allocator (preserves fresh-Store isolation).
        #[arg(long)]
        pooling: bool,
        /// Maximum concurrent pooled component instances (implies `--pooling`).
        #[arg(long)]
        pool_size: Option<u32>,
        /// Explicit session identifier propagated into InvocationContext.
        #[arg(long)]
        session_id: Option<String>,
    },
    /// Validate, SHA-256 pin, AOT-cache, and install a WASM component.
    Install {
        /// Path to the compiled `.wasm` component binary.
        component: PathBuf,
        /// Path to the component capability manifest (`*.toml`). Defaults to `<component_stem>.toml`.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Additional explicit `host:port` (or loopback `host:*`) outbound allowlist entries for self-hosted/cloud connectors (repeatable).
        #[arg(long = "allow-outbound", value_name = "HOST:PORT")]
        allow_outbound: Vec<String>,
        /// Override database access mode for a declared SQLite or PostgreSQL alias (`<alias>=read_only` or `<alias>=read_write`, repeatable).
        #[arg(long = "db-mode", value_name = "ALIAS=MODE")]
        db_mode: Vec<String>,
    },
    /// Remove an installed component from the registry.
    Remove {
        /// Component ID to remove.
        component_id: String,
    },
    /// List installed components and tools (filtered by active profile if specified).
    List {
        /// Optional Agent Profile filter.
        #[arg(long)]
        profile: Option<String>,
        /// Optional workspace directory (to honor `.wasmcp.toml` default_profile).
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Inspect an installed component's digest, capabilities, limits, and tools.
    Info {
        /// Component ID to inspect.
        component_id: String,
    },
    /// Validate a component manifest, profile bundle, or `.wasmcp.toml` file.
    Validate {
        /// Path to the TOML manifest, profile bundle, or `.wasmcp.toml`.
        path: PathBuf,
    },
    /// Verify Wasmtime engine, SHA-256 registry integrity, profiles, and required host config keys.
    Doctor {
        /// Optional workspace directory to include `.wasmcp.toml` checks.
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Verify Wasmtime Instance Pooling allocator initialization.
        #[arg(long)]
        pooling: bool,
        /// Maximum concurrent pooled component instances (implies `--pooling`).
        #[arg(long)]
        pool_size: Option<u32>,
    },
    /// List, confirm or reject pending HITL approvals of running `wasmcp serve` processes
    /// over the local user-private approval channel (Unix only; ADR 0008).
    Approvals {
        #[command(subcommand)]
        command: approvals::ApprovalsCommand,
    },
    /// Manage the encrypted secret store used by `secret:<name>` in `config.toml` (ADR 0007).
    Secrets {
        #[command(subcommand)]
        command: secrets::SecretsCommand,
    },
    /// Generate a fresh Ed25519 signing keypair (`signing.key` with 0600 perms + `signing.pub`).
    Keygen {
        /// Output directory where `signing.key` and `signing.pub` will be written.
        #[arg(long, default_value = ".")]
        out: PathBuf,
    },
    /// Sign a compiled `.wasm` component and its manifest with an Ed25519 private key over
    /// `"wasmcp-v2:<id>:<version>:<sha256>:<manifest_sha256>"` (canonical manifest, ADR 0005).
    /// `--in-place` rewrites the manifest in normalized form (comments and unknown fields are
    /// dropped) and signs exactly what it writes.
    Sign {
        /// Path to the compiled `.wasm` component binary.
        component: PathBuf,
        /// Path to the component capability manifest (`*.toml`). Defaults to `<component_stem>.toml`.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Path to the 64-char hex Ed25519 private key file (`signing.key`).
        #[arg(long)]
        key: PathBuf,
        /// Update `sha256`, `signer_public_key`, and `signature` fields directly in `manifest.toml`.
        #[arg(long)]
        in_place: bool,
    },
}

fn default_registry_path(override_path: Option<PathBuf>) -> PathBuf {
    if let Some(p) = override_path {
        return p;
    }
    if let Ok(home) = env::var("HOME") {
        return PathBuf::from(home).join(".wasmcp");
    }
    PathBuf::from(".wasmcp")
}

fn build_engine_config(pooling: bool, pool_size: Option<u32>) -> EngineConfig {
    if pooling || pool_size.is_some() {
        let mut cfg = PoolingConfig::default();
        if let Some(slots) = pool_size {
            cfg.max_concurrent_instances = slots;
        }
        EngineConfig { pooling: Some(cfg) }
    } else {
        EngineConfig::default()
    }
}

/// Host-side services and configuration a dispatcher is built with.
struct HostServices {
    approval_store: Arc<ApprovalStore>,
    telemetry: Arc<dyn TelemetrySink>,
    host_config: HostConfigFile,
}

async fn build_dispatcher(
    registry_root: &Path,
    profile_arg: Option<&str>,
    workspace_dir: Option<&Path>,
    guardrails: GuardrailConfig,
    engine_cfg: EngineConfig,
    host: HostServices,
) -> Result<Dispatcher, String> {
    let HostServices {
        approval_store,
        telemetry,
        host_config,
    } = host;
    let registry = Registry::open(registry_root).map_err(|e| e.to_string())?;
    let engine = Arc::new(
        RuntimeEngine::with_config(engine_cfg, Arc::clone(&telemetry))
            .map_err(|e| e.to_string())?
            .with_programs(host_config.program_host().map_err(|e| e.to_string())?),
    );

    let workspace_config = match workspace_dir {
        Some(dir) => WorkspaceConfig::discover(dir).map_err(|e| e.to_string())?,
        None => None,
    };

    let effective_profile_name = resolve_profile_name(
        profile_arg,
        host_config.default_profile.as_deref(),
        workspace_config
            .as_ref()
            .and_then(|wc| wc.default_profile.as_deref()),
    );

    let profile: Option<AgentProfile> = match effective_profile_name {
        Some(name) => {
            let profiles = ProfileBundle::load_from_dir(&registry_root.join("profiles"))
                .map_err(|e| e.to_string())?;
            let found = profiles
                .get(&name)
                .cloned()
                .ok_or_else(|| format!("agent profile `{name}` not found in registry profiles"))?;
            Some(found)
        }
        None => None,
    };

    Dispatcher::new_async(DispatcherConfig {
        registry,
        engine,
        profile,
        workspace_dir: workspace_dir.map(Path::to_path_buf),
        workspace_config,
        host_config,
        approval_store,
        guardrails,
        telemetry,
    })
    .await
    .map_err(|e| e.to_string())
}

/// Agent Profile precedence (requirements §7.5 rule 6, ADR 0006): `--profile` → host
/// `default_profile` → workspace `default_profile` → none. Every name is later resolved only
/// among host profiles in `<registry>/profiles`.
fn resolve_profile_name(
    cli: Option<&str>,
    host_default: Option<&str>,
    workspace_default: Option<&str>,
) -> Option<String> {
    cli.or(host_default)
        .or(workspace_default)
        .map(ToOwned::to_owned)
}

/// Returns a `stderr` sink that redacts every resolved secret in all events, or `current` if
/// there is none.
fn redacting_sink(
    current: Arc<dyn TelemetrySink>,
    resolved: Vec<SecretString>,
) -> Arc<dyn TelemetrySink> {
    if resolved.is_empty() {
        return current;
    }
    Arc::new(StderrSink::with_redactor(Redactor::with_secrets(resolved)))
}

/// Treats empty or whitespace-only tokens as unset.
fn non_empty(token: Option<String>) -> Option<String> {
    token.filter(|t| !t.trim().is_empty())
}

/// One `WARN` `security.insecure_bind` event per listener started via `--insecure-bind`.
fn emit_insecure_bind(telemetry: &dyn TelemetrySink, kind: ListenerKind, addr: SocketAddr) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let digest = wasmcp_runtime::compute_sha256_hex(format!("{kind}|{addr}|{nanos}").as_bytes());
    let mut event = TelemetryEvent::new(
        LogLevel::Warn,
        EventType::SecurityInsecureBind,
        digest.get(..32).unwrap_or(&digest),
        digest.get(32..48).unwrap_or(&digest),
        "insecure_bind",
    );
    event.message = Some(format!(
        "{kind} listener on non-loopback address {addr} without client authentication (--insecure-bind); use only on isolated test networks"
    ));
    telemetry.emit(&event);
}

/// Describes the highest access level among `levels` for the no-profile notices.
fn highest_access_level(levels: impl Iterator<Item = AccessLevel>) -> &'static str {
    levels.max().map_or("none", AccessLevel::as_str)
}

/// One `INFO` `policy.no_profile` event when `serve` starts without an active Agent Profile
/// (ADR 0006 decision 2). Covers every reachable tool, including bridged and remote ones.
fn emit_no_profile(telemetry: &dyn TelemetrySink, dispatcher: &Dispatcher) {
    if dispatcher.active_profile_name().is_some() {
        return;
    }
    let tools = dispatcher.list_tools();
    let highest = highest_access_level(tools.iter().map(|t| t.metadata.access_level));
    let digest = wasmcp_runtime::compute_sha256_hex(
        format!("no_profile|{:?}", std::time::SystemTime::now()).as_bytes(),
    );
    let mut event = TelemetryEvent::new(
        LogLevel::Info,
        EventType::PolicyNoProfile,
        digest.get(..32).unwrap_or(&digest),
        digest.get(32..48).unwrap_or(&digest),
        "no_profile",
    );
    event.message = Some(format!(
        "no agent profile active: {} tools exposed, highest reachable access level: {highest}; destructive and requires_approval tools still need approval",
        tools.len()
    ));
    telemetry.emit(&event);
}

/// The `wasmcp doctor` line on the profile that applies without `--profile` (ADR 0006
/// decision 2). A default profile that does not exist is an error, as in `serve`.
fn default_profile_report(
    host_default: Option<&str>,
    workspace_default: Option<&str>,
    profiles: &std::collections::BTreeMap<String, AgentProfile>,
    highest: &str,
) -> Result<String, String> {
    let Some(name) = resolve_profile_name(None, host_default, workspace_default) else {
        return Ok(format!(
            "no profile active (all installed tools are exposed, highest access level: {highest}; set `default_profile` in config.toml or use --profile)"
        ));
    };
    if !profiles.contains_key(&name) {
        return Err(format!(
            "agent profile `{name}` not found in registry profiles"
        ));
    }
    let source = if host_default.is_some() {
        "config.toml"
    } else {
        ".wasmcp.toml"
    };
    Ok(format!("`{name}` active by default (from {source})"))
}

/// Describes the programs a component may start (ADR 0014 decision 7).
fn program_lines(
    component_id: &str,
    manifest: &wasmcp_runtime::ComponentManifest,
    registry_root: &Path,
) -> Vec<String> {
    if manifest.permissions.process.programs.is_empty() {
        return Vec::new();
    }
    let config = HostConfigFile::load_optional(registry_root);
    let mut lines = Vec::new();
    for program in &manifest.permissions.process.programs {
        let name = &program.name;
        let state = match config.as_ref().map(|c| c.programs.get(name)) {
            Err(e) => format!("state unknown: {}", printable(&e.to_string())),
            Ok(Some(p)) if p.components.iter().any(|c| c == component_id) => {
                format!("runs {}", printable(&p.path.display().to_string()))
            }
            _ => format!(
                "not enabled; add `{component_id}` to [programs.{name}] in config.toml to allow it"
            ),
        };
        lines.push(format!("program:   {name} ({state})"));
        for (operation, spec) in &program.operations {
            // As a JSON list, so one argument cannot look like several.
            let args = serde_json::json!(spec.args).to_string();
            let stdin = spec
                .stdin
                .as_ref()
                .map_or_else(String::new, |p| format!(" stdin={{{p}}}"));
            lines.push(format!("  - {operation}: {}{stdin}", printable(&args)));
        }
    }
    lines
}

/// The `programs:` line of `doctor`. Fails if a configured program cannot be started.
fn programs_report(
    config: &HostConfigFile,
    manifests: &std::collections::BTreeMap<String, wasmcp_runtime::ComponentManifest>,
) -> Result<String, String> {
    let mut parts = Vec::new();
    for (name, program) in &config.programs {
        let target = program
            .check_executable()
            .map_err(|e| format!("program `{name}` check failed: {e}"))?;
        parts.push(format!(
            "{name} = {} for {}",
            printable(&target.display().to_string()),
            printable(&program.components.join(", "))
        ));
    }
    for (id, manifest) in manifests {
        for program in &manifest.permissions.process.programs {
            let enabled = config
                .programs
                .get(&program.name)
                .is_some_and(|p| p.components.contains(id));
            if !enabled {
                parts.push(format!("{} not enabled for {id}", program.name));
            }
        }
    }
    Ok(if parts.is_empty() {
        "ok (none configured)".to_owned()
    } else {
        format!("ok ({})", parts.join("; "))
    })
}

/// Warns at `serve` startup when the registry is more permissive than the verify-on-load trust
/// model assumes (ADR 0005 decision 3). Existing roots are never changed silently.
fn emit_registry_permission_warnings(telemetry: &dyn TelemetrySink, registry_root: &Path) {
    let Ok(registry) = Registry::open(registry_root) else {
        return;
    };
    for problem in registry.permission_problems() {
        let digest = wasmcp_runtime::compute_sha256_hex(
            format!("{problem}|{:?}", std::time::SystemTime::now()).as_bytes(),
        );
        let mut event = TelemetryEvent::new(
            LogLevel::Warn,
            EventType::SecurityRegistryPermissions,
            digest.get(..32).unwrap_or(&digest),
            digest.get(32..48).unwrap_or(&digest),
            "registry_permissions",
        );
        event.message = Some(problem);
        telemetry.emit(&event);
    }
}

async fn run_cli(cli: Cli) -> Result<(), String> {
    let registry_root = default_registry_path(cli.registry);
    let telemetry: Arc<dyn TelemetrySink> = Arc::new(StderrSink::new());

    match cli.command {
        Commands::Serve {
            profile,
            workspace,
            transport,
            host,
            port,
            read_only_mode,
            shadow,
            pooling,
            pool_size,
            session_id,
            a2a_port,
            a2a_host,
            agent_name,
            agent_description,
            a2a_bearer_token,
            admin_port,
            admin_host,
            admin_bearer_token,
            require_session_token,
            mcp_bearer_token,
            insecure_bind,
        } => {
            let mcp_bearer_token = non_empty(mcp_bearer_token);
            let a2a_bearer_token = non_empty(a2a_bearer_token);
            let admin_bearer_token = non_empty(admin_bearer_token);
            if admin_port.is_some() && admin_bearer_token.is_none() {
                return Err(
                    "--admin-port requires --admin-bearer-token (or WASMCP_ADMIN_BEARER_TOKEN)"
                        .to_owned(),
                );
            }
            // Fail closed before anything starts (ADR 0003): no dispatcher, bridge or socket
            // exists yet when an exposure is refused.
            let mut planned: Vec<(ListenerKind, SocketAddr, bool)> = Vec::new();
            if matches!(transport, TransportMode::Http) {
                let ip: IpAddr = host
                    .parse()
                    .map_err(|e| format!("invalid --host IP address `{host}`: {e}"))?;
                planned.push((
                    ListenerKind::McpHttp,
                    SocketAddr::new(ip, port),
                    mcp_bearer_token.is_some() || require_session_token,
                ));
            }
            if let Some(p) = a2a_port {
                let ip: IpAddr = a2a_host
                    .parse()
                    .map_err(|e| format!("invalid --a2a-host IP address `{a2a_host}`: {e}"))?;
                planned.push((
                    ListenerKind::A2a,
                    SocketAddr::new(ip, p),
                    a2a_bearer_token.is_some(),
                ));
            }
            if let Some(p) = admin_port {
                let ip: IpAddr = admin_host
                    .parse()
                    .map_err(|e| format!("invalid --admin-host IP address `{admin_host}`: {e}"))?;
                planned.push((
                    ListenerKind::Admin,
                    SocketAddr::new(ip, p),
                    admin_bearer_token.is_some(),
                ));
            }
            for (kind, addr, authenticated) in planned {
                if check_exposure(kind, addr, authenticated, insecure_bind)?
                    == Exposure::InsecureOverride
                {
                    emit_insecure_bind(telemetry.as_ref(), kind, addr);
                }
            }
            emit_registry_permission_warnings(telemetry.as_ref(), &registry_root);
            TrustedKeyStore::load_optional(&registry_root).map_err(|e| e.to_string())?;

            let guardrails = GuardrailConfig {
                read_only_mode,
                shadow_mode: shadow,
                ..GuardrailConfig::default()
            };
            let engine_cfg = build_engine_config(pooling, pool_size);
            let (host_config, resolved) = secrets::load_host_config(&registry_root)?;
            let telemetry = redacting_sink(telemetry, resolved);
            let limits = host_config.limits;
            let approval_store = Arc::new(
                ApprovalStore::with_telemetry(Arc::clone(&telemetry))
                    .with_limits(limits.max_pending_approvals),
            );
            let session_store =
                Arc::new(SessionStore::new().with_limits(limits.max_scoped_sessions));
            let dispatcher = Arc::new(
                build_dispatcher(
                    &registry_root,
                    profile.as_deref(),
                    workspace.as_deref(),
                    guardrails,
                    engine_cfg,
                    HostServices {
                        approval_store: Arc::clone(&approval_store),
                        telemetry: Arc::clone(&telemetry),
                        host_config,
                    },
                )
                .await?,
            );
            emit_no_profile(telemetry.as_ref(), &dispatcher);
            // Stores visited by the periodic sweeper (ADR 0011 decision 3).
            let mut sweep_targets: Vec<Weak<dyn Sweep>> = Vec::new();
            let approvals_dyn: Arc<dyn Sweep> = approval_store.clone();
            sweep_targets.push(Arc::downgrade(&approvals_dyn));
            let sessions_dyn: Arc<dyn Sweep> = session_store.clone();
            sweep_targets.push(Arc::downgrade(&sessions_dyn));
            for handle in dispatcher.sweep_handles() {
                sweep_targets.push(Arc::downgrade(&handle));
            }
            let sweep_interval = Duration::from_secs(limits.sweep_interval_secs);

            // Local out-of-band approval channel (ADR 0008, ADR 0009). Failing to create it
            // never stops the server: approvals then expire unless decided via the Admin API.
            #[cfg(unix)]
            let approval_channel = match wasmcp_mcp::ApprovalIpcServer::bind(
                &registry_root,
                Arc::clone(&approval_store),
                Some(Arc::clone(&telemetry)),
            ) {
                Ok(server) => {
                    eprintln!(
                        "wasmcp: approval channel on {} (wasmcp approvals list|confirm|reject)",
                        server.path().display()
                    );
                    Some(server)
                }
                Err(reason) => {
                    wasmcp_mcp::approval_ipc::report_unavailable(&telemetry, &reason);
                    None
                }
            };
            #[cfg(not(unix))]
            let approval_channel: Option<()> = None;
            let approval_fut = async move {
                match approval_channel {
                    #[cfg(unix)]
                    Some(server) => server.serve().await,
                    #[cfg(not(unix))]
                    Some(()) => Ok(()),
                    None => std::future::pending::<Result<(), String>>().await,
                }
            };

            let enforced_sessions = if require_session_token {
                Some(Arc::clone(&session_store))
            } else {
                None
            };

            let admin_listener = match admin_port {
                Some(p) => {
                    let bearer = admin_bearer_token.ok_or_else(|| {
                        "--admin-port requires --admin-bearer-token (or WASMCP_ADMIN_BEARER_TOKEN)"
                            .to_owned()
                    })?;
                    let ip: IpAddr = admin_host.parse().map_err(|e| {
                        format!("invalid --admin-host IP address `{admin_host}`: {e}")
                    })?;
                    let addr = SocketAddr::new(ip, p);
                    let listener = tokio::net::TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("failed to bind Admin API `{addr}`: {e}"))?;
                    let bound = listener.local_addr().unwrap_or(addr);
                    eprintln!("wasmcp: Admin API listening on http://{bound}/sessions");
                    let admin = AdminServer::new(
                        AdminConfig {
                            bearer_token: bearer,
                            allowed_origins: Vec::new(),
                        },
                        Arc::clone(&session_store),
                        Arc::clone(&approval_store),
                    )?
                    .with_telemetry(Arc::clone(&telemetry));
                    Some((admin, listener))
                }
                None => None,
            };

            let a2a_listener = match a2a_port {
                Some(p) => {
                    let ip: IpAddr = a2a_host
                        .parse()
                        .map_err(|e| format!("invalid --a2a-host IP address `{a2a_host}`: {e}"))?;
                    let addr = SocketAddr::new(ip, p);
                    let listener = tokio::net::TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("failed to bind A2A `{addr}`: {e}"))?;
                    let bound = listener.local_addr().unwrap_or(addr);
                    eprintln!(
                        "wasmcp: A2A Gateway listening on http://{bound}/.well-known/agent-card.json"
                    );
                    let gateway = A2aGateway::with_config_and_limits(
                        Arc::clone(&dispatcher),
                        A2aGatewayConfig {
                            name: agent_name,
                            description: agent_description,
                            public_url: format!("http://{bound}/"),
                            allowed_origins: Vec::new(),
                            bearer_token: a2a_bearer_token,
                            session_store: enforced_sessions.clone(),
                        },
                        &limits,
                    );
                    sweep_targets.push(gateway.sweep_handle());
                    Some((gateway, listener))
                }
                None => None,
            };

            match transport {
                TransportMode::Stdio => {
                    let sweeper = spawn_sweeper(sweep_interval, sweep_targets);
                    let server = match session_id {
                        Some(id) => McpServer::with_session_id(dispatcher, id),
                        None => McpServer::new(dispatcher),
                    };
                    let mut bg_handles = vec![tokio::spawn(async move {
                        let _ = approval_fut.await;
                    })];
                    if let Some((gateway, a2a_l)) = a2a_listener {
                        bg_handles.push(tokio::spawn(async move {
                            let _ = gateway.serve_listener(a2a_l).await;
                        }));
                    }
                    if let Some((admin, admin_l)) = admin_listener {
                        bg_handles.push(tokio::spawn(async move {
                            let _ = admin.serve_listener(admin_l).await;
                        }));
                    }
                    let mcp_res = server
                        .serve_stdio()
                        .await
                        .map_err(|e| format!("MCP STDIO server error: {e}"));
                    for handle in bg_handles {
                        handle.abort();
                    }
                    sweeper.abort();
                    mcp_res?;
                }
                TransportMode::Http => {
                    let ip: IpAddr = host
                        .parse()
                        .map_err(|e| format!("invalid --host IP address `{host}`: {e}"))?;
                    let addr = SocketAddr::new(ip, port);
                    let listener = tokio::net::TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("failed to bind `{addr}`: {e}"))?;
                    let bound = listener.local_addr().unwrap_or(addr);
                    eprintln!("wasmcp: Streamable HTTP MCP server listening on http://{bound}/mcp");
                    let server = StreamableHttpServer::with_config_and_limits(
                        dispatcher,
                        StreamableHttpConfig {
                            allowed_origins: Vec::new(),
                            session_store: enforced_sessions,
                            bearer_token: mcp_bearer_token,
                        },
                        &limits,
                    );
                    let mut sweep_targets = sweep_targets;
                    sweep_targets.push(server.sweep_handle());
                    let _sweeper = spawn_sweeper(sweep_interval, sweep_targets);

                    let mcp_fut = async move {
                        server
                            .serve_listener(listener)
                            .await
                            .map_err(|e| format!("MCP Streamable HTTP server error: {e}"))
                    };
                    let a2a_fut = async move {
                        match a2a_listener {
                            Some((gateway, a2a_l)) => gateway
                                .serve_listener(a2a_l)
                                .await
                                .map_err(|e| format!("A2A Gateway server error: {e}")),
                            None => std::future::pending::<Result<(), String>>().await,
                        }
                    };
                    let admin_fut = async move {
                        match admin_listener {
                            Some((admin, admin_l)) => admin
                                .serve_listener(admin_l)
                                .await
                                .map_err(|e| format!("Admin API server error: {e}")),
                            None => std::future::pending::<Result<(), String>>().await,
                        }
                    };
                    tokio::try_join!(mcp_fut, a2a_fut, admin_fut, approval_fut)?;
                }
            }
            Ok(())
        }
        Commands::Call {
            tool,
            input,
            profile,
            workspace,
            dry_run,
            read_only_mode,
            shadow,
            pooling,
            pool_size,
            session_id,
        } => {
            let arguments: Value =
                serde_json::from_str(&input).map_err(|e| format!("invalid --input JSON: {e}"))?;
            let guardrails = GuardrailConfig {
                read_only_mode,
                shadow_mode: shadow,
                ..GuardrailConfig::default()
            };
            let engine_cfg = build_engine_config(pooling, pool_size);
            let (host_config, resolved) = secrets::load_host_config(&registry_root)?;
            let telemetry = redacting_sink(telemetry, resolved);
            let dispatcher = build_dispatcher(
                &registry_root,
                profile.as_deref(),
                workspace.as_deref(),
                guardrails,
                engine_cfg,
                HostServices {
                    approval_store: Arc::new(ApprovalStore::new()),
                    telemetry,
                    host_config,
                },
            )
            .await?;
            let output = dispatcher
                .invoke(DispatchRequest {
                    request_id: Some("cli-call".to_owned()),
                    tool_name: tool,
                    arguments,
                    dry_run,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id,
                })
                .await
                .map_err(|e| e.to_structured_json().to_string())?;
            println!("{}", output.text);
            Ok(())
        }
        Commands::Install {
            component,
            manifest,
            allow_outbound,
            db_mode,
        } => {
            let manifest_path = match manifest {
                Some(p) => p,
                None => component.with_extension("toml"),
            };
            let mut db_modes = std::collections::BTreeMap::new();
            for spec in &db_mode {
                let Some((alias, mode_str)) = spec.split_once('=') else {
                    return Err(format!(
                        "invalid --db-mode `{spec}`: expected `<alias>=read_only` or `<alias>=read_write`"
                    ));
                };
                let alias = alias.trim();
                if alias.is_empty() {
                    return Err(format!(
                        "invalid --db-mode `{spec}`: alias must not be empty"
                    ));
                }
                let parsed_mode = match mode_str.trim().to_ascii_lowercase().as_str() {
                    "read_only" => wasmcp_runtime::SqliteMode::ReadOnly,
                    "read_write" => wasmcp_runtime::SqliteMode::ReadWrite,
                    other => {
                        return Err(format!(
                            "invalid --db-mode `{spec}`: unsupported mode `{other}` (expected `read_only` or `read_write`)"
                        ));
                    }
                };
                db_modes.insert(alias.to_owned(), parsed_mode);
            }
            let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
            let engine = RuntimeEngine::new(telemetry).map_err(|e| e.to_string())?;
            let locked = registry
                .install_with_options(
                    &engine,
                    &component,
                    &manifest_path,
                    &wasmcp_runtime::InstallOptions {
                        extra_outbound: allow_outbound.clone(),
                        db_modes,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            // The stored manifest of exactly this install, including its overrides.
            let manifest = registry
                .load_verified_manifest(&locked)
                .map_err(|e| e.to_string())?;
            let mut extras = Vec::new();
            if !allow_outbound.is_empty() {
                extras.push(format!("extra outbound: {}", allow_outbound.join(", ")));
            }
            if !db_mode.is_empty() {
                extras.push(format!("db modes: {}", db_mode.join(", ")));
            }
            if locked.signature.is_some() && locked.signed_manifest_sha256.is_none() {
                eprintln!(
                    "warning: component `{}`: {}",
                    locked.id,
                    wasmcp_runtime::SIGNATURE_V1_DEPRECATION
                );
            }
            if extras.is_empty() {
                println!(
                    "installed component `{}` v{} (sha256: {}, {} tools)",
                    locked.id,
                    printable(&locked.version),
                    locked.sha256,
                    locked.tools.len()
                );
            } else {
                println!(
                    "installed component `{}` v{} (sha256: {}, {} tools, {})",
                    locked.id,
                    printable(&locked.version),
                    locked.sha256,
                    locked.tools.len(),
                    extras.join("; ")
                );
            }
            println!("risk: {}", RiskAssessment::of(&manifest.permissions));
            for line in program_lines(&locked.id, &manifest, &registry_root) {
                println!("{line}");
            }
            Ok(())
        }
        Commands::Remove { component_id } => {
            let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
            let removed = registry.remove(&component_id).map_err(|e| e.to_string())?;
            if !removed {
                return Err(format!("component `{component_id}` is not installed"));
            }
            println!("removed component `{component_id}`");
            Ok(())
        }
        Commands::List { profile, workspace } => {
            let (host_config, resolved) = secrets::load_host_config(&registry_root)?;
            let telemetry = redacting_sink(telemetry, resolved);
            let dispatcher = build_dispatcher(
                &registry_root,
                profile.as_deref(),
                workspace.as_deref(),
                GuardrailConfig::default(),
                EngineConfig::default(),
                HostServices {
                    approval_store: Arc::new(ApprovalStore::new()),
                    telemetry,
                    host_config,
                },
            )
            .await?;
            let tools = dispatcher.list_tools();
            if tools.is_empty() {
                println!("no tools available");
            } else {
                for entry in tools {
                    println!(
                        "{}\t{}\t[{}]\t{}\t{}",
                        printable(&entry.metadata.name),
                        printable(&entry.component_id),
                        entry.metadata.access_level.as_str(),
                        entry.risk_class.map_or("-", RiskClass::as_str),
                        printable(&entry.metadata.description)
                    );
                }
            }
            Ok(())
        }
        Commands::Info { component_id } => {
            let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
            let (locked, manifest) = registry
                .verify_component(&component_id)
                .map_err(|e| e.to_string())?;
            println!("component: {}", locked.id);
            println!("version:   {}", printable(&locked.version));
            println!("sha256:    {}", locked.sha256);
            println!("cwasm:     {}", locked.cwasm_file);
            println!("risk:      {}", RiskAssessment::of(&manifest.permissions));
            println!(
                "limits:    timeout_ms={} max_memory_mb={} max_fuel={} max_output_bytes={}",
                manifest.limits.timeout_ms,
                manifest.limits.max_memory_mb,
                manifest.limits.max_fuel,
                manifest.limits.max_output_bytes
            );
            for line in program_lines(&locked.id, &manifest, &registry_root) {
                println!("{line}");
            }
            println!("tools ({}):", locked.tools.len());
            for tool in &locked.tools {
                println!(
                    "  - {} [{}] (idempotent={}, open_world={}, dry_run={}, approval={})",
                    printable(&tool.name),
                    tool.access_level.as_str(),
                    tool.idempotent,
                    tool.open_world,
                    tool.supports_dry_run,
                    tool.requires_approval
                );
            }
            Ok(())
        }
        Commands::Validate { path } => {
            let raw = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name == ".wasmcp.toml" {
                let ws = WorkspaceConfig::parse_toml(&raw).map_err(|e| e.to_string())?;
                // Same rules as the dispatcher: cross-check installed manifests when a
                // registry exists (requirements §7.5).
                if registry_root.join("registry.lock").exists() {
                    let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
                    let manifests = wasmcp_dispatcher::load_installed_manifests(&registry)
                        .map_err(|e| e.to_string())?;
                    ws.validate_against_manifests(&manifests)
                        .map_err(|e| e.to_string())?;
                    println!(
                        "valid workspace config: {} (checked against {} installed components)",
                        path.display(),
                        manifests.len()
                    );
                } else {
                    println!(
                        "valid workspace config: {} (no registry; static checks only)",
                        path.display()
                    );
                }
            } else if raw.contains("[topology]") {
                let topology = TopologyManifest::parse_toml(&raw).map_err(|e| e.to_string())?;
                let external_profiles =
                    ProfileBundle::load_from_dir(&registry_root.join("profiles"))
                        .map_err(|e| e.to_string())?;
                let catalog_opt = if registry_root.join("registry.lock").exists() {
                    let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
                    let tools: Vec<_> = registry
                        .list()
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .flat_map(|c| c.tools)
                        .collect();
                    Some(tools)
                } else {
                    None
                };
                let report = topology
                    .validate(&external_profiles, catalog_opt.as_deref())
                    .map_err(|e| e.to_string())?;
                println!(
                    "valid multi-agent topology: {} (name={}, pattern={}, agents={}, depth={}, order={})",
                    path.display(),
                    report.name,
                    report.pattern.as_str(),
                    report.agent_count,
                    report.max_depth,
                    report.topological_order.join(" -> ")
                );
            } else if raw.contains("[profile.") {
                let bundle = ProfileBundle::parse_toml(&raw).map_err(|e| e.to_string())?;
                // Cross-validate against installed catalog if registry exists.
                if registry_root.join("registry.lock").exists() {
                    let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
                    let catalog: Vec<_> = registry
                        .list()
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .flat_map(|c| c.tools)
                        .collect();
                    for (name, spec) in bundle.profile {
                        let profile = AgentProfile::from_spec(name, spec);
                        profile
                            .validate_against_catalog(&catalog)
                            .map_err(|e| e.to_string())?;
                    }
                }
                println!("valid agent profile bundle: {}", path.display());
            } else {
                let manifest = ComponentManifest::parse_toml(&raw)
                    .map_err(|e| format!("invalid manifest file `{}`: {e}", path.display()))?;
                manifest.validate_outbound().map_err(|e| e.to_string())?;
                println!(
                    "valid component manifest: {} (id={})",
                    path.display(),
                    manifest.id
                );
                for key in manifest.config.unprotected_credentials() {
                    eprintln!(
                        "hint: `{key}` looks like a credential; list it in `[config] secret_keys` so that the component cannot read it"
                    );
                }
            }
            Ok(())
        }
        Commands::Doctor {
            workspace,
            pooling,
            pool_size,
        } => {
            // 1. Engine check.
            let engine_cfg = build_engine_config(pooling, pool_size);
            let engine =
                RuntimeEngine::with_config(engine_cfg, telemetry).map_err(|e| e.to_string())?;
            let allocator = if engine.is_pooling_enabled() {
                "pooling"
            } else {
                "on-demand"
            };
            println!(
                "engine: ok (allocator={allocator}, fingerprint={})",
                &engine.engine_fingerprint()[..16]
            );

            // 2. Registry & SHA-256 verification.
            let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
            let problems = registry.permission_problems();
            if !problems.is_empty() {
                return Err(format!("permissions check failed: {}", problems.join("; ")));
            }
            println!("permissions: ok (registry root 0700, config.toml at most 0600)");
            let installed = registry.list().map_err(|e| e.to_string())?;
            let (host_config, resolved) = secrets::load_host_config(&registry_root)?;
            secrets::check_configured_key_file(&host_config)?;
            println!("secrets:  ok ({} references resolved)", resolved.len());
            let trusted_keys = TrustedKeyStore::load_optional(&registry_root)
                .map_err(|e| format!("trusted_keys check failed: {e}"))?;
            println!(
                "trusted_keys: ok ({} trusted keys, require_signed = {})",
                trusted_keys.keys.len(),
                trusted_keys.require_signed
            );
            let workspace_config = match workspace.as_deref() {
                Some(dir) => WorkspaceConfig::discover(dir).map_err(|e| e.to_string())?,
                None => None,
            };

            let mut all_tools = Vec::new();
            let mut manifests = std::collections::BTreeMap::new();
            for item in &installed {
                let (locked, manifest) = registry
                    .verify_component(&item.id)
                    .map_err(|e| format!("component `{}` check failed: {e}", item.id))?;
                // The AOT artifact must match its pinned digest (ADR 0005); an unpinned v0.3
                // entry is pinned on first use.
                if locked.cwasm_sha256.is_some()
                    && registry
                        .verify_cwasm(&locked)
                        .map_err(|e| e.to_string())?
                        .is_none()
                {
                    return Err(format!(
                        "component `{}` check failed: AOT artifact `{}` is missing or does not match its pinned digest (it is recompiled from the verified .wasm on next use)",
                        item.id, locked.cwasm_file
                    ));
                }
                // Check required host config keys.
                for req_key in &manifest.config.required_keys {
                    let in_host = host_config
                        .components
                        .get(&item.id)
                        .is_some_and(|m| m.contains_key(req_key));
                    let in_ws = manifest.config.is_workspace_overridable(req_key)
                        && workspace_config
                            .as_ref()
                            .and_then(|wc| wc.components.get(&item.id))
                            .is_some_and(|c| c.config.contains_key(req_key));
                    if !in_host && !in_ws {
                        return Err(format!(
                            "component `{}` missing required config key `{req_key}`",
                            item.id
                        ));
                    }
                }
                all_tools.extend(locked.tools);
                manifests.insert(item.id.clone(), manifest);
            }
            if let Some(wc) = &workspace_config {
                wc.validate_against_manifests(&manifests)
                    .map_err(|e| format!("workspace config check failed: {e}"))?;
                println!("workspace: ok (.wasmcp.toml within host-approved limits)");
            }
            println!(
                "registry: ok ({} components verified, {} tools)",
                installed.len(),
                all_tools.len()
            );
            let v2 = installed
                .iter()
                .filter(|c| c.signed_manifest_sha256.is_some())
                .count();
            let v1: Vec<&str> = installed
                .iter()
                .filter(|c| c.signature.is_some() && c.signed_manifest_sha256.is_none())
                .map(|c| c.id.as_str())
                .collect();
            println!(
                "signatures: {v2} wasmcp-v2, {} deprecated wasmcp-v1, {} unsigned",
                v1.len(),
                installed.len() - v2 - v1.len()
            );
            for id in v1 {
                println!(
                    "  warning: component `{id}`: {}",
                    wasmcp_runtime::SIGNATURE_V1_DEPRECATION
                );
            }

            // 3. Profile consistency checks.
            let profiles = ProfileBundle::load_from_dir(&registry_root.join("profiles"))
                .map_err(|e| e.to_string())?;
            for profile in profiles.values() {
                profile
                    .validate_against_catalog(&all_tools)
                    .map_err(|e| format!("profile `{}` check failed: {e}", profile.name))?;
            }
            println!("profiles: ok ({} profiles verified)", profiles.len());
            println!(
                "profile:  {}",
                default_profile_report(
                    host_config.default_profile.as_deref(),
                    workspace_config
                        .as_ref()
                        .and_then(|wc| wc.default_profile.as_deref()),
                    &profiles,
                    highest_access_level(all_tools.iter().map(|t| t.access_level)),
                )?
            );
            println!(
                "bridges:  ok ({} remote_mcp, {} legacy_stdio configured; {} remote_a2a)",
                host_config.remote_mcp.len(),
                host_config.legacy_stdio.len(),
                host_config.remote_a2a.len()
            );
            println!("programs: {}", programs_report(&host_config, &manifests)?);
            println!(
                "network:  listeners default to loopback; non-loopback binds require client authentication (ADR 0003); TLS is not built in, terminate TLS at a reverse proxy"
            );
            Ok(())
        }
        Commands::Approvals { command } => approvals::run(&registry_root, command).await,
        Commands::Secrets { command } => secrets::run(&registry_root, command),
        Commands::Keygen { out } => {
            fs::create_dir_all(&out)
                .map_err(|e| format!("failed to create key output dir `{}`: {e}", out.display()))?;
            let pair = SigningKeyPair::generate().map_err(|e| e.to_string())?;
            let key_path = out.join("signing.key");
            let pub_path = out.join("signing.pub");
            fs::write(&key_path, format!("{}\n", pair.secret_key_hex()))
                .map_err(|e| format!("failed to write `{}`: {e}", key_path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).map_err(|e| {
                    format!(
                        "failed to set 0600 permissions on `{}`: {e}",
                        key_path.display()
                    )
                })?;
            }
            fs::write(&pub_path, format!("{}\n", pair.public_key_hex()))
                .map_err(|e| format!("failed to write `{}`: {e}", pub_path.display()))?;
            println!("generated Ed25519 keypair:");
            println!("  private_key: {}", key_path.display());
            println!("  public_key:  {}", pub_path.display());
            println!("  public_hex:  {}", pair.public_key_hex());
            Ok(())
        }
        Commands::Sign {
            component,
            manifest,
            key,
            in_place,
        } => {
            let manifest_path = manifest.unwrap_or_else(|| component.with_extension("toml"));
            let manifest_raw = fs::read_to_string(&manifest_path).map_err(|e| {
                format!("failed to read manifest `{}`: {e}", manifest_path.display())
            })?;
            let mut parsed = ComponentManifest::parse_toml(&manifest_raw)
                .map_err(|e| format!("invalid manifest file `{}`: {e}", manifest_path.display()))?;
            parsed.validate_outbound().map_err(|e| e.to_string())?;

            let wasm_bytes = fs::read(&component)
                .map_err(|e| format!("failed to read component `{}`: {e}", component.display()))?;
            let sha256 = compute_sha256_hex(&wasm_bytes);
            if let Some(declared) = parsed.sha256.as_deref()
                && declared != sha256
            {
                eprintln!(
                    "warning: manifest declares sha256 `{declared}` but `{}` has `{sha256}`; signing the given binary",
                    component.display()
                );
            }

            let key_raw = fs::read_to_string(&key)
                .map_err(|e| format!("failed to read private key `{}`: {e}", key.display()))?;
            let pair = SigningKeyPair::from_secret_hex(&key_raw).map_err(|e| e.to_string())?;
            let public_key = pair.public_key_hex();
            if in_place {
                // Sign exactly the manifest that is written: serialize it with `sha256` and
                // `signer_public_key` set; the canonical digest ignores `signature`.
                parsed.sha256 = Some(sha256.clone());
                parsed.signer_public_key = Some(public_key.clone());
                parsed.signature = None;
                let unsigned = toml::to_string_pretty(&parsed)
                    .map_err(|e| format!("failed to serialize signed manifest: {e}"))?;
                let manifest_sha256 =
                    canonical_manifest_sha256(&unsigned).map_err(|e| e.to_string())?;
                let signature =
                    pair.sign_component(&parsed.id, &parsed.version, &sha256, &manifest_sha256);
                parsed.signature = Some(signature);
                let updated = toml::to_string_pretty(&parsed)
                    .map_err(|e| format!("failed to serialize signed manifest: {e}"))?;
                fs::write(&manifest_path, updated)
                    .map_err(|e| format!("failed to write `{}`: {e}", manifest_path.display()))?;
                println!(
                    "signed manifest `{}` for `{}` v{} (sha256={sha256})",
                    manifest_path.display(),
                    parsed.id,
                    parsed.version
                );
            } else {
                // Digest of the manifest as it reads once the three printed lines are added.
                let mut doc: toml::Value = toml::from_str(&manifest_raw)
                    .map_err(|e| format!("invalid manifest TOML: {e}"))?;
                let table = doc
                    .as_table_mut()
                    .ok_or_else(|| "manifest must be a TOML table".to_owned())?;
                let present: Vec<&str> = ["sha256", "signer_public_key", "signature"]
                    .into_iter()
                    .filter(|k| table.contains_key(*k))
                    .collect();
                if !present.is_empty() {
                    return Err(format!(
                        "manifest `{}` already contains {}; remove those lines first or use --in-place",
                        manifest_path.display(),
                        present.join(", ")
                    ));
                }
                table.insert("sha256".to_owned(), toml::Value::String(sha256.clone()));
                table.insert(
                    "signer_public_key".to_owned(),
                    toml::Value::String(public_key.clone()),
                );
                let manifest_sha256 =
                    canonical_manifest_sha256_of_value(&doc).map_err(|e| e.to_string())?;
                let signature =
                    pair.sign_component(&parsed.id, &parsed.version, &sha256, &manifest_sha256);
                println!("# add these top-level lines before the first [table] of the manifest;");
                println!(
                    "# the signature (wasmcp-v2) covers the binary and every other manifest field"
                );
                println!("sha256 = \"{sha256}\"");
                println!("signer_public_key = \"{public_key}\"");
                println!("signature = \"{signature}\"");
            }
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("wasmcp: failed to initialize async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Only for commands that can start a program: elsewhere, such as at a password prompt, the
    // default action of the signals is the right one.
    let starts_programs = matches!(cli.command, Commands::Serve { .. } | Commands::Call { .. })
        && HostConfigFile::load_optional(&default_registry_path(cli.registry.clone()))
            .is_ok_and(|config| !config.programs.is_empty());
    let result = rt.block_on(async {
        tokio::select! {
            result = run_cli(cli) => Ok(result),
            code = termination_signal(), if starts_programs => Err(code),
        }
    });
    match result {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(msg)) => {
            eprintln!("wasmcp error: {msg}");
            ExitCode::FAILURE
        }
        Err(code) => {
            // Drops every task, which ends the process groups of running programs. The timeout
            // is for a blocked read of stdin.
            rt.shutdown_timeout(std::time::Duration::from_secs(1));
            ExitCode::from(code)
        }
    }
}

/// Waits for a signal that ends the host and returns the exit code for it (ADR 0014 decision 5).
#[cfg(unix)]
async fn termination_signal() -> u8 {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut hangup), Ok(mut interrupt), Ok(mut terminate)) = (
        signal(SignalKind::hangup()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        eprintln!("wasmcp: signals cannot be handled; programs may outlive this process");
        return std::future::pending().await;
    };
    tokio::select! {
        _ = hangup.recv() => 129,
        _ = interrupt.recv() => 130,
        _ = terminate.recv() => 143,
    }
}

#[cfg(not(unix))]
async fn termination_signal() -> u8 {
    std::future::pending().await
}
