use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tempfile::TempDir;
use wasmcp_runtime::{
    AccessLevel, CancellationHandle, ComponentManifest, ExecutionRequest, InvocationContext,
    Registry, RuntimeEngine, RuntimeError, compute_sha256_hex,
};
use wasmcp_telemetry::{BufferSink, EventType, REDACTED, SCHEMA_VERSION};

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

fn build_fixture_wasm(extra_features: Option<&str>, target_subdir: &str) -> PathBuf {
    let root = workspace_root();
    let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
    let target_dir = root.join("target").join(target_subdir);

    let mut cmd = Command::new("cargo");
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .arg("--target")
        .arg("wasm32-wasip2")
        .arg("--target-dir")
        .arg(&target_dir);
    if let Some(feat) = extra_features {
        cmd.arg("--features").arg(feat);
    }

    let output = cmd
        .output()
        .expect("run cargo build for wasm32-wasip2 fixture");
    assert!(
        output.status.success(),
        "fixture build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let wasm_path = target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm");
    assert!(
        wasm_path.exists(),
        "compiled wasm component not found at {}",
        wasm_path.display()
    );
    wasm_path
}

fn valid_fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_fixture_wasm(None, "wasm-fixtures"))
        .as_path()
}

fn invalid_schema_fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_fixture_wasm(Some("invalid-schema"), "wasm-fixtures-bad-schema"))
        .as_path()
}

fn default_ctx() -> InvocationContext {
    InvocationContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
        span_id: "00f067aa0ba902b7".to_owned(),
        parent_span_id: Some("b7ad6b7169203331".to_owned()),
        correlation_id: Some("req-test-1".to_owned()),
        session_id: Some("sess-test-1".to_owned()),
        agent_profile: Some("analyzer".to_owned()),
        dry_run: false,
    }
}

fn write_manifest(dir: &Path, content: &str) -> PathBuf {
    let path = dir.join("manifest.toml");
    fs::write(&path, content).expect("write manifest");
    path
}

fn install_with_manifest(
    registry: &Registry,
    engine: &RuntimeEngine,
    wasm_path: &Path,
    manifest_toml: &str,
) -> Result<wasmcp_runtime::LockedComponent, RuntimeError> {
    let tmp = TempDir::new().expect("tempdir for manifest");
    let manifest_path = write_manifest(tmp.path(), manifest_toml);
    block_on(registry.install(engine, wasm_path, &manifest_path))
}

// mvp-wit-and-runtime AC-1: WIT package wasmcp:tool@0.3.0 binds host & wasm32-wasip2 guest and lists tools
#[test]
fn test_wit_contract_binds_and_lists_tools() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = RuntimeEngine::new(sink).expect("create engine");

    let manifest = r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;

    let locked = install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest)
        .expect("install valid component");

    assert_eq!(locked.id, "test-tool");
    assert_eq!(locked.tools.len(), 9);

    let fail_domain = locked
        .tools
        .iter()
        .find(|t| t.name == "fail_domain")
        .expect("fail_domain tool present");
    assert_eq!(fail_domain.access_level, AccessLevel::Destructive);
    assert!(fail_domain.requires_approval);
    assert!(fail_domain.open_world);
    assert!(!fail_domain.idempotent);

    let bump = locked
        .tools
        .iter()
        .find(|t| t.name == "bump_counter")
        .expect("bump_counter tool present");
    assert_eq!(bump.access_level, AccessLevel::ReadOnly);
    assert!(bump.output_schema.is_some());
}

