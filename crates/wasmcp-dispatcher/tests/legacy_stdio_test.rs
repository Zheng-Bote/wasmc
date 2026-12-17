use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig,
    HostConfigFile, LegacyStdioServerConfig, ToolSource,
};
use wasmcp_policy::{
    ApprovalStore, CircuitBreakerConfig, CircuitState, PolicyError, WorkspaceConfig,
};
use wasmcp_runtime::{AccessLevel, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, EventType};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

const MOCK_PYTHON_MCP_SERVER: &str = r#"
import json, os, sys, time

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method", "")
    req_id = req.get("id")
    params = req.get("params") or {}

    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-py-legacy", "version": "0.1.0"},
            },
        }
        print(json.dumps(resp), flush=True)
    elif method.startswith("notifications/"):
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "echo",
                        "description": "Echo text from legacy Python server",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                            "required": ["text"],
                            "additionalProperties": False,
                        },
                        "annotations": {
                            "readOnlyHint": True,
                            "destructiveHint": False,
                            "idempotentHint": True,
                            "openWorldHint": False,
                        },
                    },
                    {
                        "name": "wipe",
                        "description": "Destructive wipe tool",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"target": {"type": "string"}},
                            "required": ["target"],
                            "additionalProperties": False,
                        },
                        "annotations": {
                            "readOnlyHint": False,
                            "destructiveHint": True,
                            "idempotentHint": False,
                            "openWorldHint": True,
                        },
                    },
                    {
                        "name": "crash",
                        "description": "Simulates sudden subprocess crash mid-call",
                        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                        "annotations": {"readOnlyHint": True},
                    },
                    {
                        "name": "slow",
                        "description": "Sleeps longer than call timeout",
                        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                        "annotations": {"readOnlyHint": True},
                    },
                ]
            },
        }
        print(json.dumps(resp), flush=True)
    elif method == "tools/call":
        name = params.get("name", "")
        args = params.get("arguments") or {}
        if name == "echo":
            secret = os.environ.get("BRIDGE_SECRET", "")
            sys.stderr.write(f"legacy debug stderr with secret={secret}\n")
            sys.stderr.flush()
            out = json.dumps({"echoed": args.get("text", ""), "env_tag": os.environ.get("TAG", "")})
            print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": out}], "isError": False}}), flush=True)
        elif name == "wipe":
            out = json.dumps({"wiped": args.get("target", "")})
            print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": out}], "isError": False}}), flush=True)
        elif name == "crash":
            sys.stderr.write("fatal python crash!\n")
            sys.stderr.flush()
            sys.exit(42)
        elif name == "slow":
            time.sleep(5)
            print(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": "done"}], "isError": False}}), flush=True)
"#;

fn write_mock_script(dir: &TempDir) -> PathBuf {
    let script_path = dir.path().join("mock_mcp.py");
    fs::write(&script_path, MOCK_PYTHON_MCP_SERVER).expect("write mock python server");
    script_path
}

fn py_bridge_config(
    script: &std::path::Path,
    prefix: &str,
    secret: Option<&str>,
    max_output_bytes: usize,
    call_timeout_ms: u64,
) -> LegacyStdioServerConfig {
    let mut secrets = BTreeMap::new();
    if let Some(s) = secret {
        secrets.insert("BRIDGE_SECRET".to_owned(), s.into());
    }
    let mut env = BTreeMap::new();
    env.insert("TAG".to_owned(), "wrapped".to_owned());
    LegacyStdioServerConfig {
        command: "python3".to_owned(),
        args: vec!["-u".to_owned(), script.to_string_lossy().into_owned()],
        working_dir: None,
        env,
        secrets,
        inherit_env: Vec::new(),
        tool_prefix: Some(prefix.to_owned()),
        discovery_timeout_ms: 5000,
        call_timeout_ms,
        max_output_bytes,
        max_access_level: None,
        trust_annotations: false,
        access_levels: Default::default(),
        enabled: true,
    }
}

// v02-legacy-stdio-bridge AC-1: HostConfigFile parses/validates [legacy_stdio.<name>], redacts secrets in Debug, and .wasmcp.toml cannot declare legacy commands
#[test]
fn test_legacy_stdio_config_validation_and_secret_redaction() {
    let valid = r#"
[legacy_stdio.py_helper]
command = "python3"
args = ["-u", "/tmp/server.py"]
tool_prefix = "py"
discovery_timeout_ms = 3000
call_timeout_ms = 10000
max_output_bytes = 32768
max_access_level = "destructive"

[legacy_stdio.py_helper.env]
LOG_LEVEL = "warn"

[legacy_stdio.py_helper.secrets]
API_SECRET = "sk-legacy-top-secret-777"
"#;
    let parsed = HostConfigFile::parse_toml(valid).expect("valid legacy_stdio config");
    let cfg = parsed.legacy_stdio.get("py_helper").expect("entry exists");
    assert_eq!(cfg.command, "python3");
    assert_eq!(cfg.tool_prefix.as_deref(), Some("py"));
    assert_eq!(cfg.max_access_level, Some(AccessLevel::Destructive));

    // Debug output must never leak secret values.
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("sk-legacy-top-secret-777"));
    assert!(dbg.contains("[REDACTED]"));

    // Reject empty command and zero timeouts.
    let empty_cmd = r#"
[legacy_stdio.bad]
command = "   "
"#;
    assert!(HostConfigFile::parse_toml(empty_cmd).is_err());

    let zero_timeout = r#"
[legacy_stdio.bad]
command = "python3"
discovery_timeout_ms = 0
"#;
    assert!(HostConfigFile::parse_toml(zero_timeout).is_err());

    // Project-local WorkspaceConfig (`.wasmcp.toml`) has no `legacy_stdio` capability surface.
    let ws = WorkspaceConfig::parse_toml("default_profile = \"analyzer\"\n").expect("ws ok");
    assert_eq!(ws.default_profile.as_deref(), Some("analyzer"));
}

