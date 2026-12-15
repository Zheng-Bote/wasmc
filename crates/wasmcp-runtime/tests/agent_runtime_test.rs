use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use wasmcp_runtime::{
    AccessLevel, CancellationHandle, ComponentKind, ComponentManifest, ExecutionRequest,
    InvocationContext, Registry, RuntimeEngine, RuntimeError,
};
use wasmcp_telemetry::{BufferSink, EventType};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ref_agent_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("components/ref-agent/Cargo.toml");
        let target_dir = root.join("target/wasm-components");
        let output = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                manifest_path.to_str().expect("utf8"),
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                target_dir.to_str().expect("utf8"),
            ])
            .output()
            .expect("build ref-agent");
        assert!(
            output.status.success(),
            "failed to build components/ref-agent:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_ref_agent.wasm")
    })
    .as_path()
}

// v03-agent-tool-and-topologies AC-1: ref-agent manifest declares kind=agent with deny-by-default capabilities and installs cleanly under wasmcp:agent@0.2.0
#[test]
fn test_ref_agent_manifest_and_install_single_source_of_truth() {
    block_on(async {
        let manifest_path = workspace_root().join("components/ref-agent/manifest.toml");
        let raw = fs::read_to_string(&manifest_path).expect("read manifest");
        let manifest = ComponentManifest::parse_toml(&raw).expect("parse manifest");

        assert_eq!(manifest.id, "ref-agent");
        assert_eq!(manifest.kind, ComponentKind::Agent);
        assert!(manifest.permissions.filesystem.read.is_empty());
        assert!(manifest.permissions.filesystem.write.is_empty());
        assert!(manifest.permissions.network.outbound.is_empty());
        assert!(!manifest.permissions.state.enabled);
        assert!(!manifest.permissions.process.execute);

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let locked = registry
            .install(&engine, ref_agent_wasm(), &manifest_path)
            .await
            .expect("install ref-agent");
        assert_eq!(locked.kind, ComponentKind::Agent);
        assert_eq!(locked.sha256.len(), 64);
        assert_eq!(locked.tools.len(), 1);
        assert_eq!(locked.tools[0].name, "triage_subagent");
        assert_eq!(locked.tools[0].access_level, AccessLevel::Mutating);
        assert!(locked.tools[0].supports_dry_run);
        assert!(locked.tools[0].description.contains("triage-specialist"));
    });
}

