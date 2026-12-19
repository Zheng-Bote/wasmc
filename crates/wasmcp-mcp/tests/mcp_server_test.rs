use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use wasmcp_dispatcher::{Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile};
use wasmcp_mcp::McpServer;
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

fn fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
        let target_dir = root.join("target/wasm-fixtures");
        let output = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                manifest_path.to_str().expect("utf8 path"),
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                target_dir.to_str().expect("utf8 path"),
            ])
            .output()
            .expect("build fixture");
        assert!(output.status.success());
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

fn setup_dispatcher(profile_toml: Option<(&str, &str)>) -> (TempDir, Arc<Dispatcher>) {
    setup_dispatcher_with_store(profile_toml, ApprovalStore::new())
}

fn setup_dispatcher_with_store(
    profile_toml: Option<(&str, &str)>,
    approval_store: ApprovalStore,
) -> (TempDir, Arc<Dispatcher>) {
    let reg_dir = TempDir::new().expect("tempdir");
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

[limits]
timeout_ms = 5000
max_memory_mb = 64
max_fuel = 100000000000
max_output_bytes = 65536
"#,
    )
    .expect("write manifest");
    block_on(registry.install(&engine, fixture_wasm(), &manifest_path)).expect("install");

    let profile = profile_toml.map(|(toml_str, name)| {
        ProfileBundle::parse_toml(toml_str)
            .expect("parse profile")
            .get(name)
            .expect("profile exists")
    });

    let dispatcher = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(approval_store),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("create dispatcher"),
    );
    (reg_dir, dispatcher)
}

async fn exchange_lines(server: Arc<McpServer>, requests: &[&str]) -> Vec<Value> {
    let input = format!("{}\n", requests.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(64 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read line") {
        assert!(!line.contains('\n'));
        responses.push(serde_json::from_str(&line).expect("valid json-rpc response"));
    }
    srv.await.expect("server task joined");
    responses
}

// mvp-policy-and-mcp-server AC-7: MCP lifecycle (initialize, notifications/initialized, ping) and standard JSON-RPC errors
#[test]
fn test_mcp_lifecycle_and_jsonrpc_errors() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let server = Arc::new(McpServer::new(dispatcher));

    let responses = block_on(exchange_lines(
        Arc::clone(&server),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"unknown/method"}"#,
            r#"{not valid json"#,
            r#"{"jsonrpc":"1.0","id":4,"method":"ping"}"#,
        ],
    ));

    assert!(server.is_initialized());
    // notifications/initialized produces NO response, so 5 responses total.
    assert_eq!(responses.len(), 5);

    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "wasmcp");

    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[1]["result"], json!({}));

    assert_eq!(responses[2]["id"], 3);
    assert_eq!(responses[2]["error"]["code"], -32601);

    assert_eq!(responses[3]["error"]["code"], -32700);

    assert_eq!(responses[4]["id"], 4);
    assert_eq!(responses[4]["error"]["code"], -32600);
}

