use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::ApprovalStore;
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

fn agy_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("agy-connect", "wasmcp_agy_connect"))
        .as_path()
}

fn opencode_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("opencode-connect", "wasmcp_opencode_connect"))
        .as_path()
}

fn claude_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("claude-connect", "wasmcp_claude_connect"))
        .as_path()
}

fn ollama_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("ollama-connect", "wasmcp_ollama_connect"))
        .as_path()
}

fn openrouter_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("openrouter-connect", "wasmcp_openrouter_connect"))
        .as_path()
}

async fn install_all_five(registry: &Registry, engine: &RuntimeEngine, addr: SocketAddr) {
    let root = workspace_root();
    let options = InstallOptions {
        extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
        ..InstallOptions::default()
    };
    for (dir, wasm) in [
        ("agy-connect", agy_wasm()),
        ("opencode-connect", opencode_wasm()),
        ("claude-connect", claude_wasm()),
        ("ollama-connect", ollama_wasm()),
        ("openrouter-connect", openrouter_wasm()),
    ] {
        registry
            .install_with_options(
                engine,
                wasm,
                &root.join(format!("components/{dir}/manifest.toml")),
                &options,
            )
            .await
            .unwrap_or_else(|e| panic!("install {dir}: {e}"));
    }
}

#[derive(Default)]
struct UnifiedMockCounters {
    total_calls: AtomicUsize,
}

/// The host removes an inserted secret from the response, so the mock reports the received header
/// in reverse. The test can still compare it exactly.
fn reversed(text: &str) -> String {
    text.chars().rev().collect()
}

async fn spawn_unified_mock(echo_secret_on_error: bool) -> (SocketAddr, Arc<UnifiedMockCounters>) {
    let counters = Arc::new(UnifiedMockCounters::default());

    let c1 = Arc::clone(&counters);
    let c2 = Arc::clone(&counters);
    let c3 = Arc::clone(&counters);
    let c4 = Arc::clone(&counters);
    let c5 = Arc::clone(&counters);

    let app = Router::new()
        // Ollama: GET /api/tags
        .route(
            "/api/tags",
            get(move |headers: HeaderMap| {
                let c = Arc::clone(&c1);
                async move {
                    c.total_calls.fetch_add(1, Ordering::SeqCst);
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if echo_secret_on_error {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": format!("ollama err auth={auth}") })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "models": [{ "name": "qwen3-coder:30b" }],
                            "seen_auth": reversed(&auth)
                        })),
                    )
                }
            }),
        )
        // Claude: GET /v1/models
        .route(
            "/v1/models",
            get(move |headers: HeaderMap| {
                let c = Arc::clone(&c2);
                async move {
                    c.total_calls.fetch_add(1, Ordering::SeqCst);
                    let x_key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if echo_secret_on_error {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": format!("claude err key={x_key}") })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{ "id": "local-claude-compat" }],
                            "seen_x_api_key": reversed(&x_key)
                        })),
                    )
                }
            }),
        )
        // OpenRouter: GET /api/v1/models
        .route(
            "/api/v1/models",
            get(move |headers: HeaderMap| {
                let c = Arc::clone(&c3);
                async move {
                    c.total_calls.fetch_add(1, Ordering::SeqCst);
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if echo_secret_on_error {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({ "error": format!("openrouter err auth={auth}") })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{ "id": "local-vllm/qwen3", "name": "Local Qwen3" }],
                            "seen_auth": reversed(&auth)
                        })),
                    )
                }
            }),
        )
        // OpenCode: GET /api/session
        .route(
            "/api/session",
            get(move |headers: HeaderMap| {
                let c = Arc::clone(&c4);
                async move {
                    c.total_calls.fetch_add(1, Ordering::SeqCst);
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if echo_secret_on_error {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": format!("opencode err auth={auth}") })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "sessions": [{ "id": "ses-1" }],
                            "seen_auth": reversed(&auth)
                        })),
                    )
                }
            }),
        )
        // Antigravity: POST /product.v1.ConversationService/ListConversations
        .route(
            "/product.v1.ConversationService/ListConversations",
            post(move |headers: HeaderMap, Json(_body): Json<Value>| {
                let c = Arc::clone(&c5);
                async move {
                    c.total_calls.fetch_add(1, Ordering::SeqCst);
                    let csrf = headers
                        .get("x-antigravity-csrf-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if echo_secret_on_error {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "error": format!("agy err csrf={csrf} auth={auth}")
                            })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "conversations": [{ "id": "conv-1" }],
                            "seen_csrf": reversed(&csrf),
                            "seen_auth": reversed(&auth)
                        })),
                    )
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock");
    });
    (addr, counters)
}

