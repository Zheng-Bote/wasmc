use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::json;
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle, WorkspaceConfig, WorkspaceLimits};
use wasmcp_runtime::{Registry, RuntimeEngine};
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

fn install_component(registry: &Registry, engine: &RuntimeEngine, id: &str, extra_toml: &str) {
    let tmp = TempDir::new().expect("tempdir");
    let manifest_path = tmp.path().join("manifest.toml");
    fs::write(
        &manifest_path,
        format!(
            r#"
id = "{id}"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
{extra_toml}
"#
        ),
    )
    .expect("write manifest");
    block_on(registry.install(engine, fixture_wasm(), &manifest_path)).expect("install component");
}

// mvp-policy-and-mcp-server AC-6: Dispatcher detects cross-component tool collisions and routes permitted calls with trace/span propagation
#[test]
fn test_dispatcher_detects_collisions_and_routes_calls() {
    let reg_dir = TempDir::new().expect("tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("create engine"),
    );

    install_component(
        &registry,
        &engine,
        "comp-a",
        r#"
[config]
required_keys = ["api_token"]
"#,
    );

    let mut host_config = HostConfigFile::default();
    host_config.components.insert(
        "comp-a".to_owned(),
        std::collections::HashMap::from([("api_token".to_owned(), "host-secret-42".to_owned())]),
    );

    let profile = ProfileBundle::parse_toml(
        r#"
[profile.analyzer]
description = "Read-only"
max_access_level = "read_only"
enabled_tools = ["bump_counter", "read_config"]
"#,
    )
    .expect("parse profile")
    .get("analyzer");

    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry: registry.clone(),
        engine: Arc::clone(&engine),
        profile,
        workspace_dir: None,
        workspace_config: Some(WorkspaceConfig {
            default_profile: Some("analyzer".to_owned()),
            limits: Some(WorkspaceLimits {
                max_output_bytes: Some(12),
                ..WorkspaceLimits::default()
            }),
            components: BTreeMap::new(),
        }),
        host_config,
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
    })
    .expect("create dispatcher");

    assert_eq!(dispatcher.list_tools().len(), 2);

    // Permitted call routes through Policy -> Runtime -> Telemetry.
    let res = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("req-1".to_owned()),
        tool_name: "bump_counter".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-abc-123".to_owned()),
        parent_span_id: None,
        session_id: Some("sess-1".to_owned()),
    }))
    .expect("bump_counter succeeds");
    assert_eq!(res.text, r#"{"count":1}"#);
    assert!(res.structured_content.is_some());
    assert!(!res.truncated);

    // Output exceeding workspace max_output_bytes (12) is truncated deterministically.
    let trunc_res = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("req-2".to_owned()),
        tool_name: "read_config".to_owned(),
        arguments: json!({"key": "api_token"}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-abc-123".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect("read_config succeeds and truncates");
    assert!(trunc_res.truncated);
    assert!(trunc_res.original_bytes > 12);

    // Blocked tool fails with PermissionError.
    let blocked = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("req-3".to_owned()),
        tool_name: "write_workspace_file".to_owned(),
        arguments: json!({"path": "/workspace/a", "content": "b"}),
        dry_run: false,
        approval_id: None,
        trace_id: Some("trace-abc-123".to_owned()),
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("write tool blocked by analyzer profile");
    assert!(matches!(
        blocked,
        DispatcherError::Policy(PolicyError::Permission(_))
    ));

    // Verify trace_id propagation in emitted telemetry events.
    let events = sink.events();
    assert!(
        events
            .iter()
            .any(|e| e.event_type == EventType::ToolComplete && e.trace_id == "trace-abc-123")
    );
    assert!(
        events
            .iter()
            .any(|e| e.event_type == EventType::PolicyDeny && e.trace_id == "trace-abc-123")
    );

    // Installing a second component exporting the same tool names causes a namespace collision error.
    install_component(&registry, &engine, "comp-b", "");
    let collision_err = Dispatcher::new(DispatcherConfig {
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
    .expect_err("duplicate tool namespace must fail at load time");
    assert!(matches!(
        collision_err,
        DispatcherError::Policy(PolicyError::Manifest(_))
    ));
}
