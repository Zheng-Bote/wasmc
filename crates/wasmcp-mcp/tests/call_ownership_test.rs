//! A running call belongs to the client that started it: request ids of different clients never
//! meet, a disconnect ends the call, and a scoped session token fixes the session (ADR 0016).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, RemoteMcpServerConfig,
};
use wasmcp_mcp::{McpServer, StreamableHttpConfig, StreamableHttpServer};
use wasmcp_policy::{ApprovalStore, IssuedSession, SessionStore};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

/// Remote MCP server behind the dispatcher; its tool `slow` answers after `ms`.
#[derive(Default)]
struct Upstream {
    calls: Mutex<Vec<Value>>,
    cancelled: Mutex<Vec<Value>>,
}

impl Upstream {
    fn calls(&self) -> Vec<Value> {
        self.calls.lock().expect("calls").clone()
    }

    fn cancelled(&self) -> Vec<Value> {
        self.cancelled.lock().expect("cancelled").clone()
    }
}

async fn upstream_mcp(State(up): State<Arc<Upstream>>, Json(body): Json<Value>) -> Json<Value> {
    let result = match body["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "upstream", "version": "1.0.0" }
        }),
        "tools/list" => json!({ "tools": [{
            "name": "slow",
            "inputSchema": { "type": "object", "properties": { "ms": { "type": "integer" } } },
            "annotations": { "readOnlyHint": true }
        }]}),
        "notifications/cancelled" => {
            let id = body["params"]["requestId"].clone();
            up.cancelled.lock().expect("cancelled").push(id);
            json!({})
        }
        "tools/call" => {
            up.calls.lock().expect("calls").push(body["id"].clone());
            let ms = body["params"]["arguments"]["ms"].as_u64().unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            json!({ "content": [{ "type": "text", "text": "finished" }], "isError": false })
        }
        _ => json!({}),
    };
    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
}

struct Fixture {
    upstream: Arc<Upstream>,
    dispatcher: Arc<Dispatcher>,
    _registry: TempDir,
}

async fn fixture() -> Fixture {
    let upstream = Arc::new(Upstream::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = Router::new()
        .route("/mcp", post(upstream_mcp))
        .with_state(Arc::clone(&upstream));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let registry = TempDir::new().expect("registry");
    let telemetry: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
    let dispatcher = Dispatcher::new_async(DispatcherConfig {
        registry: Registry::open(registry.path()).expect("registry"),
        engine: Arc::new(RuntimeEngine::new(Arc::clone(&telemetry)).expect("engine")),
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config: HostConfigFile {
            remote_mcp: BTreeMap::from([(
                "upstream".to_owned(),
                RemoteMcpServerConfig {
                    url: format!("http://{addr}/mcp"),
                    bearer_token: None,
                    tool_prefix: None,
                    discovery_timeout_ms: 5000,
                    call_timeout_ms: 20_000,
                    max_output_bytes: 4096,
                    max_access_level: None,
                    trust_annotations: false,
                    access_levels: Default::default(),
                },
            )]),
            ..HostConfigFile::default()
        },
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry,
    })
    .await
    .expect("dispatcher");
    Fixture {
        upstream,
        dispatcher: Arc::new(dispatcher),
        _registry: registry,
    }
}

async fn serve_http(dispatcher: &Arc<Dispatcher>, config: StreamableHttpConfig) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let server = StreamableHttpServer::with_config(Arc::clone(dispatcher), config);
    tokio::spawn(async move {
        let _ = server.serve_listener(listener).await;
    });
    format!("http://{addr}/mcp")
}

fn slow_call(id: u64, ms: u64) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": { "name": "slow", "arguments": { "ms": ms } }
    })
}

fn cancel(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id }
    })
}

async fn initialize(url: &str) -> String {
    let resp = Client::new()
        .post(url)
        .json(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {} }))
        .send()
        .await
        .expect("initialize");
    resp.headers()["mcp-session-id"]
        .to_str()
        .expect("session id")
        .to_owned()
}

async fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn result_text(request: RequestBuilder) -> String {
    let body: Value = request
        .send()
        .await
        .expect("send")
        .json()
        .await
        .expect("json");
    body["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no tool result in {body}"))
        .to_owned()
}

// call-ownership AC-1: equal request ids of two HTTP clients do not meet; a cancellation reaches only the own call
#[tokio::test]
async fn test_cancellation_reaches_only_the_own_http_session() {
    let fx = fixture().await;
    let url = serve_http(&fx.dispatcher, StreamableHttpConfig::default()).await;
    let (a, b) = (initialize(&url).await, initialize(&url).await);
    let call = |session: &str| {
        let request = Client::new()
            .post(&url)
            .header("mcp-session-id", session)
            .json(&slow_call(1, 1500));
        tokio::spawn(result_text(request))
    };

    let call_a = call(&a);
    eventually("call of A", || fx.upstream.calls().len() == 1).await;
    let call_b = call(&b);
    eventually("call of B", || fx.upstream.calls().len() == 2).await;
    let status = Client::new()
        .post(&url)
        .header("mcp-session-id", &a)
        .json(&cancel(1))
        .send()
        .await
        .expect("cancel")
        .status();
    assert_eq!(status, StatusCode::ACCEPTED);

    let (a, b) = (call_a.await.expect("A"), call_b.await.expect("B"));
    assert!(a.contains("CancelledError"), "A was not cancelled: {a}");
    assert_eq!(b, "finished", "the call of B was hit");
}

