use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use wasmcp_dispatcher::{Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile};
use wasmcp_mcp::McpServer;
use wasmcp_policy::{ApprovalStore, CircuitBreakerConfig, RateLimitConfig};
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
            "failed to build components/memory:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_memory.wasm")
    })
    .as_path()
}

fn fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
        let target_dir = root.join("target/wasm-fixtures");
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
            .expect("build fixture");
        assert!(output.status.success());
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

async fn mcp_exchange(server: Arc<McpServer>, requests: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = requests
        .iter()
        .map(|v| serde_json::to_string(v).expect("serialize request"))
        .collect();
    let input = format!("{}\n", lines.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(64 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read response") {
        responses.push(serde_json::from_str(&line).expect("valid json-rpc"));
    }
    srv.await.expect("server joined");
    responses
}

fn response_by_id(responses: &[Value], id: i64) -> &Value {
    responses
        .iter()
        .find(|r| r["id"] == id)
        .expect("response id present")
}

// v02-guardrails-and-memory AC-5: MCP returns non-fatal isError: true payloads with retryable: true for CircuitOpenError and ResourceLimitError
#[test]
fn test_mcp_guardrail_errors_non_fatal() {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );

    let tmp_m = TempDir::new().expect("manifest dir");
    let manifest_path = tmp_m.path().join("manifest.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#,
    )
    .expect("write manifest");
    block_on(registry.install(&engine, fixture_wasm(), &manifest_path)).expect("install");

    let dispatcher = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                circuit_breaker: Some(CircuitBreakerConfig {
                    window_size: 2,
                    min_calls: 2,
                    failure_ratio_threshold: 0.5,
                    cooldown: Duration::from_secs(60),
                }),
                rate_limit: Some(RateLimitConfig {
                    capacity: 1,
                    refill_per_sec: 0.05,
                }),
                read_only_mode: false,
                shadow_mode: false,
            },
            telemetry: sink,
        })
        .expect("create dispatcher"),
    );
    let server = Arc::new(McpServer::new(dispatcher));

    // Sequential exchanges so deterministic order hits rate limit on bump_counter and trips breaker on trigger_panic.
    let r1 = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "bump_counter", "arguments": {}}}),
        ],
    ));
    assert_eq!(r1[0]["result"]["isError"], false);

    let r2 = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "bump_counter", "arguments": {}}}),
        ],
    ));
    assert_eq!(r2[0]["result"]["isError"], true);
    let rl_body: Value = serde_json::from_str(
        r2[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(rl_body["error_category"], "ResourceLimitError");
    assert_eq!(rl_body["retryable"], true);

    // Separate server with no rate limit to exercise CircuitOpenError cleanly over MCP.
    let reg_dir2 = TempDir::new().expect("reg tempdir 2");
    let registry2 = Registry::open(reg_dir2.path()).expect("open registry 2");
    let sink2 = Arc::new(BufferSink::new());
    let engine2 = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink2) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine 2"),
    );
    block_on(registry2.install(&engine2, fixture_wasm(), &manifest_path)).expect("install 2");
    let dispatcher2 = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry: registry2,
            engine: engine2,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                circuit_breaker: Some(CircuitBreakerConfig {
                    window_size: 2,
                    min_calls: 2,
                    failure_ratio_threshold: 0.5,
                    cooldown: Duration::from_secs(60),
                }),
                rate_limit: None,
                read_only_mode: false,
                shadow_mode: false,
            },
            telemetry: sink2,
        })
        .expect("create dispatcher 2"),
    );
    let server2 = Arc::new(McpServer::new(dispatcher2));

    for id in 10..=11 {
        let resp = block_on(mcp_exchange(
            Arc::clone(&server2),
            &[
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "trigger_panic", "arguments": {}}}),
            ],
        ));
        assert_eq!(resp[0]["result"]["isError"], true);
    }

    let open_resp = block_on(mcp_exchange(
        Arc::clone(&server2),
        &[
            json!({"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "trigger_panic", "arguments": {}}}),
        ],
    ));
    assert_eq!(open_resp[0]["result"]["isError"], true);
    let cb_body: Value = serde_json::from_str(
        open_resp[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(cb_body["error_category"], "CircuitOpenError");
    assert_eq!(cb_body["retryable"], true);
}

// v02-guardrails-and-memory AC-6: Built-in memory.wasm compiles to wasm32-wasip2, declares state-only permissions, and exports all 6 tools with strict schemas
#[test]
fn test_memory_component_metadata_and_permissions() {
    let manifest_path = workspace_root().join("components/memory/manifest.toml");
    let raw_manifest = fs::read_to_string(&manifest_path).expect("read memory manifest");
    let manifest = ComponentManifest::parse_toml(&raw_manifest).expect("parse memory manifest");

    assert_eq!(manifest.id, "memory");
    assert!(manifest.permissions.state.enabled);
    assert!(manifest.permissions.filesystem.read.is_empty());
    assert!(manifest.permissions.filesystem.write.is_empty());
    assert!(manifest.permissions.network.outbound.is_empty());
    assert!(!manifest.permissions.process.execute);

    let reg_dir = TempDir::new().expect("reg tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );

    let locked =
        block_on(registry.install(&engine, memory_wasm(), &manifest_path)).expect("install memory");
    let mut names: Vec<&str> = locked.tools.iter().map(|t| t.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "delete_session",
            "get_session_id",
            "list_sessions",
            "load_session",
            "retrieve_memory",
            "save_memory",
        ]
    );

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
            telemetry: sink,
        })
        .expect("dispatcher"),
    );
    let server = Arc::new(McpServer::new(dispatcher));
    let resps = block_on(mcp_exchange(
        server,
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})],
    ));
    let tools = resps[0]["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 6);

    let delete_tool = tools
        .iter()
        .find(|t| t["name"] == "delete_session")
        .expect("delete_session listed");
    assert_eq!(delete_tool["annotations"]["destructiveHint"], true);
    assert_eq!(delete_tool["annotations"]["readOnlyHint"], false);

    let save_tool = tools
        .iter()
        .find(|t| t["name"] == "save_memory")
        .expect("save_memory listed");
    assert_eq!(save_tool["annotations"]["readOnlyHint"], false);
    assert_eq!(save_tool["annotations"]["destructiveHint"], false);
    assert_eq!(save_tool["annotations"]["idempotentHint"], true);

    let list_tool = tools
        .iter()
        .find(|t| t["name"] == "list_sessions")
        .expect("list_sessions listed");
    assert_eq!(list_tool["annotations"]["readOnlyHint"], true);
    assert_eq!(list_tool["annotations"]["idempotentHint"], true);
}

