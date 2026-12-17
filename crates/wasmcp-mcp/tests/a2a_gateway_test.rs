use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    AGENT_CARD_PATH, AccessRules, DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig,
    HostConfigFile, RemoteA2aServerConfig,
};
use wasmcp_mcp::{A2aGateway, A2aGatewayConfig};
use wasmcp_policy::{ApprovalStore, ProfileBundle};
use wasmcp_runtime::{Registry, RuntimeEngine};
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

fn memory_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("components/memory/Cargo.toml");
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
            .expect("build memory component");
        assert!(
            output.status.success(),
            "memory build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_memory.wasm")
    })
    .as_path()
}

fn test_tool_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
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
            .expect("build test-tool");
        assert!(
            output.status.success(),
            "test-tool build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

async fn spawn_gateway(
    dispatcher: Arc<Dispatcher>,
    config: A2aGatewayConfig,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut cfg = config;
    cfg.public_url = format!("http://{addr}/");
    let gw = A2aGateway::with_config(dispatcher, cfg);
    let handle = tokio::spawn(async move {
        let _ = gw.serve_listener(listener).await;
    });
    (addr, handle)
}

// v03-a2a-gateway AC-1: A2aGateway serves profile/kill-switch filtered Agent Card, enforces Origin 403 and Bearer 401, executes message/send, and maps HITL ApprovalRequiredError to input-required
#[test]
fn test_a2a_gateway_agent_card_security_and_hitl_send() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest_path = workspace_root().join("components/memory/manifest.toml");
        registry
            .install(&engine, memory_wasm(), &manifest_path)
            .await
            .expect("install memory");

        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry: registry.clone(),
                engine: Arc::clone(&engine),
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile::default(),
                approval_store: Arc::clone(&approvals),
                guardrails: GuardrailConfig::default(),
                telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            })
            .expect("dispatcher"),
        );

        let bearer = "a2a-gw-secret-token-42";
        let (addr, _handle) = spawn_gateway(
            Arc::clone(&dispatcher),
            A2aGatewayConfig {
                name: "memory-agent".to_owned(),
                description: "Stateful memory A2A agent".to_owned(),
                bearer_token: Some(bearer.into()),
                ..A2aGatewayConfig::default()
            },
        )
        .await;

        let http = reqwest::Client::new();
        let card_url = format!("http://{addr}{AGENT_CARD_PATH}");
        let rpc_url = format!("http://{addr}/");

        // 1. Untrusted Origin rejected with 403 Forbidden (DNS rebinding protection)
        let bad_origin = http
            .get(&card_url)
            .header("Origin", "https://evil.example.com")
            .send()
            .await
            .expect("get card bad origin");
        assert_eq!(bad_origin.status(), reqwest::StatusCode::FORBIDDEN);
        let second_origin = http
            .get(&card_url)
            .header("Origin", "http://localhost")
            .header("Origin", "https://evil.example.com")
            .send()
            .await
            .expect("get card second origin");
        assert_eq!(second_origin.status(), reqwest::StatusCode::FORBIDDEN);

        // 2. Agent Card returns all 6 memory tools with bearerAuth security scheme
        let card: Value = http
            .get(&card_url)
            .send()
            .await
            .expect("get card")
            .json()
            .await
            .expect("card json");
        assert_eq!(card["name"], "memory-agent");
        assert_eq!(card["preferredTransport"], "JSONRPC");
        assert_eq!(card["capabilities"]["streaming"], true);
        assert_eq!(card["securitySchemes"]["bearerAuth"]["scheme"], "bearer");
        assert_eq!(card["skills"].as_array().expect("skills").len(), 6);

        // 3. Kill switch dynamically filters Agent Card skills down to the 4 read_only skills
        dispatcher.set_read_only_mode(true);
        let ro_card: Value = http
            .get(&card_url)
            .send()
            .await
            .expect("get ro card")
            .json()
            .await
            .expect("ro card json");
        assert_eq!(ro_card["skills"].as_array().expect("skills").len(), 4);
        dispatcher.set_read_only_mode(false);

        // 4. Missing Bearer token rejected with 401 Unauthorized
        let unauth = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "get_session_id" },
                    "message": { "role": "user", "parts": [{ "kind": "text", "text": "{}" }] }
                }
            }))
            .send()
            .await
            .expect("unauth post");
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 5. Authorized synchronous `message/send` completes and returns artifact
        let ok_resp: Value = http
            .post(&rpc_url)
            .bearer_auth(bearer)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "save_memory" },
                    "message": {
                        "role": "user",
                        "contextId": "sess-a2a-1",
                        "parts": [{ "kind": "data", "data": { "key": "status", "value": "green" } }]
                    }
                }
            }))
            .send()
            .await
            .expect("save_memory")
            .json()
            .await
            .expect("json");
        assert_eq!(ok_resp["result"]["status"]["state"], "completed");
        assert_eq!(
            ok_resp["result"]["artifacts"][0]["parts"][1]["data"]["saved"],
            true
        );

        // 6. Destructive `delete_session` maps HITL ApprovalRequiredError to `state: "input-required"`,
        //    and re-submitting with confirmed `approvalId` completes!
        let hitl_resp: Value = http
            .post(&rpc_url)
            .bearer_auth(bearer)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "delete_session" },
                    "message": {
                        "role": "user",
                        "contextId": "sess-a2a-other",
                        "parts": [{ "kind": "data", "data": { "session_id": "sess-a2a-1" } }]
                    }
                }
            }))
            .send()
            .await
            .expect("hitl delete")
            .json()
            .await
            .expect("hitl json");
        assert_eq!(hitl_resp["result"]["status"]["state"], "input-required");
        let approval_id = hitl_resp["result"]["status"]["metadata"]["approval"]["approval_id"]
            .as_str()
            .expect("approval_id")
            .to_owned();

        approvals
            .confirm(&approval_id)
            .expect("confirm out-of-band");

        let confirmed: Value = http
            .post(&rpc_url)
            .bearer_auth(bearer)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "delete_session", "approvalId": approval_id },
                    "message": {
                        "role": "user",
                        "contextId": "sess-a2a-other",
                        "parts": [{ "kind": "data", "data": { "session_id": "sess-a2a-1" } }]
                    }
                }
            }))
            .send()
            .await
            .expect("confirmed delete")
            .json()
            .await
            .expect("confirmed json");
        assert_eq!(confirmed["result"]["status"]["state"], "completed");
        assert_eq!(
            confirmed["result"]["artifacts"][0]["parts"][1]["data"]["deleted"],
            true
        );
    });
}