// connectors-cloud-local AC-1: Registry::install_with_options appends explicit validated outbound allowlist entries and rejects host or non-loopback port wildcards
#[test]
fn test_install_with_options_allow_outbound_validation() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let manifest_path = workspace_root().join("components/opencode-connect/manifest.toml");

        // Reject host wildcard
        let err_wild_host = registry
            .install_with_options(
                &engine,
                opencode_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec!["*:443".to_owned()],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect_err("host wildcard must be rejected");
        assert!(
            err_wild_host.to_string().contains("invalid outbound"),
            "unexpected error: {err_wild_host}"
        );

        // Reject non-loopback port wildcard
        let err_wild_port = registry
            .install_with_options(
                &engine,
                opencode_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec!["opencode.example.com:*".to_owned()],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect_err("non-loopback port wildcard must be rejected");
        assert!(
            err_wild_port.to_string().contains("loopback"),
            "unexpected error: {err_wild_port}"
        );

        // Accept explicit host:port and deduplicate existing loopback entries
        let installed = registry
            .install_with_options(
                &engine,
                opencode_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![
                        "opencode.example.com:443".to_owned(),
                        "localhost:49374".to_owned(),
                        "opencode.example.com:443".to_owned(),
                    ],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install with explicit extra outbound");
        let saved_raw = fs::read_to_string(reg_dir.path().join(&installed.manifest_file))
            .expect("read installed manifest");
        let saved = ComponentManifest::parse_toml(&saved_raw).expect("parse saved manifest");
        assert_eq!(
            saved.permissions.network.outbound,
            vec![
                "127.0.0.1:49374".to_owned(),
                "localhost:49374".to_owned(),
                "opencode.example.com:443".to_owned(),
            ]
        );
    });
}

// connectors-cloud-local AC-2: All 5 connector production manifests enforce zero fs/state/process permissions, permit loopback plus official cloud endpoints, and declare mode/auth keys
// connector-loopback-ports AC-1: all five built-in connector manifests use exact loopback ports and no wildcard port
#[test]
fn test_all_five_connector_manifests_support_cloud_and_local() {
    let root = workspace_root();
    let specs: &[(&str, &[&str], &[&str])] = &[
        (
            "ollama-connect",
            &["127.0.0.1:11434", "localhost:11434", "ollama.com:443"],
            &["ollama_mode", "ollama_base_url", "ollama_api_key"],
        ),
        (
            "claude-connect",
            &[
                "api.anthropic.com:443",
                "127.0.0.1:11434",
                "localhost:11434",
            ],
            &["claude_mode", "anthropic_base_url", "anthropic_api_key"],
        ),
        (
            "openrouter-connect",
            &["openrouter.ai:443", "127.0.0.1:11434", "localhost:11434"],
            &[
                "openrouter_mode",
                "openrouter_base_url",
                "openrouter_api_key",
            ],
        ),
        (
            "opencode-connect",
            &["127.0.0.1:49374", "localhost:49374"],
            &[
                "opencode_mode",
                "opencode_url",
                "opencode_api_key",
                "opencode_password",
            ],
        ),
        (
            "agy-connect",
            &[],
            &["agy_mode", "agy_address", "agy_csrf_token", "agy_api_key"],
        ),
    ];

    for (dir, expected_outbound, expected_keys) in specs {
        let raw = fs::read_to_string(root.join(format!("components/{dir}/manifest.toml")))
            .expect("read manifest");
        assert!(
            !raw.contains(":*"),
            "{dir} manifest must not contain a wildcard port"
        );
        let manifest = ComponentManifest::parse_toml(&raw).expect("parse manifest");
        assert_eq!(manifest.id, *dir);
        assert!(manifest.permissions.filesystem.read.is_empty());
        assert!(manifest.permissions.filesystem.write.is_empty());
        assert!(!manifest.permissions.state.enabled);
        assert!(!manifest.permissions.process.execute);
        assert_eq!(
            manifest.permissions.network.outbound,
            expected_outbound
                .iter()
                .map(|e| (*e).to_owned())
                .collect::<Vec<_>>(),
            "{dir} manifest outbound allowlist mismatch"
        );
        for key in *expected_keys {
            assert!(
                manifest.config.is_declared(key),
                "{dir} manifest missing config key `{key}`"
            );
        }
    }
}