// mvp-policy-and-mcp-server AC-8: tools/list returns profile-filtered catalog with 1:1 ToolAnnotations and outputSchema
#[test]
fn test_mcp_tools_list_annotations_and_profile_filter() {
    let (_dir, dispatcher) = setup_dispatcher(Some((
        r#"
[profile.analyzer]
description = "Read-only analyzer"
max_access_level = "read_only"
enabled_tools = ["bump_counter", "read_config"]
"#,
        "analyzer",
    )));
    let server = Arc::new(McpServer::new(dispatcher));

    let responses = block_on(exchange_lines(
        server,
        &[r#"{"jsonrpc":"2.0","id":10,"method":"tools/list"}"#],
    ));
    assert_eq!(responses.len(), 1);

    let tools = responses[0]["result"]["tools"]
        .as_array()
        .expect("tools array");
    assert_eq!(tools.len(), 2);

    let bump = tools
        .iter()
        .find(|t| t["name"] == "bump_counter")
        .expect("bump_counter listed");
    assert_eq!(bump["annotations"]["readOnlyHint"], true);
    assert_eq!(bump["annotations"]["destructiveHint"], false);
    assert_eq!(bump["annotations"]["idempotentHint"], false);
    assert_eq!(bump["annotations"]["openWorldHint"], false);
    assert!(bump["inputSchema"].is_object());
    assert!(bump["outputSchema"].is_object());
}

// mvp-policy-and-mcp-server AC-9: tools/call supports structuredContent, non-fatal isError diagnostics, and notifications/cancelled
#[test]
fn test_mcp_tools_call_non_fatal_errors_and_cancellation() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));

    // 1. Success with structuredContent, unknown tool (-32602), zombie param (isError: true),
    //    HITL ApprovalRequiredError (isError: true), and guest trap (isError: true) — session survives all!
    let responses = block_on(exchange_lines(
        Arc::clone(&server),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"bump_counter","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"does_not_exist","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bump_counter","arguments":{"zombie":1}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"fail_domain","arguments":{"retryable":true}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"trigger_panic","arguments":{}}}"#,
        ],
    ));
    assert_eq!(responses.len(), 5);

    let by_id = |id: i64| -> &Value {
        responses
            .iter()
            .find(|r| r["id"] == id)
            .expect("response id found")
    };

    // id 1: success + structuredContent
    let r1 = by_id(1);
    assert_eq!(r1["result"]["isError"], false);
    assert_eq!(r1["result"]["structuredContent"]["count"], 1);

    // id 2: unknown tool -> JSON-RPC -32602
    let r2 = by_id(2);
    assert_eq!(r2["error"]["code"], -32602);

    // id 3: zombie param -> non-fatal isError: true with ValidationError
    let r3 = by_id(3);
    assert_eq!(r3["result"]["isError"], true);
    let r3_body: Value =
        serde_json::from_str(r3["result"]["content"][0]["text"].as_str().expect("text"))
            .expect("error json");
    assert_eq!(r3_body["error_category"], "ValidationError");

    // id 4: destructive tool -> non-fatal isError: true with ApprovalRequiredError + approval_id
    let r4 = by_id(4);
    assert_eq!(r4["result"]["isError"], true);
    let r4_body: Value =
        serde_json::from_str(r4["result"]["content"][0]["text"].as_str().expect("text"))
            .expect("error json");
    assert_eq!(r4_body["error_category"], "ApprovalRequiredError");
    assert!(r4_body["approval"]["approval_id"].as_str().is_some());

    // id 5: guest panic -> non-fatal isError: true with RuntimeError
    let r5 = by_id(5);
    assert_eq!(r5["result"]["isError"], true);
    let r5_body: Value =
        serde_json::from_str(r5["result"]["content"][0]["text"].as_str().expect("text"))
            .expect("error json");
    assert_eq!(r5_body["error_category"], "RuntimeError");

    // 2. Live concurrent cancellation via notifications/cancelled on an infinite loop.
    let cancel_resp = block_on(async {
        let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
        let (client_out, server_out) = tokio::io::duplex(16 * 1024);
        let srv_ref = Arc::clone(&server);

        let srv_handle = tokio::spawn(async move {
            srv_ref
                .serve(BufReader::new(server_in), server_out)
                .await
                .expect("serve ok");
        });

        client_in
            .write_all(
                br#"{"jsonrpc":"2.0","id":"cancel-me","method":"tools/call","params":{"name":"spin_forever","arguments":{}}}
"#,
            )
            .await
            .expect("write call");
        client_in.flush().await.expect("flush");

        tokio::time::sleep(Duration::from_millis(80)).await;

        client_in
            .write_all(
                br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"cancel-me"}}
"#,
            )
            .await
            .expect("write cancel");
        client_in.flush().await.expect("flush");
        drop(client_in);

        let mut reader = BufReader::new(client_out).lines();
        let line = reader
            .next_line()
            .await
            .expect("read cancel response")
            .expect("response present");
        srv_handle.await.expect("server joined");
        serde_json::from_str::<Value>(&line).expect("valid json")
    });

    assert_eq!(cancel_resp["id"], "cancel-me");
    assert_eq!(cancel_resp["result"]["isError"], true);
    let cancel_body: Value = serde_json::from_str(
        cancel_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(cancel_body["error_category"], "CancelledError");
}

