//! MCP `2026-07-28` over Streamable HTTP: no `initialize`, no session, and headers that repeat
//! the body (ADR 0016).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, RemoteMcpServerConfig,
};
use wasmcp_mcp::{SESSION_TOKEN_HEADER, StreamableHttpConfig, StreamableHttpServer};
use wasmcp_policy::{ApprovalStore, SessionStore};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// Received methods of the remote MCP server behind the dispatcher.
type Seen = Arc<Mutex<Vec<String>>>;

async fn upstream(State(seen): State<Seen>, Json(body): Json<Value>) -> Json<Value> {
    let method = body["method"].as_str().unwrap_or("").to_owned();
    seen.lock().expect("seen").push(method.clone());
    let result = match method.as_str() {
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "upstream", "version": "1.0.0" }
        }),
        "tools/list" => json!({ "tools": [{
            "name": "slow",
            "inputSchema": { "type": "object", "properties": {
                "ms": { "type": "integer" },
                "region": { "type": "string", "x-mcp-header": "Region" },
                "unnamed": { "type": "string", "x-mcp-header": "" },
                "nested": { "type": "object", "properties": {
                    "count": { "type": "integer", "x-mcp-header": "Count" },
                    "flag": { "type": "boolean", "x-mcp-header": "Flag" }
                }}
            }},
            "annotations": { "readOnlyHint": true }
        }]}),
        "tools/call" => {
            let ms = body["params"]["arguments"]["ms"].as_u64().unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            json!({ "content": [{ "type": "text", "text": "finished" }], "isError": false })
        }
        _ => json!({}),
    };
    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
}

struct Fixture {
    url: String,
    seen: Seen,
    telemetry: Arc<BufferSink>,
    _registry: TempDir,
}

impl Fixture {
    async fn new(config: StreamableHttpConfig) -> Self {
        let seen = Seen::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = Router::new()
            .route("/mcp", post(upstream))
            .with_state(Arc::clone(&seen));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let registry = TempDir::new().expect("registry");
        let telemetry = Arc::new(BufferSink::new());
        let sink: Arc<dyn TelemetrySink> = telemetry.clone();
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: Registry::open(registry.path()).expect("registry"),
            engine: Arc::new(RuntimeEngine::new(Arc::clone(&sink)).expect("engine")),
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
            telemetry: sink,
        })
        .await
        .expect("dispatcher");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
        let server = StreamableHttpServer::with_config(Arc::new(dispatcher), config);
        tokio::spawn(async move {
            let _ = server.serve_listener(listener).await;
        });
        Self {
            url,
            seen,
            telemetry,
            _registry: registry,
        }
    }

    fn count(&self, method: &str) -> usize {
        let seen = self.seen.lock().expect("seen");
        seen.iter().filter(|m| *m == method).count()
    }

    /// A request as a conforming client sends it.
    fn request(&self, method: &str, params: Value) -> RequestBuilder {
        let body = body(method, params);
        let mut request = self
            .raw(&body)
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method);
        if let Some(name) = body["params"]["name"].as_str() {
            request = request.header("mcp-name", name);
        }
        request
    }

    fn raw(&self, body: &Value) -> RequestBuilder {
        Client::new()
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .json(body)
    }
}

