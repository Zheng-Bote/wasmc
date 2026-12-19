//! Connections to other MCP servers: `2026-07-28` where the server speaks it, otherwise
//! `initialize` (ADR 0016 decision 9).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig,
    HostConfigFile, LegacyStdioServerConfig, RemoteMcpServerConfig,
};
use wasmcp_policy::ApprovalStore;
use wasmcp_runtime::{AccessLevel, CancellationHandle, Registry, RuntimeEngine, RuntimeError};
use wasmcp_telemetry::BufferSink;

const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// Few bytes on the wire, but a path of 100 kB for each of 5000 annotations.
fn many_annotations() -> Value {
    let leaves: serde_json::Map<String, Value> = (0..5000)
        .map(|i| {
            let leaf = json!({ "type": "string", "x-mcp-header": format!("h{i}") });
            (i.to_string(), leaf)
        })
        .collect();
    json!({ "n".repeat(100_000): { "type": "object", "properties": leaves } })
}

fn tools() -> Value {
    let tool = |name: &str, properties: Value| {
        json!({
            "name": name,
            "inputSchema": { "type": "object", "properties": properties },
            "annotations": { "readOnlyHint": true }
        })
    };
    // Here `x-mcp-header` is the name of a property, not an annotation.
    let mut echo = tool(
        "echo",
        json!({
            "mode": { "type": "string" },
            "region": { "type": ["string", "null"], "x-mcp-header": "Region" },
            "nested": { "type": "object", "properties": {
                "count": { "type": "integer", "x-mcp-header": "Count" },
                "flag": { "type": "boolean", "x-mcp-header": "Flag" }
            }},
            "x-mcp-header": { "type": "string", "default": { "x-mcp-header": "data" } }
        }),
    );
    for keyword in ["$defs", "patternProperties", "dependentSchemas"] {
        echo["inputSchema"][keyword] = json!({ "x-mcp-header": {} });
    }
    echo["inputSchema"]["dependentRequired"] = json!({ "x-mcp-header": ["mode"] });
    json!([
        echo,
        // Above `max_access_level`, so it must not replace the first one.
        { "name": "echo", "inputSchema": {}, "annotations": { "destructiveHint": true } },
        tool(
            "bad_empty",
            json!({ "a": { "type": "string", "x-mcp-header": "" } })
        ),
        tool(
            "bad_token",
            json!({ "a": { "type": "string", "x-mcp-header": "a b" } })
        ),
        tool(
            "bad_line",
            json!({ "a": { "type": "string", "x-mcp-header": "a\r\nb" } })
        ),
        tool(
            "bad_kind",
            json!({ "a": { "type": "string", "x-mcp-header": 1 } })
        ),
        tool(
            "bad_type",
            json!({ "a": { "type": "number", "x-mcp-header": "A" } })
        ),
        tool("bad_untyped", json!({ "a": { "x-mcp-header": "A" } })),
        tool(
            "bad_twice",
            json!({
                "a": { "type": "string", "x-mcp-header": "A" },
                "b": { "type": "string", "x-mcp-header": "a" }
            })
        ),
        tool(
            "bad_list",
            json!([{ "type": "string", "x-mcp-header": "A" }])
        ),
        tool("bad_many", many_annotations()),
        tool(
            "bad_place",
            json!({
                "a": { "type": "array", "items": { "type": "string", "x-mcp-header": "A" } }
            })
        ),
    ])
}

