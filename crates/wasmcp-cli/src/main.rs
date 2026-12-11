use std::env;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::{A2aGateway, A2aGatewayConfig, McpServer, StreamableHttpServer};
use wasmcp_policy::{
    AgentProfile, ApprovalStore, ProfileBundle, TopologyManifest, WorkspaceConfig,
};
use wasmcp_runtime::{ComponentManifest, EngineConfig, PoolingConfig, Registry, RuntimeEngine};
use wasmcp_telemetry::{StderrSink, TelemetrySink};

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

/// MCP server transport selection (`stdio` default, `http` for Streamable HTTP 2025-11-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum TransportMode {
    Stdio,
    Http,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the MCP JSON-RPC 2.0 server (STDIO default or Streamable HTTP 2025-11-25).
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

async fn build_dispatcher(
    registry_root: &Path,
    profile_arg: Option<&str>,
    workspace_dir: Option<&Path>,
    guardrails: GuardrailConfig,
    engine_cfg: EngineConfig,
    telemetry: Arc<dyn TelemetrySink>,
) -> Result<Dispatcher, String> {
    let registry = Registry::open(registry_root).map_err(|e| e.to_string())?;
    let engine = Arc::new(
        RuntimeEngine::with_config(engine_cfg, Arc::clone(&telemetry))
            .map_err(|e| e.to_string())?,
    );

    let workspace_config = match workspace_dir {
        Some(dir) => WorkspaceConfig::discover(dir).map_err(|e| e.to_string())?,
        None => None,
    };

    let effective_profile_name = profile_arg.map(ToOwned::to_owned).or_else(|| {
        workspace_config
            .as_ref()
            .and_then(|wc| wc.default_profile.clone())
    });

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

    let host_config = HostConfigFile::load_optional(registry_root).map_err(|e| e.to_string())?;

    Dispatcher::new_async(DispatcherConfig {
        registry,
        engine,
        profile,
        workspace_dir: workspace_dir.map(Path::to_path_buf),
        workspace_config,
        host_config,
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails,
        telemetry,
    })
    .await
    .map_err(|e| e.to_string())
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
        } => {
            let guardrails = GuardrailConfig {
                read_only_mode,
                shadow_mode: shadow,
                ..GuardrailConfig::default()
            };
            let engine_cfg = build_engine_config(pooling, pool_size);
            let dispatcher = Arc::new(
                build_dispatcher(
                    &registry_root,
                    profile.as_deref(),
                    workspace.as_deref(),
                    guardrails,
                    engine_cfg,
                    telemetry,
                )
                .await?,
            );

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
                    let gateway = A2aGateway::with_config(
                        Arc::clone(&dispatcher),
                        A2aGatewayConfig {
                            name: agent_name,
                            description: agent_description,
                            public_url: format!("http://{bound}/"),
                            allowed_origins: Vec::new(),
                            bearer_token: a2a_bearer_token,
                        },
                    );
                    Some((gateway, listener))
                }
                None => None,
            };

            match (transport, a2a_listener) {
                (TransportMode::Stdio, None) => {
                    let server = match session_id {
                        Some(id) => McpServer::with_session_id(dispatcher, id),
                        None => McpServer::new(dispatcher),
                    };
                    server
                        .serve_stdio()
                        .await
                        .map_err(|e| format!("MCP STDIO server error: {e}"))?;
                }
                (TransportMode::Stdio, Some((gateway, a2a_l))) => {
                    let server = match session_id {
                        Some(id) => McpServer::with_session_id(dispatcher, id),
                        None => McpServer::new(dispatcher),
                    };
                    let a2a_handle =
                        tokio::spawn(async move { gateway.serve_listener(a2a_l).await });
                    let mcp_res = server
                        .serve_stdio()
                        .await
                        .map_err(|e| format!("MCP STDIO server error: {e}"));
                    a2a_handle.abort();
                    mcp_res?;
                }
                (TransportMode::Http, a2a_opt) => {
                    let ip: IpAddr = host
                        .parse()
                        .map_err(|e| format!("invalid --host IP address `{host}`: {e}"))?;
                    let addr = SocketAddr::new(ip, port);
                    let listener = tokio::net::TcpListener::bind(addr)
                        .await
                        .map_err(|e| format!("failed to bind `{addr}`: {e}"))?;
                    let bound = listener.local_addr().unwrap_or(addr);
                    eprintln!("wasmcp: Streamable HTTP MCP server listening on http://{bound}/mcp");
                    let server = StreamableHttpServer::new(dispatcher);
                    match a2a_opt {
                        None => {
                            server
                                .serve_listener(listener)
                                .await
                                .map_err(|e| format!("MCP Streamable HTTP server error: {e}"))?;
                        }
                        Some((gateway, a2a_l)) => {
                            let mcp_fut = async {
                                server
                                    .serve_listener(listener)
                                    .await
                                    .map_err(|e| format!("MCP Streamable HTTP server error: {e}"))
                            };
                            let a2a_fut = async {
                                gateway
                                    .serve_listener(a2a_l)
                                    .await
                                    .map_err(|e| format!("A2A Gateway server error: {e}"))
                            };
                            tokio::try_join!(mcp_fut, a2a_fut)?;
                        }
                    }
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
            let dispatcher = build_dispatcher(
                &registry_root,
                profile.as_deref(),
                workspace.as_deref(),
                guardrails,
                engine_cfg,
                telemetry,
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
        } => {
            let manifest_path = match manifest {
                Some(p) => p,
                None => component.with_extension("toml"),
            };
            let registry = Registry::open(&registry_root).map_err(|e| e.to_string())?;
            let engine = RuntimeEngine::new(telemetry).map_err(|e| e.to_string())?;
            let locked = registry
                .install(&engine, &component, &manifest_path)
                .await
                .map_err(|e| e.to_string())?;
            println!(
                "installed component `{}` v{} (sha256: {}, {} tools)",
                locked.id,
                locked.version,
                locked.sha256,
                locked.tools.len()
            );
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
            let dispatcher = build_dispatcher(
                &registry_root,
                profile.as_deref(),
                workspace.as_deref(),
                GuardrailConfig::default(),
                EngineConfig::default(),
                telemetry,
            )
            .await?;
            let tools = dispatcher.list_tools();
            if tools.is_empty() {
                println!("no tools available");
            } else {
                for entry in tools {
                    println!(
                        "{}\t{}\t[{}]\t{}",
                        entry.metadata.name,
                        entry.component_id,
                        entry.metadata.access_level.as_str(),
                        entry.metadata.description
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
            println!("version:   {}", locked.version);
            println!("sha256:    {}", locked.sha256);
            println!("cwasm:     {}", locked.cwasm_file);
            println!(
                "limits:    timeout_ms={} max_memory_mb={} max_fuel={} max_output_bytes={}",
                manifest.limits.timeout_ms,
                manifest.limits.max_memory_mb,
                manifest.limits.max_fuel,
                manifest.limits.max_output_bytes
            );
            println!("tools ({}):", locked.tools.len());
            for tool in &locked.tools {
                println!(
                    "  - {} [{}] (idempotent={}, open_world={}, dry_run={}, approval={})",
                    tool.name,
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
                let _ = WorkspaceConfig::parse_toml(&raw).map_err(|e| e.to_string())?;
                println!("valid workspace config: {}", path.display());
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
                let manifest = ComponentManifest::parse_toml(&raw).map_err(|e| e.to_string())?;
                println!(
                    "valid component manifest: {} (id={})",
                    path.display(),
                    manifest.id
                );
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
            let installed = registry.list().map_err(|e| e.to_string())?;
            let host_config =
                HostConfigFile::load_optional(&registry_root).map_err(|e| e.to_string())?;
            let workspace_config = match workspace.as_deref() {
                Some(dir) => WorkspaceConfig::discover(dir).map_err(|e| e.to_string())?,
                None => None,
            };

            let mut all_tools = Vec::new();
            for item in &installed {
                let (locked, manifest) = registry
                    .verify_component(&item.id)
                    .map_err(|e| format!("component `{}` check failed: {e}", item.id))?;
                // Check required host config keys.
                for req_key in &manifest.config.required_keys {
                    let in_host = host_config
                        .components
                        .get(&item.id)
                        .is_some_and(|m| m.contains_key(req_key));
                    let in_ws = workspace_config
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
            }
            println!(
                "registry: ok ({} components verified, {} tools)",
                installed.len(),
                all_tools.len()
            );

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
                "bridges:  ok ({} remote_mcp, {} legacy_stdio configured)",
                host_config.remote_mcp.len(),
                host_config.legacy_stdio.len()
            );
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

    match rt.block_on(run_cli(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("wasmcp error: {msg}");
            ExitCode::FAILURE
        }
    }
}