// mvp-wit-and-runtime AC-2: install extracts get-tools() in zero-cap sandbox, pins SHA-256, and writes AOT .cwasm
#[test]
fn test_install_pins_sha256_extracts_tools_and_caches_cwasm() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let wasm_bytes = fs::read(valid_fixture_wasm()).expect("read wasm");
    let expected_sha = compute_sha256_hex(&wasm_bytes);

    let manifest = format!(
        r#"
id = "pinned-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
sha256 = "{expected_sha}"
"#
    );

    let locked = install_with_manifest(&registry, &engine, valid_fixture_wasm(), &manifest)
        .expect("install with matching sha256");
    assert_eq!(locked.sha256, expected_sha);
    assert!(registry.lock_path().exists());
    assert!(registry.resolve_path(&locked.cwasm_file).exists());
    assert!(registry.resolve_path(&locked.wasm_file).exists());

    // Wrong sha256 in manifest must be rejected with IntegrityError.
    let bad_manifest = format!(
        r#"
id = "bad-pin"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
sha256 = "{}"
"#,
        "0".repeat(64)
    );
    let err = install_with_manifest(&registry, &engine, valid_fixture_wasm(), &bad_manifest)
        .expect_err("wrong sha256 must fail");
    assert!(matches!(err, RuntimeError::Integrity(_)));
}

// connector-loopback-ports AC-3: ComponentManifest::validate_outbound rejects invalid entries naming the entry while parse_toml keeps loading them for installed-state compatibility
#[test]
fn test_component_manifest_validate_outbound() {
    let invalid = r#"
id = "bad-outbound"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.network]
outbound = ["*:443"]
"#;
    let manifest =
        ComponentManifest::parse_toml(invalid).expect("parse_toml must not validate outbound");
    let err = manifest
        .validate_outbound()
        .expect_err("invalid outbound entry must be rejected")
        .to_string();
    assert!(err.contains("*:443"), "{err}");
    assert!(err.contains("outbound"), "{err}");

    let valid = r#"
id = "good-outbound"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.network]
outbound = ["127.0.0.1:11434", "localhost:11434", "ollama.com:443", "127.0.0.1:*"]
"#;
    ComponentManifest::parse_toml(valid)
        .expect("valid manifest")
        .validate_outbound()
        .expect("valid outbound allowlist accepted");
}

// mvp-wit-and-runtime AC-2: install validates returned JSON Schemas and rejects malformed schema
#[test]
fn test_install_rejects_invalid_json_schema() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "bad-schema"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;

    let err = install_with_manifest(&registry, &engine, invalid_schema_fixture_wasm(), manifest)
        .expect_err("invalid JSON Schema must be rejected at install time");
    assert!(matches!(err, RuntimeError::Manifest(_)));
    assert!(registry.get("bad-schema").expect("read lock").is_none());
}

// mvp-wit-and-runtime AC-3: tampered component binary is rejected with IntegrityError before load
#[test]
fn test_tampered_wasm_binary_returns_integrity_error() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "tamper-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;

    let locked =
        install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    // Flip one byte in the installed binary.
    let installed_wasm = registry.resolve_path(&locked.wasm_file);
    let mut bytes = fs::read(&installed_wasm).expect("read installed wasm");
    bytes[0] ^= 0xFF;
    fs::write(&installed_wasm, bytes).expect("tamper wasm");

    let err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "tamper-test".to_owned(),
        tool_name: "bump_counter".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("tampered binary must fail verification");

    assert!(matches!(err, RuntimeError::Integrity(_)));
    assert_eq!(err.category(), "IntegrityError");
}

// mvp-wit-and-runtime AC-4: each call executes in a fresh Store + Instance without memory leakage
#[test]
fn test_fresh_store_isolates_guest_memory_across_calls() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "isolation-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    for _ in 0..3 {
        let res = block_on(engine.call_tool(ExecutionRequest {
            registry: &registry,
            component_id: "isolation-test".to_owned(),
            tool_name: "bump_counter".to_owned(),
            input_json: "{}".to_owned(),
            context: default_ctx(),
            workspace_dir: None,
            host_config: HashMap::new(),
            cancel: CancellationHandle::new(),
            sqlite_overrides: Vec::new(),
        }))
        .expect("call bump_counter");

        // Every invocation must observe a fresh linear memory with counter == 1.
        assert_eq!(res.output_json, r#"{"count":1}"#);
        assert!(res.fuel_consumed > 0);
    }
}

