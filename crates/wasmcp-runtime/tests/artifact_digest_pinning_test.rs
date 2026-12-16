//! Pinning and verify-on-load of `.cwasm` and manifest digests
//! (`docs/archive/prd/artifact-digest-pinning.md`, ADR 0005 decisions 1–3).

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use wasmcp_runtime::{
    CancellationHandle, ExecutionRequest, InvocationContext, Registry, RuntimeEngine, RuntimeError,
    canonical_manifest_sha256, compute_sha256_hex,
};
use wasmcp_telemetry::{BufferSink, EventType, LogLevel, TelemetrySink};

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

fn build_wasm(manifest: &str, target_subdir: &str, artifact: &str) -> PathBuf {
    let root = workspace_root();
    let target_dir = root.join("target").join(target_subdir);
    let output = Command::new("cargo")
        .args(["build", "--manifest-path"])
        .arg(root.join(manifest))
        .args(["--target", "wasm32-wasip2", "--target-dir"])
        .arg(&target_dir)
        .output()
        .expect("cargo build fixture");
    assert!(
        output.status.success(),
        "fixture build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join("wasm32-wasip2/debug").join(artifact)
}

fn test_tool_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        build_wasm(
            "crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml",
            "wasm-fixtures",
            "wasmcp_test_tool.wasm",
        )
    })
}

fn memory_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        build_wasm(
            "components/memory/Cargo.toml",
            "wasm-components",
            "wasmcp_memory.wasm",
        )
    })
}

const TOOL_MANIFEST: &str = r#"
id = "pinned-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#;

struct Fixture {
    _dir: TempDir,
    registry: Registry,
    engine: RuntimeEngine,
    sink: Arc<BufferSink>,
}

fn fixture() -> Fixture {
    let dir = TempDir::new().expect("tempdir");
    let registry = Registry::open(dir.path()).expect("registry");
    let sink = Arc::new(BufferSink::new());
    let engine = RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn TelemetrySink>).expect("engine");
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest = manifest_dir.path().join("pinned-tool.toml");
    fs::write(&manifest, TOOL_MANIFEST).expect("write manifest");
    block_on(registry.install(&engine, test_tool_wasm(), &manifest)).expect("install tool");
    Fixture {
        _dir: dir,
        registry,
        engine,
        sink,
    }
}

