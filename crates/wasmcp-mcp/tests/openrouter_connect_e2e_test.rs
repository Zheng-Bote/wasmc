use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::McpServer;
use wasmcp_policy::{ApprovalStore, ProfileBundle};
use wasmcp_runtime::{ComponentManifest, Registry, RuntimeEngine};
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

fn openrouter_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("openrouter-connect", "wasmcp_openrouter_connect"))
        .as_path()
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

fn write_loopback_openrouter_manifest(dir: &Path) -> PathBuf {
    let path = dir.join("openrouter-loopback-manifest.toml");
    let toml = r#"
id = "openrouter-connect"
version = "0.3.0"
component = "wasmcp_openrouter_connect.wasm"

[permissions.network]
outbound = ["127.0.0.1:*"]

[config]
required_keys = ["openrouter_api_key"]
secret_keys = ["openrouter_api_key"]
optional_keys = [
  "openrouter_base_url",
  "openrouter_default_model",
  "openrouter_embed_model",
  "openrouter_site_url",
  "openrouter_app_name",
]
"#;
    fs::write(&path, toml).expect("write loopback manifest");
    path
}

#[derive(Default)]
struct MockCounters {
    models_calls: AtomicUsize,
    key_calls: AtomicUsize,
    generation_calls: AtomicUsize,
    embeddings_calls: AtomicUsize,
    chat_calls: AtomicUsize,
}

async fn spawn_mock_openrouter_server(
    expected_api_key: &'static str,
    expected_site_url: Option<&'static str>,
    expected_app_name: &'static str,
) -> (SocketAddr, Arc<MockCounters>) {
    let counters = Arc::new(MockCounters::default());
    let models_counter = Arc::clone(&counters);
    let key_counter = Arc::clone(&counters);
    let gen_counter = Arc::clone(&counters);
    let emb_counter = Arc::clone(&counters);
    let chat_counter = Arc::clone(&counters);

    let check_headers = move |headers: &HeaderMap| -> Result<(), (StatusCode, Json<Value>)> {
        let expected_auth = format!("Bearer {expected_api_key}");
        let got_auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got_auth != expected_auth {
            return Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": { "message": format!("unauthorized header `{got_auth}`") }
                })),
            ));
        }

        let got_title = headers
            .get("x-title")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got_title != expected_app_name {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": { "message": format!("unexpected X-Title `{got_title}`") }
                })),
            ));
        }

        if let Some(site) = expected_site_url {
            let got_referer = headers
                .get("http-referer")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if got_referer != site {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": { "message": format!("unexpected HTTP-Referer `{got_referer}`") }
                    })),
                ));
            }
        }
        Ok(())
    };

    let app = Router::new()
        .route(
            "/api/v1/models",
            get(move |headers: HeaderMap| {
                let models_counter = Arc::clone(&models_counter);
                async move {
                    if let Err(e) = check_headers(&headers) {
                        return e;
                    }
                    models_counter.models_calls.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [
                                {
                                    "id": "anthropic/claude-sonnet-4",
                                    "name": "Anthropic: Claude Sonnet 4",
                                    "context_length": 200_000
                                },
                                {
                                    "id": "anthropic/claude-3.5-haiku",
                                    "name": "Anthropic: Claude 3.5 Haiku",
                                    "context_length": 200_000
                                },
                                {
                                    "id": "openai/gpt-4o-mini",
                                    "name": "OpenAI: GPT-4o-mini",
                                    "context_length": 128_000
                                }
                            ]
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/key",
            get(move |headers: HeaderMap| {
                let key_counter = Arc::clone(&key_counter);
                async move {
                    if let Err(e) = check_headers(&headers) {
                        return e;
                    }
                    key_counter.key_calls.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": {
                                "label": "sk-or-v1-test",
                                "usage": 1.25,
                                "limit": 25.0,
                                "is_free_tier": false
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/generation",
            get(move |headers: HeaderMap, uri: Uri| {
                let gen_counter = Arc::clone(&gen_counter);
                async move {
                    if let Err(e) = check_headers(&headers) {
                        return e;
                    }
                    gen_counter.generation_calls.fetch_add(1, Ordering::SeqCst);
                    let id = uri
                        .query()
                        .unwrap_or("")
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("id="))
                        .unwrap_or("")
                        .to_owned();
                    if id == "gen-missing" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "error": { "message": "generation not found" } })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": {
                                "id": id,
                                "model": "openai/gpt-4o-mini",
                                "provider_name": "OpenAI",
                                "total_cost": 0.00042,
                                "tokens_prompt": 14,
                                "tokens_completion": 22
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/embeddings",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let emb_counter = Arc::clone(&emb_counter);
                async move {
                    if let Err(e) = check_headers(&headers) {
                        return e;
                    }
                    emb_counter.embeddings_calls.fetch_add(1, Ordering::SeqCst);
                    let model = body["model"].as_str().unwrap_or("unknown").to_owned();
                    let inputs = body["input"].as_array().cloned().unwrap_or_default();
                    let dims = body["dimensions"].as_u64().unwrap_or(3) as usize;
                    let data: Vec<Value> = inputs
                        .iter()
                        .enumerate()
                        .map(|(i, _)| {
                            json!({
                                "object": "embedding",
                                "index": i,
                                "embedding": vec![0.1 + i as f64 * 0.1; dims.min(4)]
                            })
                        })
                        .collect();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "model": model,
                            "data": data,
                            "usage": {
                                "prompt_tokens": 9,
                                "total_tokens": 9
                            }
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let chat_counter = Arc::clone(&chat_counter);
                async move {
                    if let Err(e) = check_headers(&headers) {
                        return e;
                    }
                    chat_counter.chat_calls.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(body["stream"], json!(false), "stream must be false");

                    let model = body["model"].as_str().unwrap_or("unknown");
                    if model == "trigger-429" {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({
                                "error": {
                                    "message": format!("rate limit exceeded for key={expected_api_key}")
                                }
                            })),
                        );
                    }
                    if model == "trigger-503" {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "error": { "message": "upstream provider overloaded" }
                            })),
                        );
                    }
                    if model == "trigger-400" {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": { "message": "invalid parameters" }
                            })),
                        );
                    }
                    if model == "trigger-404" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({
                                "error": { "message": "model not found" }
                            })),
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
                    let resp_fmt = body
                        .get("response_format")
                        .and_then(|v| v.get("type"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");

                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "gen-1734001-abc",
                            "model": model,
                            "choices": [
                                {
                                    "index": 0,
                                    "finish_reason": "stop",
                                    "message": {
                                        "role": "assistant",
                                        "content": format!("OpenRouter({model}, sys={has_system}, fmt={resp_fmt}): {user_msg}")
                                    }
                                }
                            ],
                            "usage": {
                                "prompt_tokens": 14,
                                "completion_tokens": 22,
                                "total_tokens": 36
                            }
                        })),
                    )
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve mock openrouter");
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