// mvp-wit-and-runtime AC-5: WASI is deny-by-default and enforces scoped $WORKSPACE read/write preopens
#[test]
fn test_wasi_deny_by_default_blocks_fs_and_allows_scoped_workspace() {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let ws_dir = TempDir::new().expect("workspace tempdir");
    let outside_dir = TempDir::new().expect("outside tempdir");

    fs::write(ws_dir.path().join("hello.txt"), "inside-workspace").expect("write workspace file");
    let outside_file = outside_dir.path().join("secret.txt");
    fs::write(&outside_file, "outside-secret").expect("write outside file");

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    // 1. Zero filesystem permissions: cannot read workspace or outside files.
    let no_fs_manifest = r#"
id = "no-fs"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), no_fs_manifest)
        .expect("install no-fs");

    let denied_read = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "no-fs".to_owned(),
        tool_name: "read_workspace_file".to_owned(),
        input_json: r#"{"path":"/workspace/hello.txt"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("no-fs component must not read files");
    assert!(matches!(
        denied_read,
        RuntimeError::Invocation { ref code, .. } if code == "FS_DENIED"
    ));

    // 2. Read-only $WORKSPACE preopen: can read /workspace/hello.txt, cannot write or escape.
    let ro_manifest = r#"
id = "ro-fs"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = []
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), ro_manifest)
        .expect("install ro-fs");

    let ok_read = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "ro-fs".to_owned(),
        tool_name: "read_workspace_file".to_owned(),
        input_json: r#"{"path":"/workspace/hello.txt"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("read inside workspace");
    assert_eq!(ok_read.output_json, r#"{"content":"inside-workspace"}"#);

    let ro_write_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "ro-fs".to_owned(),
        tool_name: "write_workspace_file".to_owned(),
        input_json: r#"{"path":"/workspace/out.txt","content":"blocked"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("write must fail on read-only preopen");
    assert!(matches!(
        ro_write_err,
        RuntimeError::Invocation { ref code, .. } if code == "FS_DENIED"
    ));

    let escape_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "ro-fs".to_owned(),
        tool_name: "read_workspace_file".to_owned(),
        input_json: format!(r#"{{"path":"{}"}}"#, outside_file.display()),
        context: default_ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("reading host path outside workspace must fail");
    assert!(matches!(
        escape_err,
        RuntimeError::Invocation { ref code, .. } if code == "FS_DENIED"
    ));

    // 3. Read-write $WORKSPACE preopen: write succeeds inside workspace.
    let rw_manifest = r#"
id = "rw-fs"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = ["$WORKSPACE"]
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), rw_manifest)
        .expect("install rw-fs");

    let ok_write = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "rw-fs".to_owned(),
        tool_name: "write_workspace_file".to_owned(),
        input_json: r#"{"path":"/workspace/out.txt","content":"hello-rw"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("write inside rw workspace");
    assert_eq!(ok_write.output_json, r#"{"written":true}"#);
    assert_eq!(
        fs::read_to_string(ws_dir.path().join("out.txt")).expect("read written file"),
        "hello-rw"
    );

    // 4. Process execution permission is rejected with PermissionError.
    let proc_manifest = r#"
id = "proc-denied"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.process]
execute = true
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), proc_manifest)
        .expect("install proc-denied");

    let proc_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "proc-denied".to_owned(),
        tool_name: "bump_counter".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("process.execute=true must be denied");
    assert!(matches!(proc_err, RuntimeError::Permission(_)));
}

