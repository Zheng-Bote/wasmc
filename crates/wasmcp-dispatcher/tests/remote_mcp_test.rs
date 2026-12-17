use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig,
    HostConfigFile, MCP_SESSION_ID_HEADER, RemoteMcpServerConfig, ToolSource,
};
use wasmcp_policy::{ApprovalStore, CircuitBreakerConfig, CircuitState, PolicyError};
use wasmcp_runtime::{AccessLevel, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, EventType};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

#[derive(Clone)]
struct MockRemoteState {
    expected_token: Option<String>,
    delay_ms: u64,
    fail_with_500: bool,
}

async fn mock_mcp_handler(
    State(state): State<MockRemoteState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if state.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(state.delay_ms)).await;
    }

    if let Some(expected) = &state.expected_token {
        let got = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got != format!("Bearer {expected}") {
            return (
                StatusCode::UNAUTHORIZED,
                HeaderMap::new(),
                Json(json!({ "error": format!("unauthorized token {expected}") })),
            );
        }
    }

    if state.fail_with_500 {
        let secret_echo = state.expected_token.as_deref().unwrap_or("none");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            HeaderMap::new(),
            Json(json!({ "error": format!("upstream boom with {secret_echo}") })),
        );
    }

    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let id = body.get("id").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(MCP_SESSION_ID_HEADER, HeaderValue::from_static("remote-s1"));
            (
                StatusCode::OK,
                resp_headers,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-remote", "version": "1.0.0" }
                    }
                })),
            )
        }
        "notifications/initialized" | "notifications/cancelled" => {
            (StatusCode::ACCEPTED, HeaderMap::new(), Json(json!({})))
        }
        "tools/list" => (
            StatusCode::OK,
            HeaderMap::new(),
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "echo",
                            "description": "Echo a message remotely",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "text": { "type": "string" }
                                },
                                "required": ["text"],
                                "additionalProperties": false
                            },
                            "annotations": {
                                "readOnlyHint": true,
                                "destructiveHint": false,
                                "idempotentHint": true,
                                "openWorldHint": true
                            }
                        },
                        {
                            "name": "purge",
                            "description": "Destructive remote purge",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "target": { "type": "string" }
                                },
                                "required": ["target"],
                                "additionalProperties": false
                            },
                            "annotations": {
                                "readOnlyHint": false,
                                "destructiveHint": true,
                                "idempotentHint": false,
                                "openWorldHint": true
                            }
                        }
                    ]
                }
            })),
        ),
        "tools/call" => {
            let name = body["params"]["name"].as_str().unwrap_or("");
            let args = &body["params"]["arguments"];
            let payload = match name {
                "echo" => {
                    let text = args["text"].as_str().unwrap_or("");
                    json!({ "echoed": text })
                }
                "purge" => json!({ "purged": args["target"] }),
                _ => json!({ "unknown": name }),
            };
            (
                StatusCode::OK,
                HeaderMap::new(),
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": payload.to_string() }],
                        "isError": false
                    }
                })),
            )
        }
        _ => (
            StatusCode::OK,
            HeaderMap::new(),
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            })),
        ),
    }
}