// openrouter-connect AC-1: Production manifest pins egress to openrouter.ai:443 with zero fs/state/process permissions and component installs via get-tools() as Single Source of Truth
#[test]
fn test_openrouter_connect_manifest_and_install() {
    block_on(async {
        let root = workspace_root();
        let manifest_path = root.join("components/openrouter-connect/manifest.toml");
        let raw = fs::read_to_string(&manifest_path).expect("read manifest");
        let manifest = ComponentManifest::parse_toml(&raw).expect("parse manifest");

        assert_eq!(manifest.id, "openrouter-connect");
        assert!(manifest.permissions.filesystem.read.is_empty());
        assert!(manifest.permissions.filesystem.write.is_empty());
        assert!(!manifest.permissions.state.enabled);
        assert!(!manifest.permissions.process.execute);
        assert_eq!(
            manifest.permissions.network.outbound,
            vec![
                "openrouter.ai:443".to_owned(),
                "127.0.0.1:11434".to_owned(),
                "localhost:11434".to_owned(),
            ]
        );
        assert!(!raw.contains(":*"));
        assert!(manifest.config.required_keys.is_empty());
        assert!(
            manifest
                .config
                .optional_keys
                .iter()
                .any(|k| k == "openrouter_api_key")
        );

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let installed = registry
            .install(&engine, openrouter_connect_wasm(), &manifest_path)
            .await
            .expect("install openrouter-connect");
        assert_eq!(installed.tools.len(), 5);

        let names: BTreeSet<&str> = installed.tools.iter().map(|t| t.name.as_str()).collect();
        let expected: BTreeSet<&str> = [
            "openrouter_list_models",
            "openrouter_get_key_info",
            "openrouter_get_generation",
            "openrouter_embeddings",
            "openrouter_chat",
        ]
        .into_iter()
        .collect();
        assert_eq!(names, expected);

        let chat = installed
            .tools
            .iter()
            .find(|t| t.name == "openrouter_chat")
            .expect("openrouter_chat tool");
        assert!(chat.supports_dry_run);
        assert!(!chat.requires_approval);

        for tool in &installed.tools {
            let input_lower = tool.input_schema.to_ascii_lowercase();
            let output_lower = tool
                .output_schema
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            for forbidden in ["api_key", "authorization", "password", "secret"] {
                assert!(
                    !input_lower.contains(forbidden),
                    "tool `{}` input schema must not expose `{forbidden}`",
                    tool.name
                );
                assert!(
                    !output_lower.contains(forbidden),
                    "tool `{}` output schema must not expose `{forbidden}`",
                    tool.name
                );
            }
        }
    });
}