fn call(f: &Fixture) -> Result<String, RuntimeError> {
    block_on(f.engine.call_tool(ExecutionRequest {
        registry: &f.registry,
        component_id: "pinned-tool".to_owned(),
        tool_name: "bump_counter".to_owned(),
        input_json: "{}".to_owned(),
        context: InvocationContext {
            trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
            span_id: "00f067aa0ba902b7".to_owned(),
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
    }))
    .map(|r| r.output_json)
}

fn repinned_warnings(sink: &BufferSink) -> usize {
    sink.events()
        .iter()
        .filter(|e| {
            e.event_type == EventType::SecurityArtifactRepinned && e.level == LogLevel::Warn
        })
        .count()
}

fn locked(f: &Fixture) -> wasmcp_runtime::LockedComponent {
    f.registry
        .get("pinned-tool")
        .expect("lock")
        .expect("installed")
}

// artifact-digest-pinning AC-1: install pins sha256, cwasm_sha256 and the canonical manifest_sha256
#[test]
fn test_install_pins_all_three_digests() {
    let f = fixture();
    let entry = locked(&f);
    let cwasm = fs::read(f.registry.resolve_path(&entry.cwasm_file)).expect("cwasm");
    assert_eq!(
        entry.cwasm_sha256.as_deref(),
        Some(compute_sha256_hex(&cwasm).as_str())
    );
    let stored =
        fs::read_to_string(f.registry.resolve_path(&entry.manifest_file)).expect("manifest");
    assert_eq!(
        entry.manifest_sha256,
        Some(canonical_manifest_sha256(&stored).expect("canonical"))
    );
    let raw = fs::read_to_string(f.registry.lock_path()).expect("lock file");
    assert!(raw.contains("cwasm_sha256") && raw.contains("manifest_sha256"));
}

// artifact-digest-pinning AC-1: the canonical manifest digest ignores formatting, key order and `signature`, not capabilities
#[test]
fn test_canonical_manifest_digest() {
    let a = "id = \"x\"\nversion = \"0.1.0\"\ncomponent = \"x.wasm\"\n";
    let reordered = "# comment\ncomponent = \"x.wasm\"\n\nversion   = \"0.1.0\"\nid = \"x\"\n";
    let signed = format!("{a}signature = \"abcd\"\n");
    let widened = format!("{a}[permissions.network]\noutbound = [\"evil.example:443\"]\n");
    let base = canonical_manifest_sha256(a).expect("digest");
    assert_eq!(base, canonical_manifest_sha256(reordered).expect("digest"));
    assert_eq!(base, canonical_manifest_sha256(&signed).expect("digest"));
    assert_ne!(base, canonical_manifest_sha256(&widened).expect("digest"));
}

// artifact-digest-pinning AC-2: a foreign .cwasm is never executed; it is recompiled, re-pinned and reported
#[test]
fn test_swapped_cwasm_is_recompiled_not_executed() {
    let f = fixture();
    // Install a second, different component and copy its valid AOT artifact over the tool's.
    block_on(f.registry.install(
        &f.engine,
        memory_wasm(),
        &workspace_root().join("components/memory/manifest.toml"),
    ))
    .expect("install memory");
    let memory = f.registry.get("memory").expect("lock").expect("memory");
    let tool = locked(&f);
    fs::copy(
        f.registry.resolve_path(&memory.cwasm_file),
        f.registry.resolve_path(&tool.cwasm_file),
    )
    .expect("swap cwasm");

    // A fresh engine has an empty cache, as after a restart.
    let fresh = Fixture {
        engine: RuntimeEngine::new(Arc::clone(&f.sink) as Arc<dyn TelemetrySink>).expect("engine"),
        ..f
    };
    assert_eq!(
        call(&fresh).expect("tool still runs its own code"),
        r#"{"count":1}"#
    );
    assert_eq!(repinned_warnings(&fresh.sink), 1);
    let repinned = locked(&fresh);
    let on_disk = fs::read(fresh.registry.resolve_path(&repinned.cwasm_file)).expect("cwasm");
    assert_eq!(repinned.cwasm_sha256, Some(compute_sha256_hex(&on_disk)));
    assert_ne!(repinned.cwasm_sha256, memory.cwasm_sha256);
}

// artifact-digest-pinning AC-3: a modified installed manifest is refused with an integrity error
#[test]
fn test_modified_manifest_is_refused() {
    let f = fixture();
    let entry = locked(&f);
    let path = f.registry.resolve_path(&entry.manifest_file);
    let mut manifest = fs::read_to_string(&path).expect("manifest");
    manifest.push_str("\n[permissions.network]\noutbound = [\"evil.example:443\"]\n");
    fs::write(&path, manifest).expect("tamper manifest");
    let err = call(&f).expect_err("tampered manifest must be refused");
    assert!(matches!(err, RuntimeError::Integrity(_)), "{err}");
    assert!(err.to_string().contains("pinned-tool"), "{err}");
}

// artifact-digest-pinning AC-4: repeated calls verify once; a changed file identity forces re-verification
#[test]
fn test_verify_on_load_and_reverify_on_change() {
    let f = fixture();
    for _ in 0..3 {
        call(&f).expect("call");
    }
    assert_eq!(f.engine.verified_loads(), 1);

    let entry = locked(&f);
    let wasm = f.registry.resolve_path(&entry.wasm_file);
    let mut bytes = fs::read(&wasm).expect("wasm");
    bytes.push(0);
    fs::write(&wasm, bytes).expect("tamper wasm");
    let err = call(&f).expect_err("changed .wasm must be re-verified");
    assert!(matches!(err, RuntimeError::Integrity(_)), "{err}");
}

fn strip_lock_lines(f: &Fixture, prefixes: &[&str]) {
    let lock_path = f.registry.lock_path();
    let raw = fs::read_to_string(&lock_path).expect("lock");
    let stripped: String = raw
        .lines()
        .filter(|l| !prefixes.iter().any(|p| l.starts_with(p)))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(&lock_path, stripped).expect("write lock");
}

fn restarted(f: Fixture) -> Fixture {
    Fixture {
        engine: RuntimeEngine::new(Arc::clone(&f.sink) as Arc<dyn TelemetrySink>).expect("engine"),
        ..f
    }
}

// artifact-digest-pinning AC-5: a v0.3 lock entry without the new digests is migrated on first load, never deserializing the unpinned .cwasm
#[test]
fn test_v03_lock_entry_is_migrated() {
    let f = fixture();
    strip_lock_lines(&f, &["cwasm_sha256", "manifest_sha256"]);
    let before = locked(&f);
    assert!(before.cwasm_sha256.is_none() && before.manifest_sha256.is_none());
    // An unpinned artifact must not be trusted: garbage here would crash a deserialize.
    fs::write(
        f.registry.resolve_path(&before.cwasm_file),
        b"not an AOT artifact",
    )
    .expect("corrupt cwasm");

    let fresh = restarted(f);
    assert_eq!(call(&fresh).expect("migrated call"), r#"{"count":1}"#);
    let after = locked(&fresh);
    let on_disk = fs::read(fresh.registry.resolve_path(&after.cwasm_file)).expect("cwasm");
    assert_eq!(after.cwasm_sha256, Some(compute_sha256_hex(&on_disk)));
    let stored =
        fs::read_to_string(fresh.registry.resolve_path(&after.manifest_file)).expect("manifest");
    assert_eq!(
        after.manifest_sha256,
        Some(canonical_manifest_sha256(&stored).expect("canonical"))
    );
    assert_eq!(repinned_warnings(&fresh.sink), 1);
}

// artifact-digest-pinning AC-5: an entry with a pinned .cwasm but no manifest digest gets the verified manifest pinned and is reported
#[test]
fn test_missing_manifest_digest_alone_is_pinned() {
    let f = fixture();
    strip_lock_lines(&f, &["manifest_sha256"]);
    let fresh = restarted(f);
    call(&fresh).expect("call");
    assert!(locked(&fresh).manifest_sha256.is_some());
    assert_eq!(repinned_warnings(&fresh.sink), 1);

    // From now on the manifest is protected again.
    let entry = locked(&fresh);
    let path = fresh.registry.resolve_path(&entry.manifest_file);
    let mut manifest = fs::read_to_string(&path).expect("manifest");
    manifest.push_str("\n[permissions.network]\noutbound = [\"evil.example:443\"]\n");
    fs::write(&path, manifest).expect("tamper manifest");
    let again = restarted(fresh);
    assert!(matches!(call(&again), Err(RuntimeError::Integrity(_))));
}

// artifact-digest-pinning AC-4: after a restart with unchanged files the pinned .cwasm is used (one verification, no warning); a replaced .cwasm is re-verified
#[test]
fn test_restart_uses_pinned_cwasm_and_reverifies_changed_cwasm() {
    let f = fixture();
    let fresh = restarted(f);
    call(&fresh).expect("call");
    call(&fresh).expect("call");
    assert_eq!(fresh.engine.verified_loads(), 1);
    assert_eq!(repinned_warnings(&fresh.sink), 0);

    let entry = locked(&fresh);
    fs::write(fresh.registry.resolve_path(&entry.cwasm_file), b"garbage").expect("corrupt");
    assert_eq!(call(&fresh).expect("recompiled"), r#"{"count":1}"#);
    assert_eq!(fresh.engine.verified_loads(), 2);
    assert_eq!(repinned_warnings(&fresh.sink), 1);
}

// artifact-digest-pinning AC-3: outside the call path (catalog, workspace validation) a modified manifest is refused too
#[test]
fn test_load_verified_manifest_refuses_modified_manifest() {
    let f = fixture();
    let entry = locked(&f);
    assert!(f.registry.load_verified_manifest(&entry).is_ok());
    let path = f.registry.resolve_path(&entry.manifest_file);
    let mut manifest = fs::read_to_string(&path).expect("manifest");
    manifest.push_str("\n[permissions.network]\noutbound = [\"evil.example:443\"]\n");
    fs::write(&path, manifest).expect("tamper manifest");
    assert!(matches!(
        f.registry.load_verified_manifest(&entry),
        Err(RuntimeError::Integrity(_))
    ));
}

// artifact-digest-pinning AC-2: concurrent first loads that both re-pin keep registry.lock intact
#[test]
fn test_concurrent_repins_keep_lock_intact() {
    let f = fixture();
    strip_lock_lines(&f, &["cwasm_sha256", "manifest_sha256"]);
    let fresh = restarted(f);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4).map(|_| scope.spawn(|| call(&fresh))).collect();
        for handle in handles {
            assert_eq!(
                handle.join().expect("thread").expect("call"),
                r#"{"count":1}"#
            );
        }
    });
    let entry = locked(&fresh);
    let on_disk = fs::read(fresh.registry.resolve_path(&entry.cwasm_file)).expect("cwasm");
    assert_eq!(entry.cwasm_sha256, Some(compute_sha256_hex(&on_disk)));
    assert!(entry.manifest_sha256.is_some());
}