fn tool_body(response: &Value) -> Value {
    serde_json::from_str(
        response["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("error json")
}

// hitl-two-sided-decisions AC-5: the agent's MCP channel can neither list, confirm nor reject approvals
#[test]
fn test_mcp_channel_cannot_decide_approvals() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
    let responses = block_on(exchange_lines(
        Arc::clone(&server),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fail_domain","arguments":{"retryable":true}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        ],
    ));
    let by_id = |id: i64| responses.iter().find(|r| r["id"] == id).expect("response");
    let approval_id = tool_body(by_id(1))["approval"]["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();
    let tools = by_id(2)["result"]["tools"]
        .as_array()
        .expect("tools")
        .clone();
    assert!(
        tools.iter().all(|t| {
            let name = t["name"].as_str().unwrap_or_default();
            !name.contains("approv") && !name.contains("confirm") && !name.contains("reject")
        }),
        "{tools:?}"
    );

    let attempts = [
        format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"approvals/confirm","params":{{"approval_id":"{approval_id}"}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":4,"method":"approvals/reject","params":{{"approval_id":"{approval_id}"}}}}"#
        ),
        r#"{"jsonrpc":"2.0","id":5,"method":"approvals/list"}"#.to_owned(),
        // Self-approval via the call itself must not work either.
        format!(
            r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{{"name":"fail_domain","arguments":{{"retryable":true}},"_meta":{{"approval_id":"{approval_id}"}}}}}}"#
        ),
    ];
    let refs: Vec<&str> = attempts.iter().map(String::as_str).collect();
    let responses = block_on(exchange_lines(Arc::clone(&server), &refs));
    let by_id = |id: i64| responses.iter().find(|r| r["id"] == id).expect("response");
    for id in [3, 4, 5] {
        assert_eq!(by_id(id)["error"]["code"], -32601, "{:?}", by_id(id));
    }
    let self_approval = tool_body(by_id(6));
    assert_eq!(self_approval["error_category"], "PermissionError");
    assert!(
        self_approval["message"]
            .as_str()
            .unwrap_or_default()
            .contains("not been confirmed"),
        "{self_approval}"
    );
}

// hitl-two-sided-decisions AC-2: an operator rejection reaches the agent as a non-retryable PermissionError and consumes the challenge
#[test]
fn test_rejected_approval_reaches_agent_once() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
    let first = block_on(exchange_lines(
        Arc::clone(&server),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fail_domain","arguments":{"retryable":true}}}"#,
        ],
    ));
    let approval_id = tool_body(&first[0])["approval"]["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();
    // Out of band (operator): reject.
    dispatcher
        .approval_store()
        .reject(&approval_id)
        .expect("reject");

    let call = format!(
        r#"{{"jsonrpc":"2.0","id":ID,"method":"tools/call","params":{{"name":"fail_domain","arguments":{{"retryable":true}},"_meta":{{"approval_id":"{approval_id}"}}}}}}"#
    );
    // Sequential calls: the server handles concurrent tools/call requests in parallel.
    let rejected = tool_body(
        &block_on(exchange_lines(
            Arc::clone(&server),
            &[&call.replace("ID", "2")],
        ))[0],
    );
    assert_eq!(rejected["error_category"], "PermissionError");
    assert_eq!(rejected["retryable"], false);
    assert!(
        rejected["message"]
            .as_str()
            .unwrap_or_default()
            .contains("rejected by the operator"),
        "{rejected}"
    );
    let consumed = tool_body(
        &block_on(exchange_lines(
            Arc::clone(&server),
            &[&call.replace("ID", "3")],
        ))[0],
    );
    assert!(
        consumed["message"]
            .as_str()
            .unwrap_or_default()
            .contains("already consumed"),
        "{consumed}"
    );
}

