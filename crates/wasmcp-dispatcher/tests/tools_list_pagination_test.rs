//! All pages of `tools/list` of other MCP servers (issue #119, ADR 0018).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
    LegacyStdioServerConfig, RemoteMcpServerConfig,
};
use wasmcp_dispatcher::{RemoteMcpClient, ToolListLimits};
use wasmcp_policy::{AgentProfile, ApprovalStore, HostLimits};
use wasmcp_runtime::{AccessLevel, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, EventType, TelemetryEvent};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

#[derive(Clone, Copy, Debug)]
enum Transport {
    Http,
    Stdio,
}

#[derive(Clone, Copy, Debug)]
enum Era {
    Legacy,
    Modern,
}

const ALL: [(Transport, Era); 4] = [
    (Transport::Http, Era::Legacy),
    (Transport::Http, Era::Modern),
    (Transport::Stdio, Era::Legacy),
    (Transport::Stdio, Era::Modern),
];

fn tool(name: &str) -> Value {
    json!({
        "name": name,
        "inputSchema": { "type": "object" },
        "annotations": { "readOnlyHint": true }
    })
}

/// Three pages; the cursors are `""` and a string with characters that must not change.
fn three_pages() -> Vec<Value> {
    vec![
        json!({ "tools": [tool("a")], "nextCursor": "" }),
        json!({ "tools": [tool("b")], "nextCursor": "c/2 =+" }),
        json!({ "tools": [tool("c")], "nextCursor": null }),
    ]
}

/// The page a cursor leads to: the first without one, otherwise the page after the one that
/// named it.
fn page_for(pages: &[Value], cursor: &Value) -> Option<usize> {
    if cursor.is_null() {
        return Some(0);
    }
    (1..pages.len()).find(|&i| pages[i - 1].get("nextCursor") == Some(cursor))
}

struct Setup {
    pages: Vec<Value>,
    limits: HostLimits,
    delay_ms: u64,
    discovery_timeout_ms: u64,
    max_access_level: Option<AccessLevel>,
    profile: Option<AgentProfile>,
}

impl Setup {
    fn new(pages: Vec<Value>) -> Self {
        Self {
            pages,
            limits: HostLimits::default(),
            delay_ms: 0,
            discovery_timeout_ms: 6000,
            max_access_level: None,
            profile: None,
        }
    }
}

#[derive(Clone)]
struct HttpState {
    modern: bool,
    pages: Arc<Vec<Value>>,
    cursors: Arc<Mutex<Vec<Value>>>,
    delay: Duration,
}

async fn answer(State(state): State<HttpState>, body: String) -> Response {
    let body: Value = serde_json::from_str(&body).expect("json");
    let id = body["id"].clone();
    let ok = |result: Value| {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
            .to_string()
            .into_response()
    };
    match body["method"].as_str().unwrap_or("") {
        "server/discover" if state.modern => ok(json!({
            "resultType": "complete",
            "supportedVersions": ["2026-07-28"],
            "capabilities": { "tools": {} }
        })),
        "server/discover" => (StatusCode::NOT_FOUND, "not found").into_response(),
        "initialize" => ok(json!({ "protocolVersion": "2025-11-25", "capabilities": {} })),
        "tools/list" => {
            let cursor = body["params"].get("cursor").cloned().unwrap_or(Value::Null);
            state.cursors.lock().expect("cursors").push(cursor.clone());
            tokio::time::sleep(state.delay).await;
            if let Some(message) = state.pages[0].get("error_message") {
                let error = json!({ "code": -32603, "message": message });
                return json!({ "jsonrpc": "2.0", "id": id, "error": error })
                    .to_string()
                    .into_response();
            }
            match page_for(&state.pages, &cursor) {
                Some(i) => ok(state.pages[i].clone()),
                None => (StatusCode::BAD_REQUEST, "unknown cursor").into_response(),
            }
        }
        _ => StatusCode::ACCEPTED.into_response(),
    }
}

