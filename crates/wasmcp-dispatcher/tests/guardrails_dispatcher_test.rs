use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{
    ApprovalStore, CircuitBreakerConfig, CircuitState, PolicyError, RateLimitConfig,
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
        assert!(
            output.status.success(),
            "fixture build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

fn setup_dispatcher(
    guardrails: GuardrailConfig,
) -> (TempDir, TempDir, Arc<BufferSink>, Dispatcher) {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let ws_dir = TempDir::new().expect("ws tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );

    let tmp_m = TempDir::new().expect("manifest tempdir");
    let manifest_path = tmp_m.path().join("manifest.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = ["$WORKSPACE"]
"#,
    )
    .expect("write manifest");
    block_on(registry.install(&engine, fixture_wasm(), &manifest_path)).expect("install");

    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        workspace_config: None,
        host_config: HostConfigFile::default(),
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails,
        telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
    })
    .expect("create dispatcher");

    (reg_dir, ws_dir, sink, dispatcher)
}

// v02-guardrails-and-memory AC-3: Global read-only kill switch hides and blocks mutating/destructive tools while keeping read_only tools operational
#[test]
fn test_kill_switch_global_read_only_mode() {
    let (_reg, ws, sink, dispatcher) = setup_dispatcher(GuardrailConfig::default());

    assert!(!dispatcher.is_read_only_mode());
    assert!(
        dispatcher
            .list_tools()
            .iter()
            .any(|t| t.metadata.name == "write_workspace_file")
    );

    // Flip runtime kill switch ON without restarting.
    dispatcher.set_read_only_mode(true);
    assert!(dispatcher.is_read_only_mode());

    let visible = dispatcher.list_tools();
    assert!(
        visible
            .iter()
            .all(|t| t.metadata.access_level == AccessLevel::ReadOnly),
        "read-only kill switch must hide mutating and destructive tools"
    );

    // Mutating tool invocation is rejected with PermissionError and policy.deny telemetry.
    let err = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("ks-1".to_owned()),
        tool_name: "write_workspace_file".to_owned(),
        arguments: json!({"path": "/workspace/blocked.txt", "content": "nope"}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-ks".to_owned()),
        parent_span_id: None,
        session_id: Some("sess-ks".to_owned()),
    }))
    .expect_err("mutating tool must be blocked under read-only kill switch");
    assert_eq!(err.category(), "PermissionError");
    assert!(!ws.path().join("blocked.txt").exists());
    assert!(sink.events().iter().any(|e| {
        e.event_type == EventType::PolicyDeny
            && e.trace_id == "trace-ks"
            && e.status == "read_only_kill_switch"
    }));

    // Read-only tool remains operational.
    let ok = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("ks-2".to_owned()),
        tool_name: "bump_counter".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-ks".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect("read_only tool remains available");
    assert_eq!(ok.text, r#"{"count":1}"#);

    // Toggle kill switch OFF -> mutating tool executes again.
    dispatcher.set_read_only_mode(false);
    block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("ks-3".to_owned()),
        tool_name: "write_workspace_file".to_owned(),
        arguments: json!({"path": "/workspace/allowed.txt", "content": "ok"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("mutating tool works after kill switch disabled");
    assert_eq!(
        fs::read_to_string(ws.path().join("allowed.txt")).expect("read file"),
        "ok"
    );
}

// v02-guardrails-and-memory AC-4: Tool shadowing intercepts mutating/destructive tools without executing guest and records invocations
#[test]
fn test_tool_shadowing_records_without_executing() {
    let (_reg, ws, sink, dispatcher) = setup_dispatcher(GuardrailConfig {
        shadow_mode: true,
        ..GuardrailConfig::default()
    });
    assert!(dispatcher.is_shadow_mode());

    // Mutating tool is shadowed (no file written on disk).
    let shadow_mut = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("sh-1".to_owned()),
        tool_name: "write_workspace_file".to_owned(),
        arguments: json!({"path": "/workspace/ghost.txt", "content": "never-written"}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-shadow".to_owned()),
        parent_span_id: None,
        session_id: Some("sess-shadow".to_owned()),
    }))
    .expect("shadow mode returns synthetic no-op success");
    assert!(!ws.path().join("ghost.txt").exists());
    let structured = shadow_mut.structured_content.expect("structured shadow");
    assert_eq!(structured["shadowed"], true);
    assert_eq!(structured["executed"], false);
    assert_eq!(structured["tool"], "write_workspace_file");

    // Destructive tool is also shadowed without needing HITL or executing guest.
    let shadow_dest = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("sh-2".to_owned()),
        tool_name: "fail_domain".to_owned(),
        arguments: json!({"retryable": false}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-shadow".to_owned()),
        parent_span_id: None,
        session_id: Some("sess-shadow".to_owned()),
    }))
    .expect("destructive tool shadowed cleanly");
    assert_eq!(
        shadow_dest.structured_content.expect("structured")["access_level"],
        "destructive"
    );

    // Read-only tool still executes normally and is NOT added to shadow recorder.
    let read_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("sh-3".to_owned()),
        tool_name: "bump_counter".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-shadow".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect("read_only executes normally in shadow mode");
    assert_eq!(read_out.text, r#"{"count":1}"#);

    let records = dispatcher.shadow_recorder().records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].tool, "write_workspace_file");
    assert_eq!(records[0].access_level, AccessLevel::Mutating);
    assert_eq!(records[0].session_id.as_deref(), Some("sess-shadow"));
    assert_eq!(records[1].tool, "fail_domain");
    assert_eq!(records[1].access_level, AccessLevel::Destructive);

    assert!(sink.events().iter().any(|e| {
        e.event_type == EventType::GuardrailTrigger
            && e.status == "tool_shadowed"
            && e.trace_id == "trace-shadow"
    }));
}