/// How the HTTP server answers `server/discover`; everything but `Modern` speaks `initialize`.
#[derive(Clone)]
enum Kind {
    Modern,
    Answer(u16, &'static str),
    Silent,
    /// Closes the connection without an answer.
    Close,
}

struct Request {
    method: String,
    headers: HeaderMap,
    body: Value,
}

#[derive(Clone)]
struct Server {
    kind: Kind,
    seen: Arc<Mutex<Vec<Request>>>,
    /// Set when a slow call ends early because the client closed the connection.
    closed: Arc<AtomicBool>,
}

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Server {
    async fn start(kind: Kind) -> (Self, HostConfigFile) {
        let server = Self {
            kind,
            seen: Arc::default(),
            closed: Arc::default(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
        let app = Router::new()
            .route("/mcp", post(answer))
            .with_state(server.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let config = RemoteMcpServerConfig {
            url,
            bearer_token: None,
            tool_prefix: None,
            discovery_timeout_ms: 2000,
            call_timeout_ms: 20_000,
            max_output_bytes: 4096,
            max_access_level: Some(AccessLevel::ReadOnly),
            trust_annotations: true,
            access_levels: Default::default(),
        };
        let host = HostConfigFile {
            remote_mcp: BTreeMap::from([("up".to_owned(), config)]),
            ..HostConfigFile::default()
        };
        (server, host)
    }

    fn methods(&self) -> Vec<String> {
        let seen = self.seen.lock().expect("seen");
        seen.iter().map(|r| r.method.clone()).collect()
    }
}

async fn answer(State(server): State<Server>, headers: HeaderMap, body: String) -> Response {
    let body: Value = serde_json::from_str(&body).expect("json");
    let method = body["method"].as_str().unwrap_or("").to_owned();
    let (id, params) = (body["id"].clone(), body["params"].clone());
    server.seen.lock().expect("seen").push(Request {
        method: method.clone(),
        headers,
        body,
    });
    let modern = matches!(server.kind, Kind::Modern);
    let result = match method.as_str() {
        "server/discover" => match server.kind {
            Kind::Modern => json!({
                "resultType": "complete",
                "supportedVersions": ["2026-07-28"],
                "capabilities": { "tools": {} }
            }),
            Kind::Answer(status, text) => {
                let status = StatusCode::from_u16(status).expect("status");
                return (status, text).into_response();
            }
            Kind::Close => std::panic::resume_unwind(Box::new(())),
            Kind::Silent => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                json!({})
            }
        },
        "initialize" if !modern => {
            let result = json!({ "protocolVersion": "2025-11-25", "capabilities": {} });
            let body = json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
            return ([("mcp-session-id", "s1")], body).into_response();
        }
        "tools/list" => {
            let body = json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools() } });
            return ([("mcp-session-id", "s2")], body.to_string()).into_response();
        }
        "tools/call" => match params["arguments"]["mode"].as_str() {
            Some("slow") => {
                let _guard = SetOnDrop(Arc::clone(&server.closed));
                tokio::time::sleep(Duration::from_secs(30)).await;
                json!({})
            }
            Some("ask") => json!({
                "resultType": "input_required",
                "inputRequests": { "q": { "method": "elicitation/create" } }
            }),
            Some("strange") => json!({ "resultType": "later", "content": [] }),
            Some("sse") => {
                let body = json!({ "jsonrpc": "2.0", "id": id, "result": {
                    "content": [{ "type": "text", "text": "streamed" }]
                }});
                let pretty = serde_json::to_string_pretty(&body).expect("json");
                let data = pretty.replace('\n', "\ndata: ");
                let text = format!(
                    ": comment\n\ndata:{{\"method\":\"notifications/progress\"}}\n\nevent: message\ndata: {data}\n\n"
                );
                return ([("content-type", "text/event-stream")], text).into_response();
            }
            Some("overloaded") => {
                let body = json!({ "error": { "type": "server_error", "message": "busy" } });
                return (StatusCode::SERVICE_UNAVAILABLE, body.to_string()).into_response();
            }
            Some("unknown") => {
                let error = json!({ "code": -32601, "message": "unknown" });
                let body = json!({ "jsonrpc": "2.0", "id": id, "error": error });
                return (StatusCode::NOT_FOUND, body.to_string()).into_response();
            }
            Some("refuse") => {
                let error = json!({ "code": -32020, "message": "Header mismatch" });
                let body = json!({ "jsonrpc": "2.0", "id": id, "error": error });
                return (StatusCode::BAD_REQUEST, body.to_string()).into_response();
            }
            _ => json!({ "content": [{ "type": "text", "text": "done" }], "isError": false }),
        },
        _ => return StatusCode::ACCEPTED.into_response(),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
        .to_string()
        .into_response()
}

fn echo_request(arguments: Value) -> DispatchRequest {
    DispatchRequest {
        request_id: None,
        tool_name: "echo".to_owned(),
        arguments,
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

struct Fixture {
    dispatcher: Arc<Dispatcher>,
    telemetry: Arc<BufferSink>,
    _registry: TempDir,
}

impl Fixture {
    async fn new(host_config: HostConfigFile) -> Self {
        let registry = TempDir::new().expect("registry");
        let telemetry = Arc::new(BufferSink::new());
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: Registry::open(registry.path()).expect("registry"),
            engine: Arc::new(RuntimeEngine::new(telemetry.clone()).expect("engine")),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config,
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: telemetry.clone(),
        })
        .await
        .expect("dispatcher");
        Self {
            dispatcher: Arc::new(dispatcher),
            telemetry,
            _registry: registry,
        }
    }

    fn tool_names(&self) -> Vec<String> {
        let tools = self.dispatcher.list_tools();
        tools.into_iter().map(|t| t.metadata.name).collect()
    }

    /// The output of `echo`, or code and whether it may be retried.
    async fn echo(&self, arguments: Value) -> Result<String, (String, bool)> {
        let request = echo_request(arguments);
        match self.dispatcher.invoke(request).await {
            Ok(outcome) => Ok(outcome.text),
            Err(DispatcherError::Runtime(RuntimeError::Invocation {
                code, retryable, ..
            })) => Err((code, retryable)),
            Err(other) => panic!("unexpected error: {other}"),
        }
    }

    async fn cancel_slow_call(&self, started: impl Fn() -> bool) {
        let cancel = CancellationHandle::new();
        let call = {
            let (dispatcher, cancel) = (Arc::clone(&self.dispatcher), cancel.clone());
            tokio::spawn(async move {
                let request = echo_request(json!({ "mode": "slow" }));
                dispatcher.invoke_with_cancel(request, cancel).await
            })
        };
        wait_for("the call to start", started).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), call).await;
        let result = result.expect("the call ends").expect("join");
        assert!(matches!(
            result,
            Err(DispatcherError::Runtime(RuntimeError::Cancelled(_)))
        ));
    }
}

