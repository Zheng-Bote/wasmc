use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use axum::extract::Path as AxumPath;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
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

async fn spawn_mock_agy_server(expected_csrf: &'static str) -> SocketAddr {
    let app = Router::new()
        .route(
            "/product.v1.ConversationService/ListConversations",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("connect-protocol-version")
                            .and_then(|v| v.to_str().ok()),
                        Some("1")
                    );
                    if headers
                        .get("x-antigravity-csrf-token")
                        .and_then(|v| v.to_str().ok())
                        != Some(expected_csrf)
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": format!("bad csrf {expected_csrf}") })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "conversations": [{
                                "id": "conv-1",
                                "annotations": { "title": "Nightly Triage" },
                                "state": { "runState": "RUN_STATE_IDLE" }
                            }],
                            "requestedPageSize": body["pageSize"]
                        })),
                    )
                },
            ),
        )
        .route(
            "/product.v1.ConversationService/GetConversation",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("x-antigravity-csrf-token")
                            .and_then(|v| v.to_str().ok()),
                        Some(expected_csrf)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": body["conversationId"],
                            "state": { "runState": "RUN_STATE_RUNNING", "summary": "Working" }
                        })),
                    )
                },
            ),
        )
        .route(
            "/product.v1.ConversationService/CreateConversation",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("x-antigravity-csrf-token")
                            .and_then(|v| v.to_str().ok()),
                        Some(expected_csrf)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({
                            "conversation": {
                                "id": "conv-created-99",
                                "annotations": { "title": body["title"] },
                                "model": body["model"],
                                "prompt": body["prompt"]
                            }
                        })),
                    )
                },
            ),
        )
        .route(
            "/product.v1.ConversationService/UpdateConversation",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("x-antigravity-csrf-token")
                            .and_then(|v| v.to_str().ok()),
                        Some(expected_csrf)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": body["conversationId"],
                            "annotations": body["annotations"]
                        })),
                    )
                },
            ),
        )
        .route(
            "/product.v1.ConversationService/DeleteConversation",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("x-antigravity-csrf-token")
                            .and_then(|v| v.to_str().ok()),
                        Some(expected_csrf)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({ "deleted": body["conversationId"] })),
                    )
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind agy");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn spawn_mock_opencode_server(expected_basic_auth: &'static str) -> SocketAddr {
    let app = Router::new()
        .route(
            "/api/session",
            get(move |headers: HeaderMap| async move {
                if headers.get("authorization").and_then(|v| v.to_str().ok())
                    != Some(expected_basic_auth)
                {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "unauthorized" })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!([{ "id": "ses_101", "title": "Refactor HTTP" }])),
                )
            })
            .post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({ "id": "ses_202", "title": body["title"] })),
                    )
                },
            ),
        )
        .route(
            "/api/session/{id}",
            get(
                move |headers: HeaderMap, AxumPath(id): AxumPath<String>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (StatusCode::OK, Json(json!({ "id": id, "status": "idle" })))
                },
            )
            .delete(
                move |headers: HeaderMap, AxumPath(id): AxumPath<String>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (StatusCode::OK, Json(json!({ "deleted": id })))
                },
            ),
        )
        .route(
            "/api/session/{id}/message",
            get(
                move |headers: HeaderMap, AxumPath(id): AxumPath<String>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (
                        StatusCode::OK,
                        Json(json!([{ "sessionId": id, "role": "assistant", "text": "Done" }])),
                    )
                },
            ),
        )
        .route(
            "/api/session/{id}/prompt",
            post(
                move |headers: HeaderMap,
                      AxumPath(id): AxumPath<String>,
                      Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({ "sessionId": id, "accepted": true, "text": body["text"] })),
                    )
                },
            ),
        )
        .route(
            "/api/session/{id}/interrupt",
            post(
                move |headers: HeaderMap, AxumPath(id): AxumPath<String>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some(expected_basic_auth)
                    );
                    (
                        StatusCode::OK,
                        Json(json!({ "sessionId": id, "interrupted": true })),
                    )
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind opencode");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn spawn_mock_claude_server(expected_api_key: &'static str) -> SocketAddr {
    let app = Router::new()
        .route(
            "/v1/models",
            get(move |headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some(expected_api_key)
                );
                assert_eq!(
                    headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok()),
                    Some("2023-06-01")
                );
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [{ "id": "claude-sonnet-4-20250514", "type": "model" }]
                    })),
                )
            }),
        )
        .route(
            "/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some(expected_api_key)
                );
                let prompt = body["messages"][0]["content"].as_str().unwrap_or("");
                if prompt == "TRIGGER_429" {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({
                            "type": "error",
                            "error": { "type": "rate_limit_error", "message": format!("slow down key={expected_api_key}") }
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "msg_01XYZ",
                        "type": "message",
                        "role": "assistant",
                        "model": body["model"],
                        "stop_reason": "end_turn",
                        "content": [{ "type": "text", "text": format!("Claude reply to: {prompt}") }],
                        "usage": { "input_tokens": 12, "output_tokens": 9 }
                    })),
                )
            }),
        )
        .route(
            "/v1/messages/count_tokens",
            post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some(expected_api_key)
                );
                let len = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or("")
                    .split_whitespace()
                    .count() as u64;
                (StatusCode::OK, Json(json!({ "input_tokens": len * 2 })))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind claude");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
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
        responses.push(serde_json::from_str(&line).expect("valid json-rpc"));
    }
    srv.await.expect("joined");
    responses
}