// mvp-wit-and-runtime AC-6: scoped wasmcp:config/get exposes declared keys only and fails when required keys are missing
#[test]
fn test_scoped_config_injection_and_missing_required_key() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "config-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[config]
required_keys = ["api_token"]
optional_keys = ["region"]
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest)
        .expect("install config-tool");

    // Missing required key fails deterministically before execution.
    let missing_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "config-tool".to_owned(),
        tool_name: "read_config".to_owned(),
        input_json: r#"{"key":"api_token"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("missing required key must fail");
    assert!(matches!(missing_err, RuntimeError::Manifest(_)));

    let host_config = HashMap::from([
        ("api_token".to_owned(), "tok-secret-value-123".into()),
        ("region".to_owned(), "eu-central-1".into()),
        ("undeclared_secret".to_owned(), "must-not-leak".into()),
    ]);

    let required_res = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "config-tool".to_owned(),
        tool_name: "read_config".to_owned(),
        input_json: r#"{"key":"api_token"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: host_config.clone(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("read required key");
    assert_eq!(
        required_res.output_json,
        r#"{"value":"tok-secret-value-123"}"#
    );

    let undeclared_res = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "config-tool".to_owned(),
        tool_name: "read_config".to_owned(),
        input_json: r#"{"key":"undeclared_secret"}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config,
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("read undeclared key returns null");
    assert_eq!(undeclared_res.output_json, r#"{"value":null}"#);
}

// mvp-wit-and-runtime AC-7: fuel cap stops CPU loop with ResourceLimitError
#[test]
fn test_fuel_limit_returns_resource_limit_error() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "fuel-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 5000
max_memory_mb = 64
max_fuel = 200000
max_output_bytes = 65536
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "fuel-test".to_owned(),
        tool_name: "spin_forever".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("fuel exhaustion must fail");
    assert!(matches!(err, RuntimeError::ResourceLimit(_)));
    assert_eq!(err.category(), "ResourceLimitError");
}

// mvp-wit-and-runtime AC-7: memory cap stops oversized linear memory allocation with ResourceLimitError
#[test]
fn test_memory_limit_returns_resource_limit_error() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "mem-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 5000
max_memory_mb = 8
max_fuel = 100000000
max_output_bytes = 65536
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "mem-test".to_owned(),
        tool_name: "allocate_memory".to_owned(),
        input_json: r#"{"megabytes":24}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("memory cap must stop 24MB allocation under 8MB limit");
    assert!(matches!(err, RuntimeError::ResourceLimit(_)));
    assert_eq!(err.category(), "ResourceLimitError");
}

// mvp-wit-and-runtime AC-7: Epoch Interruption enforces wall-clock timeout_ms on infinite CPU loops
#[test]
fn test_timeout_interrupts_infinite_loop() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "timeout-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 120
max_memory_mb = 64
max_fuel = 100000000000
max_output_bytes = 65536
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "timeout-test".to_owned(),
        tool_name: "spin_forever".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("infinite loop must time out");
    assert!(matches!(err, RuntimeError::Timeout { timeout_ms: 120 }));
    assert_eq!(err.category(), "TimeoutError");
}

// mvp-wit-and-runtime AC-7: cooperative CancellationHandle aborts running tool with CancelledError
#[test]
fn test_cancellation_aborts_running_tool() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "cancel-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[limits]
timeout_ms = 5000
max_memory_mb = 64
max_fuel = 100000000000
max_output_bytes = 65536
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let cancel = CancellationHandle::new();
    let cancel_trigger = cancel.clone();

    let err = block_on(async {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel_trigger.cancel();
        });
        engine
            .call_tool(ExecutionRequest {
                registry: &registry,
                component_id: "cancel-test".to_owned(),
                tool_name: "spin_forever".to_owned(),
                input_json: "{}".to_owned(),
                context: default_ctx(),
                workspace_dir: None,
                host_config: HashMap::new(),
                cancel,
                sqlite_overrides: Vec::new(),
            })
            .await
    })
    .expect_err("cancelled loop must abort");

    assert!(matches!(err, RuntimeError::Cancelled(_)));
    assert_eq!(err.category(), "CancelledError");
}