// v02-guardrails-and-memory AC-7: memory.wasm persists and retrieves cross-cycle memory across fresh Stores and sessions via McpServer session_id propagation
#[test]
fn test_memory_session_persistence_and_retrieval() {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let manifest_path = workspace_root().join("components/memory/manifest.toml");

    // Cycle 1: install memory.wasm, start MCP server with session "sess-alpha", save memories.
    {
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        block_on(registry.install(&engine, memory_wasm(), &manifest_path)).expect("install");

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
                telemetry: sink,
            })
            .expect("dispatcher"),
        );
        let server = Arc::new(McpServer::with_session_id(dispatcher, "sess-alpha"));

        let r1 = block_on(mcp_exchange(
            Arc::clone(&server),
            &[
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_session_id", "arguments": {}}}),
            ],
        ));
        assert_eq!(r1[0]["result"]["isError"], false);
        assert_eq!(
            r1[0]["result"]["structuredContent"]["session_id"],
            "sess-alpha"
        );

        // Save key in active session and another key in an explicit secondary session.
        let r2 = block_on(mcp_exchange(
            Arc::clone(&server),
            &[
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "save_memory", "arguments": {"key": "plan", "value": "upgrade-v02"}}}),
            ],
        ));
        assert_eq!(r2[0]["result"]["isError"], false);
        assert_eq!(r2[0]["result"]["structuredContent"]["saved"], true);
        assert_eq!(
            r2[0]["result"]["structuredContent"]["session_id"],
            "sess-alpha"
        );

        let r3 = block_on(mcp_exchange(
            Arc::clone(&server),
            &[
                json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "save_memory", "arguments": {"key": "owner", "value": "coordinator", "session_id": "sess-beta"}}}),
            ],
        ));
        assert_eq!(r3[0]["result"]["isError"], false);
        assert_eq!(
            r3[0]["result"]["structuredContent"]["session_id"],
            "sess-beta"
        );
    }

    // Cycle 2: brand new Engine + Dispatcher + McpServer over the same registry verifies durable state persistence.
    let registry2 = Registry::open(reg_dir.path()).expect("reopen registry");
    let sink2 = Arc::new(BufferSink::new());
    let engine2 = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink2) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine 2"),
    );
    let dispatcher2 = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry: registry2,
            engine: engine2,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: sink2,
        })
        .expect("dispatcher 2"),
    );
    let server2 = Arc::new(McpServer::with_session_id(dispatcher2, "sess-alpha"));

    let resps = block_on(mcp_exchange(
        server2,
        &[
            json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "retrieve_memory", "arguments": {"key": "plan"}}}),
            json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "list_sessions", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "load_session", "arguments": {"session_id": "sess-beta"}}}),
        ],
    ));

    let r10 = response_by_id(&resps, 10);
    assert_eq!(r10["result"]["isError"], false);
    assert_eq!(r10["result"]["structuredContent"]["found"], true);
    assert_eq!(r10["result"]["structuredContent"]["value"], "upgrade-v02");

    let r11 = response_by_id(&resps, 11);
    assert_eq!(
        r11["result"]["structuredContent"]["sessions"],
        json!(["sess-alpha", "sess-beta"])
    );

    let r12 = response_by_id(&resps, 12);
    assert_eq!(r12["result"]["structuredContent"]["found"], true);
    assert_eq!(
        r12["result"]["structuredContent"]["entries"]["owner"],
        "coordinator"
    );
}