fn failing_csprng(_: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

// hitl-two-sided-decisions AC-1: without a CSPRNG nonce the destructive call is refused (fail closed) and nothing is pending
#[test]
fn test_destructive_call_fails_closed_without_csprng() {
    let (_dir, dispatcher) =
        setup_dispatcher_with_store(None, ApprovalStore::new().with_nonce_source(failing_csprng));
    let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
    let responses = block_on(exchange_lines(
        Arc::clone(&server),
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fail_domain","arguments":{"retryable":true}}}"#,
        ],
    ));
    let body = tool_body(&responses[0]);
    assert_eq!(body["error_category"], "PermissionError", "{body}");
    assert!(body.get("approval").is_none());
    assert!(dispatcher.approval_store().list().expect("list").is_empty());
}

// local-approval-ipc AC-6: the agent cannot reach the approval socket's operations over MCP; only the local channel decides, and the agent's retry then runs
#[cfg(unix)]
#[test]
fn test_stdio_hitl_round_trip_through_local_channel() {
    use wasmcp_mcp::approval_ipc::{ApprovalIpcServer, IpcRequest, client};
    use wasmcp_policy::ApprovalDecision;

    let (dir, dispatcher) = setup_dispatcher(None);
    let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
    block_on(async {
        let ipc =
            ApprovalIpcServer::bind(dir.path(), Arc::clone(dispatcher.approval_store()), None)
                .expect("bind approval channel");
        let ipc_task = tokio::spawn(async move {
            let _ = ipc.serve().await;
        });

        let responses = exchange_lines(
            Arc::clone(&server),
            &[r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"fail_domain","arguments":{"retryable":true}}}"#],
        )
        .await;
        let approval_id = tool_body(&responses[0])["approval"]["approval_id"]
            .as_str()
            .expect("approval_id")
            .to_owned();

        // The agent's own channel cannot decide.
        let attempt = format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"approvals/confirm","params":{{"approval_id":"{approval_id}"}}}}"#
        );
        let responses = exchange_lines(Arc::clone(&server), &[attempt.as_str()]).await;
        assert_eq!(responses[0]["error"]["code"], -32601);

        // The operator decides over the local channel.
        let scan = client::query_all(
            dir.path(),
            &IpcRequest::decide(ApprovalDecision::Confirm, &approval_id),
        )
        .await
        .expect("query");
        assert!(
            scan.live()
                .any(|r| r.result.as_ref().is_ok_and(|resp| resp.ok))
        );

        let retry = format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"fail_domain","arguments":{{"retryable":true}},"_meta":{{"approval_id":"{approval_id}"}}}}}}"#
        );
        let responses = exchange_lines(Arc::clone(&server), &[retry.as_str()]).await;
        let body = tool_body(&responses[0]);
        assert_ne!(body["error_category"], "ApprovalRequiredError", "{body}");
        assert_ne!(body["error_category"], "PermissionError", "{body}");
        ipc_task.abort();
    });
}