fn body(method: &str, mut params: Value) -> Value {
    params["_meta"][VERSION] = json!("2026-07-28");
    params["_meta"][CAPABILITIES] = json!({});
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

fn call(arguments: Value) -> Value {
    json!({ "name": "slow", "arguments": arguments })
}

async fn send(request: RequestBuilder) -> Response {
    request.send().await.expect("send")
}

/// HTTP status and JSON-RPC error code (0 for a result).
async fn outcome(request: RequestBuilder) -> (u16, i64) {
    let response = send(request).await;
    let status = response.status().as_u16();
    let body: Value = response.json().await.expect("json");
    (status, body["error"]["code"].as_i64().unwrap_or(0))
}

// mcp-modern-http AC-1: discover, list and call without initialize; no session is made or used
#[test]
fn test_requests_without_session() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        for (method, params) in [
            ("server/discover", json!({})),
            ("tools/list", json!({})),
            ("tools/call", call(json!({}))),
        ] {
            let request = fx
                .request(method, params)
                .header("mcp-session-id", "unknown");
            let response = send(request).await;
            assert_eq!(response.status(), 200, "{method}");
            assert!(response.headers().get("mcp-session-id").is_none());
            let result = response.json::<Value>().await.expect("json")["result"].take();
            assert_eq!(result["resultType"], "complete", "{method}");
            assert_eq!(result["_meta"][SERVER_INFO]["name"], "wasmcp");
            match method {
                "server/discover" => {
                    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
                }
                "tools/list" => {
                    assert_eq!(result["tools"][0]["name"], "slow");
                    // The upstream server claims `true`, but is not trusted (ADR 0017).
                    assert_eq!(result["tools"][0]["annotations"]["readOnlyHint"], false);
                    assert_eq!(result["cacheScope"], "private");
                }
                _ => assert_eq!(result["content"][0]["text"], "finished"),
            }
        }
    });
}

// mcp-modern-http AC-2: headers that are missing, repeated, malformed or differ from the body are refused
#[test]
fn test_headers_must_match_the_body() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        let body = body("tools/call", call(json!({})));
        let with = |headers: &[(&str, &str)]| {
            headers.iter().fold(fx.raw(&body), |r, (name, value)| {
                r.header(*name, value.as_bytes())
            })
        };
        const V: (&str, &str) = ("mcp-protocol-version", "2026-07-28");
        const M: (&str, &str) = ("mcp-method", "tools/call");
        const N: (&str, &str) = ("mcp-name", "slow");
        for headers in [
            &[][..],
            &[M, N],
            &[V, N],
            &[V, M],
            &[("mcp-protocol-version", "2025-11-25"), M, N],
            &[V, V, M, N],
            &[V, ("mcp-protocol-version", "2025-11-25"), M, N],
            &[("mcp-protocol-version", "2026-07-28\u{e9}"), M, N],
            &[V, M, N, N],
            &[V, ("mcp-method", "tools/list"), N],
            &[V, ("mcp-method", "TOOLS/CALL"), N],
            &[V, M, ("mcp-name", "other")],
            &[V, M, N, ("mcp-name", "other")],
            &[V, M, ("mcp-name", "=?base64?b3RoZXI=?=")],
            &[V, M, ("mcp-name", "=?base64?c2xvdw?=")],
            &[V, M, ("mcp-name", "=?base64?***?=")],
            &[V, M, ("mcp-name", "sl\u{f6}w")],
        ] {
            assert_eq!(outcome(with(headers)).await, (400, -32020), "{headers:?}");
        }

        // Without `_meta`, a repeated or unreadable version must not turn the request into a
        // legacy one.
        let legacy = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call(json!({}))
        });
        for versions in [
            ["2026-07-28", "2026-07-28"],
            ["2025-11-25", "2026-07-28"],
            ["2025-11-25", "\u{e9}"],
        ] {
            let request = versions.iter().fold(fx.raw(&legacy), |r, version| {
                r.header("mcp-protocol-version", version.as_bytes())
            });
            assert_eq!(outcome(request).await, (400, -32020), "{versions:?}");
        }
        assert_eq!(fx.count("tools/call"), 0, "no refused call ran");

        // `Mcp-Name` is required for every call, also if the body names no tool.
        for name in [Value::Null, json!(7)] {
            let request = fx.request("tools/call", json!({ "name": name }));
            assert_eq!(outcome(request).await, (400, -32020), "{name}");
            let request = fx.request("tools/call", json!({ "name": name }));
            let request = request.header("mcp-name", "slow");
            assert_eq!(outcome(request).await, (400, -32020), "{name}");
        }

        // The header check comes before the answer that a method is unknown.
        let unknown = crate::body("resources/read", json!({}));
        for method in [None, Some("tools/list")] {
            let request = fx.raw(&unknown).header(V.0, V.1);
            let request = method
                .iter()
                .fold(request, |r, m| r.header("mcp-method", *m));
            assert_eq!(outcome(request).await, (400, -32020), "{method:?}");
        }

        for name in ["slow", "=?base64?c2xvdw==?="] {
            let headers = [V, M, ("mcp-name", name)];
            assert_eq!(outcome(with(&headers)).await, (200, 0), "{name}");
        }
    });
}