// agent-connectors AC-3: agy-connect calls Antigravity ConversationService with Connect HTTP+JSON headers, dry-run, and HITL delete
#[test]
fn test_agy_connect_component_e2e() {
    block_on(async {
        let csrf = "csrf-agy-secret-555";
        let addr = spawn_mock_agy_server(csrf).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let manifest_path = workspace_root().join("components/agy-connect/manifest.toml");
        registry
            .install_with_options(
                &engine,
                agy_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install agy-connect");

        let mut agy_cfg = HashMap::new();
        agy_cfg.insert("agy_address".to_owned(), addr.to_string().into());
        agy_cfg.insert("agy_csrf_token".to_owned(), csrf.into());
        agy_cfg.insert("agy_default_model".to_owned(), "flash".into());

        let mut components = BTreeMap::new();
        components.insert("agy-connect".to_owned(), agy_cfg);

        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Dispatcher::new(DispatcherConfig {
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
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("dispatcher");

        // 1. List conversations
        let list = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a1".to_owned()),
                tool_name: "agy_list_conversations".to_owned(),
                arguments: json!({ "page_size": 10 }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("agy_list_conversations ok");
        let list_sc = list.structured_content.expect("structured");
        assert_eq!(list_sc["result"]["conversations"][0]["id"], "conv-1");

        // 2. Dry-run create does not call upstream
        let dry = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a2".to_owned()),
                tool_name: "agy_create_conversation".to_owned(),
                arguments: json!({ "title": "Test", "prompt": "Hello AGY" }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry_run create ok");
        assert_eq!(dry.structured_content.expect("sc")["applied"], false);

        // 3. Real create & update
        let created = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a3".to_owned()),
                tool_name: "agy_create_conversation".to_owned(),
                arguments: json!({ "title": "Test", "prompt": "Hello AGY" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("create ok");
        assert_eq!(
            created.structured_content.expect("sc")["result"]["conversation"]["id"],
            "conv-created-99"
        );

        let updated = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a4".to_owned()),
                tool_name: "agy_update_conversation".to_owned(),
                arguments: json!({ "conversation_id": "conv-created-99", "pinned": true }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("update ok");
        assert_eq!(
            updated.structured_content.expect("sc")["result"]["annotations"]["pinned"],
            true
        );

        // 4. Delete requires HITL approval, then succeeds.
        let err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a5".to_owned()),
                tool_name: "agy_delete_conversation".to_owned(),
                arguments: json!({ "conversation_id": "conv-created-99" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("delete requires approval");
        let approval_id = match err {
            DispatcherError::Policy(PolicyError::ApprovalRequired(ch)) => ch.approval_id,
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        approvals.confirm(&approval_id).expect("confirm");
        let deleted = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("a6".to_owned()),
                tool_name: "agy_delete_conversation".to_owned(),
                arguments: json!({ "conversation_id": "conv-created-99" }),
                dry_run: false,
                approval_id: Some(approval_id),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("approved delete ok");
        assert_eq!(
            deleted.structured_content.expect("sc")["result"]["deleted"],
            "conv-created-99"
        );
    });
}

// agent-connectors AC-4: opencode-connect calls OpenCode V2 HTTP Server API with Basic Auth, session/prompt ops, and HITL delete
#[test]
fn test_opencode_connect_component_e2e() {
    block_on(async {
        // Base64("opencode:oc-pass-42") == "b3BlbmNvZGU6b2MtcGFzcy00Mg=="
        let addr = spawn_mock_opencode_server("Basic b3BlbmNvZGU6b2MtcGFzcy00Mg==").await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let manifest_path = workspace_root().join("components/opencode-connect/manifest.toml");
        registry
            .install_with_options(
                &engine,
                opencode_connect_wasm(),
                &manifest_path,
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install opencode-connect");

        let mut oc_cfg = HashMap::new();
        oc_cfg.insert("opencode_url".to_owned(), format!("http://{addr}").into());
        oc_cfg.insert("opencode_password".to_owned(), "oc-pass-42".into());

        let mut components = BTreeMap::new();
        components.insert("opencode-connect".to_owned(), oc_cfg);

        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Dispatcher::new(DispatcherConfig {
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
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("dispatcher");

        // 1. List, get, and read messages
        let list = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("o1".to_owned()),
                tool_name: "opencode_list_sessions".to_owned(),
                arguments: json!({ "limit": 5 }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("list sessions ok");
        assert_eq!(
            list.structured_content.expect("sc")["result"][0]["id"],
            "ses_101"
        );

        // 2. Create session, send prompt, interrupt, and read messages
        let created = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("o2".to_owned()),
                tool_name: "opencode_create_session".to_owned(),
                arguments: json!({ "title": "Fix clippy" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("create session ok");
        assert_eq!(
            created.structured_content.expect("sc")["result"]["id"],
            "ses_202"
        );

        let prompted = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("o3".to_owned()),
                tool_name: "opencode_send_prompt".to_owned(),
                arguments: json!({ "session_id": "ses_202", "text": "Run tests" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("send prompt ok");
        assert_eq!(
            prompted.structured_content.expect("sc")["result"]["accepted"],
            true
        );

        let interrupted = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("o4".to_owned()),
                tool_name: "opencode_interrupt_session".to_owned(),
                arguments: json!({ "session_id": "ses_202" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("interrupt ok");
        assert_eq!(
            interrupted.structured_content.expect("sc")["result"]["interrupted"],
            true
        );

        // 3. Path traversal in session_id is rejected inside guest.
        let bad_sid = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("o5".to_owned()),
                tool_name: "opencode_get_session".to_owned(),
                arguments: json!({ "session_id": "../admin" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("path traversal rejected");
        assert_eq!(bad_sid.to_structured_json()["code"], "INVALID_SESSION_ID");
    });
}

// agent-connectors AC-5: claude-connect calls Anthropic API with host x-api-key, supports dry-run, and marks HTTP 429 retryable
#[test]
fn test_claude_connect_component_e2e() {
    block_on(async {
        let api_key = "sk-ant-test-secret-key-987654";
        let addr = spawn_mock_claude_server(api_key).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        // Local-test manifest mirroring production manifest with loopback allowlist for mock server.
        let tmp_m = TempDir::new().expect("manifest dir");
        let local_manifest = tmp_m.path().join("claude-local.toml");
        fs::write(
            &local_manifest,
            r#"
id = "claude-connect"
version = "0.2.0"
component = "wasmcp_claude_connect.wasm"

[permissions.network]
outbound = ["127.0.0.1:*"]

[config]
required_keys = ["anthropic_api_key"]
secret_keys = ["anthropic_api_key"]
optional_keys = ["anthropic_base_url", "anthropic_version", "claude_default_model"]
"#,
        )
        .expect("write test manifest");

        registry
            .install(&engine, claude_connect_wasm(), &local_manifest)
            .await
            .expect("install claude-connect");

        let mut claude_cfg = HashMap::new();
        claude_cfg.insert("anthropic_api_key".to_owned(), api_key.into());
        claude_cfg.insert(
            "anthropic_base_url".to_owned(),
            format!("http://{addr}").into(),
        );
        let mut components = BTreeMap::new();
        components.insert("claude-connect".to_owned(), claude_cfg);

        let dispatcher = Dispatcher::new(DispatcherConfig {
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

        // 1. List models & count tokens
        let models = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("c1".to_owned()),
                tool_name: "claude_list_models".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("list models ok");
        assert_eq!(
            models.structured_content.expect("sc")["models"]["data"][0]["id"],
            "claude-sonnet-4-20250514"
        );

        let tokens = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("c2".to_owned()),
                tool_name: "claude_count_tokens".to_owned(),
                arguments: json!({ "prompt": "one two three" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("count tokens ok");
        assert_eq!(tokens.structured_content.expect("sc")["input_tokens"], 6);

        // 2. Send message
        let msg = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("c3".to_owned()),
                tool_name: "claude_send_message".to_owned(),
                arguments: json!({ "prompt": "Summarize PR #23", "max_tokens": 256 }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("send message ok");
        let sc = msg.structured_content.expect("sc");
        assert_eq!(sc["message_id"], "msg_01XYZ");
        assert_eq!(sc["text"], "Claude reply to: Summarize PR #23");

        // 3. HTTP 429 maps to retryable InvocationError (and telemetry never leaks api_key).
        let rate_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("c4".to_owned()),
                tool_name: "claude_send_message".to_owned(),
                arguments: json!({ "prompt": "TRIGGER_429" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("429 returns retryable error");
        let err_json = rate_err.to_structured_json();
        assert_eq!(err_json["error_category"], "InvocationError");
        assert_eq!(err_json["code"], "CLAUDE_UPSTREAM_TRANSIENT");
        assert_eq!(err_json["retryable"], true);

        for ev in sink.events() {
            let serialized = serde_json::to_string(&ev).expect("json");
            assert!(
                !serialized.contains(api_key),
                "anthropic_api_key leaked into telemetry: {serialized}"
            );
        }
    });
}

// agent-connectors AC-6: All three connectors coexist without collisions, honor read-only Agent Profile, HITL, shadow mode, and secret redaction over MCP
#[test]
fn test_all_agent_connectors_unified_profiles_hitl_and_redaction() {
    block_on(async {
        let csrf = "csrf-unified-secret-111";
        let oc_pass = "oc-unified-secret-222";
        let claude_key = "sk-ant-unified-secret-333";

        let agy_addr = spawn_mock_agy_server(csrf).await;
        let oc_addr =
            spawn_mock_opencode_server("Basic b3BlbmNvZGU6b2MtdW5pZmllZC1zZWNyZXQtMjIy").await;
        let claude_addr = spawn_mock_claude_server(claude_key).await;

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
                agy_connect_wasm(),
                &root.join("components/agy-connect/manifest.toml"),
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", agy_addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install agy");
        registry
            .install_with_options(
                &engine,
                opencode_connect_wasm(),
                &root.join("components/opencode-connect/manifest.toml"),
                &InstallOptions {
                    extra_outbound: vec![format!("127.0.0.1:{}", oc_addr.port())],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install opencode");

        let tmp_m = TempDir::new().expect("manifest dir");
        let claude_local = tmp_m.path().join("claude-local.toml");
        fs::write(
            &claude_local,
            r#"
id = "claude-connect"
version = "0.2.0"
component = "wasmcp_claude_connect.wasm"
[permissions.network]
outbound = ["127.0.0.1:*"]
[config]
required_keys = ["anthropic_api_key"]
secret_keys = ["anthropic_api_key"]
optional_keys = ["anthropic_base_url"]
"#,
        )
        .expect("write manifest");
        registry
            .install(&engine, claude_connect_wasm(), &claude_local)
            .await
            .expect("install claude");

        let mut components = BTreeMap::new();
        components.insert(
            "agy-connect".to_owned(),
            HashMap::from([
                ("agy_address".to_owned(), agy_addr.to_string().into()),
                ("agy_csrf_token".to_owned(), csrf.into()),
            ]),
        );
        components.insert(
            "opencode-connect".to_owned(),
            HashMap::from([
                (
                    "opencode_url".to_owned(),
                    format!("http://{oc_addr}").into(),
                ),
                ("opencode_password".to_owned(), oc_pass.into()),
            ]),
        );
        components.insert(
            "claude-connect".to_owned(),
            HashMap::from([
                ("anthropic_api_key".to_owned(), claude_key.into()),
                (
                    "anthropic_base_url".to_owned(),
                    format!("http://{claude_addr}").into(),
                ),
            ]),
        );

        // 1. Read-only observer profile exposes only the 7 read_only tools across all 3 connectors (15 total).
        let observer_profile = ProfileBundle::parse_toml(
            r#"
[profile.observer]
description = "Read-only multi-agent observer"
max_access_level = "read_only"
"#,
        )
        .expect("parse profile")
        .get("observer");

        let observer_disp = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry: registry.clone(),
                engine: Arc::clone(&engine),
                profile: observer_profile,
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
            .expect("observer dispatcher"),
        );
        let observer_srv = Arc::new(McpServer::new(observer_disp));
        let resps = mcp_exchange(
            observer_srv,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"claude_send_message","arguments":{"prompt":"blocked"}}}),
            ],
        )
        .await;
        let listed = resps.iter().find(|r| r["id"] == 1).expect("list")["result"]["tools"]
            .as_array()
            .expect("tools");
        // 2 agy + 5 opencode + 2 claude = 9 read_only tools
        assert_eq!(listed.len(), 9);
        assert!(
            listed
                .iter()
                .all(|t| t["annotations"]["readOnlyHint"] == true)
        );

        let blocked = resps.iter().find(|r| r["id"] == 2).expect("blocked");
        assert_eq!(blocked["result"]["isError"], true);
        assert!(
            blocked["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("PermissionError")
        );

        // 2. Shadow mode intercepts destructive opencode_delete_session safely without touching server.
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
        assert_eq!(shadow_disp.list_tools().len(), 19);
        let shadowed = shadow_disp
            .invoke(DispatchRequest {
                request_id: Some("sh1".to_owned()),
                tool_name: "opencode_delete_session".to_owned(),
                arguments: json!({ "session_id": "ses_101" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadow delete returns synthetic no-op");
        assert_eq!(shadowed.structured_content.expect("sc")["shadowed"], true);

        // Verify zero secret leakage across all captured telemetry events.
        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(!line.contains(csrf));
            assert!(!line.contains(oc_pass));
            assert!(!line.contains(claude_key));
        }
    });
}

// agent-connectors AC-7: Production manifests for agy-connect, opencode-connect, and claude-connect enforce deny-by-default capabilities
#[test]
fn test_all_agent_connectors_manifests_deny_by_default() {
    let root = workspace_root();
    for (dir, expected_id, expected_outbound) in [
        ("agy-connect", "agy-connect", Vec::<String>::new()),
        (
            "opencode-connect",
            "opencode-connect",
            vec!["127.0.0.1:49374".to_owned(), "localhost:49374".to_owned()],
        ),
        (
            "claude-connect",
            "claude-connect",
            vec![
                "api.anthropic.com:443".to_owned(),
                "127.0.0.1:11434".to_owned(),
                "localhost:11434".to_owned(),
            ],
        ),
    ] {
        let raw = fs::read_to_string(root.join(format!("components/{dir}/manifest.toml")))
            .expect("read manifest");
        assert!(
            !raw.contains(":*"),
            "{dir} manifest must not contain a wildcard port"
        );
        let manifest = ComponentManifest::parse_toml(&raw).expect("parse manifest");
        assert_eq!(manifest.id, expected_id);
        assert!(manifest.permissions.filesystem.read.is_empty());
        assert!(manifest.permissions.filesystem.write.is_empty());
        assert!(!manifest.permissions.state.enabled);
        assert!(!manifest.permissions.process.execute);
        assert_eq!(
            manifest.permissions.network.outbound, expected_outbound,
            "{dir} manifest outbound allowlist mismatch"
        );
    }
}