/// Answers `tools/list` from the pages in the file `argv[2]` and logs each cursor to `argv[3]`.
const STDIO_SERVER: &str = r#"
import json, sys, time
mode, pages, log, delay = sys.argv[1], json.load(open(sys.argv[2])), sys.argv[3], float(sys.argv[4])
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req["method"], req.get("id")
    def reply(**kw):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, **kw}), flush=True)
    params = req.get("params") or {}
    if method == "server/discover":
        if mode == "modern":
            reply(result={"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {}})
        else:
            reply(error={"code": -32601, "message": "unknown"})
    elif method == "initialize":
        reply(result={"protocolVersion": "2025-11-25", "capabilities": {}})
    elif method == "tools/list":
        cursor = params.get("cursor")
        with open(log, "a") as f:
            f.write(json.dumps(cursor) + "\n")
        time.sleep(delay)
        if "error_message" in pages[0]:
            reply(error={"code": -32603, "message": pages[0]["error_message"]})
            continue
        if cursor is None:
            i = 0
        else:
            i = next((j for j in range(1, len(pages)) if pages[j - 1].get("nextCursor") == cursor), None)
        if i is None:
            reply(error={"code": -32602, "message": "unknown cursor"})
        else:
            reply(result=pages[i])
"#;

/// A server that answers `tools/list` in pages, over HTTP or STDIO.
struct Peer {
    transport: Transport,
    http_cursors: Arc<Mutex<Vec<Value>>>,
    dir: TempDir,
}

impl Peer {
    async fn start(transport: Transport, era: Era, setup: &Setup) -> (Self, HostConfigFile) {
        let dir = TempDir::new().expect("dir");
        let http_cursors = Arc::new(Mutex::new(Vec::new()));
        let mut host = HostConfigFile {
            limits: setup.limits,
            ..HostConfigFile::default()
        };
        match transport {
            Transport::Http => {
                let state = HttpState {
                    modern: matches!(era, Era::Modern),
                    pages: Arc::new(setup.pages.clone()),
                    cursors: Arc::clone(&http_cursors),
                    delay: Duration::from_millis(setup.delay_ms),
                };
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
                let app = Router::new().route("/mcp", post(answer)).with_state(state);
                tokio::spawn(async move {
                    let _ = axum::serve(listener, app).await;
                });
                let config = RemoteMcpServerConfig {
                    url,
                    bearer_token: None,
                    tool_prefix: None,
                    discovery_timeout_ms: setup.discovery_timeout_ms,
                    call_timeout_ms: 20_000,
                    max_output_bytes: 4096,
                    max_access_level: setup.max_access_level,
                    trust_annotations: true,
                    access_levels: Default::default(),
                };
                host.remote_mcp = BTreeMap::from([("up".to_owned(), config)]);
            }
            Transport::Stdio => {
                let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
                std::fs::write(path("server.py"), STDIO_SERVER).expect("script");
                let pages = serde_json::to_string(&setup.pages).expect("pages");
                std::fs::write(path("pages.json"), pages).expect("pages");
                let mode = match era {
                    Era::Legacy => "legacy",
                    Era::Modern => "modern",
                };
                let delay = format!("{}", setup.delay_ms as f64 / 1000.0);
                let config = LegacyStdioServerConfig {
                    command: "python3".to_owned(),
                    args: vec![
                        "-u".to_owned(),
                        path("server.py"),
                        mode.to_owned(),
                        path("pages.json"),
                        path("log"),
                        delay,
                    ],
                    working_dir: None,
                    env: BTreeMap::new(),
                    secrets: BTreeMap::new(),
                    inherit_env: Vec::new(),
                    tool_prefix: None,
                    discovery_timeout_ms: setup.discovery_timeout_ms,
                    call_timeout_ms: 20_000,
                    max_output_bytes: 4096,
                    max_access_level: setup.max_access_level,
                    trust_annotations: true,
                    access_levels: Default::default(),
                    enabled: true,
                };
                host.legacy_stdio = BTreeMap::from([("up".to_owned(), config)]);
            }
        }
        let peer = Self {
            transport,
            http_cursors,
            dir,
        };
        (peer, host)
    }

    /// The cursors the server received, `null` for none, in order.
    fn cursors(&self) -> Vec<Value> {
        match self.transport {
            Transport::Http => self.http_cursors.lock().expect("cursors").clone(),
            Transport::Stdio => std::fs::read_to_string(self.dir.path().join("log"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).expect("cursor"))
                .collect(),
        }
    }

    fn source(&self) -> &'static str {
        match self.transport {
            Transport::Http => "remote:up",
            Transport::Stdio => "legacy:up",
        }
    }
}

async fn dispatcher(
    host_config: HostConfigFile,
    profile: Option<AgentProfile>,
) -> (
    Result<Dispatcher, DispatcherError>,
    Arc<BufferSink>,
    TempDir,
) {
    let registry = TempDir::new().expect("registry");
    let telemetry = Arc::new(BufferSink::new());
    let dispatcher = Dispatcher::new_async(DispatcherConfig {
        registry: Registry::open(registry.path()).expect("registry"),
        engine: Arc::new(RuntimeEngine::new(telemetry.clone()).expect("engine")),
        profile,
        workspace_dir: None,
        workspace_config: None,
        host_config,
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: telemetry.clone(),
    })
    .await;
    (dispatcher, telemetry, registry)
}

/// Starts the server and the dispatcher; returns the sorted tool names and the telemetry.
async fn discover(
    transport: Transport,
    era: Era,
    setup: &Setup,
) -> (Peer, Vec<String>, Vec<TelemetryEvent>) {
    let (peer, host) = Peer::start(transport, era, setup).await;
    let (dispatcher, telemetry, _registry) = dispatcher(host, setup.profile.clone()).await;
    let dispatcher = dispatcher.expect("dispatcher");
    let mut names: Vec<String> = dispatcher
        .list_tools()
        .into_iter()
        .map(|t| t.metadata.name)
        .collect();
    names.sort();
    (peer, names, telemetry.events())
}

fn skipped(events: &[TelemetryEvent], source: &str) -> Option<String> {
    events
        .iter()
        .find(|e| {
            e.status.ends_with("_discovery_skipped") && e.component.as_deref() == Some(source)
        })
        .and_then(|e| e.message.clone())
}

fn limit_events(events: &[TelemetryEvent], source: &str) -> Vec<String> {
    events
        .iter()
        .filter(|e| e.event_type == EventType::ResourceLimitReached)
        .filter(|e| e.component.as_deref() == Some(source))
        .filter_map(|e| e.message.clone())
        .collect()
}

// tools-list-pagination AC-1: the tools of all pages are in the catalog, over HTTP and STDIO, in both protocol versions
// tools-list-pagination AC-2: the cursor goes back unchanged, "" included; a null nextCursor ends the list
#[test]
fn test_all_pages_are_read() {
    block_on(async {
        for (transport, era) in ALL {
            let (peer, names, _) = discover(transport, era, &Setup::new(three_pages())).await;
            assert_eq!(names, ["a", "b", "c"], "{transport:?} {era:?}");
            assert_eq!(
                peer.cursors(),
                [Value::Null, json!(""), json!("c/2 =+")],
                "{transport:?} {era:?}"
            );
        }
    });
}

// tools-list-pagination AC-3: a cursor that repeats ends the reading, and the server is skipped with a warning naming it
#[test]
fn test_repeated_cursor_skips_the_server() {
    block_on(async {
        let pages = vec![
            json!({ "tools": [tool("a")], "nextCursor": "x" }),
            json!({ "tools": [tool("b")], "nextCursor": "y" }),
            json!({ "tools": [tool("c")], "nextCursor": "x" }),
        ];
        for (transport, era) in [
            (Transport::Http, Era::Legacy),
            (Transport::Stdio, Era::Modern),
        ] {
            let (peer, names, events) = discover(transport, era, &Setup::new(pages.clone())).await;
            assert!(names.is_empty(), "{names:?}");
            let reason = skipped(&events, peer.source()).expect("skipped");
            assert!(
                reason.contains("`up`") && reason.contains("cursor"),
                "{reason}"
            );
            assert_eq!(peer.cursors().len(), 3);
            assert!(limit_events(&events, peer.source()).is_empty());
        }
    });
}

// tools-list-pagination AC-3: more pages than max_tool_list_pages skip the server; the next page is never asked for, and resource.limit_reached names server and limit
#[test]
fn test_page_limit_skips_the_server() {
    block_on(async {
        for (transport, era) in [
            (Transport::Http, Era::Modern),
            (Transport::Stdio, Era::Legacy),
        ] {
            let mut setup = Setup::new(three_pages());
            setup.limits.max_tool_list_pages = 2;
            let (peer, names, events) = discover(transport, era, &setup).await;
            assert!(names.is_empty(), "{names:?}");
            assert_eq!(peer.cursors().len(), 2);
            let limits = limit_events(&events, peer.source());
            assert_eq!(limits.len(), 1, "{limits:?}");
            assert!(
                limits[0].contains("limits.max_tool_list_pages") && limits[0].contains("(limit 2)"),
                "{limits:?}"
            );
        }
    });
}

// tools-list-pagination AC-3: more tools than max_tools_per_server in all pages together skip the server with resource.limit_reached
#[test]
fn test_tool_limit_skips_the_server() {
    block_on(async {
        for (transport, era) in [
            (Transport::Http, Era::Legacy),
            (Transport::Stdio, Era::Modern),
        ] {
            let mut setup = Setup::new(three_pages());
            setup.limits.max_tools_per_server = 2;
            let (peer, names, events) = discover(transport, era, &setup).await;
            assert!(names.is_empty(), "{names:?}");
            let limits = limit_events(&events, peer.source());
            assert_eq!(limits.len(), 1, "{limits:?}");
            assert!(
                limits[0].contains("limits.max_tools_per_server"),
                "{limits:?}"
            );
        }
    });
}

// tools-list-pagination AC-3: pages that fit max_frame_bytes one by one but not together skip the server with resource.limit_reached
#[test]
fn test_byte_limit_counts_all_pages() {
    block_on(async {
        let big = |name: &str, next: Value| {
            let mut tool = tool(name);
            tool["description"] = json!("d".repeat(30_000));
            json!({ "tools": [tool], "nextCursor": next })
        };
        let pages = vec![
            big("a", json!("1")),
            big("b", json!("2")),
            big("c", Value::Null),
        ];
        for (transport, era) in [
            (Transport::Http, Era::Modern),
            (Transport::Stdio, Era::Legacy),
        ] {
            let mut setup = Setup::new(pages.clone());
            setup.limits.max_frame_bytes = 64 * 1024;
            let (peer, names, events) = discover(transport, era, &setup).await;
            assert!(names.is_empty(), "{names:?}");
            let limits = limit_events(&events, peer.source());
            assert_eq!(limits.len(), 1, "{limits:?}");
            assert!(limits[0].contains("limits.max_frame_bytes"), "{limits:?}");
        }
    });
}

// tools-list-pagination AC-4: all pages together must arrive within discovery_timeout_ms
#[test]
fn test_all_pages_within_the_discovery_timeout() {
    block_on(async {
        for transport in [Transport::Http, Transport::Stdio] {
            let mut setup = Setup::new(three_pages());
            setup.delay_ms = 400;
            setup.discovery_timeout_ms = 1000;
            let (peer, names, events) = discover(transport, Era::Legacy, &setup).await;
            assert!(names.is_empty(), "{transport:?} {names:?}");
            let reason = skipped(&events, peer.source()).expect("skipped");
            assert!(reason.contains("timed out"), "{reason}");
        }
    });
}

// tools-list-pagination AC-5: max_access_level of the connection hides a tool on a later page
#[test]
fn test_access_cap_applies_to_every_page() {
    block_on(async {
        let mut pages = three_pages();
        pages[1]["tools"] = json!([
            tool("b"),
            { "name": "wipe", "inputSchema": { "type": "object" },
              "annotations": { "destructiveHint": true } }
        ]);
        for (transport, era) in ALL {
            let mut setup = Setup::new(pages.clone());
            setup.max_access_level = Some(AccessLevel::ReadOnly);
            let (_peer, names, _) = discover(transport, era, &setup).await;
            assert_eq!(names, ["a", "b", "c"], "{transport:?} {era:?}");
        }
    });
}

// tools-list-pagination AC-5: a tool with an invalid x-mcp-header on a later page is rejected, the others stay
#[test]
fn test_header_check_applies_to_every_page() {
    block_on(async {
        let mut pages = three_pages();
        pages[2]["tools"] = json!([
            tool("c"),
            { "name": "bad", "annotations": { "readOnlyHint": true },
              "inputSchema": { "type": "object", "properties": {
                  "a": { "type": "string", "x-mcp-header": "a b" } } } }
        ]);
        let (_peer, names, events) =
            discover(Transport::Http, Era::Modern, &Setup::new(pages)).await;
        assert_eq!(names, ["a", "b", "c"]);
        let rejected: Vec<_> = events
            .iter()
            .filter(|e| e.status == "remote_tool_rejected")
            .filter_map(|e| e.tool.clone())
            .collect();
        assert_eq!(rejected, ["bad"]);
    });
}

// tools-list-pagination AC-5: the same name on two pages is a namespace collision, as within one page
#[test]
fn test_collision_across_pages() {
    block_on(async {
        let mut pages = three_pages();
        pages[2]["tools"] = json!([tool("a")]);
        for transport in [Transport::Http, Transport::Stdio] {
            let (_peer, host) =
                Peer::start(transport, Era::Legacy, &Setup::new(pages.clone())).await;
            let (dispatcher, _, _registry) = dispatcher(host, None).await;
            let err = dispatcher.expect_err("collision").to_string();
            assert!(err.contains("tool namespace collision: `a`"), "{err}");
        }
    });
}

// tools-list-pagination AC-6: requirements, arc42 and changelog describe the behaviour
#[test]
fn test_docs_describe_the_behaviour() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in ["docs/requirements.md", "docs/arc42.md", "CHANGELOG.md"] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        for key in ["max_tool_list_pages", "max_tools_per_server", "ADR 0018"] {
            assert!(content.contains(key), "{file}: {key}");
        }
    }
}