// v03-a2a-gateway AC-2: A2aGateway streams SSE events for message/stream and supports tasks/get, tasks/list, and cooperative tasks/cancel
#[test]
fn test_a2a_gateway_sse_stream_and_task_lifecycle() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let manifest_dir = TempDir::new().expect("manifest dir");
        let manifest_path = manifest_dir.path().join("test-tool.toml");
        std::fs::write(
            &manifest_path,
            r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 5000
max_memory_mb = 64
max_fuel = 100_000_000_000
"#,
        )
        .expect("write manifest");

        registry
            .install(&engine, test_tool_wasm(), &manifest_path)
            .await
            .expect("install test-tool");

        let dispatcher = Arc::new(
            Dispatcher::new(DispatcherConfig {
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
            .expect("dispatcher"),
        );

        let (addr, _handle) = spawn_gateway(dispatcher, A2aGatewayConfig::default()).await;
        let http = reqwest::Client::new();
        let rpc_url = format!("http://{addr}/");

        // 1. `message/stream` emits working -> artifact-update -> final completed SSE frames
        let sse_resp = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": "stream-1",
                "method": "message/stream",
                "params": {
                    "metadata": { "skill": "bump_counter" },
                    "message": {
                        "role": "user",
                        "taskId": "task-sse-1",
                        "contextId": "ctx-sse-1",
                        "parts": [{ "kind": "text", "text": "{}" }]
                    }
                }
            }))
            .send()
            .await
            .expect("stream send");
        assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
        let content_type = sse_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        assert!(
            content_type.contains("text/event-stream"),
            "expected SSE content-type, got `{content_type}`"
        );
        let sse_body = sse_resp.text().await.expect("sse text");
        let events: Vec<Value> = sse_body
            .lines()
            .filter_map(|l| l.strip_prefix("data:").map(str::trim))
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).expect("valid sse json"))
            .collect();
        assert_eq!(events.len(), 3, "expected 3 SSE events, got: {events:?}");
        assert_eq!(events[0]["result"]["kind"], "status-update");
        assert_eq!(events[0]["result"]["status"]["state"], "working");
        assert_eq!(events[0]["result"]["final"], false);
        assert_eq!(events[1]["result"]["kind"], "artifact-update");
        assert_eq!(events[2]["result"]["kind"], "status-update");
        assert_eq!(events[2]["result"]["status"]["state"], "completed");
        assert_eq!(events[2]["result"]["final"], true);

        // 2. `tasks/get` and `tasks/list` retrieve stored task state
        let got: Value = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tasks/get",
                "params": { "id": "task-sse-1" }
            }))
            .send()
            .await
            .expect("tasks/get")
            .json()
            .await
            .expect("json");
        assert_eq!(got["result"]["id"], "task-sse-1");
        assert_eq!(got["result"]["status"]["state"], "completed");

        let listed: Value = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tasks/list",
                "params": { "contextId": "ctx-sse-1" }
            }))
            .send()
            .await
            .expect("tasks/list")
            .json()
            .await
            .expect("json");
        assert_eq!(
            listed["result"]["tasks"].as_array().expect("tasks").len(),
            1
        );

        // 3. Cooperative `tasks/cancel` cancels an in-flight infinite_loop task
        let rpc_url_clone = rpc_url.clone();
        let http_clone = http.clone();
        let spin_task = tokio::spawn(async move {
            http_clone
                .post(&rpc_url_clone)
                .json(&json!({
                    "jsonrpc": "2.0",
                    "id": 12,
                    "method": "message/send",
                    "params": {
                        "metadata": { "skill": "spin_forever" },
                        "message": {
                            "role": "user",
                            "taskId": "task-spin-1",
                            "parts": [{ "kind": "text", "text": "{}" }]
                        }
                    }
                }))
                .send()
                .await
                .expect("spin send")
                .json::<Value>()
                .await
                .expect("spin json")
        });

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let cancel_resp: Value = http
            .post(&rpc_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tasks/cancel",
                "params": { "id": "task-spin-1" }
            }))
            .send()
            .await
            .expect("tasks/cancel")
            .json()
            .await
            .expect("cancel json");
        assert_eq!(cancel_resp["result"]["status"]["state"], "canceled");

        let spin_result = spin_task.await.expect("join spin");
        assert_eq!(spin_result["result"]["status"]["state"], "canceled");
    });
}

