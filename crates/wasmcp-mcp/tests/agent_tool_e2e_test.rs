use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile, ToolSource,
};
use wasmcp_mcp::McpServer;
use wasmcp_policy::{ApprovalStore, ProfileBundle};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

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

fn build_component(name: &str, binary_name: &str) -> PathBuf {
    let root = workspace_root();
    let manifest_path = root.join(format!("components/{name}/Cargo.toml"));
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
        .expect("build component");
    assert!(
        output.status.success(),
        "failed to build components/{name}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join(format!("wasm32-wasip2/debug/{binary_name}.wasm"))
}

fn ref_agent_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("ref-agent", "wasmcp_ref_agent"))
        .as_path()
}

fn memory_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("memory", "wasmcp_memory"))
        .as_path()
}

async fn mcp_exchange(server: Arc<McpServer>, requests: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = requests
        .iter()
        .map(|v| serde_json::to_string(v).expect("serialize"))
        .collect();
    let input = format!("{}\n", lines.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(64 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read line") {
        if !line.trim().is_empty() {
            responses.push(serde_json::from_str(&line).expect("valid json-rpc"));
        }
    }
    srv.await.expect("joined");
    responses
}

// v03-agent-tool-and-topologies AC-3: Dispatcher exposes local AgentTool components as ToolSource::LocalAgent alongside WASM tools with full profiles, kill switch, zombie-param rejection, shadow mode, and redaction
#[test]
fn test_agent_tool_dispatcher_and_mcp_guardrails_e2e() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let root = workspace_root();
        registry
            .install(
                &engine,
                ref_agent_wasm(),
                &root.join("components/ref-agent/manifest.toml"),
            )
            .await
            .expect("install ref-agent");
        registry
            .install(
                &engine,
                memory_wasm(),
                &root.join("components/memory/manifest.toml"),
            )
            .await
            .expect("install memory");

        let secret = "agent-e2e-secret-999";
        let mut components = BTreeMap::new();
        components.insert(
            "ref-agent".to_owned(),
            HashMap::from([
                ("agent_persona".to_owned(), "sec-ops".into()),
                ("agent_secret".to_owned(), secret.into()),
            ]),
        );

        // 1. Unified catalog registers `triage_subagent` as `ToolSource::LocalAgent` alongside 6 memory tools.
        let disp = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry: registry.clone(),
                engine: Arc::clone(&engine),
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile {
                    programs: Default::default(),
                    components: components.clone(),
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

        let tools = disp.list_tools();
        assert_eq!(tools.len(), 7);
        let agent_entry = tools
            .iter()
            .find(|t| t.metadata.name == "triage_subagent")
            .expect("triage_subagent");
        assert_eq!(agent_entry.source, ToolSource::LocalAgent);
        assert_eq!(agent_entry.risk_class, Some(wasmcp_runtime::RiskClass::L0));

        // 2. Invoke via MCP `tools/call` + reject zombie parameters
        let srv = Arc::new(McpServer::new(Arc::clone(&disp)));
        let resps = mcp_exchange(
            srv,
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"triage_subagent","arguments":{"message":"Inspect pod crash","context":{"pod":"api-1"}}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"triage_subagent","arguments":{"message":"Bad","zombie":true}}}),
            ],
        )
        .await;

        let ok_call = resps.iter().find(|r| r["id"] == 1).expect("call 1");
        assert_eq!(ok_call["result"]["isError"], false);
        assert_eq!(ok_call["result"]["structuredContent"]["persona"], "sec-ops");
        assert_eq!(
            ok_call["result"]["structuredContent"]["context"]["pod"],
            "api-1"
        );

        let zombie_call = resps.iter().find(|r| r["id"] == 2).expect("call 2");
        assert_eq!(zombie_call["result"]["isError"], true);
        assert!(
            zombie_call["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("ValidationError")
        );

        // 3. Kill switch & read-only Agent Profile block mutating `triage_subagent`
        disp.set_read_only_mode(true);
        assert!(
            !disp
                .list_tools()
                .iter()
                .any(|t| t.metadata.name == "triage_subagent")
        );
        disp.set_read_only_mode(false);

        let ro_profile = ProfileBundle::parse_toml(
            r#"
[profile.analyzer]
description = "Read-only observer"
max_access_level = "read_only"
"#,
        )
        .expect("profile")
        .get("analyzer");
        let ro_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: ro_profile,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: components.clone(),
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
        .expect("ro disp");
        let denied = ro_disp
            .invoke(DispatchRequest {
                request_id: Some("ro-1".to_owned()),
                tool_name: "triage_subagent".to_owned(),
                arguments: json!({ "message": "blocked" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("read-only blocks mutating agent");
        assert_eq!(denied.category(), "PermissionError");

        // 4. Shadow mode intercepts mutating AgentTool safely
        let shadow_disp = Dispatcher::new(DispatcherConfig {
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
            guardrails: GuardrailConfig {
                shadow_mode: true,
                ..GuardrailConfig::default()
            },
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("shadow disp");
        let shadowed = shadow_disp
            .invoke(DispatchRequest {
                request_id: Some("sh-1".to_owned()),
                tool_name: "triage_subagent".to_owned(),
                arguments: json!({ "message": "mutate" }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("shadowed");
        assert_eq!(shadowed.structured_content.expect("sc")["shadowed"], true);

        // 5. Secret never leaks to telemetry
        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(
                !line.contains(secret),
                "agent_secret leaked into telemetry: {line}"
            );
        }
    });
}
