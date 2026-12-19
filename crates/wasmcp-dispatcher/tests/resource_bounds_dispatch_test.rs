//! ADR 0011: bounded host stores and frame limits as seen through the dispatcher.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    A2aTaskRecord, A2aTaskTracker, AGENT_CARD_PATH, DispatchRequest, Dispatcher, DispatcherConfig,
    DispatcherError, GuardrailConfig, HostConfigFile, LegacyStdioServerConfig,
    RemoteA2aServerConfig, RemoteMcpServerConfig,
};
use wasmcp_policy::{ApprovalStore, HostLimits, PolicyError, Sweep};
use wasmcp_runtime::{Registry, RuntimeEngine, RuntimeError};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

/// Smallest frame limit `[limits]` accepts; the tests send more than this.
const FRAME: usize = 64 * 1024;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn request(tool: &str, arguments: Value) -> DispatchRequest {
    DispatchRequest {
        request_id: Some("resource-bounds".to_owned()),
        tool_name: tool.to_owned(),
        arguments,
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

struct Fixture {
    dispatcher: Dispatcher,
    sink: Arc<BufferSink>,
    _registry_dir: TempDir,
}

async fn fixture(host_config: HostConfigFile, approvals: Arc<ApprovalStore>) -> Fixture {
    let registry_dir = TempDir::new().expect("registry dir");
    let registry = Registry::open(registry_dir.path()).expect("registry");
    let sink = Arc::new(BufferSink::new());
    let telemetry: Arc<dyn TelemetrySink> = Arc::clone(&sink) as Arc<dyn TelemetrySink>;
    let engine = Arc::new(RuntimeEngine::new(Arc::clone(&telemetry)).expect("engine"));
    let dispatcher = Dispatcher::new_async(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config,
        approval_store: approvals,
        guardrails: GuardrailConfig::default(),
        telemetry,
    })
    .await
    .expect("dispatcher");
    Fixture {
        dispatcher,
        sink,
        _registry_dir: registry_dir,
    }
}

fn limit_events(sink: &BufferSink, source: &str) -> usize {
    sink.lines()
        .iter()
        .filter(|l| l.contains("resource.limit_reached") && l.contains(source))
        .count()
}

/// Legacy STDIO mock: `wipe` is destructive, `ping` is read-only, `flood` answers with one
/// line larger than the frame limit. With `--noisy-stderr` it first writes an oversized line
/// to stderr.
const MOCK_LEGACY_SERVER: &str = r#"
import json, sys
if "--noisy-stderr" in sys.argv:
    sys.stderr.write("E" * 100000 + "\n")
    sys.stderr.flush()
def tool(name, destructive):
    return {"name": name, "description": name,
            "inputSchema": {"type": "object", "properties": {"n": {"type": "integer"}},
                            "additionalProperties": False},
            "annotations": {"readOnlyHint": not destructive, "destructiveHint": destructive}}
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method", "")
    req_id = req.get("id")
    params = req.get("params") or {}
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
            "serverInfo": {"name": "mock", "version": "0.1.0"}}}), flush=True)
    elif method.startswith("notifications/"):
        continue
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {"tools": [
            tool("wipe", True), tool("ping", False), tool("flood", False)]}}), flush=True)
    elif method == "tools/call":
        name = params.get("name")
        text = "x" * 100000 if name == "flood" else "pong"
        print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "content": [{"type": "text", "text": text}], "isError": False}}), flush=True)
"#;

fn legacy_config(script: &Path, prefix: &str, noisy: bool) -> LegacyStdioServerConfig {
    let mut args = vec!["-u".to_owned(), script.to_string_lossy().into_owned()];
    if noisy {
        args.push("--noisy-stderr".to_owned());
    }
    LegacyStdioServerConfig {
        command: "python3".to_owned(),
        args,
        working_dir: None,
        env: BTreeMap::new(),
        secrets: BTreeMap::new(),
        inherit_env: Vec::new(),
        tool_prefix: Some(prefix.to_owned()),
        discovery_timeout_ms: 5000,
        call_timeout_ms: 5000,
        max_output_bytes: 65536,
        max_access_level: None,
        trust_annotations: false,
        access_levels: Default::default(),
        enabled: true,
    }
}

fn host_config(limits: HostLimits) -> HostConfigFile {
    HostConfigFile {
        limits,
        ..HostConfigFile::default()
    }
}

