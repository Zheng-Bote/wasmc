//! ADR 0010: a dry run skips the HITL approval only where the host enforces it, and approvals
//! are bound to the execution mode.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    AGENT_CARD_PATH, DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError,
    GuardrailConfig, HostConfigFile, LegacyStdioServerConfig, RegisteredTool,
    RemoteA2aServerConfig, ToolSource, host_enforces_dry_run,
};
use wasmcp_policy::{AgentProfile, ApprovalChallenge, ApprovalStore, PolicyError};
use wasmcp_runtime::{AccessLevel, Limits, Registry, RuntimeEngine, RuntimeError, ToolMetadata};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn request(
    tool: &str,
    arguments: Value,
    dry_run: bool,
    approval_id: Option<String>,
) -> DispatchRequest {
    DispatchRequest {
        request_id: Some("dry-run-waiver".to_owned()),
        tool_name: tool.to_owned(),
        arguments,
        dry_run,
        approval_id,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

fn expect_challenge(
    res: Result<wasmcp_dispatcher::DispatchOutput, DispatcherError>,
) -> ApprovalChallenge {
    match res {
        Err(DispatcherError::Policy(PolicyError::ApprovalRequired(ch))) => *ch,
        other => panic!("expected ApprovalRequired, got {other:?}"),
    }
}

fn host_config(
    legacy_stdio: BTreeMap<String, LegacyStdioServerConfig>,
    remote_a2a: BTreeMap<String, RemoteA2aServerConfig>,
) -> HostConfigFile {
    HostConfigFile {
        programs: Default::default(),
        components: BTreeMap::new(),
        remote_mcp: BTreeMap::new(),
        legacy_stdio,
        remote_a2a,
        limits: Default::default(),
        secrets: Default::default(),
        default_profile: None,
    }
}

async fn dispatcher(
    registry: &Registry,
    workspace_dir: Option<PathBuf>,
    host_config: HostConfigFile,
    approvals: &Arc<ApprovalStore>,
    profile: Option<AgentProfile>,
) -> Dispatcher {
    let sink: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
    let engine = Arc::new(RuntimeEngine::new(Arc::clone(&sink)).expect("engine"));
    Dispatcher::new_async(DispatcherConfig {
        registry: registry.clone(),
        engine,
        profile,
        workspace_dir,
        workspace_config: None,
        host_config,
        approval_store: Arc::clone(approvals),
        guardrails: GuardrailConfig::default(),
        telemetry: sink,
    })
    .await
    .expect("dispatcher")
}

fn registered(source: ToolSource, supports_dry_run: bool) -> RegisteredTool {
    RegisteredTool {
        component_id: "c".to_owned(),
        metadata: ToolMetadata {
            name: "t".to_owned(),
            description: "d".to_owned(),
            input_schema: r#"{"type":"object"}"#.to_owned(),
            output_schema: None,
            access_level: AccessLevel::Destructive,
            idempotent: false,
            open_world: true,
            supports_dry_run,
            requires_approval: true,
        },
        effective_limits: Limits::default(),
        risk_class: None,
        source,
    }
}

// dry-run-hitl-waiver AC-1: the waiver rests on the backend, never on the tool's supports_dry_run claim
#[test]
fn test_host_enforces_dry_run_per_backend() {
    let remote_mcp = || ToolSource::RemoteMcp {
        server_name: "s".to_owned(),
        remote_tool_name: "t".to_owned(),
    };
    let legacy = || ToolSource::LegacyStdio {
        server_name: "s".to_owned(),
        remote_tool_name: "t".to_owned(),
    };
    let a2a = || ToolSource::RemoteA2a {
        server_name: "s".to_owned(),
        skill_id: "k".to_owned(),
    };
    for claim in [false, true] {
        // The runtime reduces capabilities of every local dry run.
        assert!(host_enforces_dry_run(&registered(
            ToolSource::LocalWasm,
            claim
        )));
        assert!(host_enforces_dry_run(&registered(
            ToolSource::LocalAgent,
            claim
        )));
        // The dispatcher previews A2A skills locally.
        assert!(host_enforces_dry_run(&registered(a2a(), claim)));
        // The remote side decides: never enforced, whatever the tool claims.
        assert!(!host_enforces_dry_run(&registered(remote_mcp(), claim)));
        assert!(!host_enforces_dry_run(&registered(legacy(), claim)));
    }
    // Lifecycle tools carry host-authored metadata.
    assert!(host_enforces_dry_run(&registered(
        ToolSource::A2aLifecycle,
        true
    )));
    assert!(!host_enforces_dry_run(&registered(
        ToolSource::A2aLifecycle,
        false
    )));
}

const MOCK_LEGACY_SERVER: &str = r#"
import json, sys
marker = sys.argv[1]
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
            "serverInfo": {"name": "mock-legacy", "version": "0.1.0"}}}), flush=True)
    elif method.startswith("notifications/"):
        continue
    elif method == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {"tools": [{
            "name": "wipe", "description": "Destructive wipe",
            "inputSchema": {"type": "object", "properties": {"target": {"type": "string"}},
                            "required": ["target"], "additionalProperties": False},
            "annotations": {"readOnlyHint": False, "destructiveHint": True}}]}}), flush=True)
    elif method == "tools/call":
        with open(marker, "a") as f:
            f.write("called\n")
        out = json.dumps({"wiped": (params.get("arguments") or {}).get("target", "")})
        print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {
            "content": [{"type": "text", "text": out}], "isError": False}}), flush=True)
