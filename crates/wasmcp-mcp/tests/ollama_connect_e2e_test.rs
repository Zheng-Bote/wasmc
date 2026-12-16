use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::McpServer;
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle};
use wasmcp_runtime::{ComponentManifest, InstallOptions, Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn build_component(name: &str, binary_name: &str) -> PathBuf {
    let root = workspace_root();
    let manifest_path = root.join(format!("components/{name}/Cargo.toml"));
    let target_dir = root.join("target/wasm-components");
    let output = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            manifest_path.to_str().expect("utf8"),
            "--target",
            "wasm32-wasip2",
            "--target-dir",
            target_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build connector component");
    assert!(
        output.status.success(),
        "failed to build components/{name}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join(format!("wasm32-wasip2/debug/{binary_name}.wasm"))
}

fn ollama_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("ollama-connect", "wasmcp_ollama_connect"))
        .as_path()
}

fn agy_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("agy-connect", "wasmcp_agy_connect"))
        .as_path()
}

fn opencode_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("opencode-connect", "wasmcp_opencode_connect"))
        .as_path()
}

fn claude_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("claude-connect", "wasmcp_claude_connect"))
        .as_path()
}

#[derive(Default)]
struct MockCounters {
    chat_calls: AtomicUsize,
    pull_calls: AtomicUsize,
    delete_calls: AtomicUsize,
}