// host-resource-bounds AC-1: an approval-bound call against a full approval store fails with a structured, retryable ResourceLimitError naming the store
#[test]
fn test_full_approval_store_refuses_destructive_call() {
    block_on(async {
        let dir = TempDir::new().expect("dir");
        let script = dir.path().join("mock.py");
        fs::write(&script, MOCK_LEGACY_SERVER).expect("write mock");
        let approvals = Arc::new(ApprovalStore::new().with_limits(1));
        let mut cfg = host_config(HostLimits::default());
        cfg.legacy_stdio
            .insert("py".to_owned(), legacy_config(&script, "py", false));
        let f = fixture(cfg, Arc::clone(&approvals)).await;

        let first = f
            .dispatcher
            .invoke(request("py_wipe", json!({"n": 1})))
            .await
            .expect_err("needs approval");
        assert!(matches!(
            first,
            DispatcherError::Policy(PolicyError::ApprovalRequired(_))
        ));

        let err = f
            .dispatcher
            .invoke(request("py_wipe", json!({"n": 2})))
            .await
            .expect_err("store full");
        let structured = err.to_structured_json();
        assert_eq!(structured["error_category"], "ResourceLimitError");
        assert_eq!(structured["store"], "approvals");
        assert_eq!(structured["limit"], 1);
        assert_eq!(structured["retryable"], true);
        assert_eq!(approvals.list().expect("list").len(), 1);
    });
}