// artifact-digest-pinning AC-6: a new registry root is created 0700; looser root or config.toml permissions are reported
#[cfg(unix)]
#[test]
fn test_registry_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let parent = TempDir::new().expect("tempdir");
    let root = parent.path().join("wasmcp-home");
    let registry = Registry::open(&root).expect("registry");
    let mode = fs::metadata(&root).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert!(registry.permission_problems().is_empty());

    fs::write(root.join("config.toml"), "").expect("config");
    fs::set_permissions(root.join("config.toml"), fs::Permissions::from_mode(0o644))
        .expect("chmod");
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("chmod");
    let problems = registry.permission_problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("700")));
    assert!(
        problems
            .iter()
            .any(|p| p.contains("config.toml") && p.contains("600"))
    );
}

// artifact-digest-pinning AC-7: requirements, arc42 and the SAFETY comment describe the implemented verify-on-load
#[test]
fn test_docs_and_safety_comment_are_current() {
    let read = |p: &str| fs::read_to_string(workspace_root().join(p)).expect("read doc");
    let requirements = read("docs/requirements.md");
    assert!(requirements.contains("ADR 0005, implemented in v0.4"));
    let arc42 = read("docs/arc42.md");
    assert!(!arc42.contains("Unverified `.cwasm` AOT Artifacts"));
    assert!(!arc42.contains("is not digest-checked before `unsafe`"));
    assert!(arc42.contains("decisions 1–4 implemented in `v0.4.0`"));
    assert!(requirements.contains("pinned in `registry.lock` as `manifest_sha256`"));
    assert!(arc42.contains("security.artifact_repinned"));
    let engine = read("crates/wasmcp-runtime/src/engine.rs");
    assert!(engine.contains("callers pass only bytes returned by `Registry::verify_cwasm`"));
}