// tools-list-pagination AC-3: entries without a name and entries dropped later by max_access_level count towards max_tools_per_server
#[test]
fn test_every_entry_counts_towards_the_tool_limit() {
    block_on(async {
        let pages = vec![
            json!({ "tools": [tool("a"), { "description": "no name" }], "nextCursor": "1" }),
            json!({ "tools": [{ "name": "wipe", "inputSchema": { "type": "object" },
                                "annotations": { "destructiveHint": true } }] }),
        ];
        for (transport, era) in [
            (Transport::Http, Era::Modern),
            (Transport::Stdio, Era::Legacy),
        ] {
            let mut setup = Setup::new(pages.clone());
            setup.limits.max_tools_per_server = 2;
            setup.max_access_level = Some(AccessLevel::ReadOnly);
            let (peer, names, events) = discover(transport, era, &setup).await;
            assert!(names.is_empty(), "{transport:?} {names:?}");
            let limits = limit_events(&events, peer.source());
            assert_eq!(limits.len(), 1, "{limits:?}");
            assert!(
                limits[0].contains("limits.max_tools_per_server"),
                "{limits:?}"
            );
        }
    });
}

// tools-list-pagination AC-5: a profile that names a tool on a later page loads and shows it
#[test]
fn test_profile_sees_tools_of_every_page() {
    block_on(async {
        for (transport, era) in [
            (Transport::Http, Era::Legacy),
            (Transport::Stdio, Era::Modern),
        ] {
            let mut setup = Setup::new(three_pages());
            setup.profile = Some(AgentProfile {
                name: "reader".to_owned(),
                description: "only c".to_owned(),
                max_access_level: AccessLevel::ReadOnly,
                enabled_tools: Some(vec!["c".to_owned()]),
                disabled_tools: None,
                require_approval_for: Vec::new(),
                default_dry_run: false,
            });
            let (_peer, names, _) = discover(transport, era, &setup).await;
            assert_eq!(names, ["c"], "{transport:?} {era:?}");
        }
    });
}

