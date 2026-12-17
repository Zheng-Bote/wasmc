use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, MCP_SESSION_ID_HEADER,
};
use wasmcp_mcp::{McpServer, StreamableHttpServer};
use wasmcp_policy::ApprovalStore;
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

fn setup_dispatcher() -> (TempDir, Arc<Dispatcher>) {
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
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("dispatcher"),
    );
    (reg_dir, dispatcher)
}

async fn spawn_http_server(dispatcher: Arc<Dispatcher>) -> SocketAddr {
    let server = StreamableHttpServer::new(dispatcher);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = server.serve_listener(listener).await;
    });
    addr
}

// v02-streamable-http-and-remote-mcp AC-1: Streamable HTTP MCP 2025-11-25 lifecycle (initialize, Mcp-Session-Id, tools/list, tools/call, DELETE session, 404/-32002)
#[test]
fn test_streamable_http_mcp_lifecycle_and_session_termination() {
    let (_dir, dispatcher) = setup_dispatcher();
    block_on(async {
        let addr = spawn_http_server(dispatcher).await;
        let url = format!("http://{addr}/mcp");
        let client = reqwest::Client::new();

        // 1. initialize issues Mcp-Session-Id and advertises listChanged: true.
        let init_resp = client
            .post(&url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-11-25" }
            }))
            .send()
            .await
            .expect("post initialize");
        assert_eq!(init_resp.status(), reqwest::StatusCode::OK);
        let session_id = init_resp
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .expect("Mcp-Session-Id header present")
            .to_str()
            .expect("utf8 session id")
            .to_owned();
        let init_body: Value = init_resp.json().await.expect("init json");
        assert_eq!(init_body["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(
            init_body["result"]["capabilities"]["tools"]["listChanged"],
            true
        );

        // 2. notifications/initialized returns 202 Accepted.
        let notif_resp = client
            .post(&url)
            .header(MCP_SESSION_ID_HEADER, &session_id)
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .send()
            .await
            .expect("post initialized");
        assert_eq!(notif_resp.status(), reqwest::StatusCode::ACCEPTED);

        // 3. tools/list & tools/call succeed within the session.
        let list_body: Value = client
            .post(&url)
            .header(MCP_SESSION_ID_HEADER, &session_id)
            .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
            .send()
            .await
            .expect("post tools/list")
            .json()
            .await
            .expect("list json");
        assert!(
            list_body["result"]["tools"]
                .as_array()
                .expect("tools array")
                .iter()
                .any(|t| t["name"] == "bump_counter")
        );

        let call_body: Value = client
            .post(&url)
            .header(MCP_SESSION_ID_HEADER, &session_id)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "bump_counter", "arguments": {} }
            }))
            .send()
            .await
            .expect("post tools/call")
            .json()
            .await
            .expect("call json");
        assert_eq!(call_body["result"]["isError"], false);
        assert_eq!(call_body["result"]["structuredContent"]["count"], 1);

        // 4. DELETE /mcp terminates the session (204 No Content).
        let del_resp = client
            .delete(&url)
            .header(MCP_SESSION_ID_HEADER, &session_id)
            .send()
            .await
            .expect("delete session");
        assert_eq!(del_resp.status(), reqwest::StatusCode::NO_CONTENT);

        // 5. Subsequent call with terminated session ID returns 404 with JSON-RPC -32002 (SessionError).
        let expired_resp = client
            .post(&url)
            .header(MCP_SESSION_ID_HEADER, &session_id)
            .json(&json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }))
            .send()
            .await
            .expect("post with expired session");
        assert_eq!(expired_resp.status(), reqwest::StatusCode::NOT_FOUND);
        let expired_body: Value = expired_resp.json().await.expect("expired json");
        assert_eq!(expired_body["error"]["code"], -32002);
        assert!(
            expired_body["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("SessionError")
        );
    });
}

// v02-streamable-http-and-remote-mcp AC-2: Untrusted Origin headers are rejected with 403 Forbidden and GET /healthz returns 200 OK readiness JSON
#[test]
fn test_streamable_http_origin_protection_and_healthz() {
    let (_dir, dispatcher) = setup_dispatcher();
    block_on(async {
        let addr = spawn_http_server(dispatcher).await;
        let client = reqwest::Client::new();

        // /healthz readiness probe returns 200 OK JSON.
        let health = client
            .get(format!("http://{addr}/healthz"))
            .send()
            .await
            .expect("get healthz");
        assert_eq!(health.status(), reqwest::StatusCode::OK);
        let body: Value = health.json().await.expect("health json");
        assert_eq!(body["status"], "ok");
        assert_eq!(body["server"], "wasmcp");

        // Untrusted Origin header rejected with 403 Forbidden (DNS rebinding protection).
        let evil = client
            .post(format!("http://{addr}/mcp"))
            .header("Origin", "https://evil.example.com")
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .send()
            .await
            .expect("post with evil origin");
        assert_eq!(evil.status(), reqwest::StatusCode::FORBIDDEN);

        // Localhost Origin is permitted.
        let local = client
            .post(format!("http://{addr}/mcp"))
            .header("Origin", "http://127.0.0.1:3000")
            .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }))
            .send()
            .await
            .expect("post with localhost origin");
        assert_eq!(local.status(), reqwest::StatusCode::OK);
    });
}