// connectors-cloud-local AC-3: All 5 connectors support local mode over production manifests (zero API key for ollama/claude/openrouter/opencode) and reject invalid mode values
#[test]
fn test_all_five_connectors_local_mode_and_invalid_mode_rejection() {
    block_on(async {
        let (addr, counters) = spawn_unified_mock(false).await;
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        install_all_five(&registry, &engine, addr).await;

        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                ("ollama_mode".to_owned(), "local".into()),
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
            ]),
        );
        components.insert(
            "claude-connect".to_owned(),
            HashMap::from([
                ("claude_mode".to_owned(), "local".into()),
                (
                    "anthropic_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
            ]),
        );
        components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_mode".to_owned(), "local".into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
            ]),
        );
        components.insert(
            "opencode-connect".to_owned(),
            HashMap::from([
                ("opencode_mode".to_owned(), "local".into()),
                ("opencode_url".to_owned(), format!("http://{addr}").into()),
            ]),
        );
        components.insert(
            "agy-connect".to_owned(),
            HashMap::from([
                ("agy_mode".to_owned(), "local".into()),
                ("agy_address".to_owned(), addr.to_string().into()),
                ("agy_csrf_token".to_owned(), "local-csrf-token".into()),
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
        .expect("local dispatcher");

        for tool in [
            "ollama_list_models",
            "claude_list_models",
            "openrouter_list_models",
            "opencode_list_sessions",
            "agy_list_conversations",
        ] {
            let res = disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("local-{tool}")),
                    tool_name: tool.to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .unwrap_or_else(|e| panic!("local call `{tool}` failed: {e}"));
            assert!(res.structured_content.is_some());
        }
        assert_eq!(counters.total_calls.load(Ordering::SeqCst), 5);

        // Invalid mode rejected deterministically with permanent INVALID_CONFIG for all 5
        let mut bad_modes = BTreeMap::new();
        for (cid, mode_key) in [
            ("ollama-connect", "ollama_mode"),
            ("claude-connect", "claude_mode"),
            ("openrouter-connect", "openrouter_mode"),
            ("opencode-connect", "opencode_mode"),
            ("agy-connect", "agy_mode"),
        ] {
            bad_modes.insert(
                cid.to_owned(),
                HashMap::from([(mode_key.to_owned(), "hybrid".into())]),
            );
        }
        let bad_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: bad_modes,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("bad mode dispatcher");

        for tool in [
            "ollama_list_models",
            "claude_list_models",
            "openrouter_list_models",
            "opencode_list_sessions",
            "agy_list_conversations",
        ] {
            let err = bad_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("badmode-{tool}")),
                    tool_name: tool.to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("invalid mode must fail");
            let j = err.to_structured_json();
            assert_eq!(j["code"], "INVALID_CONFIG", "tool `{tool}` error: {j}");
            assert_eq!(j["retryable"], false);
        }
    });
}

