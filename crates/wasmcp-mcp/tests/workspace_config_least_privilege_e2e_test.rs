//! End-to-end checks of the least-privilege `.wasmcp.toml` merge (requirements §7.5) with real
//! built-in components: a project may set manifest-declared harmless keys and narrow SQLite
//! databases, but can never redirect endpoints, set credentials or widen access.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, WorkspaceConfig};
use wasmcp_runtime::{InstallOptions, Registry, RuntimeEngine, SqliteMode};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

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

fn ollama_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("ollama-connect", "wasmcp_ollama_connect"))
}

fn sqlite_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("sqlite", "wasmcp_sqlite"))
}

struct Setup {
    registry: Registry,
    engine: Arc<RuntimeEngine>,
    sink: Arc<BufferSink>,
    _reg_dir: TempDir,
}

async fn install(component: &str, wasm: &Path, options: &InstallOptions) -> Setup {
    let reg_dir = TempDir::new().expect("reg dir");
    let registry = Registry::open(reg_dir.path()).expect("registry");
    let sink = Arc::new(BufferSink::new());
    let engine =
        Arc::new(RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn TelemetrySink>).expect("engine"));
    registry
        .install_with_options(
            &engine,
            wasm,
            &workspace_root().join(format!("components/{component}/manifest.toml")),
            options,
        )
        .await
        .expect("install");
    Setup {
        registry,
        engine,
        sink,
        _reg_dir: reg_dir,
    }
}

fn dispatcher(
    setup: Setup,
    workspace_dir: Option<&Path>,
    workspace_toml: Option<&str>,
    host: HashMap<&str, HashMap<&str, &str>>,
) -> Result<(Dispatcher, TempDir), String> {
    let components = host
        .into_iter()
        .map(|(id, cfg)| {
            (
                id.to_owned(),
                cfg.into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let reg_dir = setup._reg_dir;
    // Static checks already reject hostile keys at parse time; both stages count as refusal.
    let workspace_config = workspace_toml
        .map(WorkspaceConfig::parse_toml)
        .transpose()
        .map_err(|e| e.to_string())?;
    Dispatcher::new(DispatcherConfig {
        registry: setup.registry,
        engine: setup.engine,
        profile: None,
        workspace_dir: workspace_dir.map(Path::to_path_buf),
        workspace_config,
        host_config: HostConfigFile {
            components,
            ..HostConfigFile::default()
        },
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: setup.sink as Arc<dyn TelemetrySink>,
    })
    .map(|d| (d, reg_dir))
    .map_err(|e| e.to_string())
}

fn req(tool: &str, arguments: Value, dry_run: bool) -> DispatchRequest {
    DispatchRequest {
        request_id: Some(format!("ws-{tool}")),
        tool_name: tool.to_owned(),
        arguments,
        dry_run,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

fn ollama_host() -> HashMap<&'static str, HashMap<&'static str, &'static str>> {
    HashMap::from([(
        "ollama-connect",
        HashMap::from([
            ("ollama_base_url", "http://127.0.0.1:11434"),
            ("ollama_default_model", "host-model"),
        ]),
    )])
}

// workspace-config-least-privilege AC-4: a manifest-declared overridable key from .wasmcp.toml reaches the component
#[test]
fn test_overridable_key_reaches_component() {
    block_on(async {
        let setup = install("ollama-connect", ollama_wasm(), &InstallOptions::default()).await;
        let (disp, _keep) = dispatcher(
            setup,
            None,
            Some("[components.ollama-connect.config]\nollama_default_model = \"ws-model\"\n"),
            ollama_host(),
        )
        .expect("dispatcher accepts overridable key");
        let out = disp
            .invoke(req("ollama_chat", json!({ "prompt": "hi" }), true))
            .await
            .expect("dry-run chat");
        let v: Value = serde_json::from_str(&out.text).expect("json");
        assert_eq!(v["model"], "ws-model", "{v}");
    });
}

// workspace-config-least-privilege AC-4: a repository cannot redirect a connector endpoint, set a credential or switch mode
#[test]
fn test_endpoint_credential_and_mode_overrides_refused() {
    block_on(async {
        for (key, value) in [
            ("ollama_base_url", "http://127.0.0.1:9"),
            ("ollama_api_key", "attacker"),
            ("ollama_mode", "cloud"),
        ] {
            let setup = install("ollama-connect", ollama_wasm(), &InstallOptions::default()).await;
            let toml = format!("[components.ollama-connect.config]\n{key} = \"{value}\"\n");
            let err = dispatcher(setup, None, Some(&toml), ollama_host())
                .expect_err("hostile key must abort startup");
            assert!(
                err.contains(".wasmcp.toml") && err.contains("ollama-connect") && err.contains(key),
                "{key}: {err}"
            );
        }
    });
}

// workspace-config-least-privilege AC-2: config for a component that is not installed aborts startup
#[test]
fn test_unknown_component_refused_end_to_end() {
    block_on(async {
        let setup = install("ollama-connect", ollama_wasm(), &InstallOptions::default()).await;
        let err = dispatcher(
            setup,
            None,
            Some("[components.claude-connect.config]\nclaude_default_model = \"x\"\n"),
            ollama_host(),
        )
        .expect_err("unknown component");
        assert!(
            err.contains("claude-connect") && err.contains("not installed"),
            "{err}"
        );
    });
}

// workspace-config-least-privilege AC-5: a project rebinds a declared SQLite alias inside $WORKSPACE and narrows read_write to read_only
#[test]
fn test_sqlite_override_narrows_mode_and_rebinds_path() {
    block_on(async {
        let ws = TempDir::new().expect("ws");
        let rw = InstallOptions {
            db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
            ..InstallOptions::default()
        };

        // Without an override the host database `data.db` is used (an empty file is a valid
        // SQLite database).
        std::fs::write(ws.path().join("data.db"), b"").expect("create data.db");
        let setup = install("sqlite", sqlite_wasm(), &rw).await;
        let (disp, _keep) =
            dispatcher(setup, Some(ws.path()), None, HashMap::new()).expect("dispatcher");
        disp.invoke(req("tables", json!({}), false))
            .await
            .expect("host read_write database opens");

        // With the override, the alias points to `narrow.db` in read_only mode: a read-only
        // database must already exist, so the call fails naming the rebound path.
        let setup = install("sqlite", sqlite_wasm(), &rw).await;
        let (disp, _keep2) = dispatcher(
            setup,
            Some(ws.path()),
            Some(
                "[components.sqlite]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/narrow.db\", mode = \"read_only\" }]\n",
            ),
            HashMap::new(),
        )
        .expect("narrowing override accepted");
        let err = disp
            .invoke(req("tables", json!({}), false))
            .await
            .expect_err("read-only rebinding");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("read-only") && msg.contains("narrow.db"),
            "override must apply path and read_only mode: {msg}"
        );
        assert!(
            !ws.path().join("narrow.db").exists(),
            "read_only must not create the file"
        );

        // Widening a host read_only alias is refused at startup.
        let setup = install("sqlite", sqlite_wasm(), &InstallOptions::default()).await;
        let err = dispatcher(
            setup,
            Some(ws.path()),
            Some(
                "[components.sqlite]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/data.db\", mode = \"read_write\" }]\n",
            ),
            HashMap::new(),
        )
        .expect_err("widening refused");
        assert!(err.contains("widen"), "{err}");
    });
}