// call-ownership AC-2: calls of different clients carry different request ids to other MCP servers
#[tokio::test]
async fn test_upstream_request_ids_are_unique() {
    let fx = fixture().await;
    let url = serve_http(&fx.dispatcher, StreamableHttpConfig::default()).await;
    for _ in 0..2 {
        let text = result_text(Client::new().post(&url).json(&slow_call(1, 0))).await;
        assert_eq!(text, "finished");
    }
    let calls = fx.upstream.calls();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0], calls[1]);
}

// call-ownership AC-1: without a session there is nobody to attribute a cancellation to
#[tokio::test]
async fn test_cancellation_without_session_has_no_effect() {
    let fx = fixture().await;
    let url = serve_http(&fx.dispatcher, StreamableHttpConfig::default()).await;
    let call = tokio::spawn(result_text(
        Client::new().post(&url).json(&slow_call(1, 600)),
    ));
    eventually("call", || fx.upstream.calls().len() == 1).await;
    let status = Client::new()
        .post(&url)
        .json(&cancel(1))
        .send()
        .await
        .expect("cancel")
        .status();
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(call.await.expect("call"), "finished");
}

// call-ownership AC-3: a client that disconnects cancels its call, with and without SSE
#[tokio::test]
async fn test_http_disconnect_cancels_the_call() {
    for sse in [false, true] {
        let fx = fixture().await;
        let url = serve_http(&fx.dispatcher, StreamableHttpConfig::default()).await;
        let mut body = slow_call(1, 10_000);
        let mut request = Client::new().post(&url);
        if sse {
            body["params"]["_meta"] = json!({ "progressToken": "p" });
            request = request.header("accept", "application/json, text/event-stream");
        }
        let call = tokio::spawn(async move {
            let resp = request.json(&body).send().await.expect("send");
            resp.text().await
        });
        eventually("call", || fx.upstream.calls().len() == 1).await;
        assert!(fx.upstream.cancelled().is_empty());
        call.abort();
        eventually("cancellation at the upstream server", || {
            fx.upstream.cancelled() == fx.upstream.calls()
        })
        .await;
    }
}

fn scoped(store: &Arc<SessionStore>) -> IssuedSession {
    store
        .issue(Duration::from_secs(60), None, None)
        .expect("issue session")
}

// call-ownership AC-4: with a scoped session token no other session can be named
#[tokio::test]
async fn test_scoped_token_fixes_the_session() {
    let fx = fixture().await;
    let store = Arc::new(SessionStore::new());
    let (a, b) = (scoped(&store), scoped(&store));
    let url = serve_http(
        &fx.dispatcher,
        StreamableHttpConfig {
            session_store: Some(Arc::clone(&store)),
            ..StreamableHttpConfig::default()
        },
    )
    .await;
    let http = Client::new();
    let post = |token: &str| http.post(&url).bearer_auth(token);

    // `_meta.session_id` may repeat the session of the token, but not name another one.
    for (session, allowed) in [(&a.session_id, true), (&b.session_id, false)] {
        let mut body = slow_call(1, 0);
        body["params"]["_meta"] = json!({ "session_id": session });
        let answer: Value = post(&a.session_token)
            .json(&body)
            .send()
            .await
            .expect("send")
            .json()
            .await
            .expect("json");
        if allowed {
            assert_eq!(answer["result"]["content"][0]["text"], "finished");
        } else {
            assert_eq!(answer["error"]["code"], -32602, "{answer}");
        }
    }
    assert_eq!(fx.upstream.calls().len(), 1, "the refused call never ran");

    // The `Mcp-Session-Id` of another token is unknown to this client.
    let init = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {} });
    for session in [&a, &b] {
        let resp = post(&session.session_token)
            .json(&init)
            .send()
            .await
            .expect("initialize");
        assert_eq!(resp.headers()["mcp-session-id"], session.session_id);
    }
    let foreign = |request: RequestBuilder| {
        request
            .bearer_auth(&a.session_token)
            .header("mcp-session-id", &b.session_id)
            .send()
    };
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    for request in [
        http.post(&url).json(&list),
        http.get(&url),
        http.delete(&url),
    ] {
        let status = foreign(request).await.expect("send").status();
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let own = post(&b.session_token)
        .header("mcp-session-id", &b.session_id)
        .json(&list)
        .send()
        .await
        .expect("send");
    assert_eq!(
        own.status(),
        StatusCode::OK,
        "the session of B still exists"
    );
}

// call-ownership AC-5: on STDIO a cancellation is never lost, even directly after the call
#[tokio::test]
async fn test_stdio_cancellation_directly_after_the_call() {
    let fx = fixture().await;
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mcp = McpServer::new(Arc::clone(&fx.dispatcher));
    tokio::spawn(async move { mcp.serve(BufReader::new(server_read), server_write).await });
    let mut lines = BufReader::new(client_read).lines();

    for id in 0..50 {
        let frames = format!("{}\n{}\n", slow_call(id, 10_000), cancel(id));
        client_write
            .write_all(frames.as_bytes())
            .await
            .expect("write");
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("the cancellation was lost")
            .expect("read")
            .expect("line");
        assert!(line.contains("CancelledError"), "{line}");
    }
}

// call-ownership AC-6: requirements, arc42 and CHANGELOG describe the behaviour
#[test]
fn test_docs_describe_call_ownership() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, text) in [
        (
            "docs/requirements.md",
            "only calls of the same STDIO connection",
        ),
        ("docs/arc42.md", "keeps its own running calls"),
        ("CHANGELOG.md", "Calls Belong to One Client"),
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(content.contains(text), "{file} does not contain `{text}`");
    }
}