// mvp-wit-and-runtime AC-8: guest panic is safely contained as GuestTrap and engine stays healthy
#[test]
fn test_guest_trap_contained_as_runtime_error() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "trap-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "trap-test".to_owned(),
        tool_name: "trigger_panic".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("guest panic must be contained");
    assert!(matches!(err, RuntimeError::GuestTrap(_)));
    assert_eq!(err.category(), "RuntimeError");

    // Subsequent call on the same engine succeeds cleanly.
    let followup = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "trap-test".to_owned(),
        tool_name: "bump_counter".to_owned(),
        input_json: "{}".to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("engine must remain healthy after guest trap");
    assert_eq!(followup.output_json, r#"{"count":1}"#);
}

// mvp-wit-and-runtime AC-8: component domain tool-error preserves code, message, and retryable flag
#[test]
fn test_domain_error_preserves_retryable_flag() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let manifest = r#"
id = "domain-err-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let retryable_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "domain-err-test".to_owned(),
        tool_name: "fail_domain".to_owned(),
        input_json: r#"{"retryable":true}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("domain error expected");

    assert!(matches!(
        retryable_err,
        RuntimeError::Invocation {
            ref code,
            retryable: true,
            ..
        } if code == "E_DOMAIN"
    ));

    let permanent_err = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "domain-err-test".to_owned(),
        tool_name: "fail_domain".to_owned(),
        input_json: r#"{"retryable":false}"#.to_owned(),
        context: default_ctx(),
        workspace_dir: None,
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect_err("permanent domain error expected");

    assert!(matches!(
        permanent_err,
        RuntimeError::Invocation {
            ref code,
            retryable: false,
            ..
        } if code == "E_DOMAIN"
    ));
}

// mvp-wit-and-runtime AC-9: guest wasmcp:logging and runtime telemetry are correlated and redacted
#[test]
fn test_guest_logging_is_correlated_and_redacted() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
        .expect("create engine");

    let manifest = r#"
