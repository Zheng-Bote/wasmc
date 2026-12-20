//! Component manifests refuse unknown keys (ADR 0019, issue #150).

use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use tempfile::TempDir;
use wasmcp_runtime::{ComponentManifest, Registry, RuntimeEngine, RuntimeError};
use wasmcp_telemetry::BufferSink;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

// manifest-strictness AC-1: Registry::install refuses a manifest with an unknown key and leaves no lock entry
#[test]
fn test_registry_install_refuses_unknown_manifest_key() {
    let reg_dir = TempDir::new().expect("reg tempdir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");
    let manifest_dir = TempDir::new().expect("manifest tempdir");
    let manifest_path = manifest_dir.path().join("bad.toml");
    fs::write(
        &manifest_path,
        r#"
id = "bad-tool"
version = "0.1.0"
component = "bad.wasm"

[config]
secret_key = ["api_key"]
"#,
    )
    .expect("write manifest");

    let err = block_on(registry.install(
        &engine,
        &manifest_dir.path().join("missing.wasm"),
        &manifest_path,
    ))
    .expect_err("unknown key must be refused");
    assert!(
        matches!(&err, RuntimeError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("secret_key"), "{msg}");
    assert!(msg.contains("unknown field"), "{msg}");
    let lock = registry.load_lock().expect("load lock");
    assert!(!lock.components.contains_key("bad-tool"));
}

// manifest-strictness AC-3: every built-in component manifest parses and passes outbound validation
#[test]
fn test_builtin_component_manifests_parse_and_validate_outbound() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../components");
    let mut checked = 0;
    for entry in fs::read_dir(&root).expect("components dir") {
        let entry = entry.expect("components entry");
        let manifest_path = entry.path().join("manifest.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        let manifest = ComponentManifest::parse_toml(&raw)
            .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        manifest
            .validate_outbound()
            .unwrap_or_else(|e| panic!("{}: {e}", manifest_path.display()));
        checked += 1;
    }
    assert!(checked > 0, "no components/*/manifest.toml found");
}