async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "waited for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// mcp-modern-clients AC-1: a modern HTTP server is used without initialize and without session
#[test]
fn test_modern_http_server() {
    block_on(async {
        let (server, host) = Server::start(Kind::Modern).await;
        let fx = Fixture::new(host).await;
        assert_eq!(fx.echo(json!({})).await, Ok("done".to_owned()));
        assert_eq!(
            server.methods(),
            ["server/discover", "tools/list", "tools/call"]
        );
        let streamed = fx.echo(json!({ "mode": "sse" })).await;
        assert_eq!(streamed, Ok("streamed".to_owned()));
        for request in server.seen.lock().expect("seen").iter() {
            let (headers, meta) = (&request.headers, &request.body["params"]["_meta"]);
            assert_eq!(headers["mcp-protocol-version"], "2026-07-28");
            assert_eq!(headers["mcp-method"], request.method.as_str());
            let name = headers.get("mcp-name").map(|v| v.to_str().expect("ascii"));
            assert_eq!(name, (request.method == "tools/call").then_some("echo"));
            assert!(headers.get("mcp-session-id").is_none());
            assert_eq!(meta[VERSION], "2026-07-28");
            assert_eq!(meta[CAPABILITIES], json!({}));
            assert!(meta[CLIENT_INFO]["name"].is_string());
        }
    });
}