// openrouter-connect AC-2: Read-only tools work E2E against mock OpenRouter server, validate inputs, and send Bearer + HTTP-Referer + X-Title headers
#[test]
fn test_openrouter_connect_readonly_tools_and_headers() {
    block_on(async {
        let api_key = "sk-or-v1-test-readonly-123";
        let site_url = "https://wasmcp.example.dev";
        let app_name = "wasmcp-e2e";
        let (addr, counters) =
            spawn_mock_openrouter_server(api_key, Some(site_url), app_name).await;

        let tmp = TempDir::new().expect("tmp dir");
        let loopback_manifest = write_loopback_openrouter_manifest(tmp.path());
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        registry
            .install(&engine, openrouter_connect_wasm(), &loopback_manifest)
            .await
            .expect("install");

        let mut components = BTreeMap::new();
        components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_api_key".to_owned(), api_key.into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
                ("openrouter_site_url".to_owned(), site_url.into()),
                ("openrouter_app_name".to_owned(), app_name.into()),
                (
                    "openrouter_embed_model".to_owned(),
                    "openai/text-embedding-3-small".into(),
                ),
            ]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        // 1. openrouter_list_models with search + limit
        let models_res = disp
            .invoke(DispatchRequest {
                request_id: Some("r1".to_owned()),
                tool_name: "openrouter_list_models".to_owned(),
                arguments: json!({ "search": "claude", "limit": 1 }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("list models");
        let sc = models_res.structured_content.expect("sc");
        assert_eq!(sc["service"], "openrouter");
        assert_eq!(sc["total_matched"], 2);
        assert_eq!(sc["returned"], 1);
        assert_eq!(sc["models"][0]["id"], "anthropic/claude-sonnet-4");

        // 2. openrouter_get_key_info
        let key_res = disp
            .invoke(DispatchRequest {
                request_id: Some("r2".to_owned()),
                tool_name: "openrouter_get_key_info".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("get key info");
        let key_sc = key_res.structured_content.expect("sc");
        assert_eq!(key_sc["service"], "openrouter");
        assert_eq!(key_sc["key"]["usage"], 1.25);
        assert_eq!(key_sc["key"]["limit"], 25.0);

        // 3. openrouter_get_generation (valid + invalid)
        let gen_res = disp
            .invoke(DispatchRequest {
                request_id: Some("r3".to_owned()),
                tool_name: "openrouter_get_generation".to_owned(),
                arguments: json!({ "generation_id": "gen-1734001-abc" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("get generation");
        let gen_sc = gen_res.structured_content.expect("sc");
        assert_eq!(gen_sc["generation_id"], "gen-1734001-abc");
        assert_eq!(gen_sc["generation"]["provider_name"], "OpenAI");
        assert_eq!(gen_sc["generation"]["total_cost"], 0.00042);

        for bad_id in ["", "   ", "../etc/passwd", "gen&foo=bar"] {
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some("r3-bad".to_owned()),
                    tool_name: "openrouter_get_generation".to_owned(),
                    arguments: json!({ "generation_id": bad_id }),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("unsafe generation_id must be rejected");
            let j = err.to_structured_json();
            assert_eq!(j["code"], "INVALID_INPUT");
            assert_eq!(j["retryable"], false);
        }

        // 4. openrouter_embeddings (config fallback + empty rejection)
        let emb_res = disp
            .invoke(DispatchRequest {
                request_id: Some("r4".to_owned()),
                tool_name: "openrouter_embeddings".to_owned(),
                arguments: json!({
                    "texts": ["hello world", "second chunk"],
                    "dimensions": 4
                }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("embeddings");
        let emb_sc = emb_res.structured_content.expect("sc");
        assert_eq!(emb_sc["model"], "openai/text-embedding-3-small");
        assert_eq!(emb_sc["embeddings"].as_array().expect("arr").len(), 2);

        let empty_emb = disp
            .invoke(DispatchRequest {
                request_id: Some("r4-empty".to_owned()),
                tool_name: "openrouter_embeddings".to_owned(),
                arguments: json!({ "texts": ["   "] }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("empty texts must fail");
        assert_eq!(empty_emb.to_structured_json()["code"], "EMPTY_INPUT");
        assert_eq!(empty_emb.to_structured_json()["retryable"], false);

        // 5. Missing embedding model without config fallback
        let mut no_model_cfg = BTreeMap::new();
        no_model_cfg.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_api_key".to_owned(), api_key.into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
            ]),
        );
        let no_model_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: no_model_cfg,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("no-model dispatcher");
        let mm_err = no_model_disp
            .invoke(DispatchRequest {
                request_id: Some("r5".to_owned()),
                tool_name: "openrouter_embeddings".to_owned(),
                arguments: json!({ "texts": ["hello"] }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("missing model must fail");
        assert_eq!(mm_err.to_structured_json()["code"], "MISSING_MODEL");
        assert_eq!(mm_err.to_structured_json()["retryable"], false);

        assert_eq!(counters.models_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counters.key_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counters.generation_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counters.embeddings_calls.load(Ordering::SeqCst), 1);
    });
}

// openrouter-connect AC-3: openrouter_chat enforces stream: false, honors openrouter_default_model fallback, supports dry_run with zero HTTP calls, and classifies 429/5xx vs 4xx/validation errors
#[test]
fn test_openrouter_connect_chat_dry_run_and_error_classification() {
    block_on(async {
        let api_key = "sk-or-v1-test-chat-456";
        let (addr, counters) = spawn_mock_openrouter_server(api_key, None, "wasmcp").await;

        let tmp = TempDir::new().expect("tmp dir");
        let loopback_manifest = write_loopback_openrouter_manifest(tmp.path());
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        registry
            .install(&engine, openrouter_connect_wasm(), &loopback_manifest)
            .await
            .expect("install");

        let mut components = BTreeMap::new();
        components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_api_key".to_owned(), api_key.into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
                (
                    "openrouter_default_model".to_owned(),
                    "openai/gpt-4o-mini".into(),
                ),
            ]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");

        // 1. dry_run preview makes zero HTTP calls and honors openrouter_default_model
        let dry = disp
            .invoke(DispatchRequest {
                request_id: Some("c1".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({
                    "prompt": "Summarize this",
                    "system": "Be concise",
                    "response_format": "json_object"
                }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry_run chat");
        let dry_sc = dry.structured_content.expect("sc");
        assert_eq!(dry_sc["dry_run"], true);
        assert_eq!(dry_sc["model"], "openai/gpt-4o-mini");
        assert_eq!(dry_sc["finish_reason"], "dry_run");
        let preview: Value =
            serde_json::from_str(dry_sc["text"].as_str().expect("preview json")).expect("json");
        assert_eq!(preview["stream"], false);
        assert_eq!(preview["response_format"]["type"], "json_object");
        assert_eq!(counters.chat_calls.load(Ordering::SeqCst), 0);

        // 2. Live chat call uses fallback model, stream: false, system prompt, and response_format
        let live = disp
            .invoke(DispatchRequest {
                request_id: Some("c2".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({
                    "prompt": "Hello OpenRouter",
                    "system": "You are helpful.",
                    "max_tokens": 128,
                    "temperature": 0.2,
                    "response_format": "json_object"
                }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("live chat");
        let live_sc = live.structured_content.expect("sc");
        assert_eq!(live_sc["dry_run"], false);
        assert_eq!(live_sc["model"], "openai/gpt-4o-mini");
        assert_eq!(live_sc["generation_id"], "gen-1734001-abc");
        assert_eq!(live_sc["finish_reason"], "stop");
        assert_eq!(
            live_sc["text"],
            "OpenRouter(openai/gpt-4o-mini, sys=true, fmt=json_object): Hello OpenRouter"
        );
        assert_eq!(live_sc["usage"]["total_tokens"], 36);
        assert_eq!(counters.chat_calls.load(Ordering::SeqCst), 1);

        // 3. Validation failures -> retryable: false
        let bad_fmt = disp
            .invoke(DispatchRequest {
                request_id: Some("c3".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "prompt": "hi", "response_format": "xml" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("invalid response_format must fail");
        assert_eq!(bad_fmt.to_structured_json()["code"], "INVALID_INPUT");
        assert_eq!(bad_fmt.to_structured_json()["retryable"], false);

        let empty_prompt = disp
            .invoke(DispatchRequest {
                request_id: Some("c4".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "prompt": "   " }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("empty prompt must fail");
        assert_eq!(empty_prompt.to_structured_json()["code"], "EMPTY_PROMPT");
        assert_eq!(empty_prompt.to_structured_json()["retryable"], false);

        // 4. Upstream 429 & 503 -> retryable: true
        for model in ["trigger-429", "trigger-503"] {
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("c-{model}")),
                    tool_name: "openrouter_chat".to_owned(),
                    arguments: json!({ "model": model, "prompt": "hi" }),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("transient upstream error must fail");
            let j = err.to_structured_json();
            assert_eq!(j["code"], "OPENROUTER_UPSTREAM_TRANSIENT");
            assert_eq!(j["retryable"], true);
        }

        // 5. Upstream 400 & 404 -> retryable: false
        for model in ["trigger-400", "trigger-404"] {
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("c-{model}")),
                    tool_name: "openrouter_chat".to_owned(),
                    arguments: json!({ "model": model, "prompt": "hi" }),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("4xx upstream error must fail");
            let j = err.to_structured_json();
            assert_eq!(j["code"], "OPENROUTER_UPSTREAM_ERROR");
            assert_eq!(j["retryable"], false);
        }

        // 6. Missing model without config fallback -> MISSING_MODEL (retryable: false)
        let mut no_default = BTreeMap::new();
        no_default.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([("openrouter_api_key".to_owned(), api_key.into())]),
        );
        let no_default_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: no_default,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("no-default dispatcher");
        let mm = no_default_disp
            .invoke(DispatchRequest {
                request_id: Some("c-mm".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "prompt": "hello" }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("missing model must fail");
        assert_eq!(mm.to_structured_json()["code"], "MISSING_MODEL");
        assert_eq!(mm.to_structured_json()["retryable"], false);
    });
}

// openrouter-connect AC-4: openrouter_api_key is scrubbed in guest errors and telemetry, and openrouter-connect coexists with agy/opencode/claude/ollama (29 tools) under read-only profiles and shadow mode
#[test]
fn test_openrouter_connect_redaction_and_five_connector_coexistence() {
    block_on(async {
        let api_key = "sk-or-v1-super-secret-token-789";
        let wrong_key = "sk-or-v1-wrong-secret-000";
        let (addr, counters) = spawn_mock_openrouter_server(api_key, None, "wasmcp").await;

        let tmp = TempDir::new().expect("tmp dir");
        let loopback_manifest = write_loopback_openrouter_manifest(tmp.path());
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let root = workspace_root();
        registry
            .install(&engine, openrouter_connect_wasm(), &loopback_manifest)
            .await
            .expect("install openrouter");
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
        registry
            .install(
                &engine,
                ollama_connect_wasm(),
                &root.join("components/ollama-connect/manifest.toml"),
            )
            .await
            .expect("install ollama");

        let mut components = BTreeMap::new();
        components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_api_key".to_owned(), api_key.into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
                (
                    "openrouter_default_model".to_owned(),
                    "openai/gpt-4o-mini".into(),
                ),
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
                    components: components.clone(),
                    ..HostConfigFile::default()
                },
                approval_store: Arc::new(ApprovalStore::new()),
                guardrails: GuardrailConfig::default(),
                telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            })
            .expect("unified dispatcher"),
        );

        // 3 agy + 11 opencode + 3 claude + 7 ollama + 5 openrouter = 29 distinct tools
        let all_tools = disp.list_tools();
        assert_eq!(all_tools.len(), 29);
        let unique_names: BTreeSet<&str> =
            all_tools.iter().map(|t| t.metadata.name.as_str()).collect();
        assert_eq!(unique_names.len(), 29);

        // Verify via MCP JSON-RPC STDIO tools/list + tools/call
        let srv = Arc::new(McpServer::new(Arc::clone(&disp)));
        let resps = mcp_exchange(
            srv,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"openrouter_list_models","arguments":{"limit":2}}}),
            ],
        )
        .await;
        let listed = resps.iter().find(|r| r["id"] == 1).expect("list")["result"]["tools"]
            .as_array()
            .expect("tools");
        assert_eq!(listed.len(), 29);

        let call_resp = resps.iter().find(|r| r["id"] == 2).expect("call");
        assert_ne!(call_resp["result"]["isError"], true);
        assert_eq!(
            call_resp["result"]["structuredContent"]["service"],
            "openrouter"
        );
        assert_eq!(call_resp["result"]["structuredContent"]["returned"], 2);

        // Read-only Agent Profile exposes 16 read-only tools across the 5 connectors and blocks openrouter_chat
        let ro_profile = ProfileBundle::parse_toml(
            r#"
[profile.reader]
description = "Read-only observer across all 5 connectors"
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
                components: components.clone(),
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("ro dispatcher");
        // 1 agy + 5 opencode + 2 claude + 4 ollama + 4 openrouter = 16 read-only tools
        assert_eq!(ro_disp.list_tools().len(), 16);
        let denied = ro_disp
            .invoke(DispatchRequest {
                request_id: Some("ro-chat".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "prompt": "blocked" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("read-only must block openrouter_chat");
        assert_eq!(denied.category(), "PermissionError");

        // Shadow mode intercepts openrouter_chat without calling upstream
        let shadow_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: components.clone(),
                ..HostConfigFile::default()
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
                request_id: Some("sh-chat".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "prompt": "shadow test" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadow chat");
        assert_eq!(shadowed.structured_content.expect("sc")["shadowed"], true);
        assert_eq!(counters.chat_calls.load(Ordering::SeqCst), 0);

        // Upstream 429 echoing api_key must be scrubbed in both returned error and telemetry
        let err_429 = disp
            .invoke(DispatchRequest {
                request_id: Some("leak-429".to_owned()),
                tool_name: "openrouter_chat".to_owned(),
                arguments: json!({ "model": "trigger-429", "prompt": "hi" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("429 should fail");
        assert_eq!(err_429.to_structured_json()["retryable"], true);
        assert!(
            !err_429.to_string().contains(api_key),
            "openrouter_api_key leaked into 429 error: {err_429}"
        );

        // Wrong Bearer key triggers 401 echoing Authorization header; must also be scrubbed
        let mut bad_components = BTreeMap::new();
        bad_components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_api_key".to_owned(), wrong_key.into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
            ]),
        );
        let bad_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: bad_components,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("bad dispatcher");
        let unauth = bad_disp
            .invoke(DispatchRequest {
                request_id: Some("leak-401".to_owned()),
                tool_name: "openrouter_get_key_info".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("wrong key must fail with 401");
        assert_eq!(unauth.to_structured_json()["retryable"], false);
        assert_eq!(
            unauth.to_structured_json()["code"],
            "OPENROUTER_UPSTREAM_ERROR"
        );
        assert!(
            !unauth.to_string().contains(wrong_key),
            "wrong key leaked into 401 error: {unauth}"
        );

        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("serialize event");
            assert!(
                !line.contains(api_key),
                "openrouter_api_key leaked into telemetry: {line}"
            );
            assert!(
                !line.contains(wrong_key),
                "wrong openrouter_api_key leaked into telemetry: {line}"
            );
        }
    });
}

// openrouter-connect AC-5: Root Cargo.toml excludes components/openrouter-connect and README.md documents capabilities, all 5 tools, config examples, and usage
#[test]
fn test_openrouter_connect_workspace_exclusion_and_readme() {
    let root = workspace_root();
    let root_toml = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    assert!(root_toml.contains("\"components/openrouter-connect\""));

    let readme = fs::read_to_string(root.join("components/openrouter-connect/README.md"))
        .expect("read openrouter-connect README.md");
    for required in [
        "openrouter.ai:443",
        "[components.openrouter-connect]",
        "openrouter_api_key",
        "openrouter_list_models",
        "openrouter_get_key_info",
        "openrouter_get_generation",
        "openrouter_embeddings",
        "openrouter_chat",
        "max_access_level",
    ] {
        assert!(
            readme.contains(required),
            "components/openrouter-connect/README.md missing `{required}`"
        );
    }
}