async fn spawn_mock_ollama_server(
    expected_api_key: Option<&'static str>,
) -> (SocketAddr, Arc<MockCounters>) {
    let counters = Arc::new(MockCounters::default());
    let chat_counter = Arc::clone(&counters);
    let pull_counter = Arc::clone(&counters);
    let delete_counter = Arc::clone(&counters);

    let check_auth = move |headers: &HeaderMap| -> Result<(), (StatusCode, Json<Value>)> {
        if let Some(secret) = expected_api_key {
            let expected = format!("Bearer {secret}");
            let got = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if got != expected {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": format!("unauthorized header `{got}`") })),
                ));
            }
        }
        Ok(())
    };

    let app = Router::new()
        .route(
            "/api/tags",
            get(move |headers: HeaderMap| async move {
                if let Err(e) = check_auth(&headers) {
                    return e;
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "models": [
                            { "name": "llama3.2:latest", "size": 2_019_393_189u64 },
                            { "name": "nomic-embed-text:latest", "size": 274_302_450u64 }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/api/ps",
            get(move |headers: HeaderMap| async move {
                if let Err(e) = check_auth(&headers) {
                    return e;
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "models": [
                            { "name": "llama3.2:latest", "size_vram": 2_019_393_189u64 }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/api/show",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    if let Err(e) = check_auth(&headers) {
                        return e;
                    }
                    let model = body["model"].as_str().unwrap_or("");
                    if model == "missing-model" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "error": "model 'missing-model' not found" })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "modelfile": format!("FROM {model}"),
                            "capabilities": ["completion", "tools"],
                            "verbose": body.get("verbose").cloned().unwrap_or(json!(false))
                        })),
                    )
                },
            ),
        )
        .route(
            "/api/embed",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    if let Err(e) = check_auth(&headers) {
                        return e;
                    }
                    let model = body["model"].as_str().unwrap_or("unknown").to_owned();
                    let inputs = body["input"].as_array().cloned().unwrap_or_default();
                    let embeddings: Vec<Value> = inputs
                        .iter()
                        .enumerate()
                        .map(|(i, _)| json!([0.1 + i as f64 * 0.1, 0.25, -0.5]))
                        .collect();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "model": model,
                            "embeddings": embeddings,
                            "prompt_eval_count": 12
                        })),
                    )
                },
            ),
        )
        .route(
            "/api/chat",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let chat_counter = Arc::clone(&chat_counter);
                async move {
                    if let Err(e) = check_auth(&headers) {
                        return e;
                    }
                    chat_counter.chat_calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["stream"], json!(false), "stream must be false");
                    let model = body["model"].as_str().unwrap_or("unknown");
                    if model == "trigger-503" {
                        let msg = match expected_api_key {
                            Some(secret) => format!("ollama runner overloaded key={secret}"),
                            None => "ollama runner overloaded".to_owned(),
                        };
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": msg })),
                        );
                    }
                    if model == "trigger-404" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "error": "model 'trigger-404' not found" })),
                        );
                    }
                    let user_msg = body["messages"]
                        .as_array()
                        .and_then(|arr| arr.last())
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or("");
                    let has_system = body["messages"]
                        .as_array()
                        .map(|arr| arr.iter().any(|m| m["role"] == "system"))
                        .unwrap_or(false);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "model": model,
                            "message": {
                                "role": "assistant",
                                "content": format!("Ollama({model}, sys={has_system}): {user_msg}")
                            },
                            "done": true,
                            "done_reason": "stop",
                            "prompt_eval_count": 18,
                            "eval_count": 24
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/pull",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let pull_counter = Arc::clone(&pull_counter);
                async move {
                    if let Err(e) = check_auth(&headers) {
                        return e;
                    }
                    pull_counter.pull_calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["stream"], json!(false), "stream must be false");
                    (
                        StatusCode::OK,
                        Json(json!({
                            "status": "success",
                            "model": body["model"]
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/delete",
            delete(move |headers: HeaderMap, Json(body): Json<Value>| {
                let delete_counter = Arc::clone(&delete_counter);
                async move {
                    if let Err(e) = check_auth(&headers) {
                        return (StatusCode::UNAUTHORIZED, format!("{:?}", e.1.0));
                    }
                    delete_counter.delete_calls.fetch_add(1, Ordering::SeqCst);
                    assert!(
                        body["model"].as_str().is_some_and(|m| !m.is_empty()),
                        "delete body must include non-empty `model`"
                    );
                    // Real Ollama returns 200 OK with an empty body on DELETE /api/delete.
                    (StatusCode::OK, String::new())
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock ollama");
    });
    (addr, counters)
}

async fn mcp_exchange(server: Arc<McpServer>, requests: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = requests
        .iter()
        .map(|v| serde_json::to_string(v).expect("serialize"))
        .collect();
    let input = format!("{}\n", lines.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(64 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read line") {
        if !line.trim().is_empty() {
            responses.push(serde_json::from_str(&line).expect("parse resp json"));
        }
    }
    srv.await.expect("joined");
    responses
}

// ollama-connect AC-1: Production manifest enforces deny-by-default loopback-only egress and component installs via get-tools() as Single Source of Truth
#[test]
fn test_ollama_connect_manifest_and_install() {
    block_on(async {
        let root = workspace_root();
        let manifest_path = root.join("components/ollama-connect/manifest.toml");
        let raw = fs::read_to_string(&manifest_path).expect("read manifest");
        let manifest = ComponentManifest::parse_toml(&raw).expect("parse manifest");

        assert_eq!(manifest.id, "ollama-connect");
        assert!(manifest.permissions.filesystem.read.is_empty());
        assert!(manifest.permissions.filesystem.write.is_empty());
        assert!(!manifest.permissions.state.enabled);
        assert!(!manifest.permissions.process.execute);
        assert_eq!(
            manifest.permissions.network.outbound,
            vec![
                "127.0.0.1:11434".to_owned(),
                "localhost:11434".to_owned(),
                "ollama.com:443".to_owned(),
            ]
        );
        assert!(!raw.contains(":*"));
        assert!(manifest.config.required_keys.is_empty());

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let entry = registry
            .install(&engine, ollama_connect_wasm(), &manifest_path)
            .await
            .expect("install ollama-connect");

        assert_eq!(entry.tools.len(), 7);
        let names: Vec<&str> = entry.tools.iter().map(|t| t.name.as_str()).collect();
        for expected in [
            "ollama_list_models",
            "ollama_list_running",
            "ollama_show_model",
            "ollama_embed",
            "ollama_chat",
            "ollama_pull_model",
            "ollama_delete_model",
        ] {
            assert!(
                names.contains(&expected),
                "missing expected tool `{expected}`"
            );
        }

        // Credentials must never appear in exported tool schemas.
        for tool in &entry.tools {
            assert!(!tool.input_schema.contains("ollama_api_key"));
            assert!(!tool.input_schema.contains("authorization"));
        }

        let delete_tool = entry
            .tools
            .iter()
            .find(|t| t.name == "ollama_delete_model")
            .expect("delete tool");
        assert!(delete_tool.requires_approval);
        assert!(delete_tool.supports_dry_run);
    });
}

// connector-loopback-ports AC-2: a connector on another local port is refused without --allow-outbound and works after the exact port is granted
#[test]
fn test_ollama_connect_other_local_port_needs_allow_outbound() {
    block_on(async {
        let (addr, _counters) = spawn_mock_ollama_server(None).await;
        let manifest_path = workspace_root().join("components/ollama-connect/manifest.toml");
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        registry
            .install(&engine, ollama_connect_wasm(), &manifest_path)
            .await
            .expect("install default manifest");

        let components = BTreeMap::from([(
            "ollama-connect".to_owned(),
            HashMap::from([(
                "ollama_base_url".to_owned(),
                format!("http://{addr}").into(),
            )]),
        )]);
        let make_dispatcher = |engine: Arc<RuntimeEngine>, registry: Registry| {
            Dispatcher::new(DispatcherConfig {
                registry,
                engine,
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile {
                    programs: Default::default(),
                    components: components.clone(),
                    remote_mcp: BTreeMap::new(),
                    legacy_stdio: BTreeMap::new(),
                    remote_a2a: BTreeMap::new(),
                    limits: Default::default(),
                    secrets: Default::default(),
                    default_profile: None,
                },
                approval_store: Arc::new(ApprovalStore::new()),
                guardrails: GuardrailConfig::default(),
                telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            })
            .expect("dispatcher")
        };

        let denied = make_dispatcher(Arc::clone(&engine), registry.clone());
        let err = denied
            .invoke(DispatchRequest {
                request_id: Some("denied-port".to_owned()),
                tool_name: "ollama_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("non-default local port must be refused without --allow-outbound");
        let msg = err.to_string();
        assert!(msg.contains(&format!("127.0.0.1:{}", addr.port())), "{msg}");
        assert!(msg.contains("--allow-outbound"), "{msg}");

        registry
            .install_with_options(
                &engine,
                ollama_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install with exact outbound port");
        let allowed_engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let allowed = make_dispatcher(allowed_engine, registry);
        let res = allowed
            .invoke(DispatchRequest {
                request_id: Some("allowed-port".to_owned()),
                tool_name: "ollama_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("granted exact port must work");
        assert_eq!(
            res.structured_content.expect("structured")["service"],
            "ollama"
        );
    });
}

// ollama-connect AC-2: Read-only Ollama tools (/api/tags, /api/ps, /api/show, /api/embed) honor config fallbacks and reject empty inputs
#[test]
fn test_ollama_connect_read_only_tools_and_validation() {
    block_on(async {
        let (addr, _counters) = spawn_mock_ollama_server(None).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest_path = workspace_root().join("components/ollama-connect/manifest.toml");
        registry
            .install_with_options(
                &engine,
                ollama_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install");

        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                (
                    "ollama_embed_model".to_owned(),
                    "nomic-embed-text:latest".into(),
                ),
            ]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components,
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        // 1. ollama_list_models
        let tags = disp
            .invoke(DispatchRequest {
                request_id: Some("r1".to_owned()),
                tool_name: "ollama_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("list models");
        let tags_sc = tags.structured_content.expect("sc");
        assert_eq!(tags_sc["service"], "ollama");
        assert_eq!(tags_sc["models"].as_array().expect("arr").len(), 2);

        // 2. ollama_list_running
        let ps = disp
            .invoke(DispatchRequest {
                request_id: Some("r2".to_owned()),
                tool_name: "ollama_list_running".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("list running");
        let ps_sc = ps.structured_content.expect("sc");
        assert_eq!(ps_sc["models"][0]["name"], "llama3.2:latest");

        // 3. ollama_show_model
        let show = disp
            .invoke(DispatchRequest {
                request_id: Some("r3".to_owned()),
                tool_name: "ollama_show_model".to_owned(),
                arguments: json!({ "model": "llama3.2:latest", "verbose": true }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("show model");
        let show_sc = show.structured_content.expect("sc");
        assert_eq!(show_sc["model"], "llama3.2:latest");
        assert_eq!(show_sc["details"]["verbose"], true);

        // 4. ollama_embed using `ollama_embed_model` fallback
        let embed = disp
            .invoke(DispatchRequest {
                request_id: Some("r4".to_owned()),
                tool_name: "ollama_embed".to_owned(),
                arguments: json!({ "texts": ["hello world", "wasmcp"] }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("embed");
        let embed_sc = embed.structured_content.expect("sc");
        assert_eq!(embed_sc["model"], "nomic-embed-text:latest");
        assert_eq!(embed_sc["embeddings"].as_array().expect("arr").len(), 2);
        assert_eq!(embed_sc["prompt_eval_count"], 12);

        // 5. Empty texts rejected as permanent error
        let empty_err = disp
            .invoke(DispatchRequest {
                request_id: Some("r5".to_owned()),
                tool_name: "ollama_embed".to_owned(),
                arguments: json!({ "texts": [] }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("empty texts must fail");
        let empty_json = empty_err.to_structured_json();
        assert_eq!(empty_json["retryable"], false);
        assert_eq!(empty_json["code"], "EMPTY_INPUT");

        // 6. Blank model in show rejected as permanent error
        let blank_err = disp
            .invoke(DispatchRequest {
                request_id: Some("r6".to_owned()),
                tool_name: "ollama_show_model".to_owned(),
                arguments: json!({ "model": "   " }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("blank model must fail");
        let blank_json = blank_err.to_structured_json();
        assert_eq!(blank_json["retryable"], false);
        assert_eq!(blank_json["code"], "INVALID_INPUT");
    });
}

// ollama-connect AC-3: Mutating tools (ollama_chat, ollama_pull_model) enforce stream=false, dry-run preview without HTTP calls, default model fallback, and retryable 5xx vs permanent 4xx errors
#[test]
fn test_ollama_connect_mutating_tools_dry_run_and_error_classification() {
    block_on(async {
        let (addr, counters) = spawn_mock_ollama_server(None).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest_path = workspace_root().join("components/ollama-connect/manifest.toml");
        registry
            .install_with_options(
                &engine,
                ollama_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install");

        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("ollama_default_model".to_owned(), "llama3.2:latest".into()),
            ]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components,
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        // 1. ollama_chat dry_run does not contact server
        let dry_chat = disp
            .invoke(DispatchRequest {
                request_id: Some("m1".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({
                    "prompt": "Explain WASI P2",
                    "system": "Be brief",
                    "temperature": 0.2
                }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry run chat");
        let dry_sc = dry_chat.structured_content.expect("sc");
        assert_eq!(dry_sc["dry_run"], true);
        assert_eq!(dry_sc["model"], "llama3.2:latest");
        assert_eq!(counters.chat_calls.load(Ordering::SeqCst), 0);

        // 2. ollama_chat real call with default model fallback & stream=false
        let chat = disp
            .invoke(DispatchRequest {
                request_id: Some("m2".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({
                    "prompt": "Ping",
                    "system": "Respond briefly",
                    "num_predict": 64
                }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("live chat");
        let chat_sc = chat.structured_content.expect("sc");
        assert_eq!(chat_sc["dry_run"], false);
        assert_eq!(chat_sc["model"], "llama3.2:latest");
        assert_eq!(chat_sc["text"], "Ollama(llama3.2:latest, sys=true): Ping");
        assert_eq!(chat_sc["done_reason"], "stop");
        assert_eq!(counters.chat_calls.load(Ordering::SeqCst), 1);

        // 3. ollama_pull_model dry_run then live
        let dry_pull = disp
            .invoke(DispatchRequest {
                request_id: Some("m3".to_owned()),
                tool_name: "ollama_pull_model".to_owned(),
                arguments: json!({ "model": "qwen2.5-coder:7b" }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry pull");
        assert_eq!(dry_pull.structured_content.expect("sc")["dry_run"], true);
        assert_eq!(counters.pull_calls.load(Ordering::SeqCst), 0);

        let pull = disp
            .invoke(DispatchRequest {
                request_id: Some("m4".to_owned()),
                tool_name: "ollama_pull_model".to_owned(),
                arguments: json!({ "model": "qwen2.5-coder:7b" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("live pull");
        let pull_sc = pull.structured_content.expect("sc");
        assert_eq!(pull_sc["status"], "success");
        assert_eq!(counters.pull_calls.load(Ordering::SeqCst), 1);

        // 4. HTTP 503 classified as retryable: true
        let err_503 = disp
            .invoke(DispatchRequest {
                request_id: Some("m5".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({ "model": "trigger-503", "prompt": "hello" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("503 should error");
        let err_503_json = err_503.to_structured_json();
        assert_eq!(err_503_json["error_category"], "InvocationError");
        assert_eq!(err_503_json["code"], "OLLAMA_UPSTREAM_TRANSIENT");
        assert_eq!(err_503_json["retryable"], true);

        // 5. HTTP 404 classified as retryable: false
        let err_404 = disp
            .invoke(DispatchRequest {
                request_id: Some("m6".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({ "model": "trigger-404", "prompt": "hello" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("404 should error");
        let err_404_json = err_404.to_structured_json();
        assert_eq!(err_404_json["error_category"], "InvocationError");
        assert_eq!(err_404_json["code"], "OLLAMA_UPSTREAM_ERROR");
        assert_eq!(err_404_json["retryable"], false);
    });
}

// ollama-connect AC-4: ollama_delete_model is blocked under read-only profiles, requires HITL confirmation before DELETE /api/delete, and supports dry_run and shadow mode
// dry-run-hitl-waiver AC-4: the destructive ollama_delete_model dry run still works without approval or HTTP call
#[test]
fn test_ollama_connect_delete_hitl_profile_and_shadow() {
    block_on(async {
        let (addr, counters) = spawn_mock_ollama_server(None).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest_path = workspace_root().join("components/ollama-connect/manifest.toml");
        registry
            .install_with_options(
                &engine,
                ollama_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install");

        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([(
                "ollama_base_url".to_owned(),
                format!("http://{addr}").into(),
            )]),
        );

        // 1. Read-only profile hides and blocks ollama_delete_model
        let ro_profile = ProfileBundle::parse_toml(
            r#"
[profile.reader]
description = "Read-only Ollama observer"
max_access_level = "read_only"
"#,
        )
        .expect("profile")
        .get("reader");

        let ro_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: ro_profile,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: components.clone(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("ro dispatcher");
        assert_eq!(ro_disp.list_tools().len(), 4);
        let denied = ro_disp
            .invoke(DispatchRequest {
                request_id: Some("d0".to_owned()),
                tool_name: "ollama_delete_model".to_owned(),
                arguments: json!({ "model": "old:latest" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("read-only must block delete");
        assert_eq!(denied.category(), "PermissionError");

        // 2. Unrestricted dispatcher: HITL challenge -> confirm -> DELETE /api/delete
        let approvals = Arc::new(ApprovalStore::new());
        let disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: components.clone(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        // dry_run succeeds without HITL or HTTP call
        let dry_del = disp
            .invoke(DispatchRequest {
                request_id: Some("d1".to_owned()),
                tool_name: "ollama_delete_model".to_owned(),
                arguments: json!({ "model": "old:latest" }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry_run delete");
        let dry_sc = dry_del.structured_content.expect("sc");
        assert_eq!(dry_sc["dry_run"], true);
        assert_eq!(dry_sc["deleted"], false);
        assert_eq!(counters.delete_calls.load(Ordering::SeqCst), 0);

        // Live delete without approval returns ApprovalRequiredError
        let err = disp
            .invoke(DispatchRequest {
                request_id: Some("d2".to_owned()),
                tool_name: "ollama_delete_model".to_owned(),
                arguments: json!({ "model": "old:latest" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("must require HITL approval");
        let approval_id = match err {
            DispatcherError::Policy(PolicyError::ApprovalRequired(challenge)) => {
                challenge.approval_id
            }
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        assert_eq!(counters.delete_calls.load(Ordering::SeqCst), 0);

        // Confirm out-of-band and re-execute
        approvals
            .confirm(&approval_id)
            .expect("confirm out-of-band");
        let deleted = disp
            .invoke(DispatchRequest {
                request_id: Some("d3".to_owned()),
                tool_name: "ollama_delete_model".to_owned(),
                arguments: json!({ "model": "old:latest" }),
                dry_run: false,
                approval_id: Some(approval_id),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("confirmed delete");
        assert_eq!(deleted.structured_content.expect("sc")["deleted"], true);
        assert_eq!(counters.delete_calls.load(Ordering::SeqCst), 1);

        // 3. Shadow mode intercepts destructive delete without hitting server
        let shadow_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components,
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                shadow_mode: true,
                ..GuardrailConfig::default()
            },
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("shadow dispatcher");
        let shadowed = shadow_disp
            .invoke(DispatchRequest {
                request_id: Some("d4".to_owned()),
                tool_name: "ollama_delete_model".to_owned(),
                arguments: json!({ "model": "keep:latest" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadow delete");
        assert_eq!(shadowed.structured_content.expect("sc")["shadowed"], true);
        assert_eq!(counters.delete_calls.load(Ordering::SeqCst), 1);
    });
}

// ollama-connect AC-5: Optional ollama_api_key Bearer auth is redacted in telemetry/errors and ollama-connect coexists with agy/opencode/claude connectors with zero collisions
#[test]
fn test_ollama_connect_bearer_redaction_and_multi_connector_coexistence() {
    block_on(async {
        let api_key = "ollama-secret-token-xyz-987";
        let (addr, _counters) = spawn_mock_ollama_server(Some(api_key)).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let root = workspace_root();
        registry
            .install_with_options(
                &engine,
                ollama_connect_wasm(),
                &root.join("components/ollama-connect/manifest.toml"),
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install ollama");
        registry
            .install(
                &engine,
                agy_connect_wasm(),
                &root.join("components/agy-connect/manifest.toml"),
            )
            .await
            .expect("install agy");
        registry
            .install(
                &engine,
                opencode_connect_wasm(),
                &root.join("components/opencode-connect/manifest.toml"),
            )
            .await
            .expect("install opencode");
        registry
            .install(
                &engine,
                claude_connect_wasm(),
                &root.join("components/claude-connect/manifest.toml"),
            )
            .await
            .expect("install claude");

        // 1. Authenticated Ollama call succeeds and does not leak secret to telemetry
        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("ollama_api_key".to_owned(), api_key.into()),
            ]),
        );

        let disp = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry: registry.clone(),
                engine: Arc::clone(&engine),
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile {
                    programs: Default::default(),
                    components,
                    remote_mcp: BTreeMap::new(),
                    legacy_stdio: BTreeMap::new(),
                    remote_a2a: BTreeMap::new(),
                    limits: Default::default(),
                    secrets: Default::default(),
                    default_profile: None,
                },
                approval_store: Arc::new(ApprovalStore::new()),
                guardrails: GuardrailConfig::default(),
                telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            })
            .expect("unified dispatcher"),
        );

        // 5 agy + 11 opencode + 3 claude + 7 ollama = 26 distinct tools
        assert_eq!(disp.list_tools().len(), 26);

        let srv = Arc::new(McpServer::new(Arc::clone(&disp)));
        let resps = mcp_exchange(
            srv,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ollama_list_models","arguments":{}}}),
            ],
        )
        .await;

        let listed = resps.iter().find(|r| r["id"] == 1).expect("list")["result"]["tools"]
            .as_array()
            .expect("tools");
        assert_eq!(listed.len(), 26);

        let call_resp = resps.iter().find(|r| r["id"] == 2).expect("call");
        assert_ne!(call_resp["result"]["isError"], true);
        assert_eq!(
            call_resp["result"]["structuredContent"]["service"],
            "ollama"
        );

        // 1b. Upstream 503 echoing the registered api_key must be scrubbed from telemetry.
        let err_503 = disp
            .invoke(DispatchRequest {
                request_id: Some("auth-503".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({ "model": "trigger-503", "prompt": "hi" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("503 should fail");
        assert_eq!(err_503.to_structured_json()["retryable"], true);
        assert!(
            !err_503.to_string().contains(api_key),
            "ollama_api_key leaked into 503 error: {err_503}"
        );

        // 2. Wrong Bearer token triggers 401 echoing the sent Authorization header, which host must scrub from telemetry
        let mut bad_components = BTreeMap::new();
        bad_components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("ollama_api_key".to_owned(), "wrong-secret-000".into()),
            ]),
        );
        let bad_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: bad_components,
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("bad dispatcher");

        let unauth = bad_disp
            .invoke(DispatchRequest {
                request_id: Some("auth-fail".to_owned()),
                tool_name: "ollama_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("wrong bearer token must fail with 401");
        let unauth_json = unauth.to_structured_json();
        assert_eq!(unauth_json["retryable"], false);
        assert_eq!(unauth_json["code"], "OLLAMA_UPSTREAM_ERROR");
        assert!(!unauth.to_string().contains("wrong-secret-000"));

        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("serialize event");
            assert!(
                !line.contains(api_key),
                "ollama_api_key leaked into telemetry: {line}"
            );
            assert!(
                !line.contains("wrong-secret-000"),
                "wrong ollama_api_key leaked into telemetry: {line}"
            );
        }
    });
}

// ollama-connect AC-6: Missing model without config fallback returns deterministic permanent MISSING_MODEL error and workspace root excludes standalone component cleanly
#[test]
fn test_ollama_connect_missing_model_and_workspace_exclusion() {
    block_on(async {
        let root_toml = fs::read_to_string(workspace_root().join("Cargo.toml")).expect("root toml");
        assert!(root_toml.contains("\"components/ollama-connect\""));

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest_path = workspace_root().join("components/ollama-connect/manifest.toml");
        registry
            .install(&engine, ollama_connect_wasm(), &manifest_path)
            .await
            .expect("install");

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        let err = disp
            .invoke(DispatchRequest {
                request_id: Some("mm1".to_owned()),
                tool_name: "ollama_chat".to_owned(),
                arguments: json!({ "prompt": "Hello without model" }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("missing model must fail");
        let err_json = err.to_structured_json();
        assert_eq!(err_json["retryable"], false);
        assert_eq!(err_json["code"], "MISSING_MODEL");
    });
}