// v02-guardrails-and-memory AC-8: delete_session requires HITL approval and enforces active-session guard while permitting inactive session deletion
#[test]
fn test_memory_delete_session_active_guard_and_hitl() {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let manifest_path = workspace_root().join("components/memory/manifest.toml");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );
    block_on(registry.install(&engine, memory_wasm(), &manifest_path)).expect("install");

    let approvals = Arc::new(ApprovalStore::new());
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
            telemetry: sink,
        })
        .expect("dispatcher"),
    );
    let server = Arc::new(McpServer::with_session_id(dispatcher, "sess-active"));

    // Seed both active and inactive sessions.
    let _ = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "save_memory", "arguments": {"key": "k", "value": "v1"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "save_memory", "arguments": {"key": "k", "value": "v2", "session_id": "sess-old"}}}),
        ],
    ));

    // 1. Attempting delete_session without approval returns ApprovalRequiredError.
    let challenge_resp = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "delete_session", "arguments": {"session_id": "sess-active"}}}),
        ],
    ));
    assert_eq!(challenge_resp[0]["result"]["isError"], true);
    let body: Value = serde_json::from_str(
        challenge_resp[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(body["error_category"], "ApprovalRequiredError");
    let active_approval_id = body["approval"]["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();

    // 2. Even after out-of-band approval, deleting the CURRENTLY ACTIVE session is rejected by ACTIVE_SESSION_GUARD.
    approvals
        .confirm(&active_approval_id)
        .expect("confirm active delete");
    let guard_resp = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "delete_session", "arguments": {"session_id": "sess-active"}, "_meta": {"approval_id": active_approval_id}}}),
        ],
    ));
    assert_eq!(guard_resp[0]["result"]["isError"], true);
    let guard_body: Value = serde_json::from_str(
        guard_resp[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(guard_body["error_category"], "InvocationError");
    assert_eq!(guard_body["code"], "ACTIVE_SESSION_GUARD");
    assert_eq!(guard_body["retryable"], false);

    // 3. Deleting an INACTIVE session succeeds once approved.
    let old_challenge = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "delete_session", "arguments": {"session_id": "sess-old"}}}),
        ],
    ));
    let old_body: Value = serde_json::from_str(
        old_challenge[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    let old_approval_id = old_body["approval"]["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();
    approvals
        .confirm(&old_approval_id)
        .expect("confirm old delete");

    let delete_ok = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "delete_session", "arguments": {"session_id": "sess-old"}, "_meta": {"approval_id": old_approval_id}}}),
        ],
    ));
    assert_eq!(delete_ok[0]["result"]["isError"], false);
    assert_eq!(delete_ok[0]["result"]["structuredContent"]["deleted"], true);

    // Active session remains intact; old session is gone from list_sessions.
    let list_after = block_on(mcp_exchange(
        server,
        &[
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "list_sessions", "arguments": {}}}),
        ],
    ));
    assert_eq!(
        list_after[0]["result"]["structuredContent"]["sessions"],
        json!(["sess-active"])
    );
}