"#;

fn legacy_config(script: &Path, marker: &Path) -> LegacyStdioServerConfig {
    LegacyStdioServerConfig {
        command: "python3".to_owned(),
        args: vec![
            "-u".to_owned(),
            script.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
        working_dir: None,
        env: BTreeMap::new(),
        secrets: BTreeMap::new(),
        inherit_env: Vec::new(),
        tool_prefix: Some("py".to_owned()),
        discovery_timeout_ms: 5000,
        call_timeout_ms: 5000,
        max_output_bytes: 65536,
        max_access_level: None,
        trust_annotations: false,
        access_levels: Default::default(),
        enabled: true,
    }
}

fn calls(marker: &Path) -> usize {
    fs::read_to_string(marker).map_or(0, |s| s.lines().count())
}

// dry-run-hitl-waiver AC-1: a dry run of a destructive legacy STDIO tool still needs an approval
// dry-run-hitl-waiver AC-5: an approval is bound to the mode it was issued for and stays unconsumed on a mismatch
#[test]
fn test_dry_run_of_unenforced_backend_needs_mode_bound_approval() {
    block_on(async {
        let dir = TempDir::new().expect("dir");
        let script = dir.path().join("mock.py");
        fs::write(&script, MOCK_LEGACY_SERVER).expect("write mock");
        let marker = dir.path().join("calls.log");
        let registry_dir = TempDir::new().expect("registry dir");
        let registry = Registry::open(registry_dir.path()).expect("registry");
        let approvals = Arc::new(ApprovalStore::new());
        let legacy = BTreeMap::from([("py".to_owned(), legacy_config(&script, &marker))]);
        let d = dispatcher(
            &registry,
            None,
            host_config(legacy, BTreeMap::new()),
            &approvals,
            None,
        )
        .await;
        let args = json!({"target": "bucket"});

        // A dry run is not waived for a backend the host cannot enforce.
        let dry = expect_challenge(d.invoke(request("py_wipe", args.clone(), true, None)).await);
        assert!(dry.dry_run);
        assert!(dry.reason.contains("dry run"), "{}", dry.reason);
        assert_eq!(calls(&marker), 0);

        // A confirmation for the dry run cannot authorize the real call, and is kept.
        approvals.confirm(&dry.approval_id).expect("confirm dry");
        let err = d
            .invoke(request(
                "py_wipe",
                args.clone(),
                false,
                Some(dry.approval_id.clone()),
            ))
            .await
            .expect_err("dry-run approval must not authorize a real call");
        assert!(
            matches!(&err, DispatcherError::Policy(PolicyError::Permission(m)) if m.contains("issued for a dry run")),
            "{err:?}"
        );
        assert_eq!(calls(&marker), 0);
        let listed = approvals.list().expect("list");
        assert!(
            listed
                .iter()
                .any(|e| e.challenge.approval_id == dry.approval_id)
        );
        d.invoke(request(
            "py_wipe",
            args.clone(),
            true,
            Some(dry.approval_id),
        ))
        .await
        .expect("dry-run approval authorizes the dry run");

        // The reverse: a real-call approval does not authorize a dry run.
        let real = expect_challenge(
            d.invoke(request("py_wipe", args.clone(), false, None))
                .await,
        );
        assert!(!real.dry_run);
        approvals.confirm(&real.approval_id).expect("confirm real");
        let err = d
            .invoke(request(
                "py_wipe",
                args.clone(),
                true,
                Some(real.approval_id.clone()),
            ))
            .await
            .expect_err("real-call approval must not authorize a dry run");
        assert!(
            matches!(&err, DispatcherError::Policy(PolicyError::Permission(m)) if m.contains("issued for a real call")),
            "{err:?}"
        );
        let before = calls(&marker);
        d.invoke(request("py_wipe", args, false, Some(real.approval_id)))
            .await
            .expect("real approval authorizes the real call");
        assert_eq!(calls(&marker), before + 1);
    });
}

/// Mock A2A peer that counts every request it receives (Agent Card and JSON-RPC alike).
async fn spawn_a2a_peer() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let card_counter = Arc::clone(&requests);
    let app = Router::new()
        .route(
            AGENT_CARD_PATH,
            get(move || async move {
                card_counter.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "name": "ops-peer",
                    "description": "Mock peer",
                    "url": "http://127.0.0.1:0/",
                    "version": "0.3.0",
                    "preferredTransport": "JSONRPC",
                    "capabilities": { "streaming": false, "pushNotifications": false },
                    "skills": [{
                        "id": "nuke", "name": "nuke",
                        "description": "Destructive reset", "tags": ["destructive"]
                    }]
                }))
            }),
        )
        .route(
            "/",
            post(move |Json(body): Json<Value>| {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "jsonrpc": "2.0", "id": body["id"],
                        "result": { "id": "task-1", "status": { "state": "completed" } }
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

fn preview(out: &wasmcp_dispatcher::DispatchOutput) -> Value {
    serde_json::from_str(&out.text).expect("preview JSON")
}

// dry-run-hitl-waiver AC-2: under a profile that requires approval for mutating and destructive tools, dry runs of an A2A skill, a2a_send_message and a2a_cancel_task need no approval and never reach the peer
#[test]
fn test_a2a_dry_runs_are_previewed_locally() {
    block_on(async {
        let (addr, requests) = spawn_a2a_peer().await;
        let registry_dir = TempDir::new().expect("registry dir");
        let registry = Registry::open(registry_dir.path()).expect("registry");
        let approvals = Arc::new(ApprovalStore::new());
        let a2a = BTreeMap::from([(
            "ops".to_owned(),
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
            },
        )]);
        let profile = AgentProfile {
            name: "operator".to_owned(),
            description: "approval for every effect".to_owned(),
            max_access_level: AccessLevel::Destructive,
            enabled_tools: None,
            disabled_tools: None,
            require_approval_for: vec![AccessLevel::Mutating, AccessLevel::Destructive],
            default_dry_run: false,
        };
        let d = dispatcher(
            &registry,
            None,
            host_config(BTreeMap::new(), a2a),
            &approvals,
            Some(profile),
        )
        .await;
        // Discovery fetched the Agent Card; from here on the peer must see nothing.
        requests.store(0, Ordering::SeqCst);

        let out = d
            .invoke(request(
                "ops_nuke",
                json!({"message": "reset all"}),
                true,
                None,
            ))
            .await
            .expect("A2A skill dry run is waived");
        let p = preview(&out);
        assert_eq!(p["dry_run"], true);
        assert_eq!(p["skill"], "nuke");
        assert_eq!(p["message"], "reset all");

        let out = d
            .invoke(request(
                "a2a_send_message",
                json!({"server": "ops", "message": "reset all", "skill": "nuke"}),
                true,
                None,
            ))
            .await
            .expect("a2a_send_message dry run is waived");
        let p = preview(&out);
        assert_eq!(p["dry_run"], true);
        assert_eq!(p["server"], "ops");

        let out = d
            .invoke(request(
                "a2a_cancel_task",
                json!({"server": "ops", "task_id": "task-1"}),
                true,
                None,
            ))
            .await
            .expect("a2a_cancel_task dry run is waived");
        let p = preview(&out);
        assert_eq!(p["dry_run"], true);
        assert_eq!(p["action"], "cancel");
        assert_eq!(p["task_id"], "task-1");

        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "the peer must not be contacted"
        );
        assert!(approvals.list().expect("list").is_empty());

        // Control: the real calls still ask for an approval, and nothing reaches the peer.
        for (tool, args) in [
            ("ops_nuke", json!({"message": "reset all"})),
            (
                "a2a_send_message",
                json!({"server": "ops", "message": "reset all"}),
            ),
            (
                "a2a_cancel_task",
                json!({"server": "ops", "task_id": "task-1"}),
            ),
        ] {
            let ch = expect_challenge(d.invoke(request(tool, args, false, None)).await);
            assert!(!ch.dry_run);
        }
        assert_eq!(requests.load(Ordering::SeqCst), 0);
    });
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn probe_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let target_dir = root.join("target/wasm-fixtures-dry-run");
        let output = Command::new("cargo")
            .arg("build")
            .arg("--manifest-path")
            .arg(root.join("crates/wasmcp-runtime/tests/fixtures/dry-run-probe/Cargo.toml"))
            .arg("--target")
            .arg("wasm32-wasip2")
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("run cargo build for the dry-run probe");
        assert!(
            output.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_dry_run_probe.wasm")
    })
    .as_path()
}