/// Answers every request with an event stream that stays open after the response.
async fn serve_open_streams(listener: TcpListener) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(async move {
            let mut stream = BufReader::new(stream);
            let (mut line, mut length) = (String::new(), 0);
            while line != "\r\n" {
                line.clear();
                stream.read_line(&mut line).await.expect("header");
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().expect("length");
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).await.expect("body");
            let request: Value = serde_json::from_slice(&body).expect("json");
            let result = match request["method"].as_str() {
                Some("server/discover") => json!({ "supportedVersions": ["2026-07-28"] }),
                Some("tools/list") => json!({ "tools": tools() }),
                _ => json!({ "content": [{ "type": "text", "text": "done" }] }),
            };
            let body = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
            let text = format!("{head}data: {body}\r\n\r\n");
            stream.write_all(text.as_bytes()).await.expect("response");
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
    }
}

// mcp-modern-clients AC-1: a response counts as soon as it arrives, also in an open stream
#[test]
fn test_open_event_streams() {
    block_on(async {
        let (_server, mut host) = Server::start(Kind::Modern).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        if let Some(config) = host.remote_mcp.get_mut("up") {
            config.url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
            config.call_timeout_ms = 2000;
        }
        tokio::spawn(serve_open_streams(listener));
        let fx = Fixture::new(host).await;
        assert_eq!(fx.tool_names(), ["echo"]);
        assert_eq!(fx.echo(json!({})).await, Ok("done".to_owned()));
    });
}

// mcp-modern-clients AC-2: legacy HTTP servers are found, modern errors do not lead to initialize
#[test]
fn test_http_fallback() {
    block_on(async {
        const NOT_FOUND: &str =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"unknown"}}"#;
        const DUAL: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"v","data":{"supported":["2025-11-25"]}}}"#;
        const LEGACY_LIST: &str =
            r#"{"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2025-06-18"]}}"#;
        for kind in [
            Kind::Answer(200, NOT_FOUND),
            Kind::Answer(404, NOT_FOUND),
            Kind::Answer(400, ""),
            Kind::Answer(400, "no session"),
            Kind::Answer(200, "<html>"),
            Kind::Close,
            Kind::Answer(200, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#),
            Kind::Answer(400, DUAL),
            Kind::Answer(200, LEGACY_LIST),
            Kind::Silent,
        ] {
            let (server, host) = Server::start(kind).await;
            let fx = Fixture::new(host).await;
            assert_eq!(fx.echo(json!({})).await, Ok("done".to_owned()));
            assert_eq!(
                server.methods(),
                [
                    "server/discover",
                    "initialize",
                    "notifications/initialized",
                    "tools/list",
                    "tools/call"
                ]
            );
            let seen = server.seen.lock().expect("seen");
            assert_eq!(seen[4].headers["mcp-session-id"], "s1");
            for request in &seen[1..] {
                assert!(request.headers.get("mcp-method").is_none());
                assert!(request.body["params"].get("_meta").is_none());
            }
            // Legacy servers do not know the annotation, so no tool is left out.
            assert_eq!(fx.tool_names().len(), 11);
        }

        const FUTURE: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"v","data":{"supported":["2099-01-01"]}}}"#;
        const MISMATCH: &str =
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32020,"message":"headers"}}"#;
        const ASKS: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"resultType":"input_required","inputRequests":{}}}"#;
        const LATER: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"resultType":"later"}}"#;
        const ODD: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"v","data":{"supported":["2099-01-01","1.0",""]}}}"#;
        for (status, text) in [
            (400, FUTURE),
            (400, MISMATCH),
            (200, ASKS),
            (200, LATER),
            (400, ODD),
        ] {
            let (server, host) = Server::start(Kind::Answer(status, text)).await;
            let fx = Fixture::new(host).await;
            assert!(fx.tool_names().is_empty());
            assert_eq!(server.methods(), ["server/discover"]);
            let events = fx.telemetry.events();
            assert!(
                events
                    .iter()
                    .any(|e| e.status == "remote_discovery_skipped")
            );
        }
    });
}