// v03-a2a-gateway AC-4: Live end-to-end A2aGateway <-> Dispatcher A2ATool skill proxies and 4 task lifecycle tools
#[test]
fn test_a2a_gateway_to_dispatcher_bridge_end_to_end() {
    block_on(async {
        // 1. Start a real peer `A2aGateway` backed by `memory.wasm`.
        let peer_reg_dir = TempDir::new().expect("peer reg");
        let peer_reg = Registry::open(peer_reg_dir.path()).expect("open peer reg");
        let peer_sink = Arc::new(BufferSink::new());
        let peer_engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&peer_sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("peer engine"),
        );
        peer_reg
            .install(
                &peer_engine,
                memory_wasm(),
                &workspace_root().join("components/memory/manifest.toml"),
            )
            .await
            .expect("install peer memory");

        let peer_disp = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry: peer_reg,
                engine: peer_engine,
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile::default(),
                approval_store: Arc::new(ApprovalStore::new()),
                guardrails: GuardrailConfig::default(),
                telemetry: peer_sink,
            })
            .expect("peer dispatcher"),
        );

        let token = "peer-a2a-live-secret-999";
        let (peer_addr, _peer_handle) = spawn_gateway(
            peer_disp,
            A2aGatewayConfig {
                name: "peer-mem".to_owned(),
                description: "Peer memory agent".to_owned(),
                bearer_token: Some(token.into()),
                ..A2aGatewayConfig::default()
            },
        )
        .await;

        // 2. Build a coordinator `Dispatcher::new_async` configured with `[remote_a2a.mem]`.
        let coord_reg_dir = TempDir::new().expect("coord reg");
        let coord_reg = Registry::open(coord_reg_dir.path()).expect("open coord reg");
        let coord_sink = Arc::new(BufferSink::new());
        let coord_engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&coord_sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("coord engine"),
        );

        let mut remote_a2a = BTreeMap::new();
        remote_a2a.insert(
            "mem".to_owned(),
            RemoteA2aServerConfig {
                url: format!("http://{peer_addr}"),
                bearer_token: Some(token.into()),
                tool_prefix: Some("peer".to_owned()),
                discovery_timeout_ms: 5_000,
                call_timeout_ms: 10_000,
                max_output_bytes: 65_536,
                max_access_level: None,
                access: Default::default(),
            },
        );

        let coord_disp = Dispatcher::new_async(DispatcherConfig {
            registry: coord_reg,
            engine: coord_engine,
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
            telemetry: Arc::clone(&coord_sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("coord dispatcher");

        // 6 discovered peer skills + 4 host lifecycle tools = 10 tools
        assert_eq!(coord_disp.list_tools().len(), 10);

        // 3. Call auto-generated `A2ATool` proxy `peer_save_memory`
        let saved = coord_disp
            .invoke(DispatchRequest {
                request_id: Some("e2e-1".to_owned()),
                tool_name: "peer_save_memory".to_owned(),
                arguments: json!({
                    "message": "Persist rollout state",
                    "arguments": { "key": "release", "value": "v0.3" }
                }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("peer_save_memory");
        let saved_sc = saved.structured_content.expect("sc");
        assert_eq!(saved_sc["task"]["status"]["state"], "completed");
        let task_id = saved_sc["task"]["id"].as_str().expect("task id").to_owned();

        // 4. Inspect tracked tasks via `a2a_list_tasks` and remote state via `a2a_task_status`
        let listed = coord_disp
            .invoke(DispatchRequest {
                request_id: Some("e2e-2".to_owned()),
                tool_name: "a2a_list_tasks".to_owned(),
                arguments: json!({ "server": "mem" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("a2a_list_tasks");
        assert_eq!(
            listed.structured_content.expect("sc")["tasks"]
                .as_array()
                .expect("tasks")
                .len(),
            1
        );

        let status = coord_disp
            .invoke(DispatchRequest {
                request_id: Some("e2e-3".to_owned()),
                tool_name: "a2a_task_status".to_owned(),
                arguments: json!({ "server": "mem", "task_id": task_id }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("a2a_task_status");
        assert_eq!(
            status.structured_content.expect("sc")["task"]["status"]["state"],
            "completed"
        );

        // 5. Call `a2a_send_message` with `dry_run: true` and live, then `a2a_cancel_task`
        let dry_send = coord_disp
            .invoke(DispatchRequest {
                request_id: Some("e2e-4".to_owned()),
                tool_name: "a2a_send_message".to_owned(),
                arguments: json!({
                    "server": "mem",
                    "skill": "list_sessions",
                    "message": "{}"
                }),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("dry_run a2a_send_message");
        assert_eq!(dry_send.structured_content.expect("sc")["dry_run"], true);

        let canceled = coord_disp
            .invoke(DispatchRequest {
                request_id: Some("e2e-5".to_owned()),
                tool_name: "a2a_cancel_task".to_owned(),
                arguments: json!({ "server": "mem", "task_id": task_id }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("a2a_cancel_task");
        assert_eq!(
            canceled.structured_content.expect("sc")["task"]["status"]["state"],
            "canceled"
        );

        // 6. Read-only Agent Profile exposes only read_only skills + a2a_list_tasks + a2a_task_status
        let ro_profile = ProfileBundle::parse_toml(
            r#"
[profile.observer]
description = "Read-only A2A observer"
max_access_level = "read_only"
"#,
        )
        .expect("profile")
        .get("observer");

        let coord_reg_dir2 = TempDir::new().expect("coord reg 2");
        let coord_reg2 = Registry::open(coord_reg_dir2.path()).expect("open coord reg 2");
        let coord_engine2 = Arc::new(
            RuntimeEngine::new(Arc::clone(&coord_sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("coord engine 2"),
        );
        let mut remote_a2a2 = BTreeMap::new();
        remote_a2a2.insert(
            "mem".to_owned(),
            RemoteA2aServerConfig {
                url: format!("http://{peer_addr}"),
                bearer_token: Some(token.into()),
                tool_prefix: Some("peer".to_owned()),
                discovery_timeout_ms: 5_000,
                call_timeout_ms: 10_000,
                max_output_bytes: 65_536,
                max_access_level: None,
                access: AccessRules {
                    trust_annotations: true,
                    ..Default::default()
                },
            },
        );
        let ro_disp = Dispatcher::new_async(DispatcherConfig {
            registry: coord_reg2,
            engine: coord_engine2,
            profile: ro_profile,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: remote_a2a2,
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&coord_sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("ro coord dispatcher");
        // 4 read_only peer skills + a2a_list_tasks + a2a_task_status = 6 tools
        assert_eq!(ro_disp.list_tools().len(), 6);

        // Ensure bearer token never leaked to telemetry
        for ev in coord_sink.events() {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(!line.contains(token), "A2A bearer token leaked: {line}");
        }
    });
}

// hitl-two-sided-decisions AC-5: the A2A channel exposes no approval operation
#[test]
fn test_a2a_gateway_has_no_approval_methods() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let approvals = Arc::new(ApprovalStore::new());
        let challenge = approvals
            .issue(
                "wipe",
                &json!({}),
                None,
                std::time::Duration::from_secs(60),
                "destructive",
            )
            .expect("issue");
        let dispatcher = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry,
                engine,
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile::default(),
                approval_store: Arc::clone(&approvals),
                guardrails: GuardrailConfig::default(),
                telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            })
            .expect("dispatcher"),
        );
        let bearer = "a2a-approvals-secret-77";
        let (addr, _handle) = spawn_gateway(
            dispatcher,
            A2aGatewayConfig {
                bearer_token: Some(bearer.into()),
                ..A2aGatewayConfig::default()
            },
        )
        .await;
        let http = reqwest::Client::new();
        for (i, method) in ["approvals/confirm", "approvals/reject", "approvals/list"]
            .into_iter()
            .enumerate()
        {
            let resp: Value = http
                .post(format!("http://{addr}/"))
                .bearer_auth(bearer)
                .json(&json!({
                    "jsonrpc": "2.0",
                    "id": i,
                    "method": method,
                    "params": { "approval_id": challenge.approval_id },
                }))
                .send()
                .await
                .expect("post")
                .json()
                .await
                .expect("json");
            assert_eq!(resp["error"]["code"], -32601, "{method}: {resp}");
        }
        let entries = approvals.list().expect("list");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].state, wasmcp_policy::ApprovalState::Pending);
    });
}