// v02-guardrails-and-memory AC-5: Dispatcher integrates rate limiter and circuit breaker, isolating policy/validation errors from tripping the breaker
#[test]
fn test_dispatcher_circuit_breaker_and_rate_limit_pipeline() {
    let (_reg, _ws, sink, dispatcher) = setup_dispatcher(GuardrailConfig {
        circuit_breaker: Some(CircuitBreakerConfig {
            window_size: 2,
            min_calls: 2,
            failure_ratio_threshold: 0.5,
            cooldown: Duration::from_secs(60),
        }),
        rate_limit: Some(RateLimitConfig {
            capacity: 2,
            refill_per_sec: 0.1,
        }),
        read_only_mode: false,
        shadow_mode: false,
    });

    // 1. Validation failures must NOT trip the circuit breaker.
    let (_reg2, _ws2, _sink2, cb_only) = setup_dispatcher(GuardrailConfig {
        circuit_breaker: Some(CircuitBreakerConfig {
            window_size: 2,
            min_calls: 2,
            failure_ratio_threshold: 0.5,
            cooldown: Duration::from_secs(60),
        }),
        rate_limit: None,
        read_only_mode: false,
        shadow_mode: false,
    });
    for _ in 0..3 {
        let err = block_on(cb_only.invoke(DispatchRequest {
            request_id: None,
            tool_name: "bump_counter".to_owned(),
            arguments: json!({"zombie": true}),
            dry_run: false,
            approval_id: None,
            trace_id: None,
            parent_span_id: None,
            session_id: None,
        }))
        .expect_err("zombie param rejected");
        assert_eq!(err.category(), "ValidationError");
    }
    assert_eq!(
        cb_only.circuit_state("bump_counter"),
        Some(CircuitState::Closed)
    );

    // 2. Two runtime panics on `trigger_panic` trip its circuit breaker Open.
    for _ in 0..2 {
        let err = block_on(cb_only.invoke(DispatchRequest {
            request_id: None,
            tool_name: "trigger_panic".to_owned(),
            arguments: json!({}),
            dry_run: false,
            approval_id: None,
            trace_id: Some("trace-cb".to_owned()),
            parent_span_id: None,
            session_id: None,
        }))
        .expect_err("guest panic contained");
        assert_eq!(err.category(), "RuntimeError");
    }
    assert_eq!(
        cb_only.circuit_state("trigger_panic"),
        Some(CircuitState::Open)
    );

    // 3rd call short-circuits with CircuitOpenError (retryable: true).
    let open_err = block_on(cb_only.invoke(DispatchRequest {
        request_id: None,
        tool_name: "trigger_panic".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-cb".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("open breaker rejects call");
    assert!(matches!(
        open_err,
        DispatcherError::Policy(PolicyError::CircuitOpen { .. })
    ));
    let open_json = open_err.to_structured_json();
    assert_eq!(open_json["error_category"], "CircuitOpenError");
    assert_eq!(open_json["retryable"], true);

    // 3. Per-tool rate limiter rejects 3rd burst call on `bump_counter` with ResourceLimitError.
    for _ in 0..2 {
        block_on(dispatcher.invoke(DispatchRequest {
            request_id: None,
            tool_name: "bump_counter".to_owned(),
            arguments: json!({}),
            dry_run: false,
            approval_id: None,
            trace_id: Some("trace-rl".to_owned()),
            parent_span_id: None,
            session_id: None,
        }))
        .expect("within burst");
    }
    let rl_err = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "bump_counter".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-rl".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("rate limited");
    assert!(matches!(
        rl_err,
        DispatcherError::Policy(PolicyError::RateLimited { .. })
    ));
    let rl_json = rl_err.to_structured_json();
    assert_eq!(rl_json["error_category"], "ResourceLimitError");
    assert_eq!(rl_json["retryable"], true);
    assert!(sink.events().iter().any(|e| {
        e.event_type == EventType::GuardrailTrigger
            && e.status == "rate_limited"
            && e.trace_id == "trace-rl"
    }));
}