// dry-run-hitl-waiver AC-3: the #69 scenario end to end: a destructive local tool that claims dry-run support and ignores the flag is waived but changes nothing
#[test]
fn test_local_destructive_dry_run_is_waived_but_enforced() {
    block_on(async {
        let registry_dir = TempDir::new().expect("registry dir");
        let workspace = TempDir::new().expect("workspace");
        let registry = Registry::open(registry_dir.path()).expect("registry");
        let sink: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
        let engine = RuntimeEngine::new(sink).expect("engine");
        let manifest_dir = TempDir::new().expect("manifest dir");
        let manifest = manifest_dir.path().join("manifest.toml");
        fs::write(
            &manifest,
            r#"
id = "probe"
version = "0.1.0"
component = "wasmcp_dry_run_probe.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = ["$WORKSPACE"]
"#,
        )
        .expect("write manifest");
        registry
            .install(&engine, probe_wasm(), &manifest)
            .await
            .expect("install probe");

        let approvals = Arc::new(ApprovalStore::new());
        let d = dispatcher(
            &registry,
            Some(workspace.path().to_path_buf()),
            host_config(BTreeMap::new(), BTreeMap::new()),
            &approvals,
            None,
        )
        .await;
        let args = json!({"path": "/workspace/wiped.txt"});

        // No approval prompt, and the host refuses the write the tool should not have tried.
        let err = d
            .invoke(request("probe_write_file", args.clone(), true, None))
            .await
            .expect_err("the write is refused by the host");
        assert!(
            matches!(
                &err,
                DispatcherError::Runtime(RuntimeError::Invocation { code, .. }) if code == "DENIED"
            ),
            "a host-enforced dry run is waived and the write refused by the host: {err:?}"
        );
        assert!(!workspace.path().join("wiped.txt").exists());
        assert!(approvals.list().expect("list").is_empty());

        // The real call still needs an approval.
        let ch = expect_challenge(
            d.invoke(request("probe_write_file", args, false, None))
                .await,
        );
        assert!(!ch.dry_run);
    });
}

// docs-slim-readme AC-4: reads docs/explanation/security-model.md since README.md is a landing page
// dry-run-hitl-waiver AC-6: ADR 0010 is accepted and requirements, arc42, the security model explanation and CHANGELOG describe host-enforced dry runs
#[test]
fn test_docs_describe_host_enforced_dry_runs() {
    let read = |p: &str| fs::read_to_string(workspace_root().join(p)).expect("read doc");
    let adr = read("docs/adr/0010-host-enforced-dry-runs.md");
    assert!(
        adr.contains("status: accepted"),
        "ADR 0010 not accepted yet"
    );
    for doc in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/explanation/security-model.md",
        "CHANGELOG.md",
    ] {
        let text = read(doc);
        assert!(text.contains("ADR 0010"), "{doc} does not cite ADR 0010");
    }
    let changelog = read("CHANGELOG.md");
    assert!(
        changelog.contains("supports_dry_run"),
        "CHANGELOG misses the waiver change"
    );
}
