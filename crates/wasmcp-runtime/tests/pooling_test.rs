use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use tokio::task::JoinSet;
use wasmcp_runtime::{
    CancellationHandle, EngineConfig, ExecutionRequest, InvocationContext, PoolingConfig, Registry,
    RuntimeEngine, RuntimeError,
};
use wasmcp_telemetry::BufferSink;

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
        assert!(output.status.success());
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

// v02-pooling-and-multilang-ref AC-1: EngineConfig and PoolingConfig validate bounds and initialize Wasmtime pooling allocator while defaulting to on-demand
#[test]
fn test_pooling_config_validation_and_engine_init() {
    let sink = Arc::new(BufferSink::new());

    // Default engine uses on-demand allocation.
    let on_demand =
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("on-demand engine");
    assert!(!on_demand.is_pooling_enabled());

    // Invalid pooling configs are rejected cleanly at init time.
    let zero_slots = RuntimeEngine::with_config(
        EngineConfig {
            pooling: Some(PoolingConfig {
                max_concurrent_instances: 0,
                ..PoolingConfig::default()
            }),
        },
        Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
    );
    assert!(matches!(zero_slots, Err(RuntimeError::Manifest(_))));

    let zero_mem = RuntimeEngine::with_config(
        EngineConfig {
            pooling: Some(PoolingConfig {
                max_memory_mb_per_instance: 0,
                ..PoolingConfig::default()
            }),
        },
        Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
    );
    assert!(matches!(zero_mem, Err(RuntimeError::Manifest(_))));

    // Valid pooling config initializes cleanly.
    let pooled = RuntimeEngine::with_config(
        EngineConfig {
            pooling: Some(PoolingConfig {
                max_concurrent_instances: 8,
                max_memory_mb_per_instance: 64,
                ..PoolingConfig::default()
            }),
        },
        sink,
    )
    .expect("pooled engine");
    assert!(pooled.is_pooling_enabled());
}

// v02-pooling-and-multilang-ref AC-2: Pooled engine preserves concurrent fresh-Store isolation, SHA-256 verification, and timeout/fuel guardrails
#[test]
fn test_pooled_engine_concurrent_fresh_store_isolation_and_guardrails() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg tempdir");
        let registry = Arc::new(Registry::open(reg_dir.path()).expect("open registry"));
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::with_config(
                EngineConfig {
                    pooling: Some(PoolingConfig {
                        max_concurrent_instances: 8,
                        max_memory_mb_per_instance: 64,
                        ..PoolingConfig::default()
                    }),
                },
                Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
            )
            .expect("pooled engine"),
        );

        let manifest_dir = TempDir::new().expect("manifest dir");
        let manifest_path = manifest_dir.path().join("manifest.toml");
        fs::write(
            &manifest_path,
            r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 250
max_memory_mb = 32
max_fuel = 100000000000
max_output_bytes = 65536
"#,
        )
        .expect("write manifest");

        registry
            .install(&engine, fixture_wasm(), &manifest_path)
            .await
            .expect("install under pooled engine");

        // 1. Run 16 concurrent invocations across an 8-slot pool: every fresh Store must observe count == 1 (zero state bleed).
        let mut set = JoinSet::new();
        for batch in 0..2 {
            for idx in 0..8 {
                let eng = Arc::clone(&engine);
                let reg = Arc::clone(&registry);
                set.spawn(async move {
                    eng.call_tool(ExecutionRequest {
                        registry: &reg,
                        component_id: "test-tool".to_owned(),
                        tool_name: "bump_counter".to_owned(),
                        input_json: "{}".to_owned(),
                        context: InvocationContext {
                            trace_id: format!("pool-{batch}-{idx}"),
                            span_id: format!("span-{idx}"),
                            parent_span_id: None,
                            correlation_id: None,
                            session_id: None,
                            agent_profile: None,
                            dry_run: false,
                        },
                        workspace_dir: None,
                        host_config: HashMap::new(),
                        cancel: CancellationHandle::new(),
                        sqlite_overrides: Vec::new(),
                    })
                    .await
                });
            }
            while let Some(res) = set.join_next().await {
                let out = res.expect("task joined").expect("pooled call ok");
                assert_eq!(
                    out.output_json, r#"{"count":1}"#,
                    "pooled engine must preserve fresh-Store isolation"
                );
            }
        }

        // 2. Timeout guardrail interrupts infinite loop cleanly under pooling allocator.
        let timeout_err = engine
            .call_tool(ExecutionRequest {
                registry: &registry,
                component_id: "test-tool".to_owned(),
                tool_name: "spin_forever".to_owned(),
                input_json: "{}".to_owned(),
                context: InvocationContext {
                    trace_id: "pool-timeout".to_owned(),
                    span_id: "span-timeout".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run: false,
                },
                workspace_dir: None,
                host_config: HashMap::new(),
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
            .expect_err("spin_forever must time out under pooling");
        assert!(matches!(timeout_err, RuntimeError::Timeout { .. }));
    });
}