// v03-agent-tool-and-topologies AC-2: RuntimeEngine::call_agent enforces fresh-Store isolation, scoped config, redacted logging, dry_run, and retryable vs permanent AgentError
#[test]
fn test_call_agent_fresh_store_config_redaction_and_errors() {
    block_on(async {
        let manifest_path = workspace_root().join("components/ref-agent/manifest.toml");
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        registry
            .install(&engine, ref_agent_wasm(), &manifest_path)
            .await
            .expect("install ref-agent");

        let secret = "subagent-secret-token-xyz-42";
        let host_config = HashMap::from([
            ("agent_persona".to_owned(), "incident-commander".into()),
            ("agent_secret".to_owned(), secret.into()),
        ]);

        // 1. Two sequential invocations both see `store_call_count == 1` (fresh Store isolation).
        for i in 1..=2 {
            let res = engine
                .call_agent(ExecutionRequest {
                    registry: &registry,
                    component_id: "ref-agent".to_owned(),
                    tool_name: "triage_subagent".to_owned(),
                    input_json: json!({
                        "message": format!("Analyze alert #{i}"),
                        "session_id": "sub-sess-1",
                        "context": { "severity": "high" }
                    })
                    .to_string(),
                    context: InvocationContext {
                        trace_id: format!("trace-{i}"),
                        span_id: format!("span-{i}"),
                        parent_span_id: None,
                        correlation_id: None,
                        session_id: Some("parent-sess".to_owned()),
                        agent_profile: Some("fixer".to_owned()),
                        dry_run: false,
                    },
                    workspace_dir: None,
                    host_config: host_config.clone(),
                    cancel: CancellationHandle::new(),
                    sqlite_overrides: Vec::new(),
                })
                .await
                .expect("call_agent ok");

            let out: Value = serde_json::from_str(&res.output_json).expect("valid json");
            assert_eq!(out["store_call_count"], 1, "fresh store must reset counter");
            assert_eq!(out["persona"], "incident-commander");
            assert_eq!(out["has_secret"], true);
            assert_eq!(out["session_id"], "sub-sess-1");
            assert_eq!(out["context"]["severity"], "high");
        }

        // 2. Dry-run preview flag propagates into `AgentMessage.dry_run`
        let dry_res = engine
            .call_agent(ExecutionRequest {
                registry: &registry,
                component_id: "ref-agent".to_owned(),
                tool_name: "triage_subagent".to_owned(),
                input_json: json!({ "message": "Restart service" }).to_string(),
                context: InvocationContext {
                    trace_id: "trace-dry".to_owned(),
                    span_id: "span-dry".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run: true,
                },
                workspace_dir: None,
                host_config: host_config.clone(),
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
            .expect("dry run ok");
        let dry_out: Value = serde_json::from_str(&dry_res.output_json).expect("json");
        assert_eq!(dry_out["dry_run"], true);
        assert!(
            dry_out["reply"]
                .as_str()
                .unwrap_or("")
                .starts_with("[dry-run:")
        );

        // 3. Transient vs permanent AgentError classification
        let transient = engine
            .call_agent(ExecutionRequest {
                registry: &registry,
                component_id: "ref-agent".to_owned(),
                tool_name: "triage_subagent".to_owned(),
                input_json: json!({ "message": "TRIGGER_TRANSIENT" }).to_string(),
                context: InvocationContext {
                    trace_id: "t-err1".to_owned(),
                    span_id: "s-err1".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run: false,
                },
                workspace_dir: None,
                host_config: host_config.clone(),
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
            .expect_err("transient error");
        assert!(matches!(
            transient,
            RuntimeError::Invocation {
                retryable: true,
                ..
            }
        ));

        let permanent = engine
            .call_agent(ExecutionRequest {
                registry: &registry,
                component_id: "ref-agent".to_owned(),
                tool_name: "triage_subagent".to_owned(),
                input_json: json!({ "message": "   " }).to_string(),
                context: InvocationContext {
                    trace_id: "t-err2".to_owned(),
                    span_id: "s-err2".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run: false,
                },
                workspace_dir: None,
                host_config,
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
            .expect_err("permanent error");
        assert!(matches!(
            permanent,
            RuntimeError::Invocation {
                retryable: false,
                ..
            }
        ));

        // 4. Verify guest log emitted and host config values/secrets were redacted from all telemetry events.
        let events = sink.events();
        assert!(
            events.iter().any(|e| {
                e.event_type == EventType::GuestLog
                    && e.message.as_deref().is_some_and(|m| {
                        m.contains("ref-agent persona=") && m.contains("[REDACTED]")
                    })
            }),
            "expected redacted guest log event"
        );
        for ev in events {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(
                !line.contains(secret),
                "agent_secret leaked into telemetry: {line}"
            );
        }
    });
}

// secret-handles AC-4: an agent still reads a secret key and causes one warning without the value
#[test]
fn test_agent_secret_read_is_deprecated() {
    block_on(async {
        let source = workspace_root().join("components/ref-agent/manifest.toml");
        let manifest = std::fs::read_to_string(source).expect("manifest");
        let dir = TempDir::new().expect("dir");
        let manifest_path = dir.path().join("input.toml");
        std::fs::write(
            &manifest_path,
            manifest.replace("[config]\n", "[config]\nsecret_keys = [\"agent_secret\"]\n"),
        )
        .expect("write manifest");
        let registry = Registry::open(dir.path()).expect("registry");
        let sink = Arc::new(BufferSink::new());
        let engine = RuntimeEngine::new(sink.clone()).expect("engine");
        registry
            .install(&engine, ref_agent_wasm(), &manifest_path)
            .await
            .expect("install");
        let secret = "agent-handle-secret-8";
        engine
            .call_agent(ExecutionRequest {
                registry: &registry,
                component_id: "ref-agent".to_owned(),
                tool_name: "triage_subagent".to_owned(),
                input_json: json!({ "message": "hello" }).to_string(),
                context: InvocationContext {
                    trace_id: "trace".to_owned(),
                    span_id: "span".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run: false,
                },
                workspace_dir: None,
                host_config: HashMap::from([("agent_secret".to_owned(), secret.into())]),
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
            .expect("call");
        let lines = sink.lines();
        let warnings: Vec<_> = lines
            .iter()
            .filter(|line| line.contains("security.secret_read_deprecated"))
            .collect();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(!lines.join("\n").contains(secret));
    });
}
