//! ADR 0011: bounded MCP HTTP sessions, Admin sessions, A2A gateway tasks and STDIO frames.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, MCP_SESSION_ID_HEADER,
};
use wasmcp_mcp::{
    A2aGateway, A2aGatewayConfig, AdminConfig, AdminServer, McpServer, StreamableHttpConfig,
    StreamableHttpServer,
};
use wasmcp_policy::{ApprovalStore, HostLimits, SessionStore, Sweep};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn dispatcher(limits: HostLimits) -> (Arc<Dispatcher>, Arc<BufferSink>, TempDir) {
    let reg_dir = TempDir::new().expect("reg dir");
    let sink = Arc::new(BufferSink::new());
    let telemetry: Arc<dyn TelemetrySink> = Arc::clone(&sink) as Arc<dyn TelemetrySink>;
    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry: Registry::open(reg_dir.path()).expect("registry"),
        engine: Arc::new(RuntimeEngine::new(Arc::clone(&telemetry)).expect("engine")),
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config: HostConfigFile {
            limits,
            ..HostConfigFile::default()
        },
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry,
    })
    .expect("dispatcher");
    (Arc::new(dispatcher), sink, reg_dir)
}

async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    (listener, base)
}

fn sweep(handle: &std::sync::Weak<dyn Sweep>) -> usize {
    handle.upgrade().expect("store alive").sweep()
}

// host-resource-bounds AC-2: MCP HTTP refuses initialize with 503 and ResourceLimitError when full; an idle session without SSE is swept and answers 404, one with an open SSE stream is kept
#[test]
fn test_mcp_http_sessions_are_bounded_and_idle_expire() {
    block_on(async {
        let limits = HostLimits {
            max_mcp_http_sessions: 2,
            mcp_http_session_idle_secs: 1,
            ..HostLimits::default()
        };
        let (d, sink, _keep) = dispatcher(limits);
        let server = StreamableHttpServer::with_config_and_limits(
            d,
            StreamableHttpConfig::default(),
            &limits,
        );
        let handle = server.sweep_handle();
        let (listener, base) = listen().await;
        tokio::spawn(async move {
            let _ = server.serve_listener(listener).await;
        });
        let url = format!("{base}/mcp");
        let http = reqwest::Client::new();
        let init = || {
            http.post(&url).json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-11-25"}
            }))
        };
        let session_of = |resp: &reqwest::Response| {
            resp.headers()
                .get(MCP_SESSION_ID_HEADER)
                .expect("session header")
                .to_str()
                .expect("ascii")
                .to_owned()
        };

        let idle = init().send().await.expect("init idle");
        let idle_sid = session_of(&idle);
        let streaming = init().send().await.expect("init streaming");
        let streaming_sid = session_of(&streaming);

        let full = init().send().await.expect("init full");
        assert_eq!(full.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        let body: Value = full.json().await.expect("json");
        assert_eq!(
            body["error"]["data"]["error_category"],
            "ResourceLimitError"
        );
        assert_eq!(body["error"]["data"]["store"], "mcp_http_sessions");
        assert_eq!(body["error"]["data"]["retryable"], true);
        assert!(
            sink.lines()
                .iter()
                .any(|l| l.contains("resource.limit_reached") && l.contains("mcp_http_sessions"))
        );

        // An open SSE stream keeps its session alive.
        let sse = http
            .get(&url)
            .header(MCP_SESSION_ID_HEADER, &streaming_sid)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .expect("open SSE");
        assert!(sse.status().is_success());

        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(sweep(&handle), 1, "only the idle session is swept");

        let list = |sid: &str| {
            http.post(&url)
                .header(MCP_SESSION_ID_HEADER, sid)
                .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
                .send()
        };
        let gone = list(&idle_sid).await.expect("idle session");
        assert_eq!(gone.status(), reqwest::StatusCode::NOT_FOUND);
        let kept = list(&streaming_sid).await.expect("streaming session");
        assert!(kept.status().is_success());
        // The swept slot is free again.
        assert!(
            init()
                .send()
                .await
                .expect("init again")
                .status()
                .is_success()
        );
        drop(sse);
    });
}

// host-resource-bounds AC-2: the Admin API refuses POST /sessions with 503 and ResourceLimitError once max_scoped_sessions live sessions exist
#[test]
fn test_admin_refuses_sessions_when_full() {
    block_on(async {
        let sink = Arc::new(BufferSink::new());
        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: "admin-secret".to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::new(SessionStore::new().with_limits(1)),
            Arc::new(ApprovalStore::new()),
        )
        .expect("admin")
        .with_telemetry(Arc::clone(&sink) as Arc<dyn TelemetrySink>);
        let (listener, base) = listen().await;
        tokio::spawn(async move {
            let _ = admin.serve_listener(listener).await;
        });
        let http = reqwest::Client::new();
        let issue = || {
            http.post(format!("{base}/sessions"))
                .bearer_auth("admin-secret")
                .json(&json!({"ttl_secs": 60}))
                .send()
        };
        assert_eq!(
            issue().await.expect("first").status(),
            reqwest::StatusCode::CREATED
        );
        let full = issue().await.expect("second");
        assert_eq!(full.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        let body: Value = full.json().await.expect("json");
        assert_eq!(body["error_category"], "ResourceLimitError");
        assert_eq!(body["store"], "scoped_sessions");
        assert_eq!(body["limit"], 1);
        assert_eq!(body["retryable"], true);
        assert!(
            sink.lines()
                .iter()
                .any(|l| l.contains("resource.limit_reached") && l.contains("scoped_sessions"))
        );
    });
}