/// A request of protocol `2026-07-28`: version and capabilities travel in `_meta`.
fn modern(id: i64, method: &str, mut params: Value) -> String {
    params["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2026-07-28");
    params["_meta"]["io.modelcontextprotocol/clientCapabilities"] = json!({});
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn exchange(dispatcher: &Arc<Dispatcher>, requests: &[String]) -> Vec<Value> {
    let lines: Vec<&str> = requests.iter().map(String::as_str).collect();
    let server = Arc::new(McpServer::new(Arc::clone(dispatcher)));
    let mut responses = block_on(exchange_lines(server, &lines));
    responses.sort_by_key(|r| r["id"].as_i64());
    responses
}

// mcp-modern-stdio AC-1: server/discover names version, capabilities and server
#[test]
fn test_modern_discover() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let responses = exchange(&dispatcher, &[modern(1, "server/discover", json!({}))]);
    assert_eq!(
        responses[0]["result"],
        json!({
            "resultType": "complete",
            "supportedVersions": ["2026-07-28"],
            "capabilities": { "tools": { "listChanged": false } },
            "ttlMs": 0,
            "cacheScope": "private",
            "_meta": { "io.modelcontextprotocol/serverInfo": {
                "name": "wasmcp", "version": env!("CARGO_PKG_VERSION")
            }}
        })
    );
}

// mcp-modern-stdio AC-2: a contradictory modern request is refused, never handled as legacy
#[test]
fn test_modern_requests_are_validated() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let raw = |id: i64, method: &str, meta: Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": { "_meta": meta } })
            .to_string()
    };
    const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
    const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
    let responses = exchange(
        &dispatcher,
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"server/discover"}"#.to_owned(),
            raw(2, "tools/list", json!({ VERSION: "2026-07-28" })),
            raw(3, "tools/list", json!({ VERSION: 7, CAPABILITIES: {} })),
            raw(
                4,
                "tools/list",
                json!({ VERSION: "2026-07-28", CAPABILITIES: [] }),
            ),
            raw(
                5,
                "tools/list",
                json!({ VERSION: "2025-11-25", CAPABILITIES: {} }),
            ),
            raw(
                6,
                "server/discover",
                json!({ VERSION: "2099-01-01", CAPABILITIES: {} }),
            ),
            modern(7, "initialize", json!({ "protocolVersion": "2025-11-25" })),
            modern(8, "ping", json!({})),
            modern(9, "subscriptions/listen", json!({})),
            modern(10, "tools/call", json!({})),
        ],
    );
    let codes: Vec<i64> = responses
        .iter()
        .map(|r| r["error"]["code"].as_i64().unwrap_or(0))
        .collect();
    assert_eq!(
        codes,
        [
            -32602, -32602, -32602, -32602, -32022, -32022, -32601, -32601, -32601, -32602
        ]
    );
    assert_eq!(
        responses[4]["error"]["data"],
        json!({ "supported": ["2026-07-28"], "requested": "2025-11-25" })
    );

    let null_id = modern(1, "tools/list", json!({})).replace("\"id\":1", "\"id\":null");
    assert_eq!(
        exchange(&dispatcher, &[null_id])[0]["error"]["code"],
        -32600
    );
}

// mcp-modern-stdio AC-3: both eras on one connection; only modern results carry the new fields
#[test]
fn test_modern_and_legacy_results_side_by_side() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let call = json!({ "name": "bump_counter", "arguments": {} });
    let legacy = |id: i64, method: &str, params: &Value| {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
    };
    let responses = exchange(
        &dispatcher,
        &[
            legacy(1, "initialize", &json!({ "protocolVersion": "2025-11-25" })),
            legacy(2, "tools/list", &json!({})),
            modern(3, "tools/list", json!({})),
            legacy(4, "tools/call", &call),
            modern(5, "tools/call", call.clone()),
            modern(6, "tools/call", json!({ "name": "does_not_exist" })),
        ],
    );
    let result = |i: usize| &responses[i]["result"];
    assert_eq!(result(0)["protocolVersion"], "2025-11-25");
    for legacy in [1, 3] {
        for field in ["resultType", "ttlMs", "cacheScope", "_meta"] {
            assert!(result(legacy).get(field).is_none(), "{field}");
        }
    }
    for modern in [2, 4] {
        assert_eq!(result(modern)["resultType"], "complete");
        let info = &result(modern)["_meta"]["io.modelcontextprotocol/serverInfo"];
        assert_eq!(info["name"], "wasmcp");
    }
    assert_eq!(result(2)["tools"], result(1)["tools"]);
    assert_eq!(result(2)["ttlMs"], 0);
    assert_eq!(result(2)["cacheScope"], "private");
    assert!(result(4).get("ttlMs").is_none(), "a call is not cacheable");
    assert_eq!(result(4)["isError"], false);
    assert!(result(4)["structuredContent"]["count"].is_number());
    assert_eq!(responses[5]["error"]["code"], -32602);
}