// mcp-modern-clients AC-3: annotated arguments become Mcp-Param-* headers in safe encoding
#[test]
fn test_parameter_headers() {
    block_on(async {
        let (server, host) = Server::start(Kind::Modern).await;
        let fx = Fixture::new(host).await;
        let cases = [
            (json!({}), None, None, None),
            (json!({ "region": null }), None, None, None),
            (
                json!({ "region": "us-west1" }),
                Some("us-west1"),
                None,
                None,
            ),
            (json!({ "region": "" }), Some(""), None, None),
            (json!({ "region": "a b" }), Some("a b"), None, None),
            (
                json!({ "region": "Hello, \u{4e16}\u{754c}" }),
                Some("=?base64?SGVsbG8sIOS4lueVjA==?="),
                None,
                None,
            ),
            (
                json!({ "region": " padded " }),
                Some("=?base64?IHBhZGRlZCA=?="),
                None,
                None,
            ),
            (
                json!({ "region": "line1\nline2" }),
                Some("=?base64?bGluZTEKbGluZTI=?="),
                None,
                None,
            ),
            (
                json!({ "region": "=?base64?literal?=" }),
                Some("=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
                None,
                None,
            ),
            (
                json!({ "nested": { "count": -7, "flag": false } }),
                None,
                Some("-7"),
                Some("false"),
            ),
            (
                json!({ "nested": { "count": 42.0 } }),
                None,
                Some("42"),
                None,
            ),
        ];
        for (arguments, region, count, flag) in cases {
            assert!(fx.echo(arguments.clone()).await.is_ok(), "{arguments}");
            let seen = server.seen.lock().expect("seen");
            let request = seen.last().expect("call");
            assert_eq!(request.body["params"]["arguments"], arguments);
            for (name, expected) in [("region", region), ("count", count), ("flag", flag)] {
                let header = request.headers.get(format!("mcp-param-{name}"));
                let header = header.map(|v| v.to_str().expect("ascii"));
                assert_eq!(header, expected, "{arguments} {name}");
            }
        }

        let before = server.methods().len();
        let too_large = json!({ "nested": { "count": 9_007_199_254_740_992_i64 } });
        let refused = Err(("INVALID_HEADER_ARGUMENT".to_owned(), false));
        assert_eq!(fx.echo(too_large).await, refused);
        assert_eq!(server.methods().len(), before, "nothing was sent");
    });
}

// mcp-modern-clients AC-4: a tool with an invalid annotation is left out, the others stay
#[test]
fn test_invalid_annotations() {
    block_on(async {
        let (_server, host) = Server::start(Kind::Modern).await;
        let fx = Fixture::new(host).await;
        assert_eq!(fx.tool_names(), ["echo"]);
        let events = fx.telemetry.events();
        let rejected: Vec<&str> = events
            .iter()
            .filter(|e| e.status == "remote_tool_rejected")
            .filter_map(|e| e.tool.as_deref())
            .collect();
        assert_eq!(rejected.len(), 10, "{rejected:?}");
        assert!(rejected.iter().all(|name| name.starts_with("bad_")));
    });
}

const STDIO_SERVER: &str = r#"
import json, os, sys, time
mode, log = sys.argv[1], open(sys.argv[2], "a")
with open(sys.argv[2] + ".pids", "a") as pids:
    pids.write(f"{os.getpid()}\n")
if mode == "deaf":
    os.close(0)
if mode in ("deaf", "hang"):
    time.sleep(60)
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req["method"], req.get("id")
    log.write(line)
    log.flush()
    def reply(**kw):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, **kw}), flush=True)
    meta = (req.get("params") or {}).get("_meta")
    if method == "server/discover":
        if mode == "modern":
            reply(result={"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {}})
        elif mode == "error":
            reply(error={"code": -32602, "message": "not initialized"})
        elif mode == "future":
            reply(error={"code": -32022, "message": "v", "data": {"supported": ["2099-01-01"]}})
        elif mode == "flood":
            print("x" * 5_000_000, flush=True)
        elif mode == "late_flood":
            os.close(0)
            reply(error={"code": -32601, "message": "unknown"})
            print("x" * 5_000_000, flush=True)
            os._exit(1)
        elif mode == "exit":
            sys.exit(1)
        elif mode == "error_exit":
            reply(error={"code": -32600, "message": "expected initialize"})
            sys.exit(1)
    elif method == "initialize":
        reply(result={"protocolVersion": "2025-11-25", "capabilities": {}})
    elif method == "tools/list":
        reply(result={"tools": [{"name": "echo", "inputSchema": {"type": "object", "properties": {"mode": {"type": "string"}}}, "annotations": {"readOnlyHint": True}}]})
    elif method == "tools/call":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "method": "ping"}), flush=True)
        kind = req["params"]["arguments"].get("mode")
        if kind == "ask":
            reply(result={"resultType": "input_required", "requestState": "x"})
        elif kind == "strange":
            reply(result={"resultType": "later", "content": []})
        elif kind != "slow":
            reply(result={"content": [{"type": "text", "text": "done"}]})