// host-resource-bounds AC-3: the A2A gateway refuses a new task with a ResourceLimitError JSON-RPC error when full, and a retention sweep frees the slot
#[test]
fn test_a2a_gateway_tasks_are_bounded() {
    block_on(async {
        let limits = HostLimits {
            max_a2a_tasks: 1,
            a2a_terminal_task_retention_secs: 1,
            ..HostLimits::default()
        };
        let (d, _sink, _keep) = dispatcher(limits);
        let (listener, base) = listen().await;
        let gateway = A2aGateway::with_config_and_limits(
            d,
            A2aGatewayConfig {
                public_url: format!("{base}/"),
                ..A2aGatewayConfig::default()
            },
            &limits,
        );
        let handle = gateway.sweep_handle();
        tokio::spawn(async move {
            let _ = gateway.serve_listener(listener).await;
        });
        let http = reqwest::Client::new();
        let send = |n: u64| {
            http.post(format!("{base}/"))
                .json(&json!({
                    "jsonrpc": "2.0", "id": n, "method": "message/send",
                    "params": {
                        "metadata": { "skill": "unknown_skill" },
                        "message": { "role": "user", "parts": [{ "kind": "text", "text": "{}" }] }
                    }
                }))
                .send()
        };

        // The first task fails (unknown skill) and is held in a terminal state.
        let first: Value = send(1).await.expect("first").json().await.expect("json");
        assert_eq!(first["result"]["status"]["state"], "failed", "{first}");

        let full: Value = send(2).await.expect("second").json().await.expect("json");
        assert_eq!(
            full["error"]["data"]["error_category"],
            "ResourceLimitError"
        );
        assert_eq!(full["error"]["data"]["store"], "a2a_gateway_tasks");

        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(sweep(&handle), 1);
        let again: Value = send(3).await.expect("third").json().await.expect("json");
        assert!(again.get("result").is_some(), "{again}");
    });
}

// host-resource-bounds AC-5: a host STDIO line longer than max_frame_bytes is answered with -32700 and the next line is served normally
#[test]
fn test_stdio_oversized_frame_is_skipped() {
    block_on(async {
        let limits = HostLimits {
            max_frame_bytes: 64 * 1024,
            ..HostLimits::default()
        };
        let (d, sink, _keep) = dispatcher(limits);
        let server = Arc::new(McpServer::new(d));
        let (mut client_in, server_in) = tokio::io::duplex(16 * 1024);
        let (client_out, server_out) = tokio::io::duplex(16 * 1024);
        let serving = {
            let server = Arc::clone(&server);
            tokio::spawn(async move {
                server
                    .serve(BufReader::new(server_in), server_out)
                    .await
                    .expect("serve");
            })
        };

        let writer = tokio::spawn(async move {
            let huge = format!("{{\"pad\":\"{}\"}}\n", "p".repeat(200_000));
            client_in
                .write_all(huge.as_bytes())
                .await
                .expect("write huge");
            client_in
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n")
                .await
                .expect("write ping");
            client_in.shutdown().await.expect("close");
        });

        let mut lines = BufReader::new(client_out).lines();
        let first: Value =
            serde_json::from_str(&lines.next_line().await.expect("read").expect("line"))
                .expect("json");
        assert_eq!(first["error"]["code"], -32700);
        assert!(
            first["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("max_frame_bytes")),
            "{first}"
        );
        let second: Value =
            serde_json::from_str(&lines.next_line().await.expect("read").expect("line"))
                .expect("json");
        assert_eq!(second["id"], 7, "{second}");
        writer.await.expect("writer");
        serving.await.expect("server task");
        assert!(
            sink.lines()
                .iter()
                .any(|l| l.contains("resource.limit_reached") && l.contains("stdio"))
        );
    });
}

struct CountingStore(std::sync::atomic::AtomicUsize);

impl Sweep for CountingStore {
    fn store_name(&self) -> &'static str {
        "counting"
    }
    fn sweep(&self) -> usize {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        0
    }
}

// host-resource-bounds AC-2: the periodic sweeper sweeps every store on its interval, holds only weak references and ends once its stores are gone; a zero interval does not panic
#[test]
fn test_sweeper_sweeps_and_ends_when_stores_are_dropped() {
    block_on(async {
        let store = Arc::new(CountingStore(std::sync::atomic::AtomicUsize::new(0)));
        let weak: std::sync::Weak<dyn Sweep> = {
            let as_dyn: Arc<dyn Sweep> = store.clone();
            Arc::downgrade(&as_dyn)
        };
        let handle = wasmcp_mcp::spawn_sweeper(Duration::ZERO, vec![weak]);
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(
            store.0.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "the sweeper ran at least once (interval clamped to 1 s)"
        );
        assert!(
            !handle.is_finished(),
            "the sweeper runs while a store lives"
        );
        drop(store);
        tokio::time::timeout(Duration::from_secs(3), handle)
            .await
            .expect("the sweeper ends once its stores are gone")
            .expect("the sweeper task did not panic");
    });
}