// mcp-modern-http AC-3: a broken modern request is refused and never handled as legacy
#[test]
fn test_invalid_requests() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        let version = |version: &str| {
            let mut body = body("tools/list", json!({}));
            body["params"]["_meta"][VERSION] = json!(version);
            fx.raw(&body)
                .header("mcp-protocol-version", version)
                .header("mcp-method", "tools/list")
        };
        assert_eq!(outcome(version("2099-01-01")).await, (400, -32022));
        assert_eq!(outcome(version("2025-11-25")).await, (400, -32022));

        // The header alone makes the request modern; the body has to agree.
        let legacy = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        for version in ["2026-07-28", "2099-01-01"] {
            let request = fx.raw(&legacy).header("mcp-protocol-version", version);
            assert_eq!(outcome(request).await, (400, -32602), "{version}");
        }
        let mut no_capabilities = body("tools/list", json!({}));
        no_capabilities["params"]["_meta"]
            .as_object_mut()
            .expect("meta")
            .remove(CAPABILITIES);
        let request = fx
            .raw(&no_capabilities)
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/list");
        assert_eq!(outcome(request).await, (400, -32602));

        for method in ["initialize", "ping", "subscriptions/listen"] {
            let request = fx.request(method, json!({}));
            assert_eq!(outcome(request).await, (404, -32601), "{method}");
        }

        // If the id is unknown or invalid, the error has none.
        let post = |text: &str| {
            Client::new()
                .post(&fx.url)
                .header("mcp-protocol-version", "2026-07-28")
                .body(text.to_owned())
        };
        for (text, code) in [
            ("{", -32700),
            ("[]", -32600),
            (r#"{"jsonrpc":"2.0"}"#, -32600),
            (r#"{"jsonrpc":"1.0","method":"tools/list"}"#, -32600),
            (r#"{"jsonrpc":"2.0","id":{},"method":"tools/list"}"#, -32600),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#,
                -32600,
            ),
        ] {
            let response = send(post(text)).await;
            assert_eq!(response.status(), 400, "{text}");
            let body: Value = response.json().await.expect("json");
            assert_eq!(body["error"]["code"], code, "{text}");
            assert!(body.get("id").is_none(), "{text}");
        }
    });
}

// mcp-modern-http AC-4: Mcp-Param-* headers are compared with the annotated arguments
#[test]
fn test_parameter_headers() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        let full = json!({ "region": "us", "nested": { "count": 42, "flag": true } });
        type Case<'a> = (&'a Value, &'a [(&'a str, &'a str)], bool);
        let cases: &[Case] = &[
            (&json!({}), &[], true),
            (&json!({ "ms": 0 }), &[("mcp-param-unknown", "x")], true),
            (
                &json!({ "region": "us" }),
                &[("mcp-param-region", "us")],
                true,
            ),
            (
                &json!({ "region": "\u{4e16}" }),
                &[("mcp-param-region", "=?base64?5LiW?=")],
                true,
            ),
            (
                &full,
                &[
                    ("Mcp-Param-Region", "us"),
                    ("Mcp-Param-Count", "42.0"),
                    ("Mcp-Param-Flag", "true"),
                ],
                true,
            ),
            // An empty annotation is invalid and has no header.
            (&json!({ "unnamed": "x" }), &[], true),
            (&json!({ "region": null }), &[], true),
            (
                &json!({ "region": null }),
                &[("mcp-param-region", "")],
                false,
            ),
            (
                &json!({ "nested": { "count": -7 } }),
                &[("mcp-param-count", "-7")],
                true,
            ),
            (
                &json!({ "region": "us" }),
                &[("mcp-param-region", "us"), ("mcp-param-region", "us")],
                false,
            ),
            (
                &json!({ "region": "us" }),
                &[("mcp-param-region", "=?base64?/w==?=")],
                false,
            ),
            (&json!({ "region": "us" }), &[], false),
            (
                &json!({ "region": "us" }),
                &[("mcp-param-region", "eu")],
                false,
            ),
            (&json!({}), &[("mcp-param-region", "us")], false),
            (
                &json!({ "nested": { "count": 42 } }),
                &[("mcp-param-count", "42.0000000000000001")],
                false,
            ),
            (
                &json!({ "nested": { "count": 0 } }),
                &[("mcp-param-count", "1e-999999")],
                false,
            ),
            (
                &full,
                &[("mcp-param-region", "us"), ("mcp-param-count", "42")],
                false,
            ),
            (
                &json!({ "nested": { "count": 42 } }),
                &[("mcp-param-count", "43")],
                false,
            ),
        ];
        for (arguments, headers, valid) in cases {
            let request = headers.iter().fold(
                fx.request("tools/call", call((*arguments).clone())),
                |r, (name, value)| r.header(*name, *value),
            );
            let expected = if *valid { (200, 0) } else { (400, -32020) };
            assert_eq!(outcome(request).await, expected, "{arguments} {headers:?}");
        }
        // Only the usual spelling of a number counts; a proxy may compare the text.
        for (count, header) in [
            (42, "+42"),
            (42, "042"),
            (42, "00042.00"),
            (0, "-0"),
            (0, "+0.0"),
        ] {
            let request = fx
                .request("tools/call", call(json!({ "nested": { "count": count } })))
                .header("mcp-param-count", header);
            assert_eq!(outcome(request).await, (400, -32020), "{header}");
        }
    });
}

