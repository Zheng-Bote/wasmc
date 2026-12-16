use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::McpServer;
use wasmcp_policy::ApprovalStore;
use wasmcp_runtime::{
    AccessLevel, ComponentManifest, EngineConfig, PoolingConfig, Registry, RuntimeEngine,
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

fn ref_ts_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let out_path = root.join("target/wasm-components/wasmcp_ref_ts.wasm");
        if out_path.exists() {
            return out_path;
        }
        let ts_dir = root.join("components/ref-ts");
        if !ts_dir.join("node_modules").exists() {
            let install = Command::new("npm")
                .args([
                    "--prefix",
                    ts_dir.to_str().expect("utf8"),
                    "ci",
                    "--no-audit",
                    "--no-fund",
                ])
                .output()
                .expect("run npm ci for components/ref-ts");
            assert!(
                install.status.success(),
                "npm ci failed:\n{}",
                String::from_utf8_lossy(&install.stderr)
            );
        }
        let build = Command::new("npm")
            .args(["--prefix", ts_dir.to_str().expect("utf8"), "run", "build"])
            .output()
            .expect("build components/ref-ts");
        assert!(
            build.status.success(),
            "components/ref-ts build failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        out_path
    })
    .as_path()
}

async fn mcp_exchange(server: Arc<McpServer>, requests: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = requests
        .iter()
        .map(|v| serde_json::to_string(v).expect("serialize request"))
        .collect();
    let input = format!("{}\n", lines.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(64 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read response") {
        responses.push(serde_json::from_str(&line).expect("valid json-rpc"));
    }
    srv.await.expect("server joined");
    responses
}

// v02-pooling-and-multilang-ref AC-4: TypeScript reference component compiles against wit/wasmcp-tool.wit, declares zero-cap manifest, and exports ts_inspect_text + ts_format_note with WIT imports
#[test]
fn test_typescript_reference_component_metadata_and_wit_imports() {
    let manifest_path = workspace_root().join("components/ref-ts/manifest.toml");
    let raw = fs::read_to_string(&manifest_path).expect("read ref-ts manifest");
    let manifest = ComponentManifest::parse_toml(&raw).expect("parse ref-ts manifest");

    assert_eq!(manifest.id, "ref-ts");
    assert!(manifest.permissions.filesystem.read.is_empty());
    assert!(manifest.permissions.filesystem.write.is_empty());
    assert!(manifest.permissions.network.outbound.is_empty());
    assert!(!manifest.permissions.state.enabled);
    assert!(!manifest.permissions.process.execute);
    assert_eq!(manifest.config.optional_keys, vec!["greeting_prefix"]);

    let reg_dir = TempDir::new().expect("reg tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );

    let locked = block_on(registry.install(&engine, ref_ts_wasm(), &manifest_path))
        .expect("install TypeScript component");
    assert_eq!(locked.tools.len(), 2);

    let inspect = locked
        .tools
        .iter()
        .find(|t| t.name == "ts_inspect_text")
        .expect("ts_inspect_text exported");
    assert_eq!(inspect.access_level, AccessLevel::ReadOnly);
    assert!(inspect.idempotent);
    assert!(inspect.output_schema.is_some());

    let format = locked
        .tools
        .iter()
        .find(|t| t.name == "ts_format_note")
        .expect("ts_format_note exported");
    assert_eq!(format.access_level, AccessLevel::Mutating);
    assert!(format.supports_dry_run);
}

fn run_typescript_e2e_on_engine(engine_cfg: EngineConfig) {
    let manifest_path = workspace_root().join("components/ref-ts/manifest.toml");
    let reg_dir = TempDir::new().expect("reg tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::with_config(
            engine_cfg,
            Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        )
        .expect("engine"),
    );

    block_on(registry.install(&engine, ref_ts_wasm(), &manifest_path)).expect("install ref-ts");

    let mut comp_cfg = HashMap::new();
    comp_cfg.insert("greeting_prefix".to_owned(), "POLYGLOT".into());
    let mut components = BTreeMap::new();
    components.insert("ref-ts".to_owned(), comp_cfg);

    let dispatcher = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components,
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("dispatcher"),
    );
    let server = Arc::new(McpServer::with_session_id(
        Arc::clone(&dispatcher),
        "sess-ts-1",
    ));

    // 1. ts_inspect_text reads host wasmcp:config (`greeting_prefix`) and logs via wasmcp:logging.
    let resps = block_on(mcp_exchange(
        Arc::clone(&server),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"ts_inspect_text","arguments":{"text":"hello wasm world\nline two"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ts_inspect_text","arguments":{"text":"ok","zombie":1}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ts_inspect_text","arguments":{"text":"x","simulate_transient":true}}}),
        ],
    ));
    let by_id = |id: i64| resps.iter().find(|r| r["id"] == id).expect("resp id");

    let r1 = by_id(1);
    assert_eq!(r1["result"]["isError"], false);
    assert_eq!(r1["result"]["structuredContent"]["prefix"], "POLYGLOT");
    assert_eq!(r1["result"]["structuredContent"]["words"], 5);
    assert_eq!(r1["result"]["structuredContent"]["lines"], 2);
    assert_eq!(r1["result"]["structuredContent"]["language"], "typescript");

    // 2. Zombie parameter rejected by host JSON Schema guardrail before entering JS runtime.
    let r2 = by_id(2);
    assert_eq!(r2["result"]["isError"], true);
    let r2_body: Value =
        serde_json::from_str(r2["result"]["content"][0]["text"].as_str().expect("text"))
            .expect("json");
    assert_eq!(r2_body["error_category"], "ValidationError");

    // 3. Structured WIT ToolError preserves `retryable: true` across JS -> WIT -> Rust boundary.
    let r3 = by_id(3);
    assert_eq!(r3["result"]["isError"], true);
    let r3_body: Value =
        serde_json::from_str(r3["result"]["content"][0]["text"].as_str().expect("text"))
            .expect("json");
    assert_eq!(r3_body["error_category"], "InvocationError");
    assert_eq!(r3_body["code"], "TRANSIENT_DEMO");
    assert_eq!(r3_body["retryable"], true);

    // 4. Fresh-Store isolation & dry_run on ts_format_note: two sequential calls both see call_count == 1.
    let first = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("n1".to_owned()),
        tool_name: "ts_format_note".to_owned(),
        arguments: json!({"title":"T1","body":"B1"}),
        dry_run: true,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: Some("sess-ts-1".to_owned()),
    }))
    .expect("first ts_format_note ok");
    let first_sc = first.structured_content.expect("structured");
    assert_eq!(first_sc["dry_run"], true);
    assert_eq!(first_sc["applied"], false);
    assert_eq!(first_sc["call_count"], 1);
    assert_eq!(first_sc["session_id"], "sess-ts-1");

    let second = block_on(dispatcher.invoke(DispatchRequest {
        request_id: Some("n2".to_owned()),
        tool_name: "ts_format_note".to_owned(),
        arguments: json!({"title":"T2","body":"B2"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: Some("sess-ts-1".to_owned()),
    }))
    .expect("second ts_format_note ok");
    let second_sc = second.structured_content.expect("structured");
    assert_eq!(second_sc["applied"], true);
    assert_eq!(
        second_sc["call_count"], 1,
        "fresh-Store isolation must reset JS module state on every call"
    );

    // 5. Host captured structured guest.log telemetry from TypeScript component.
    assert!(
        sink.events().iter().any(
            |e| e.event_type == EventType::GuestLog && e.component.as_deref() == Some("ref-ts")
        )
    );
}

// v02-pooling-and-multilang-ref AC-5: TypeScript component runs identically under on-demand and pooled engines with full guardrails and fresh-store isolation
#[test]
fn test_typescript_component_e2e_ondemand_and_pooled_guardrails() {
    // On-demand engine
    run_typescript_e2e_on_engine(EngineConfig::default());

    // Pooled engine
    run_typescript_e2e_on_engine(EngineConfig {
        pooling: Some(PoolingConfig {
            max_concurrent_instances: 4,
            max_memory_mb_per_instance: 64,
            ..PoolingConfig::default()
        }),
    });
}

// v02-pooling-and-multilang-ref AC-6: CI workflow builds TypeScript reference component alongside Rust workspace tests
#[test]
fn test_ci_workflow_builds_typescript_reference_component() {
    let ci_yaml =
        fs::read_to_string(workspace_root().join(".github/workflows/ci.yml")).expect("read ci.yml");
    assert!(ci_yaml.contains("components/ref-ts"));
    assert!(ci_yaml.contains("ubuntu-latest"));
    assert!(ci_yaml.contains("macos-15"));
}