id = "log-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[config]
required_keys = ["api_token"]
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest).expect("install");

    let secret = "my-injected-secret-987654";
    let host_config = HashMap::from([("api_token".to_owned(), secret.into())]);

    let res = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "log-test".to_owned(),
        tool_name: "emit_log".to_owned(),
        input_json: format!(r#"{{"message":"secret={secret} header=Bearer abcdef1234567890"}}"#),
        context: default_ctx(),
        workspace_dir: None,
        host_config,
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("emit_log succeeds");
    assert_eq!(res.output_json, r#"{"logged":true}"#);

    let raw_lines = sink.lines();
    for line in &raw_lines {
        assert!(
            !line.contains(secret),
            "injected secret leaked in telemetry"
        );
        assert!(
            !line.contains("abcdef1234567890"),
            "bearer token leaked in telemetry"
        );
    }

    let events = sink.events();
    assert!(events.iter().any(|e| e.event_type == EventType::ToolInvoke));
    let guest_log = events
        .iter()
        .find(|e| e.event_type == EventType::GuestLog)
        .expect("guest log event emitted");
    assert_eq!(guest_log.schema_version, SCHEMA_VERSION);
    assert_eq!(guest_log.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(guest_log.component.as_deref(), Some("log-test"));
    assert_eq!(guest_log.tool.as_deref(), Some("emit_log"));
    assert!(
        guest_log
            .message
            .as_deref()
            .unwrap_or_default()
            .contains(REDACTED)
    );

    let complete = events
        .iter()
        .find(|e| e.event_type == EventType::ToolComplete)
        .expect("tool.complete event emitted");
    assert_eq!(complete.status, "ok");
    assert!(complete.duration_ms.is_some());
    assert!(complete.fuel_consumed.unwrap_or(0) > 0);
}

// mvp-wit-and-runtime AC-10: tool_overrides allow tightening safety hints and reject any weakening
#[test]
fn test_tool_overrides_allow_tightening_and_reject_weakening() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    // Tightening read_only -> mutating + requires_approval=true + custom max_output_bytes succeeds.
    let tightening_manifest = r#"
id = "tighten-ok"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[tool_overrides.bump_counter]
access_level = "mutating"
requires_approval = true
open_world = true
max_output_bytes = 131072
"#;
    let locked = install_with_manifest(
        &registry,
        &engine,
        valid_fixture_wasm(),
        tightening_manifest,
    )
    .expect("tightening override must succeed");
    let bump = locked
        .tools
        .iter()
        .find(|t| t.name == "bump_counter")
        .expect("bump_counter present");
    assert_eq!(bump.access_level, AccessLevel::Mutating);
    assert!(bump.requires_approval);
    assert!(bump.open_world);

    // Weakening destructive -> mutating must fail with ManifestError.
    let weaken_access = r#"
id = "weaken-access"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[tool_overrides.fail_domain]
access_level = "mutating"
"#;
    let err = install_with_manifest(&registry, &engine, valid_fixture_wasm(), weaken_access)
        .expect_err("weakening access_level must fail");
    assert!(matches!(err, RuntimeError::Manifest(_)));

    // Weakening requires_approval true -> false must fail with ManifestError.
    let weaken_approval = r#"
id = "weaken-approval"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[tool_overrides.fail_domain]
requires_approval = false
"#;
    let err = install_with_manifest(&registry, &engine, valid_fixture_wasm(), weaken_approval)
        .expect_err("weakening requires_approval must fail");
    assert!(matches!(err, RuntimeError::Manifest(_)));

    // Weakening open_world true -> false must fail with ManifestError.
    let weaken_open_world = r#"
id = "weaken-open-world"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[tool_overrides.fail_domain]
open_world = false
"#;
    let err = install_with_manifest(&registry, &engine, valid_fixture_wasm(), weaken_open_world)
        .expect_err("weakening open_world must fail");
    assert!(matches!(err, RuntimeError::Manifest(_)));

    // Unknown tool in tool_overrides must fail with ManifestError.
    let unknown_tool = ComponentManifest::parse_toml(
        r#"
id = "unknown-override"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[tool_overrides.nonexistent_tool]
requires_approval = true
"#,
    )
    .expect("manifest syntax valid");
    let err = unknown_tool
        .apply_tool_overrides(&locked.tools)
        .expect_err("unknown tool override must fail");
    assert!(matches!(err, RuntimeError::Manifest(_)));
}

// encrypted-secret-store AC-6: an error returned by a component reaches the caller without config values
#[test]
fn test_component_error_is_redacted_for_caller() {
    let tmp = TempDir::new().expect("tempdir");
    let registry = Registry::open(tmp.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");
    let manifest = r#"
id = "config-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[config]
required_keys = ["api_token"]
optional_keys = ["tool_mode"]
"#;
    install_with_manifest(&registry, &engine, valid_fixture_wasm(), manifest)
        .expect("install config-tool");
    let fail_with = |leak_key: &str| {
        block_on(engine.call_tool(ExecutionRequest {
            registry: &registry,
            component_id: "config-tool".to_owned(),
            tool_name: "fail_domain".to_owned(),
            input_json: format!(r#"{{"retryable":true,"leak_key":"{leak_key}"}}"#),
            context: default_ctx(),
            workspace_dir: None,
            host_config: HashMap::from([
                ("api_token".to_owned(), "leaky-value-77".into()),
                ("tool_mode".to_owned(), "fail".into()),
            ]),
            cancel: CancellationHandle::new(),
            sqlite_overrides: Vec::new(),
        }))
        .expect_err("domain error")
    };
    let err = fail_with("api_token");
    assert!(matches!(
        err,
        RuntimeError::Invocation {
            retryable: true,
            ..
        }
    ));
    let shown = format!("{err} {err:?}");
    assert!(shown.contains("failure for [REDACTED]"), "{shown}");
    assert!(!shown.contains("leaky-value-77"), "{shown}");

    // A mode is no secret: neither its value nor other text that contains it is cut.
    let shown = fail_with("tool_mode").to_string();
    assert!(shown.contains("domain failure for fail"), "{shown}");
}