// v02-legacy-stdio-bridge AC-2: Dispatcher::new_async discovers legacy STDIO tools and skips broken/timed-out commands with WARN telemetry
#[test]
fn test_legacy_stdio_discovery_and_timeout_resilience() {
    block_on(async {
        let script_dir = TempDir::new().expect("script dir");
        let script = write_mock_script(&script_dir);

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut legacy_stdio = BTreeMap::new();
        legacy_stdio.insert(
            "py".to_owned(),
            LegacyStdioServerConfig {
                trust_annotations: true,
                ..py_bridge_config(&script, "py", None, 4096, 5000)
            },
        );
        // Non-existent binary -> skipped gracefully.
        legacy_stdio.insert(
            "missing".to_owned(),
            LegacyStdioServerConfig {
                command: "/nonexistent/wasmcp-missing-binary-xyz".to_owned(),
                args: Vec::new(),
                working_dir: None,
                env: BTreeMap::new(),
                secrets: BTreeMap::new(),
                inherit_env: Vec::new(),
                tool_prefix: Some("missing".to_owned()),
                discovery_timeout_ms: 500,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
                enabled: true,
            },
        );
        // Hanging server that never answers initialize -> skipped on discovery timeout.
        legacy_stdio.insert(
            "hanging".to_owned(),
            LegacyStdioServerConfig {
                command: "python3".to_owned(),
                args: vec![
                    "-u".to_owned(),
                    "-c".to_owned(),
                    "import time; time.sleep(5)".to_owned(),
                ],
                working_dir: None,
                env: BTreeMap::new(),
                secrets: BTreeMap::new(),
                inherit_env: Vec::new(),
                tool_prefix: Some("hang".to_owned()),
                discovery_timeout_ms: 200,
                call_timeout_ms: 5000,
                max_output_bytes: 1024,
                max_access_level: None,
                trust_annotations: false,
                access_levels: Default::default(),
                enabled: true,
            },
        );

        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio,
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("startup succeeds despite broken/hanging legacy bridges");

        let tools = dispatcher.list_tools();
        assert_eq!(tools.len(), 4);
        assert!(tools.iter().any(|t| {
            t.metadata.name == "py_echo"
                && t.metadata.access_level == AccessLevel::ReadOnly
                && matches!(t.source, ToolSource::LegacyStdio { ref server_name, .. } if server_name == "py")
                && t.risk_class == Some(wasmcp_runtime::RiskClass::L4)
        }));
        assert!(tools.iter().any(|t| {
            t.metadata.name == "py_wipe" && t.metadata.access_level == AccessLevel::Destructive
        }));

        let skipped: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| {
                e.event_type == EventType::ErrorOccurred && e.status == "legacy_discovery_skipped"
            })
            .collect();
        assert_eq!(skipped.len(), 2);
    });
}