"#;

struct Stdio {
    dir: TempDir,
}

impl Stdio {
    fn new(mode: &str) -> (Self, HostConfigFile) {
        let dir = TempDir::new().expect("dir");
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        std::fs::write(path("server.py"), STDIO_SERVER).expect("script");
        let config = LegacyStdioServerConfig {
            command: "python3".to_owned(),
            args: vec![
                "-u".to_owned(),
                path("server.py"),
                mode.to_owned(),
                path("log"),
            ],
            working_dir: None,
            env: BTreeMap::new(),
            secrets: BTreeMap::new(),
            inherit_env: Vec::new(),
            tool_prefix: None,
            discovery_timeout_ms: 6000,
            call_timeout_ms: 20_000,
            max_output_bytes: 4096,
            max_access_level: None,
            trust_annotations: false,
            access_levels: Default::default(),
            enabled: true,
        };
        let host = HostConfigFile {
            legacy_stdio: BTreeMap::from([("up".to_owned(), config)]),
            ..HostConfigFile::default()
        };
        (Self { dir }, host)
    }

    fn seen(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn pids(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.path().join("log.pids")).expect("pids");
        text.lines().map(str::to_owned).collect()
    }

    fn methods(&self) -> Vec<String> {
        let seen = self.seen();
        seen.iter()
            .map(|r| r["method"].as_str().unwrap_or("").to_owned())
            .collect()
    }
}

// mcp-modern-clients AC-5: STDIO servers of both versions work, also if they exit or stay silent
#[test]
fn test_stdio_servers() {
    block_on(async {
        let (server, host) = Stdio::new("modern");
        let fx = Fixture::new(host).await;
        assert_eq!(fx.echo(json!({})).await, Ok("done".to_owned()));
        assert_eq!(
            server.methods(),
            ["server/discover", "tools/list", "tools/call"]
        );
        for request in server.seen() {
            let meta = &request["params"]["_meta"];
            assert_eq!(meta[VERSION], "2026-07-28");
            assert_eq!(meta[CAPABILITIES], json!({}));
        }

        for mode in ["error", "silent", "exit", "error_exit"] {
            let (server, host) = Stdio::new(mode);
            let fx = Fixture::new(host).await;
            assert_eq!(fx.echo(json!({})).await, Ok("done".to_owned()), "{mode}");
            let methods = server.methods();
            assert_eq!(
                methods,
                [
                    "server/discover",
                    "initialize",
                    "notifications/initialized",
                    "tools/list",
                    "tools/call"
                ],
                "{mode}"
            );
            let call = server.seen().pop().expect("call");
            assert!(call["params"].get("_meta").is_none());
        }

        let (server, host) = Stdio::new("future");
        let fx = Fixture::new(host).await;
        assert!(fx.tool_names().is_empty());
        assert_eq!(server.methods(), ["server/discover"]);
    });
}