// mcp-modern-stdio AC-4: inputResponses and requestState never count as an approval
#[test]
fn test_modern_input_responses_are_no_approval() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let call = |extra: Value| {
        let mut params = json!({ "name": "fail_domain", "arguments": { "retryable": true } });
        for (key, value) in extra.as_object().expect("object") {
            params[key] = value.clone();
        }
        let response = &exchange(&dispatcher, &[modern(1, "tools/call", params)])[0];
        assert_eq!(response["result"]["resultType"], "complete");
        assert_eq!(response["result"]["isError"], true);
        tool_body(response)
    };
    let first = call(json!({}));
    assert_eq!(first["error_category"], "ApprovalRequiredError");
    let approval_id = &first["approval"]["approval_id"];
    let second = call(json!({
        "requestState": approval_id,
        "inputResponses": { "approval": { "action": "accept", "content": { "approved": true } } }
    }));
    assert_eq!(second["error_category"], "ApprovalRequiredError");
}

// mcp-modern-stdio AC-5: after a cancellation nothing more is sent for a modern request
#[test]
fn test_modern_cancelled_call_is_silent() {
    let (_dir, dispatcher) = setup_dispatcher(None);
    let spin = json!({
        "name": "spin_forever", "arguments": {}, "_meta": { "progressToken": "p" }
    });
    let responses = exchange(
        &dispatcher,
        &[
            modern(1, "tools/call", spin),
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#
                .to_owned(),
            modern(2, "tools/list", json!({})),
        ],
    );
    let ids: Vec<&Value> = responses
        .iter()
        .filter(|r| r.get("id").is_some())
        .map(|r| &r["id"])
        .collect();
    assert_eq!(ids, [&json!(2)]);
    assert!(
        responses.iter().all(|r| r["params"]["progress"] != 100),
        "no progress after the cancellation"
    );
}

// mcp-modern-stdio AC-6: tools/list_changed goes only to a client that used initialize
#[test]
fn test_list_changed_only_after_legacy_initialize() {
    for (first, notified) in [
        (modern(1, "server/discover", json!({})), false),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_owned(),
            true,
        ),
    ] {
        let (_dir, dispatcher) = setup_dispatcher(None);
        let lines = block_on(async {
            let (mut input, server_in) = tokio::io::duplex(16 * 1024);
            let (output, server_out) = tokio::io::duplex(64 * 1024);
            let server = McpServer::new(Arc::clone(&dispatcher));
            let serve =
                tokio::spawn(
                    async move { server.serve(BufReader::new(server_in), server_out).await },
                );
            let mut output = BufReader::new(output).lines();
            input
                .write_all(format!("{first}\n").as_bytes())
                .await
                .expect("write");
            output.next_line().await.expect("read").expect("answer");
            dispatcher.set_read_only_mode(true);
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(input);
            let mut lines = Vec::new();
            while let Some(line) = output.next_line().await.expect("read") {
                lines.push(line);
            }
            serve.await.expect("join").expect("serve");
            lines
        });
        assert_eq!(
            lines.iter().any(|l| l.contains("tools/list_changed")),
            notified,
            "{lines:?}"
        );
    }
}

// docs-slim-readme AC-4: reads docs/roadmap.md since README.md is a landing page
// mcp-modern-stdio AC-7: requirements, arc42, the roadmap and CHANGELOG describe the new version
#[test]
fn test_docs_describe_modern_stdio() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/roadmap.md",
        "CHANGELOG.md",
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(content.contains("server/discover"), "{file}");
    }
}