// tools-list-pagination AC-3: an error text of the server that names a limit is only a failed discovery, not resource.limit_reached
#[test]
fn test_server_text_cannot_fake_a_limit_event() {
    block_on(async {
        let text = "the tool list exceeds limits.max_tools_per_server (1000) max_frame_bytes";
        let pages = vec![json!({ "error_message": text })];
        for transport in [Transport::Http, Transport::Stdio] {
            let (peer, names, events) =
                discover(transport, Era::Legacy, &Setup::new(pages.clone())).await;
            assert!(names.is_empty(), "{names:?}");
            assert!(skipped(&events, peer.source()).is_some());
            let limits = limit_events(&events, peer.source());
            assert!(limits.is_empty(), "{transport:?} {limits:?}");
        }
    });
}

// tools-list-pagination AC-3: with_max_frame_bytes also bounds all pages together, and the client names the limit it hit
#[test]
fn test_client_frame_limit_bounds_all_pages() {
    block_on(async {
        let big = |name: &str, next: Value| {
            let mut tool = tool(name);
            tool["description"] = json!("d".repeat(30_000));
            json!({ "tools": [tool], "nextCursor": next })
        };
        let setup = Setup::new(vec![
            big("a", json!("1")),
            big("b", json!("2")),
            big("c", Value::Null),
        ]);
        let (_peer, host) = Peer::start(Transport::Http, Era::Legacy, &setup).await;
        let (name, config) = host.remote_mcp.into_iter().next().expect("server");
        let client = RemoteMcpClient::new(name, config)
            .expect("client")
            .with_max_frame_bytes(64 * 1024);
        let err = client.discover().await.expect_err("over the limit");
        assert!(err.contains("limits.max_frame_bytes"), "{err}");
        assert_eq!(client.limit_hit(), Some(("max_frame_bytes", 64 * 1024)));

        // An explicit tool-list limit replaces it.
        let (_peer, host) = Peer::start(Transport::Http, Era::Legacy, &setup).await;
        let (name, config) = host.remote_mcp.into_iter().next().expect("server");
        let client = RemoteMcpClient::new(name, config)
            .expect("client")
            .with_max_frame_bytes(64 * 1024)
            .with_tool_list_limits(ToolListLimits {
                max_pages: 10,
                max_tools: 10,
                max_bytes: 1 << 20,
            });
        assert!(client.discover().await.is_ok());
        assert_eq!(client.limit_hit(), None);
    });
}