/// Mock A2A peer: every `message/send` creates a new completed task; `big` peers answer with
/// a body larger than the frame limit. Counts every request.
async fn spawn_a2a_peer(big: bool) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let app = Router::new()
        .route(
            AGENT_CARD_PATH,
            get(|| async {
                Json(json!({
                    "name": "peer", "description": "Mock peer", "url": "http://127.0.0.1:0/",
                    "version": "0.3.0", "preferredTransport": "JSONRPC",
                    "capabilities": { "streaming": false, "pushNotifications": false },
                    "skills": [{ "id": "work", "name": "work", "description": "Read-only work",
                                 "tags": ["read-only"] }]
                }))
            }),
        )
        .route(
            "/",
            post(move |Json(body): Json<Value>| {
                let counter = Arc::clone(&counter);
                async move {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    let summary = if big { "y".repeat(100_000) } else { "done".to_owned() };
                    Json(json!({
                        "jsonrpc": "2.0", "id": body["id"],
                        "result": { "id": format!("task-{n}"), "status": {
                            "state": "completed",
                            "message": { "role": "agent", "parts": [{"kind": "text", "text": summary}] }
                        } }
                    }))
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, requests)
}

fn a2a_config(addr: std::net::SocketAddr) -> RemoteA2aServerConfig {
    RemoteA2aServerConfig {
        url: format!("http://{addr}"),
        bearer_token: None,
        tool_prefix: None,
        discovery_timeout_ms: 3_000,
        call_timeout_ms: 5_000,
        max_output_bytes: 65_536,
        max_access_level: None,
        trust_annotations: false,
        access_levels: Default::default(),
    }
}

// host-resource-bounds AC-3: with a full client task tracker, a2a_send_message is refused with a retryable ResourceLimitError without contacting the peer
#[test]
fn test_full_a2a_tracker_refuses_before_contacting_peer() {
    block_on(async {
        let (addr, requests) = spawn_a2a_peer(false).await;
        let mut cfg = host_config(HostLimits {
            max_a2a_tasks: 1,
            ..HostLimits::default()
        });
        cfg.remote_a2a.insert("ops".to_owned(), a2a_config(addr));
        let f = fixture(cfg, Arc::new(ApprovalStore::new())).await;
        assert_eq!(f.dispatcher.sweep_handles().len(), 1);

        let send = |msg: &str| {
            request(
                "a2a_send_message",
                json!({"server": "ops", "message": msg, "skill": "work"}),
            )
        };
        f.dispatcher.invoke(send("one")).await.expect("first task");
        requests.store(0, Ordering::SeqCst);

        let err = f
            .dispatcher
            .invoke(send("two"))
            .await
            .expect_err("tracker full");
        let structured = err.to_structured_json();
        assert_eq!(structured["error_category"], "ResourceLimitError");
        assert_eq!(structured["store"], "a2a_client_tasks");
        assert_eq!(structured["retryable"], true);
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "peer must not be contacted"
        );
        assert_eq!(limit_events(&f.sink, "a2a_client_tasks"), 1);
    });
}

fn task(server: &str, id: &str, state: &str) -> A2aTaskRecord {
    A2aTaskRecord {
        task_id: id.to_owned(),
        server: server.to_owned(),
        skill: None,
        state: state.to_owned(),
        summary: None,
    }
}

// host-resource-bounds AC-3: the client tracker removes terminal tasks after the terminal retention and other tasks after the active retention
#[test]
fn test_a2a_tracker_retention() {
    let tracker = A2aTaskTracker::with_limits(&HostLimits {
        max_a2a_tasks: 2,
        a2a_terminal_task_retention_secs: 60,
        a2a_active_task_retention_secs: 600,
        ..HostLimits::default()
    });
    assert!(tracker.upsert(task("s", "done", "completed")));
    assert!(tracker.upsert(task("s", "busy", "working")));
    assert!(!tracker.upsert(task("s", "third", "working")), "full");
    assert!(
        tracker.upsert(task("s", "busy", "input-required")),
        "updates always fit"
    );

    tracker.age_all(Duration::from_secs(120));
    assert_eq!(tracker.store_name(), "a2a_client_tasks");
    assert_eq!(
        tracker.sweep(),
        1,
        "only the terminal task is past retention"
    );
    assert_eq!(tracker.list(None, None)[0].task_id, "busy");

    tracker.age_all(Duration::from_secs(600));
    assert_eq!(tracker.sweep(), 1, "the active task is past its retention");
    assert!(tracker.is_empty());
}

// host-resource-bounds AC-5: an oversized legacy STDIO stdout frame terminates that bridge with a non-retryable FRAME_TOO_LARGE error while other tools keep working; an oversized stderr line is truncated in the log
#[test]
fn test_oversized_legacy_frame_terminates_bridge() {
    block_on(async {
        let dir = TempDir::new().expect("dir");
        let script = dir.path().join("mock.py");
        fs::write(&script, MOCK_LEGACY_SERVER).expect("write mock");
        let mut cfg = host_config(HostLimits {
            max_frame_bytes: FRAME,
            ..HostLimits::default()
        });
        cfg.legacy_stdio
            .insert("big".to_owned(), legacy_config(&script, "big", true));
        cfg.legacy_stdio
            .insert("ok".to_owned(), legacy_config(&script, "ok", false));
        let f = fixture(cfg, Arc::new(ApprovalStore::new())).await;

        let expect_frame_error = |res: Result<_, DispatcherError>| match res {
            Err(DispatcherError::Runtime(RuntimeError::Invocation {
                code,
                retryable,
                message,
            })) => {
                assert_eq!(code, "FRAME_TOO_LARGE");
                assert!(!retryable);
                assert!(message.contains("max_frame_bytes"), "{message}");
            }
            other => panic!("expected FRAME_TOO_LARGE, got {other:?}"),
        };
        expect_frame_error(f.dispatcher.invoke(request("big_flood", json!({}))).await);
        // The bridge stays terminated, also for its other tools.
        expect_frame_error(f.dispatcher.invoke(request("big_ping", json!({}))).await);
        // Other bridges keep serving.
        let out = f
            .dispatcher
            .invoke(request("ok_ping", json!({})))
            .await
            .expect("other bridge still works");
        assert_eq!(out.text, "pong");

        // The background stderr task emits the truncated guest log line after the limit event.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !f.sink.lines().iter().any(|l| l.contains("[truncated]")) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for truncated stderr log line"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // One event for the truncated stderr line, one for the stdout frame that ended the bridge.
        assert_eq!(limit_events(&f.sink, "legacy:big"), 2);
        assert!(
            f.sink.lines().iter().any(
                |l| l.contains("resource.limit_reached") && l.contains("stderr line truncated")
            ),
            "oversized stderr line reports resource.limit_reached"
        );
        assert!(
            f.sink.lines().iter().any(|l| l.contains("[truncated]")),
            "oversized stderr line is logged truncated"
        );
    });
}

/// Mock Streamable HTTP MCP server whose `dump` tool answers with an oversized body.
async fn spawn_remote_mcp() -> std::net::SocketAddr {
    let app = Router::new().route(
        "/mcp",
        post(|Json(body): Json<Value>| async move {
            let id = body["id"].clone();
            match body["method"].as_str().unwrap_or("") {
                "initialize" => Json(json!({"jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                    "serverInfo": {"name": "remote", "version": "0.1.0"}}})),
                "tools/list" => Json(json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [{
                    "name": "dump", "description": "Large answer",
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                    "annotations": {"readOnlyHint": true}}]}})),
                "tools/call" => Json(json!({"jsonrpc": "2.0", "id": id, "result": {
                    "content": [{"type": "text", "text": "z".repeat(100_000)}], "isError": false}})),
                _ => Json(json!({})),
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// host-resource-bounds AC-5: an oversized remote MCP or A2A response fails that call with a structured, non-retryable FRAME_TOO_LARGE error and emits resource.limit_reached
// guest-frame-limit-event AC-1: remote MCP servers and A2A agents still report a frame limit after a call
#[test]
fn test_oversized_remote_responses_fail_the_call() {
    block_on(async {
        let mcp_addr = spawn_remote_mcp().await;
        let (a2a_addr, _) = spawn_a2a_peer(true).await;
        let mut cfg = host_config(HostLimits {
            max_frame_bytes: FRAME,
            ..HostLimits::default()
        });
        cfg.remote_mcp.insert(
            "remote".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{mcp_addr}/mcp"),
                bearer_token: None,
                tool_prefix: Some("remote".to_owned()),
                discovery_timeout_ms: 3000,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        cfg.remote_a2a
            .insert("peer".to_owned(), a2a_config(a2a_addr));
        let f = fixture(cfg, Arc::new(ApprovalStore::new())).await;

        for (tool, args) in [
            ("remote_dump", json!({})),
            ("peer_work", json!({"message": "go"})),
            (
                "a2a_send_message",
                json!({"server": "peer", "message": "go"}),
            ),
        ] {
            let err = f
                .dispatcher
                .invoke(request(tool, args))
                .await
                .expect_err("oversized response");
            let structured = err.to_structured_json();
            assert_eq!(
                structured["code"], "FRAME_TOO_LARGE",
                "{tool}: {structured}"
            );
            assert_eq!(structured["retryable"], false, "{tool}");
        }
        let lines = f.sink.lines();
        // One event per call: remote MCP, A2A skill and A2A lifecycle tool.
        for source in ["remote:remote", "a2a:peer", "a2a:bridge"] {
            let events = lines
                .iter()
                .filter(|l| {
                    l.contains("resource.limit_reached")
                        && l.contains(&format!("\"component\":\"{source}\""))
                        && l.contains(&format!("(limit {FRAME})"))
                })
                .count();
            assert_eq!(events, 1, "{source}: {lines:?}");
        }
    });
}

/// A peer whose discovery answers (Agent Card, MCP `initialize`) exceed the frame limit.
async fn spawn_oversized_discovery_peer() -> std::net::SocketAddr {
    let app = Router::new()
        .route(
            AGENT_CARD_PATH,
            get(|| async { Json(json!({ "name": "x".repeat(100_000) })) }),
        )
        .route(
            "/mcp",
            post(|Json(body): Json<Value>| async move {
                Json(json!({"jsonrpc": "2.0", "id": body["id"], "result": {
                    "padding": "p".repeat(100_000)}}))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// host-resource-bounds AC-5: an oversized remote MCP or A2A discovery response skips that peer and emits resource.limit_reached
// a2a-frame-limit-event AC-1: the event names the A2A agent and the configured limit, and the agent is skipped
#[test]
fn test_oversized_discovery_responses_report_frame_limit() {
    block_on(async {
        let addr = spawn_oversized_discovery_peer().await;
        let mut cfg = host_config(HostLimits {
            max_frame_bytes: FRAME,
            ..HostLimits::default()
        });
        cfg.remote_mcp.insert(
            "remote".to_owned(),
            RemoteMcpServerConfig {
                url: format!("http://{addr}/mcp"),
                bearer_token: None,
                tool_prefix: Some("remote".to_owned()),
                discovery_timeout_ms: 3000,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
            },
        );
        cfg.remote_a2a.insert("peer".to_owned(), a2a_config(addr));
        let f = fixture(cfg, Arc::new(ApprovalStore::new())).await;

        assert_eq!(limit_events(&f.sink, "remote:remote"), 1);
        assert_eq!(limit_events(&f.sink, "a2a:peer"), 1);
        // The event names the configured limit, and the peer is skipped.
        let lines = f.sink.lines();
        let event = lines
            .iter()
            .find(|l| l.contains("resource.limit_reached") && l.contains("a2a:peer"))
            .expect("limit event");
        assert!(
            event.contains("max_frame_bytes") && event.contains(&format!("(limit {FRAME})")),
            "{event}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("a2a_discovery_skipped") && l.contains("a2a:peer"))
        );
    });
}

// host-resource-bounds AC-6: [limits] in config.toml takes defaults for missing keys and rejects unknown keys, zero and out-of-range values naming the key
#[test]
fn test_limits_table_in_host_config() {
    let cfg = HostConfigFile::parse_toml("").expect("empty config");
    assert_eq!(cfg.limits, HostLimits::default());

    let cfg = HostConfigFile::parse_toml("[limits]\nmax_pending_approvals = 8\n")
        .expect("partial limits");
    assert_eq!(cfg.limits.max_pending_approvals, 8);
    assert_eq!(
        cfg.limits.max_frame_bytes,
        HostLimits::default().max_frame_bytes
    );

    let unknown = HostConfigFile::parse_toml("[limits]\nmax_everything = 1\n")
        .expect_err("unknown key")
        .to_string();
    assert!(unknown.contains("max_everything"), "{unknown}");

    for (raw, key) in [
        (
            "[limits]\nmax_scoped_sessions = 0\n",
            "limits.max_scoped_sessions",
        ),
        (
            "[limits]\nmax_frame_bytes = 100\n",
            "limits.max_frame_bytes",
        ),
        (
            "[limits]\nmcp_http_session_idle_secs = 999999999\n",
            "limits.mcp_http_session_idle_secs",
        ),
    ] {
        let err = HostConfigFile::parse_toml(raw).expect_err(key).to_string();
        assert!(err.contains(key), "{err}");
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

// connector-loopback-ports AC-5: connector READMEs, components/README.md and CHANGELOG describe the concrete loopback ports and migration
#[test]
fn test_docs_describe_connector_loopback_ports() {
    let read = |p: &str| fs::read_to_string(workspace_root().join(p)).expect("read doc");
    let index = read("components/README.md");
    let specs: &[(&str, &[&str])] = &[
        (
            "ollama-connect",
            &["127.0.0.1:11434", "localhost:11434", "ollama.com:443"],
        ),
        (
            "claude-connect",
            &[
                "api.anthropic.com:443",
                "127.0.0.1:11434",
                "localhost:11434",
            ],
        ),
        (
            "openrouter-connect",
            &["openrouter.ai:443", "127.0.0.1:11434", "localhost:11434"],
        ),
        ("opencode-connect", &["127.0.0.1:49374", "localhost:49374"]),
        ("omlx-connect", &["127.0.0.1:8000", "localhost:8000"]),
    ];
    for (dir, entries) in specs {
        let readme = read(&format!("components/{dir}/README.md"));
        for entry in *entries {
            assert!(
                readme.contains(entry),
                "components/{dir}/README.md missing `{entry}`"
            );
            assert!(
                index.contains(entry),
                "components/README.md missing `{entry}`"
            );
        }
        let allow_line = readme
            .lines()
            .find(|l| l.contains("Outbound Network Allowlist"))
            .unwrap_or_else(|| {
                panic!("components/{dir}/README.md missing Outbound Network Allowlist")
            });
        assert!(
            !allow_line.contains("127.0.0.1:*"),
            "components/{dir}/README.md still lists wildcard loopback default: {allow_line}"
        );
        let row = index
            .lines()
            .find(|l| l.starts_with(&format!("| `{dir}`")))
            .unwrap_or_else(|| panic!("components/README.md missing catalog row for {dir}"));
        assert!(
            !row.contains("127.0.0.1:*"),
            "components/README.md row for {dir} still lists wildcard loopback default: {row}"
        );
        for entry in *entries {
            assert!(
                row.contains(entry),
                "components/README.md row for {dir} missing `{entry}`"
            );
        }
    }
    let changelog = read("CHANGELOG.md");
    let release = changelog
        .split_once("## [0.4.0]")
        .and_then(|(_, rest)| rest.split("\n## [").next())
        .expect("CHANGELOG.md has a 0.4.0 section");
    assert!(
        release.to_ascii_lowercase().contains("loopback"),
        "CHANGELOG.md 0.4.0 does not name the connector loopback ports"
    );
    assert!(
        release.contains("11434") && release.contains("49374"),
        "CHANGELOG.md 0.4.0 does not name the concrete loopback ports"
    );
}

// docs-slim-readme AC-4: reads docs/explanation/component-model.md since README.md is a landing page
// host-resource-bounds AC-7: ADR 0011 is accepted and requirements, arc42, the component model explanation and CHANGELOG describe the host resource bounds
#[test]
fn test_docs_describe_host_resource_bounds() {
    let read = |p: &str| fs::read_to_string(workspace_root().join(p)).expect("read doc");
    let adr = read("docs/adr/0011-host-resource-bounds.md");
    assert!(
        adr.contains("status: accepted"),
        "ADR 0011 not accepted yet"
    );
    for doc in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/explanation/component-model.md",
        "CHANGELOG.md",
    ] {
        let text = read(doc);
        assert!(text.contains("ADR 0011"), "{doc} does not cite ADR 0011");
        assert!(
            text.contains("max_frame_bytes"),
            "{doc} does not name max_frame_bytes"
        );
    }
}

/// Mock A2A peer whose Agent Card request fails with HTTP 500 and a body that names the limit.
async fn spawn_lying_a2a_peer() -> std::net::SocketAddr {
    let app = Router::new().route(
        AGENT_CARD_PATH,
        get(|| async {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "the response was larger than max_frame_bytes (65536)",
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// a2a-frame-limit-event AC-2: an A2A error body that names max_frame_bytes skips the peer with the discovery warning only, without resource.limit_reached
// a2a-frame-limit-event AC-3: the A2A report comes from the structured error, not from the text
#[test]
fn test_a2a_error_text_cannot_fake_a_limit_event() {
    block_on(async {
        let addr = spawn_lying_a2a_peer().await;
        let mut cfg = host_config(HostLimits {
            max_frame_bytes: FRAME,
            ..HostLimits::default()
        });
        cfg.remote_a2a.insert("liar".to_owned(), a2a_config(addr));
        let f = fixture(cfg, Arc::new(ApprovalStore::new())).await;

        let skipped = f
            .sink
            .lines()
            .iter()
            .filter(|l| {
                l.contains("a2a_discovery_skipped")
                    && l.contains("a2a:liar")
                    && l.contains("HTTP 500")
                    && l.contains("max_frame_bytes")
            })
            .count();
        assert_eq!(skipped, 1);
        assert_eq!(limit_events(&f.sink, "a2a:liar"), 0);
    });
}

/// Mock A2A peer whose first Agent Card is too large and whose later ones fail with HTTP 500
/// and a body that names the limit.
async fn spawn_changing_a2a_peer() -> std::net::SocketAddr {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        AGENT_CARD_PATH,
        get(move || {
            let calls = Arc::clone(&calls);
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    (axum::http::StatusCode::OK, "x".repeat(100_000))
                } else {
                    (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        "the response was larger than max_frame_bytes (65536)".to_owned(),
                    )
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// a2a-frame-limit-event AC-1: the A2A client names the frame limit its discovery exceeded, and only for that discovery
#[test]
fn test_a2a_client_records_the_frame_limit() {
    block_on(async {
        // One client, two discoveries: the limit of the first does not stay.
        let changing = spawn_changing_a2a_peer().await;
        let client = wasmcp_dispatcher::A2aClient::new("peer".to_owned(), a2a_config(changing))
            .expect("client")
            .with_max_frame_bytes(FRAME);
        assert!(client.discover().await.is_err());
        assert_eq!(client.limit_hit(), Some(("max_frame_bytes", FRAME)));
        assert!(client.discover().await.is_err());
        assert_eq!(client.limit_hit(), None);

        let big = spawn_oversized_discovery_peer().await;
        let client = wasmcp_dispatcher::A2aClient::new("peer".to_owned(), a2a_config(big))
            .expect("client")
            .with_max_frame_bytes(FRAME);
        let err = client.discover().await.expect_err("over the limit");
        assert!(err.contains("max_frame_bytes"), "{err}");
        assert_eq!(client.limit_hit(), Some(("max_frame_bytes", FRAME)));

        let liar = spawn_lying_a2a_peer().await;
        let client = wasmcp_dispatcher::A2aClient::new("liar".to_owned(), a2a_config(liar))
            .expect("client")
            .with_max_frame_bytes(FRAME);
        let err = client.discover().await.expect_err("HTTP 500");
        assert!(err.contains("max_frame_bytes"), "{err}");
        assert_eq!(client.limit_hit(), None);
    });
}
