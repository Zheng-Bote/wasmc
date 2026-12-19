use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    AGENT_CARD_PATH, DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError,
    GuardrailConfig, HostConfigFile, RemoteA2aServerConfig,
};
use wasmcp_policy::{ApprovalStore, CircuitBreakerConfig, PolicyError};
use wasmcp_runtime::{AccessLevel, Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

async fn spawn_mock_a2a_peer(expected_token: &'static str) -> SocketAddr {
    let app = Router::new()
        .route(
            AGENT_CARD_PATH,
            get(|| async {
                Json(json!({
                    "name": "ops-peer",
                    "description": "Mock A2A Ops Peer",
                    "url": "http://127.0.0.1:0/",
                    "version": "0.3.0",
                    "preferredTransport": "JSONRPC",
                    "capabilities": { "streaming": false, "pushNotifications": false },
                    "skills": [
                        {
                            "id": "diagnose",
                            "name": "diagnose",
                            "description": "Read-only diagnostics",
                            "tags": ["read_only"]
                        },
                        {
                            "id": "remediate",
                            "name": "remediate",
                            "description": "Apply fix",
                            "tags": ["mutating"]
                        },
                        {
                            "id": "nuke",
                            "name": "nuke",
                            "description": "Destructive reset",
                            "tags": ["destructive"]
                        }
                    ]
                }))
            }),
        )
        .route(
            "/",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    let expected = format!("Bearer {expected_token}");
                    let got = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if got != expected {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": format!("bad token {expected_token}") })),
                        );
                    }
                    let id = body["id"].clone();
                    let method = body["method"].as_str().unwrap_or("");
                    match method {
                        "message/send" => {
                            let text = body["params"]["message"]["parts"][0]["text"]
                                .as_str()
                                .unwrap_or("");
                            if text == "TRIGGER_503" {
                                return (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({
                                        "error": format!("overloaded token={expected_token}")
                                    })),
                                );
                            }
                            if text == "BIG_OUTPUT" {
                                let huge = "X".repeat(2048);
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "id": "task-big-1",
                                            "status": {
                                                "state": "completed",
                                                "message": {
                                                    "role": "agent",
                                                    "parts": [{ "kind": "text", "text": huge }]
                                                }
                                            }
                                        }
                                    })),
                                );
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "id": "task-ops-1",
                                        "status": {
                                            "state": "completed",
                                            "message": {
                                                "role": "agent",
                                                "parts": [{ "kind": "text", "text": format!("Handled: {text}") }]
                                            }
                                        }
                                    }
                                })),
                            )
                        }
                        "tasks/get" => (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "id": body["params"]["id"],
                                    "status": { "state": "completed" }
                                }
                            })),
                        ),
                        _ => (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": "method not found" }
                            })),
                        ),
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn spawn_hanging_a2a_peer() -> SocketAddr {
    let app = Router::new().route(
        AGENT_CARD_PATH,
        get(|| async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            StatusCode::OK
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind hang");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// v03-a2a-gateway AC-3: HostConfigFile validates [remote_a2a.*], redacts bearer_token in Debug, and Dispatcher::new_async skips unreachable/slow A2A peers with redacted WARN telemetry
#[test]
fn test_a2a_config_validation_and_discovery_timeout_resilience() {
    block_on(async {
        let valid_toml = r#"
[remote_a2a.ops]
url = "http://127.0.0.1:9999"
bearer_token = "a2a-super-secret-001"
tool_prefix = "ops"
discovery_timeout_ms = 500
call_timeout_ms = 5000
max_output_bytes = 32768
max_access_level = "mutating"
"#;
        let parsed = HostConfigFile::parse_toml(valid_toml).expect("valid config");
        assert_eq!(parsed.remote_a2a.len(), 1);
        let dbg = format!("{:?}", parsed.remote_a2a["ops"]);
        assert!(!dbg.contains("a2a-super-secret-001"));
        assert!(dbg.contains("[REDACTED]"));

        // Invalid URL rejected
        let bad_url = r#"
[remote_a2a.bad]
url = "ftp://example.com"
"#;
        assert!(HostConfigFile::parse_toml(bad_url).is_err());

        // Zero discovery_timeout_ms rejected
        let zero_to = r#"
[remote_a2a.bad]
url = "http://127.0.0.1:9999"
discovery_timeout_ms = 0
"#;
        assert!(HostConfigFile::parse_toml(zero_to).is_err());

        // Discovery timeout resilience: hanging peer is skipped with WARN telemetry, startup succeeds.
        let hang_addr = spawn_hanging_a2a_peer().await;
        let ok_addr = spawn_mock_a2a_peer("tok-resilient-123").await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut remote_a2a = BTreeMap::new();
        remote_a2a.insert(
            "slow".to_owned(),
            RemoteA2aServerConfig {
                url: format!("http://{hang_addr}"),
                bearer_token: Some("slow-secret-xyz".into()),
                tool_prefix: None,
                discovery_timeout_ms: 150,
                call_timeout_ms: 1_000,
                max_output_bytes: 4096,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        remote_a2a.insert(
            "ops".to_owned(),
            RemoteA2aServerConfig {
                url: format!("http://{ok_addr}"),
                bearer_token: Some("tok-resilient-123".into()),
                tool_prefix: None,
                discovery_timeout_ms: 3_000,
                call_timeout_ms: 5_000,
                max_output_bytes: 4096,
                max_access_level: Some(AccessLevel::Mutating),
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );

        let disp = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a,
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("startup succeeds despite hanging peer");

        // `ops` has 2 skills (`diagnose`, `remediate`; `nuke` filtered by `max_access_level = mutating`) + 4 lifecycle tools = 6
        let names: Vec<String> = disp
            .list_tools()
            .into_iter()
            .map(|t| t.metadata.name)
            .collect();
        assert!(names.contains(&"ops_diagnose".to_owned()));
        assert!(names.contains(&"ops_remediate".to_owned()));
        assert!(!names.contains(&"ops_nuke".to_owned()));
        assert!(names.contains(&"a2a_list_tasks".to_owned()));

        // Verify `a2a_discovery_skipped` WARN telemetry was emitted and secrets were scrubbed
        let events = sink.events();
        assert!(
            events.iter().any(|e| e.status == "a2a_discovery_skipped"
                && e.component.as_deref() == Some("a2a:slow"))
        );
        for ev in events {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(!line.contains("slow-secret-xyz"));
            assert!(!line.contains("tok-resilient-123"));
        }
    });
}

// v03-a2a-gateway AC-4: Remote A2ATool calls enforce zombie-parameter rejection, shadow mode, circuit breaker, max_output_bytes truncation, and A2AError redaction
#[test]
fn test_a2a_bridge_guardrails_circuit_breaker_and_redaction() {
    block_on(async {
        let secret = "a2a-guardrail-secret-777";
        let addr = spawn_mock_a2a_peer(secret).await;

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut remote_a2a = BTreeMap::new();
        remote_a2a.insert(
            "ops".to_owned(),
            RemoteA2aServerConfig {
                url: format!("http://{addr}"),
                bearer_token: Some(secret.into()),
                tool_prefix: None,
                discovery_timeout_ms: 3_000,
                call_timeout_ms: 5_000,
                max_output_bytes: 256,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );

        let disp = Dispatcher::new_async(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: remote_a2a.clone(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                circuit_breaker: Some(CircuitBreakerConfig {
                    window_size: 4,
                    min_calls: 2,
                    failure_ratio_threshold: 0.5,
                    cooldown: Duration::from_secs(60),
                }),
                ..GuardrailConfig::default()
            },
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("dispatcher");

        // 1. Zombie parameter rejected before calling remote peer
        let zombie = disp
            .invoke(DispatchRequest {
                request_id: Some("g1".to_owned()),
                tool_name: "ops_diagnose".to_owned(),
                arguments: json!({ "message": "check", "zombie_field": 123 }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("zombie rejected");
        assert_eq!(zombie.category(), "ValidationError");

        // 2. Oversized output truncated at `max_output_bytes = 256`
        let big = disp
            .invoke(DispatchRequest {
                request_id: Some("g2".to_owned()),
                tool_name: "ops_diagnose".to_owned(),
                arguments: json!({ "message": "BIG_OUTPUT" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("big output truncated");
        assert!(big.truncated);
        assert!(big.original_bytes > 2000);

        // 3. Repeated 503 responses return redacted `A2AError` (`retryable: true`) and trip Circuit Breaker
        for i in 0..2 {
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("cb-{i}")),
                    tool_name: "ops_remediate".to_owned(),
                    arguments: json!({ "message": "TRIGGER_503" }),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("503 fails");
            assert_eq!(err.category(), "A2AError");
            let ej = err.to_structured_json();
            assert_eq!(ej["error_category"], "A2AError");
            assert_eq!(ej["retryable"], true);
            assert!(!err.to_string().contains(secret));
        }

        let open = disp
            .invoke(DispatchRequest {
                request_id: Some("cb-open".to_owned()),
                tool_name: "ops_remediate".to_owned(),
                arguments: json!({ "message": "should short-circuit" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("circuit open");
        assert!(matches!(
            open,
            DispatcherError::Policy(PolicyError::CircuitOpen { .. })
        ));

        // 4. Shadow mode intercepts mutating A2A skill without hitting remote peer
        let shadow_disp = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a,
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
        .await
        .expect("shadow dispatcher");

        let shadowed = shadow_disp
            .invoke(DispatchRequest {
                request_id: Some("sh-a2a".to_owned()),
                tool_name: "ops_nuke".to_owned(),
                arguments: json!({ "message": "delete everything" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadowed");
        assert_eq!(shadowed.structured_content.expect("sc")["shadowed"], true);

        // Confirm secret never leaked to telemetry
        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(
                !line.contains(secret),
                "secret leaked into telemetry: {line}"
            );
        }
    });
}

// config-strictness AC-3: [remote_a2a.<name>] tool_prefix is trimmed when tool names are built and a blank prefix falls back to the server name
#[test]
fn test_a2a_tool_prefix_is_trimmed() {
    block_on(async {
        let addr = spawn_mock_a2a_peer("tok-prefix-123").await;
        let mut all_names: Vec<Vec<String>> = Vec::new();
        for (name, prefix) in [
            ("peer", Some("peer")),
            ("peer", Some("  peer  ")),
            ("fallback", Some("   ")),
        ] {
            let config = RemoteA2aServerConfig {
                url: format!("http://{addr}"),
                bearer_token: Some("tok-prefix-123".into()),
                tool_prefix: prefix.map(str::to_owned),
                discovery_timeout_ms: 3_000,
                call_timeout_ms: 5_000,
                max_output_bytes: 4096,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            };
            let client =
                wasmcp_dispatcher::A2aClient::new(name.to_owned(), config).expect("client");
            let discovery = client.discover().await.expect("discover");
            all_names.push(
                discovery
                    .skills
                    .into_iter()
                    .map(|skill| skill.metadata.name)
                    .collect(),
            );
        }
        assert_eq!(all_names[1], all_names[0]);
        assert!(
            all_names[0].contains(&"peer_diagnose".to_owned()),
            "{:?}",
            all_names[0]
        );
        assert!(
            all_names[2].contains(&"fallback_diagnose".to_owned()),
            "{:?}",
            all_names[2]
        );
    });
}