// connectors-cloud-local AC-4: All 5 connectors enforce fail-closed authentication in cloud mode and support Bearer and existing auth schemes
#[test]
fn test_all_five_connectors_cloud_fail_closed_and_bearer_auth() {
    block_on(async {
        let (addr, counters) = spawn_unified_mock(false).await;
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        install_all_five(&registry, &engine, addr).await;

        // 1. Cloud mode WITHOUT credentials must fail closed with MISSING_CONFIG and 0 HTTP calls
        let mut unauth_cloud = BTreeMap::new();
        unauth_cloud.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                ("ollama_mode".to_owned(), "cloud".into()),
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
            ]),
        );
        unauth_cloud.insert(
            "claude-connect".to_owned(),
            HashMap::from([
                ("claude_mode".to_owned(), "cloud".into()),
                (
                    "anthropic_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
            ]),
        );
        unauth_cloud.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_mode".to_owned(), "cloud".into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
            ]),
        );
        unauth_cloud.insert(
            "opencode-connect".to_owned(),
            HashMap::from([
                ("opencode_mode".to_owned(), "cloud".into()),
                ("opencode_url".to_owned(), format!("http://{addr}").into()),
            ]),
        );
        unauth_cloud.insert(
            "agy-connect".to_owned(),
            HashMap::from([
                ("agy_mode".to_owned(), "cloud".into()),
                ("agy_address".to_owned(), format!("http://{addr}").into()),
            ]),
        );

        let fail_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: unauth_cloud,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("unauth cloud dispatcher");

        for tool in [
            "ollama_list_models",
            "claude_list_models",
            "openrouter_list_models",
            "opencode_list_sessions",
            "agy_list_conversations",
        ] {
            let err = fail_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("cloud-unauth-{tool}")),
                    tool_name: tool.to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("cloud call without credentials must fail closed");
            let j = err.to_structured_json();
            assert_eq!(j["code"], "MISSING_CONFIG", "tool `{tool}`: {j}");
            assert_eq!(j["retryable"], false);
        }
        assert_eq!(
            counters.total_calls.load(Ordering::SeqCst),
            0,
            "fail-closed auth must never issue outbound HTTP calls"
        );

        // 2. Cloud mode WITH credentials (including Bearer for opencode & agy) succeeds
        let mut auth_cloud = BTreeMap::new();
        auth_cloud.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                ("ollama_mode".to_owned(), "cloud".into()),
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("ollama_api_key".to_owned(), "ollama-cloud-tok".into()),
            ]),
        );
        auth_cloud.insert(
            "claude-connect".to_owned(),
            HashMap::from([
                ("claude_mode".to_owned(), "cloud".into()),
                (
                    "anthropic_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("anthropic_api_key".to_owned(), "sk-ant-cloud-tok".into()),
            ]),
        );
        auth_cloud.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                ("openrouter_mode".to_owned(), "cloud".into()),
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
                ("openrouter_api_key".to_owned(), "sk-or-cloud-tok".into()),
            ]),
        );
        auth_cloud.insert(
            "opencode-connect".to_owned(),
            HashMap::from([
                ("opencode_mode".to_owned(), "cloud".into()),
                ("opencode_url".to_owned(), format!("http://{addr}").into()),
                ("opencode_api_key".to_owned(), "oc-bearer-cloud-tok".into()),
            ]),
        );
        auth_cloud.insert(
            "agy-connect".to_owned(),
            HashMap::from([
                ("agy_mode".to_owned(), "cloud".into()),
                ("agy_address".to_owned(), format!("http://{addr}").into()),
                ("agy_api_key".to_owned(), "agy-bearer-cloud-tok".into()),
            ]),
        );

        let ok_disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: auth_cloud,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("auth cloud dispatcher");

        let agy_res = ok_disp
            .invoke(DispatchRequest {
                request_id: Some("cloud-agy".to_owned()),
                tool_name: "agy_list_conversations".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("agy bearer cloud call");
        assert_eq!(
            agy_res.structured_content.expect("sc")["result"]["seen_auth"],
            reversed("Bearer agy-bearer-cloud-tok")
        );

        let oc_res = ok_disp
            .invoke(DispatchRequest {
                request_id: Some("cloud-oc".to_owned()),
                tool_name: "opencode_list_sessions".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("opencode bearer cloud call");
        assert_eq!(
            oc_res.structured_content.expect("sc")["result"]["seen_auth"],
            reversed("Bearer oc-bearer-cloud-tok")
        );

        let claude_res = ok_disp
            .invoke(DispatchRequest {
                request_id: Some("cloud-claude".to_owned()),
                tool_name: "claude_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("claude cloud call");
        assert_eq!(
            claude_res.structured_content.expect("sc")["models"]["seen_x_api_key"],
            reversed("sk-ant-cloud-tok")
        );

        for tool in ["ollama_list_models", "openrouter_list_models"] {
            ok_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("cloud-{tool}")),
                    tool_name: tool.to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .unwrap_or_else(|e| panic!("cloud call `{tool}` failed: {e}"));
        }
        assert_eq!(counters.total_calls.load(Ordering::SeqCst), 5);
    });
}

// connectors-cloud-local AC-5: All 5 connectors scrub credentials from guest upstream errors and host telemetry
#[test]
fn test_all_five_connectors_scrub_secrets_in_errors_and_telemetry() {
    block_on(async {
        let (addr, _counters) = spawn_unified_mock(true).await;
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        install_all_five(&registry, &engine, addr).await;

        let secrets = [
            "sec-ollama-999",
            "sec-claude-888",
            "sec-openrouter-777",
            "sec-opencode-666",
            "sec-agy-csrf-555",
            "sec-agy-bearer-444",
        ];

        let mut components = BTreeMap::new();
        components.insert(
            "ollama-connect".to_owned(),
            HashMap::from([
                (
                    "ollama_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("ollama_api_key".to_owned(), secrets[0].into()),
            ]),
        );
        components.insert(
            "claude-connect".to_owned(),
            HashMap::from([
                (
                    "anthropic_base_url".to_owned(),
                    format!("http://{addr}").into(),
                ),
                ("anthropic_api_key".to_owned(), secrets[1].into()),
            ]),
        );
        components.insert(
            "openrouter-connect".to_owned(),
            HashMap::from([
                (
                    "openrouter_base_url".to_owned(),
                    format!("http://{addr}/api/v1").into(),
                ),
                ("openrouter_api_key".to_owned(), secrets[2].into()),
            ]),
        );
        components.insert(
            "opencode-connect".to_owned(),
            HashMap::from([
                ("opencode_url".to_owned(), format!("http://{addr}").into()),
                ("opencode_api_key".to_owned(), secrets[3].into()),
            ]),
        );
        components.insert(
            "agy-connect".to_owned(),
            HashMap::from([
                ("agy_address".to_owned(), format!("http://{addr}").into()),
                ("agy_csrf_token".to_owned(), secrets[4].into()),
                ("agy_api_key".to_owned(), secrets[5].into()),
            ]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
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
        .expect("scrub dispatcher");

        for tool in [
            "ollama_list_models",
            "claude_list_models",
            "openrouter_list_models",
            "opencode_list_sessions",
            "agy_list_conversations",
        ] {
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("scrub-{tool}")),
                    tool_name: tool.to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("mock error expected");
            let msg = err.to_string();
            for s in secrets {
                assert!(
                    !msg.contains(s),
                    "secret `{s}` leaked into guest error for `{tool}`: {msg}"
                );
            }
        }

        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("serialize");
            for s in secrets {
                assert!(
                    !line.contains(s),
                    "secret `{s}` leaked into host telemetry: {line}"
                );
            }
        }
    });
}

// connectors-cloud-local AC-6: All 5 connector READMEs document Local Mode, Cloud Mode, and --allow-outbound self-hosted setup
#[test]
fn test_all_five_connector_readmes_document_cloud_and_local() {
    let root = workspace_root();
    for (dir, mode_key) in [
        ("ollama-connect", "ollama_mode"),
        ("claude-connect", "claude_mode"),
        ("openrouter-connect", "openrouter_mode"),
        ("opencode-connect", "opencode_mode"),
        ("agy-connect", "agy_mode"),
    ] {
        let readme = fs::read_to_string(root.join(format!("components/{dir}/README.md")))
            .expect("read README");
        for needle in [mode_key, "--allow-outbound", "Local Mode", "Cloud"] {
            assert!(
                readme.contains(needle),
                "components/{dir}/README.md missing `{needle}`"
            );
        }
    }

    let index_readme =
        fs::read_to_string(root.join("components/README.md")).expect("read components/README.md");
    for entry in [
        "filesystem/README.md",
        "git/README.md",
        "memory/README.md",
        "sqlite/README.md",
        "ollama-connect/README.md",
        "claude-connect/README.md",
        "openrouter-connect/README.md",
        "opencode-connect/README.md",
        "agy-connect/README.md",
        "ref-agent/README.md",
        "ref-ts/README.md",
        "--allow-outbound",
        "wasmcp_tool",
    ] {
        assert!(
            index_readme.contains(entry),
            "components/README.md missing `{entry}`"
        );
    }
}

/// Calls one read-only tool of every connector with the same address and returns the errors.
async fn errors_for_address(
    registry: &Registry,
    engine: &Arc<RuntimeEngine>,
    sink: &Arc<BufferSink>,
    address: &str,
) -> Vec<(&'static str, serde_json::Value)> {
    let mut errors = Vec::new();
    for (component, mode_key, key, tool) in [
        (
            "ollama-connect",
            "ollama_mode",
            "ollama_base_url",
            "ollama_list_models",
        ),
        (
            "claude-connect",
            "claude_mode",
            "anthropic_base_url",
            "claude_list_models",
        ),
        (
            "openrouter-connect",
            "openrouter_mode",
            "openrouter_base_url",
            "openrouter_list_models",
        ),
        (
            "opencode-connect",
            "opencode_mode",
            "opencode_url",
            "opencode_list_sessions",
        ),
        (
            "agy-connect",
            "agy_mode",
            "agy_address",
            "agy_list_conversations",
        ),
    ] {
        let mut config = HashMap::from([
            (mode_key.to_owned(), "local".into()),
            (key.to_owned(), address.to_owned().into()),
        ]);
        if component == "agy-connect" {
            // Always needs a credential; the others run without one on loopback addresses.
            config.insert("agy_csrf_token".to_owned(), "local-csrf-token".into());
        }
        let dispatcher = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components: BTreeMap::from([(component.to_owned(), config)]),
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher");
        let err = dispatcher
            .invoke(DispatchRequest {
                request_id: None,
                tool_name: tool.to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err(tool);
        errors.push((tool, err.to_structured_json()));
    }
    errors
}

// strict-connector-urls AC-2: no connector sends a request to an address it cannot judge
#[test]
fn test_connectors_refuse_ambiguous_addresses() {
    block_on(async {
        let (addr, counters) = spawn_unified_mock(false).await;
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        install_all_five(&registry, &engine, addr).await;
        for address in [
            format!("http://{addr}\\@127.0.0.1"),
            format!("http://user:hunter2@{addr}"),
            format!("http://{addr}/admin#"),
            format!("http://{addr}?x=1"),
            format!("ftp://{addr}"),
        ] {
            for (tool, err) in errors_for_address(&registry, &engine, &sink, &address).await {
                assert_eq!(err["code"], "INVALID_CONFIG", "{tool} {address}: {err}");
                assert_eq!(err["retryable"], false);
                assert!(!err.to_string().contains("hunter2"), "{err}");
            }
        }
        assert_eq!(counters.total_calls.load(Ordering::SeqCst), 0);
    });
}

// strict-connector-urls AC-3: a large error page does not flood the model context
#[test]
fn test_connectors_shorten_error_answers() {
    block_on(async {
        let app = axum::Router::new().fallback(|| async {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "ü".repeat(100_000),
            )
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(listener, app).await });
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        install_all_five(&registry, &engine, addr).await;
        let address = format!("http://{addr}");
        for (tool, err) in errors_for_address(&registry, &engine, &sink, &address).await {
            let text = err.to_string();
            assert!(text.contains("truncated, 200000 bytes total"), "{tool}");
            assert!(text.len() < 5000, "{tool}: {} bytes", text.len());
            assert_eq!(err["retryable"], true, "{tool}");
        }
    });
}

// strict-connector-urls AC-4: every HTTP connector documents its address rule and error limit
#[test]
fn test_connector_readmes_describe_addresses() {
    for name in ["agy", "claude", "ollama", "omlx", "opencode", "openrouter"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../components/{name}-connect/README.md"));
        let readme = std::fs::read_to_string(&path).expect("README");
        for text in ["`INVALID_CONFIG`", "without user name", "2048 bytes"] {
            assert!(readme.contains(text), "{name}-connect: {text}");
        }
    }
}