fn is_running(pid: &str) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .expect("ps");
    let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

// mcp-modern-clients AC-5: no process stays behind, and an oversized frame causes no restart
#[test]
fn test_stdio_processes_end() {
    block_on(async {
        for (mode, starts) in [
            ("deaf", 2),
            ("hang", 1),
            ("flood", 1),
            ("late_flood", 1),
            ("exit", 2),
        ] {
            let (server, mut host) = Stdio::new(mode);
            if let Some(config) = host.legacy_stdio.get_mut("up") {
                config.discovery_timeout_ms = 3000;
            }
            let fx = Fixture::new(host).await;
            assert_eq!(fx.tool_names().is_empty(), mode != "exit", "{mode}");
            drop(fx);
            let pids = server.pids();
            assert_eq!(pids.len(), starts, "{mode}");
            wait_for(mode, || !pids.iter().any(|pid| is_running(pid))).await;
        }
    });
}

// mcp-modern-clients AC-6: cancelling closes the HTTP request; over STDIO it is a notification
#[test]
fn test_cancellation() {
    block_on(async {
        let (server, host) = Server::start(Kind::Modern).await;
        let fx = Fixture::new(host).await;
        let called = || server.methods().iter().any(|m| m == "tools/call");
        fx.cancel_slow_call(called).await;
        wait_for("the closed connection", || {
            server.closed.load(Ordering::SeqCst)
        })
        .await;
        assert_eq!(server.methods().last().expect("last"), "tools/call");

        let (server, host) = Stdio::new("modern");
        let fx = Fixture::new(host).await;
        let called = || server.methods().iter().any(|m| m == "tools/call");
        fx.cancel_slow_call(called).await;
        let cancelled = || {
            let seen = server.seen();
            seen.last().is_some_and(|last| {
                last["method"] == "notifications/cancelled"
                    && last["params"]["requestId"] == seen[seen.len() - 2]["id"]
            })
        };
        wait_for("the cancellation", cancelled).await;
    });
}

// mcp-modern-clients AC-7: only complete results count, and errors keep their meaning
#[test]
fn test_results_and_errors() {
    block_on(async {
        let (_server, host) = Server::start(Kind::Modern).await;
        let fx = Fixture::new(host).await;
        for (mode, code) in [
            ("ask", "INPUT_REQUIRED_UNSUPPORTED"),
            ("strange", "REMOTE_PROTOCOL_ERROR"),
            ("refuse", "REMOTE_JSONRPC_ERROR"),
            ("unknown", "REMOTE_JSONRPC_ERROR"),
        ] {
            let result = fx.echo(json!({ "mode": mode })).await;
            assert_eq!(result, Err((code.to_owned(), false)), "{mode}");
        }
        // An error of a proxy is no JSON-RPC error, so the call may be repeated.
        let result = fx.echo(json!({ "mode": "overloaded" })).await;
        assert_eq!(result, Err(("REMOTE_TRANSPORT_ERROR".to_owned(), true)));

        let (_server, host) = Stdio::new("modern");
        let fx = Fixture::new(host).await;
        for (mode, code) in [
            ("ask", "INPUT_REQUIRED_UNSUPPORTED"),
            ("strange", "LEGACY_PROTOCOL_ERROR"),
        ] {
            let result = fx.echo(json!({ "mode": mode })).await;
            assert_eq!(result, Err((code.to_owned(), false)), "{mode}");
        }
    });
}

// docs-slim-readme AC-4: reads docs/roadmap.md since README.md is a landing page
// mcp-modern-clients AC-8: requirements, arc42, the roadmap and CHANGELOG describe the detection
#[test]
fn test_docs_describe_modern_clients() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/roadmap.md",
        "CHANGELOG.md",
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(
            content.contains("asks other MCP servers with `server/discover` first"),
            "{file}"
        );
    }
}