// v02-legacy-stdio-bridge AC-3: Wrapped legacy STDIO tools enforce Kill Switch, Schema Validation, Shadow Mode, HITL, and max_output_bytes truncation
#[test]
fn test_legacy_stdio_full_guardrail_pipeline() {
    block_on(async {
        let script_dir = TempDir::new().expect("script dir");
        let script = write_mock_script(&script_dir);

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut legacy_stdio = BTreeMap::new();
        legacy_stdio.insert(
            "py".to_owned(),
            py_bridge_config(&script, "py", None, 28, 5000),
        );

        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: legacy_stdio.clone(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("dispatcher");

        // 1. Zombie parameter rejected before reaching Python process.
        let z_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("l1".to_owned()),
                tool_name: "py_echo".to_owned(),
                arguments: json!({"text": "ok", "zombie": true}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("zombie param rejected");
        assert_eq!(z_err.category(), "ValidationError");

        // 2. Valid call succeeds and enforces max_output_bytes = 28 truncation.
        let out = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("l2".to_owned()),
                tool_name: "py_echo".to_owned(),
                arguments: json!({"text": "hello-from-python-legacy-mcp-server"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("py_echo succeeds");
        assert!(out.truncated);
        assert!(out.original_bytes > 28);

        // 3. Destructive legacy tool requires HITL approval, then executes once confirmed.
        let hitl = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("l3".to_owned()),
                tool_name: "py_wipe".to_owned(),
                arguments: json!({"target": "tmp-bucket"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("destructive legacy tool requires HITL");
        let approval_id = match hitl {
            DispatcherError::Policy(PolicyError::ApprovalRequired(ch)) => ch.approval_id,
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        approvals.confirm(&approval_id).expect("confirm");
        let wiped = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("l4".to_owned()),
                tool_name: "py_wipe".to_owned(),
                arguments: json!({"target": "tmp-bucket"}),
                dry_run: false,
                approval_id: Some(approval_id),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("approved legacy destructive call succeeds");
        assert!(wiped.text.contains("tmp-bucket"));

        // 4. Kill switch blocks destructive legacy tool immediately.
        dispatcher.set_read_only_mode(true);
        let ks_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("l5".to_owned()),
                tool_name: "py_wipe".to_owned(),
                arguments: json!({"target": "blocked"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("kill switch blocks destructive legacy tool");
        assert_eq!(ks_err.category(), "PermissionError");

        // 5. Shadow mode records destructive legacy tool without invoking subprocess.
        let shadow_disp = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio,
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                shadow_mode: true,
                ..GuardrailConfig::default()
            },
            telemetry: sink,
        })
        .await
        .expect("shadow dispatcher");
        let shadow_out = shadow_disp
            .invoke(DispatchRequest {
                request_id: Some("l6".to_owned()),
                tool_name: "py_wipe".to_owned(),
                arguments: json!({"target": "shadowed"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadow returns no-op");
        assert_eq!(
            shadow_out.structured_content.expect("structured")["shadowed"],
            true
        );
        assert_eq!(shadow_disp.shadow_recorder().len(), 1);
    });
}

// v02-legacy-stdio-bridge AC-4: Child stderr output is asynchronously drained and scrubbed through Redactor into structured guest.log telemetry
// connector-loopback-ports AC-4: legacy STDIO stderr telemetry is awaited with a 5 s deadline instead of a fixed sleep
#[test]
fn test_legacy_stdio_stderr_redacted_telemetry() {
    block_on(async {
        let script_dir = TempDir::new().expect("script dir");
        let script = write_mock_script(&script_dir);

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let secret = "legacy-secret-value-88888";
        let mut legacy_stdio = BTreeMap::new();
        legacy_stdio.insert(
            "py".to_owned(),
            py_bridge_config(&script, "py", Some(secret), 4096, 5000),
        );

        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio,
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await
        .expect("dispatcher");

        let out = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("s1".to_owned()),
                tool_name: "py_echo".to_owned(),
                arguments: json!({"text": "ping"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("echo ok");
        assert!(out.text.contains("wrapped"));

        // Wait for the background stderr task to emit the redacted telemetry event.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let stderr_events: Vec<_> = loop {
            let events: Vec<_> = sink
                .events()
                .into_iter()
                .filter(|e| {
                    e.event_type == EventType::GuestLog && e.status == "legacy_stdio_stderr"
                })
                .collect();
            if !events.is_empty() || tokio::time::Instant::now() >= deadline {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(
            !stderr_events.is_empty(),
            "expected structured guest.log telemetry from child stderr"
        );
        for ev in &stderr_events {
            let msg = ev.message.as_deref().unwrap_or("");
            assert!(
                !msg.contains(secret),
                "registered bridge secret leaked into stderr telemetry: {msg}"
            );
            assert!(msg.contains("[REDACTED]"));
        }
    });
}

// v02-legacy-stdio-bridge AC-5: Mid-call child crash and timeout are contained as retryable errors and trip the per-tool Circuit Breaker
#[test]
fn test_legacy_stdio_crash_containment_and_circuit_breaker() {
    block_on(async {
        let script_dir = TempDir::new().expect("script dir");
        let script = write_mock_script(&script_dir);

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let mut legacy_stdio = BTreeMap::new();
        legacy_stdio.insert(
            "py_slow_srv".to_owned(),
            py_bridge_config(&script, "slowsrv", None, 4096, 200),
        );
        legacy_stdio.insert(
            "py_crash_srv".to_owned(),
            py_bridge_config(&script, "crashsrv", None, 4096, 3000),
        );

        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::new(),
                remote_mcp: BTreeMap::new(),
                legacy_stdio,
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig {
                circuit_breaker: Some(CircuitBreakerConfig {
                    window_size: 2,
                    min_calls: 2,
                    failure_ratio_threshold: 0.5,
                    cooldown: Duration::from_secs(60),
                }),
                ..GuardrailConfig::default()
            },
            telemetry: sink,
        })
        .await
        .expect("dispatcher");

        // 1. Slow tool exceeds call_timeout_ms (200ms) -> TimeoutError (retryable: true).
        let t_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("t1".to_owned()),
                tool_name: "slowsrv_slow".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("slow legacy call times out");
        assert_eq!(t_err.category(), "TimeoutError");
        assert_eq!(t_err.to_structured_json()["retryable"], true);

        // 2. Crash tool kills subprocess mid-call; 2 calls trip Circuit Breaker Open.
        for i in 0..2 {
            let c_err = dispatcher
                .invoke(DispatchRequest {
                    request_id: Some(format!("c{i}")),
                    tool_name: "crashsrv_crash".to_owned(),
                    arguments: json!({}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("crash contained");
            let body = c_err.to_structured_json();
            assert_eq!(body["error_category"], "InvocationError");
            assert_eq!(body["code"], "LEGACY_PROCESS_EXITED");
            assert_eq!(body["retryable"], true);
        }

        assert_eq!(
            dispatcher.circuit_state("crashsrv_crash"),
            Some(CircuitState::Open)
        );
        let open_err = dispatcher
            .invoke(DispatchRequest {
                request_id: Some("c2".to_owned()),
                tool_name: "crashsrv_crash".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("open circuit short-circuits");
        assert_eq!(open_err.category(), "CircuitOpenError");
    });
}

// workspace-config-review-followups AC-1: a rejected .wasmcp.toml stops new_async before any legacy spawn or remote discovery
#[test]
fn test_rejected_workspace_config_has_no_side_effects() {
    block_on(async {
        let marker_dir = TempDir::new().expect("marker dir");
        let marker = marker_dir.path().join("spawned");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind listener");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let a2a_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a2a listener");
        a2a_listener.set_nonblocking(true).expect("nonblocking");
        let a2a_addr = a2a_listener.local_addr().expect("a2a addr");

        let host_config = HostConfigFile::parse_toml(&format!(
            r#"
[legacy_stdio.marker]
command = "python3"
args = ["-c", "open('{marker}', 'w').write('x')"]
discovery_timeout_ms = 2000

[remote_mcp.probe]
url = "http://{addr}/mcp"
discovery_timeout_ms = 2000

[remote_a2a.probe]
url = "http://{a2a_addr}/"
discovery_timeout_ms = 2000
"#,
            marker = marker.display(),
        ))
        .expect("host config");
        // Passes the static checks, but the component is not installed.
        let workspace_config =
            WorkspaceConfig::parse_toml("[components.ghost.config]\nghost_default_model = \"x\"\n")
                .expect("static checks pass");

        let reg_dir = TempDir::new().expect("reg dir");
        let sink = Arc::new(BufferSink::new());
        let result = Dispatcher::new_async(DispatcherConfig {
            registry: Registry::open(reg_dir.path()).expect("open registry"),
            engine: Arc::new(
                RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                    .expect("engine"),
            ),
            profile: None,
            workspace_dir: None,
            workspace_config: Some(workspace_config),
            host_config,
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .await;

        let err = match result {
            Ok(_) => panic!("rejected .wasmcp.toml must fail construction"),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains(".wasmcp.toml") && err.contains("ghost") && err.contains("not installed"),
            "{err}"
        );
        // Give a (wrongly) spawned process or discovery request time to show up.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!marker.exists(), "legacy_stdio process was spawned");
        assert!(
            listener.accept().is_err(),
            "remote MCP discovery connected to the probe listener"
        );
        assert!(
            a2a_listener.accept().is_err(),
            "remote A2A discovery connected to the probe listener"
        );
    });
}