// v02-streamable-http-and-remote-mcp AC-3: tools/call with _meta.progressToken emits notifications/progress over STDIO and Streamable HTTP inline SSE
#[test]
fn test_notifications_progress_stdio_and_http_sse() {
    let (_dir, dispatcher) = setup_dispatcher();
    block_on(async {
        // 1. STDIO progress notifications.
        let server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
        let req = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"bump_counter","arguments":{},"_meta":{"progressToken":"tok-stdio-1"}}}"#;
        let reader = BufReader::new(std::io::Cursor::new(format!("{req}\n").into_bytes()));
        let (client_out, server_out) = tokio::io::duplex(64 * 1024);
        let srv = tokio::spawn(async move {
            server.serve(reader, server_out).await.expect("serve ok");
        });

        let mut out_lines = BufReader::new(client_out).lines();
        let mut frames = Vec::new();
        while let Some(line) = out_lines.next_line().await.expect("read line") {
            frames.push(serde_json::from_str::<Value>(&line).expect("json frame"));
        }
        srv.await.expect("joined");

        let progress_frames: Vec<&Value> = frames
            .iter()
            .filter(|f| f["method"] == "notifications/progress")
            .collect();
        assert_eq!(progress_frames.len(), 2);
        assert_eq!(progress_frames[0]["params"]["progressToken"], "tok-stdio-1");
        assert_eq!(progress_frames[0]["params"]["progress"], 0);
        assert_eq!(progress_frames[1]["params"]["progress"], 100);
        assert!(
            frames
                .iter()
                .any(|f| f["id"] == 7 && f["result"]["isError"] == false)
        );

        // 2. Streamable HTTP inline SSE when Accept: text/event-stream + progressToken.
        let addr = spawn_http_server(dispatcher).await;
        let client = reqwest::Client::new();
        let sse_resp = client
            .post(format!("http://{addr}/mcp"))
            .header("Accept", "text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "bump_counter",
                    "arguments": {},
                    "_meta": { "progressToken": "tok-http-9" }
                }
            }))
            .send()
            .await
            .expect("post sse");
        assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
        let ctype = sse_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            ctype.contains("text/event-stream"),
            "got content-type: {ctype}"
        );

        let body = sse_resp.text().await.expect("read sse body");
        let events: Vec<Value> = body
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|d| serde_json::from_str(d.trim()).expect("valid sse json"))
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["method"], "notifications/progress");
        assert_eq!(events[0]["params"]["progressToken"], "tok-http-9");
        assert_eq!(events[1]["method"], "notifications/progress");
        assert_eq!(events[1]["params"]["progress"], 100);
        assert_eq!(events[2]["id"], 9);
        assert_eq!(events[2]["result"]["isError"], false);
    });
}

// v02-streamable-http-and-remote-mcp AC-4: Catalog/kill-switch changes broadcast notifications/tools/list_changed over STDIO and HTTP GET /mcp SSE
#[test]
fn test_notifications_tools_list_changed_stdio_and_http_sse() {
    let (_dir, dispatcher) = setup_dispatcher();
    block_on(async {
        // 1. STDIO subscriber receives notifications/tools/list_changed when read_only_mode toggles.
        let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
        let (client_out, server_out) = tokio::io::duplex(16 * 1024);
        let stdio_server = Arc::new(McpServer::new(Arc::clone(&dispatcher)));
        let srv_handle = tokio::spawn(async move {
            stdio_server
                .serve(BufReader::new(server_in), server_out)
                .await
                .expect("stdio serve");
        });

        // Only a client that used `initialize` gets the notification (ADR 0016 decision 8).
        client_in
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
            .await
            .expect("write initialize");
        let mut reader = BufReader::new(client_out).lines();
        let answer = reader.next_line().await.expect("read ok").expect("answer");
        assert!(answer.contains("protocolVersion"), "{answer}");

        // Give subscriber task a moment to attach, then toggle kill switch.
        tokio::time::sleep(Duration::from_millis(50)).await;
        dispatcher.set_read_only_mode(true);
        tokio::time::sleep(Duration::from_millis(50)).await;
        client_in.shutdown().await.expect("close stdin");
        drop(client_in);

        let line = tokio::time::timeout(Duration::from_secs(2), reader.next_line())
            .await
            .expect("timeout waiting for stdio notification")
            .expect("read ok")
            .expect("notification frame present");
        srv_handle.await.expect("stdio joined");
        let parsed: Value = serde_json::from_str(&line).expect("json notification");
        assert_eq!(parsed["method"], "notifications/tools/list_changed");

        // 2. Streamable HTTP GET /mcp SSE subscriber receives notifications/tools/list_changed.
        let addr = spawn_http_server(Arc::clone(&dispatcher)).await;
        let url = format!("http://{addr}/mcp");
        let client = reqwest::Client::new();

        let init = client
            .post(&url)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}))
            .send()
            .await
            .expect("init");
        let sid = init
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .expect("sid")
            .to_str()
            .expect("utf8")
            .to_owned();

        let mut sse_resp = client
            .get(&url)
            .header(MCP_SESSION_ID_HEADER, &sid)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .expect("open GET /mcp SSE");
        assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);

        // Trigger tools/list_changed broadcast.
        tokio::time::sleep(Duration::from_millis(50)).await;
        dispatcher.notify_tools_changed();

        let chunk = tokio::time::timeout(Duration::from_secs(2), sse_resp.chunk())
            .await
            .expect("timeout waiting for SSE chunk")
            .expect("chunk ok")
            .expect("chunk bytes present");
        let text = String::from_utf8_lossy(&chunk);
        assert!(
            text.contains("notifications/tools/list_changed"),
            "expected tools/list_changed in SSE chunk, got: {text}"
        );
    });
}
