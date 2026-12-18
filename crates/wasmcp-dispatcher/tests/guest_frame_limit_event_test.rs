//! ADR 0011 decision 4: a local component cannot create `resource.limit_reached` through the
//! error code it returns (issue #136).

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::{Value, json};
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError};
use wasmcp_runtime::{Registry, RuntimeEngine, RuntimeError};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn fixture_wasm() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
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
}

fn request(arguments: Value, approval_id: Option<String>) -> DispatchRequest {
    DispatchRequest {
        request_id: Some("guest-frame".to_owned()),
        tool_name: "fail_domain".to_owned(),
        arguments,
        dry_run: false,
        approval_id,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

// guest-frame-limit-event AC-2: a local component that returns the code FRAME_TOO_LARGE gets its error to the client, and no resource.limit_reached is emitted
#[test]
fn test_component_error_code_cannot_fake_a_limit_event() {
    block_on(async {
        let registry_dir = TempDir::new().expect("registry dir");
        let registry = Registry::open(registry_dir.path()).expect("registry");
        let sink = Arc::new(BufferSink::new());
        let telemetry: Arc<dyn TelemetrySink> = Arc::clone(&sink) as Arc<dyn TelemetrySink>;
        let engine = Arc::new(RuntimeEngine::new(Arc::clone(&telemetry)).expect("engine"));

        let manifest_dir = TempDir::new().expect("manifest dir");
        let manifest = manifest_dir.path().join("manifest.toml");
        fs::write(
            &manifest,
            "id = \"guest\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\n",
        )
        .expect("write manifest");
        registry
            .install(&engine, &fixture_wasm(), &manifest)
            .await
            .expect("install fixture");

        let approvals = Arc::new(ApprovalStore::new());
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
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry,
        })
        .await
        .expect("dispatcher");

        let arguments = json!({ "retryable": false, "code": "FRAME_TOO_LARGE" });
        let challenge = match dispatcher.invoke(request(arguments.clone(), None)).await {
            Err(DispatcherError::Policy(PolicyError::ApprovalRequired(ch))) => *ch,
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        approvals.confirm(&challenge.approval_id).expect("confirm");
        let err = dispatcher
            .invoke(request(arguments, Some(challenge.approval_id)))
            .await
            .expect_err("the component fails");
        match err {
            DispatcherError::Runtime(RuntimeError::Invocation {
                code,
                message,
                retryable,
            }) => {
                assert_eq!(code, "FRAME_TOO_LARGE");
                assert!(!retryable);
                assert!(message.contains("simulated domain failure"), "{message}");
            }
            other => panic!("expected the component error, got {other:?}"),
        }
        let lines = sink.lines();
        assert!(
            !lines.iter().any(|l| l.contains("resource.limit_reached")),
            "{lines:?}"
        );
    });
}