// mcp-modern-http AC-5: authentication comes first, and a scoped token fixes the session
#[test]
fn test_authentication() {
    block_on(async {
        let store = Arc::new(SessionStore::new());
        let session = store
            .issue(Duration::from_secs(60), None, None)
            .expect("session");
        let fx = Fixture::new(StreamableHttpConfig {
            session_store: Some(Arc::clone(&store)),
            bearer_token: Some("static".to_owned()),
            ..StreamableHttpConfig::default()
        })
        .await;

        // Also a request that is invalid otherwise only learns that it is not authenticated.
        for method in ["tools/list", "unknown"] {
            let request = || fx.request(method, json!({}));
            assert_eq!(outcome(request()).await, (401, -31002));
            let bearer_only = request().bearer_auth("static");
            assert_eq!(outcome(bearer_only).await, (401, -31002));
        }
        let response = send(fx.request("tools/list", json!({}))).await;
        let body: Value = response.json().await.expect("json");
        assert!(body.get("id").is_none(), "{body}");
        let legacy = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        assert_eq!(outcome(fx.raw(&legacy)).await, (401, -32002));
        let foreign_origin = fx
            .request("tools/list", json!({}))
            .header("origin", "https://example.com");
        assert_eq!(send(foreign_origin).await.status(), 403);
        for origins in [
            ["http://localhost", "https://example.com"],
            ["\u{e9}", "\u{e9}"],
        ] {
            let request = origins.iter().fold(fx.raw(&legacy), |r, origin| {
                r.header("origin", origin.as_bytes())
            });
            assert_eq!(send(request).await.status(), 403, "{origins:?}");
        }

        // The answer comes before the body is read: this body never arrives.
        let address = fx
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/mcp");
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        stream
            .write_all(b"POST /mcp HTTP/1.1\r\nhost: localhost\r\ncontent-length: 1000\r\n\r\n")
            .await
            .expect("write");
        let mut status = [0; 12];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut status))
            .await
            .expect("no answer without the body")
            .expect("read");
        assert_eq!(&status, b"HTTP/1.1 401");

        let authenticated = |meta: Value| {
            let mut params = call(json!({}));
            params["_meta"] = meta;
            fx.request("tools/call", params)
                .bearer_auth("static")
                .header(SESSION_TOKEN_HEADER, &session.session_token)
        };
        let foreign = authenticated(json!({ "session_id": "other" }));
        assert_eq!(outcome(foreign).await.1, -32602);
        assert_eq!(fx.count("tools/call"), 0);
        assert_eq!(outcome(authenticated(json!({}))).await, (200, 0));
        assert!(
            fx.telemetry
                .lines()
                .iter()
                .any(|line| line.contains(&session.session_id)),
            "the call runs in the session of the token"
        );
    });
}