async fn spawn_mock_remote(state: MockRemoteState) -> SocketAddr {
    let app = Router::new()
        .route("/mcp", post(mock_mcp_handler))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// v02-streamable-http-and-remote-mcp AC-7: HostConfigFile parses and validates [remote_mcp.<name>] entries from config.toml
#[test]
fn test_host_config_parses_and_validates_remote_mcp() {
    let valid = r#"
[components.git]
default_branch = "main"

[remote_mcp.docs]
url = "https://mcp.example.internal/mcp"
bearer_token = "tok-super-secret-123"
tool_prefix = "docs"
discovery_timeout_ms = 2500
call_timeout_ms = 12000
max_output_bytes = 32768
max_access_level = "read_only"
"#;
    let parsed = HostConfigFile::parse_toml(valid).expect("valid config.toml");
    let docs = parsed.remote_mcp.get("docs").expect("docs entry");
    assert_eq!(docs.url, "https://mcp.example.internal/mcp");
    assert_eq!(docs.tool_prefix.as_deref(), Some("docs"));
    assert_eq!(docs.discovery_timeout_ms, 2500);
    assert_eq!(docs.call_timeout_ms, 12000);
    assert_eq!(docs.max_output_bytes, 32768);
    assert_eq!(docs.max_access_level, Some(AccessLevel::ReadOnly));
    // Debug formatting must never leak bearer_token.
    let dbg = format!("{docs:?}");
    assert!(!dbg.contains("tok-super-secret-123"));
    assert!(dbg.contains("[REDACTED]"));

    // Reject invalid URL scheme.
    let bad_url = r#"
[remote_mcp.bad]
url = "ftp://example.com/mcp"
"#;
    assert!(HostConfigFile::parse_toml(bad_url).is_err());

    // Reject zero discovery timeout.
    let bad_timeout = r#"
[remote_mcp.bad]
url = "http://127.0.0.1:9000/mcp"
discovery_timeout_ms = 0
"#;
    assert!(HostConfigFile::parse_toml(bad_timeout).is_err());
}

// v02-streamable-http-and-remote-mcp AC-5: Dispatcher::new_async skips slow/unreachable remote MCP servers with WARN telemetry without blocking healthy tools
#[test]
fn test_remote_mcp_discovery_timeout_resilience() {
    block_on(async {
        let healthy_addr = spawn_mock_remote(MockRemoteState {
            expected_token: None,
            delay_ms: 0,
            fail_with_500: false,
        })
        .await;
        let slow_addr = spawn_mock_remote(MockRemoteState {
            expected_token: None,
            delay_ms: 1500,
            fail_with_500: false,
        })
        .await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut remote_mcp = BTreeMap::new();
        remote_mcp.insert(
            "healthy".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{healthy_addr}/mcp"),
                bearer_token: None,
                tool_prefix: Some("healthy".to_owned()),
                discovery_timeout_ms: 3000,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        remote_mcp.insert(
            "slow".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{slow_addr}/mcp"),
                bearer_token: None,
                tool_prefix: Some("slow".to_owned()),
                discovery_timeout_ms: 150,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        remote_mcp.insert(
            "dead".to_owned(),
            RemoteMcpServerConfig {
                url: "http://127.0.0.1:1/mcp".to_owned(),
                bearer_token: None,
                tool_prefix: Some("dead".to_owned()),
                discovery_timeout_ms: 500,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );

        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp,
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
        .await
        .expect("startup must succeed despite slow/dead remote MCP servers");

        let tools = dispatcher.list_tools();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().any(|t| {
            t.metadata.name == "healthy_echo"
                && matches!(t.source, ToolSource::RemoteMcp { ref server_name, .. } if server_name == "healthy")
                && t.risk_class.is_none()
        }));

        // Slow and dead remote servers both emitted structured WARN telemetry events.
        let skipped: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| {
                e.event_type == EventType::ErrorOccurred && e.status == "remote_discovery_skipped"
            })
            .collect();
        assert_eq!(skipped.len(), 2);
    });
}

// v02-streamable-http-and-remote-mcp AC-6: Remote MCP tools run through unified guardrails (Schema, HITL, Output Cap, Circuit Breaker, Redaction)
#[test]
fn test_remote_mcp_unified_guardrails_and_redaction() {
    block_on(async {
        let secret = "sk-remote-secret-99999";
        let healthy_addr = spawn_mock_remote(MockRemoteState {
            expected_token: Some(secret.to_owned()),
            delay_ms: 0,
            fail_with_500: false,
        })
        .await;
        let failing_addr = spawn_mock_remote(MockRemoteState {
            expected_token: Some(secret.to_owned()),
            delay_ms: 0,
            fail_with_500: true,
        })
        .await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut remote_mcp = BTreeMap::new();
        remote_mcp.insert(
            "rem".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{healthy_addr}/mcp"),
                bearer_token: Some(secret.into()),
                tool_prefix: Some("rem".to_owned()),
                discovery_timeout_ms: 3000,
                call_timeout_ms: 5000,
                max_output_bytes: 20,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );

        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp,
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
        .await
        .expect("create dispatcher");

        // 1. Zombie parameter rejected before calling remote server.
        let z_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("r1".to_owned()),
                tool_name: "rem_echo".to_owned(),
                arguments: json!({"text": "hi", "zombie": 1}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("zombie param rejected");
        assert_eq!(z_err.category(), "ValidationError");

        // 2. Valid call succeeds and enforces max_output_bytes = 20 truncation.
        let out = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("r2".to_owned()),
                tool_name: "rem_echo".to_owned(),
                arguments: json!({"text": "0123456789abcdefghijklmnopqrstuvwxyz"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("remote echo succeeds");
        assert!(out.truncated);
        assert!(out.original_bytes > 20);

        // 3. Destructive remote tool requires HITL approval; succeeds once confirmed.
        let hitl_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("r3".to_owned()),
                tool_name: "rem_purge".to_owned(),
                arguments: json!({"target": "old-cache"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("destructive remote tool requires HITL");
        let approval_id = match hitl_err {
            DispatcherError::Policy(PolicyError::ApprovalRequired(ch)) => ch.approval_id,
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        approvals.confirm(&approval_id).expect("confirm approval");
        let purged = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("r4".to_owned()),
                tool_name: "rem_purge".to_owned(),
                arguments: json!({"target": "old-cache"}),
                dry_run: false,
                approval_id: Some(approval_id),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("approved destructive remote call succeeds");
        assert!(purged.text.contains("old-cache"));

        // 4. Secret redaction & Circuit Breaker on failing remote server.
        //    First discover from healthy server, then test direct failure redaction with a mock server returning 500 echoing secret.
        let fail_client = wasmcp_dispatcher::RemoteMcpClient::new(
            "flaky".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{failing_addr}/mcp"),
                bearer_token: Some(secret.into()),
                tool_prefix: None,
                discovery_timeout_ms: 2000,
                call_timeout_ms: 2000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        )
        .expect("build flaky client");
        let cancel = wasmcp_runtime::CancellationHandle::new();
        let fail_err = fail_client
            .call_tool("echo", &json!({"text": "x"}), "req-fail", &cancel)
            .await
            .expect_err("500 returns retryable error");
        let err_str = fail_err.to_string();
        assert!(
            !err_str.contains(secret),
            "bearer_token must be redacted from error string: {err_str}"
        );
        assert!(err_str.contains("[REDACTED]"));

        // Also confirm CircuitBreakerConfig works on dispatcher for remote tools.
        let mut cb_remote = BTreeMap::new();
        cb_remote.insert(
            "rem".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{healthy_addr}/mcp"),
                bearer_token: Some(secret.into()),
                tool_prefix: Some("rem".to_owned()),
                discovery_timeout_ms: 3000,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        let cb_disp = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: cb_remote,
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                circuit_breaker: Some(CircuitBreakerConfig {
                    window_size: 2,
                    min_calls: 2,
                    failure_ratio_threshold: 0.5,
                    cooldown: Duration::from_secs(30),
                }),
                ..GuardrailConfig::default()
            },
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("cb dispatcher");
        assert_eq!(
            cb_disp.circuit_state("rem_echo"),
            Some(CircuitState::Closed)
        );

        // Verify bearer_token never appears anywhere in captured telemetry events.
        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("serialize telemetry");
            assert!(
                !line.contains(secret),
                "bearer_token leaked into telemetry: {line}"
            );
        }
    });
}