// mcp-modern-http AC-6: progress arrives as SSE, and closing the stream cancels the call
#[test]
fn test_progress_stream_and_disconnect() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        let streamed = |ms: u64| {
            let mut params = call(json!({ "ms": ms }));
            params["_meta"] = json!({ "progressToken": "p" });
            fx.request("tools/call", params)
        };
        // `Accept` may be split over several headers.
        let split = Client::new()
            .post(&fx.url)
            .header("accept", "application/json")
            .header("accept", "text/event-stream")
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", "tools/call")
            .header("mcp-name", "slow")
            .json(&{
                let mut params = call(json!({}));
                params["_meta"] = json!({ "progressToken": "p" });
                body("tools/call", params)
            });
        let response = send(split).await;
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        response.text().await.expect("text");

        let response = send(streamed(0)).await;
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        let text = response.text().await.expect("text");
        let events: Vec<Value> = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|data| serde_json::from_str(data.trim()).expect("json"))
            .collect();
        assert_eq!(events.len(), 3, "{text}");
        assert_eq!(events[0]["method"], "notifications/progress");
        assert_eq!(events[2]["result"]["resultType"], "complete");

        let mut response = send(streamed(10_000)).await;
        response.chunk().await.expect("first event");
        let deadline = Instant::now() + Duration::from_secs(5);
        while fx.count("tools/call") < 3 {
            assert!(Instant::now() < deadline, "the call did not start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(response);
        while fx.count("notifications/cancelled") == 0 {
            assert!(Instant::now() < deadline, "the call was not cancelled");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
}

// mcp-modern-http AC-7: a legacy client with session works next to modern requests
#[test]
fn test_legacy_next_to_modern() {
    block_on(async {
        let fx = Fixture::new(StreamableHttpConfig::default()).await;
        let legacy = |method: &str| {
            fx.raw(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} }))
        };
        let response = send(legacy("initialize")).await;
        let session = response.headers()["mcp-session-id"].clone();
        let list = legacy("tools/list")
            .header("mcp-session-id", session)
            .header("mcp-protocol-version", "2025-11-25");
        let body: Value = send(list).await.json().await.expect("json");
        assert!(body["result"].get("resultType").is_none());
        let request = fx.request("tools/list", json!({}));
        assert_eq!(outcome(request).await, (200, 0));
        assert_eq!(outcome(legacy("unknown")).await, (200, -32601));

        // GET and DELETE belong to sessions, which 2026-07-28 does not have.
        for method in [reqwest::Method::GET, reqwest::Method::DELETE] {
            let request = |version: &str| {
                Client::new()
                    .request(method.clone(), &fx.url)
                    .header("mcp-session-id", "unknown")
                    .header("mcp-protocol-version", version)
            };
            let response = send(request("2026-07-28")).await;
            assert_eq!(response.status(), 405, "{method}");
            assert_eq!(response.headers()["allow"], "POST");
            assert_eq!(outcome(request("2025-11-25")).await, (404, -32002));
        }

        // A modern notification has no effect over HTTP; legacy cancellation is covered by
        // `call_ownership_test`.
        let mut cancel = body_without_id("notifications/cancelled");
        cancel["params"]["requestId"] = json!(1);
        assert_eq!(send(fx.raw(&cancel)).await.status(), 202);
    });
}

fn body_without_id(method: &str) -> Value {
    let mut body = body(method, json!({}));
    body.as_object_mut().expect("object").remove("id");
    body
}

// mcp-modern-http AC-8: requirements, arc42, README and CHANGELOG describe the header check
#[test]
fn test_docs_describe_modern_http() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/requirements.md",
        "docs/arc42.md",
        "README.md",
        "CHANGELOG.md",
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(
            content.contains("Streamable HTTP (`2026-07-28` and `2025-11-25`"),
            "{file}"
        );
    }
}
