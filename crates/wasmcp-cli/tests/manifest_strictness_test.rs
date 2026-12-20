use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use wasmcp_runtime::{
    Registry, RuntimeEngine, RuntimeError, SigningKeyPair, canonical_manifest_sha256,
};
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

fn private_registry() -> TempDir {
    let dir = TempDir::new().expect("registry tempdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod 700");
    }
    dir
}

fn wasmcp_cmd(registry: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmcp"));
    cmd.arg("--registry").arg(registry);
    cmd
}

fn fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
        let target_dir = root.join("target/wasm-fixtures");
        let output = Command::new("cargo")
            .args(["build", "--manifest-path"])
            .arg(&manifest_path)
            .args(["--target", "wasm32-wasip2", "--target-dir"])
            .arg(&target_dir)
            .output()
            .expect("build fixture");
        assert!(
            output.status.success(),
            "fixture build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

fn write_signing_key(dir: &Path) -> PathBuf {
    let pair = SigningKeyPair::generate().expect("generate keypair");
    let key_path = dir.join("signing.key");
    fs::write(&key_path, format!("{}\n", pair.secret_key_hex())).expect("write signing key");
    key_path
}

fn unknown_key_manifest() -> &'static str {
    r#"
id = "demo"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.network]
outboud = ["example.com:443"]
"#
}

// manifest-strictness AC-1: wasmcp validate refuses an unknown manifest key and names it
#[test]
fn test_cli_validate_rejects_unknown_manifest_key() {
    let reg = private_registry();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("unknown.toml");
    fs::write(&manifest_path, unknown_key_manifest()).expect("write manifest");

    let out = wasmcp_cmd(reg.path())
        .args(["validate", manifest_path.to_str().expect("utf8")])
        .output()
        .expect("run validate");
    assert!(
        !out.status.success(),
        "validate must refuse an unknown manifest key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("outboud"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
    let path_str = manifest_path.display().to_string();
    assert!(
        combined.contains(&format!("invalid manifest file `{path_str}`:")),
        "{combined}"
    );
    assert!(combined.contains("invalid manifest (line "), "{combined}");
}

// manifest-strictness AC-1: wasmcp sign refuses an unknown manifest key and names it
#[test]
fn test_cli_sign_rejects_unknown_manifest_key() {
    let reg = private_registry();
    let work = TempDir::new().expect("work dir");
    let manifest_path = work.path().join("unknown.toml");
    fs::write(&manifest_path, unknown_key_manifest()).expect("write manifest");
    let key_path = write_signing_key(work.path());

    let out = wasmcp_cmd(reg.path())
        .args([
            "sign",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--key",
            key_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run sign");
    assert!(
        !out.status.success(),
        "sign must refuse an unknown manifest key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("outboud"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
    let path_str = manifest_path.display().to_string();
    assert!(
        combined.contains(&format!("invalid manifest file `{path_str}`:")),
        "{combined}"
    );
    assert!(combined.contains("invalid manifest (line "), "{combined}");
}

// manifest-strictness AC-1: wasmcp sign --in-place refuses an unknown manifest key and leaves the file unchanged
#[test]
fn test_cli_sign_in_place_leaves_manifest_unchanged() {
    let reg = private_registry();
    let work = TempDir::new().expect("work dir");
    let manifest_path = work.path().join("unknown.toml");
    let original = unknown_key_manifest();
    fs::write(&manifest_path, original).expect("write manifest");
    let key_path = write_signing_key(work.path());

    let out = wasmcp_cmd(reg.path())
        .args([
            "sign",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--key",
            key_path.to_str().expect("utf8"),
            "--in-place",
        ])
        .output()
        .expect("run sign --in-place");
    assert!(
        !out.status.success(),
        "sign --in-place must refuse an unknown manifest key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("outboud"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
    let path_str = manifest_path.display().to_string();
    assert!(
        combined.contains(&format!("invalid manifest file `{path_str}`:")),
        "{combined}"
    );
    assert_eq!(
        fs::read_to_string(&manifest_path).expect("read manifest"),
        original,
        "sign --in-place must leave a refused manifest unchanged"
    );
}

fn run_serve_to_failure(reg: &Path) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .arg("--registry")
        .arg(reg)
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("serve was not refused: the server kept running");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(!status.success(), "serve must fail");
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().expect("stderr"), &mut stderr)
        .expect("read stderr");
    stderr
}

// manifest-strictness AC-2: a stored manifest with an unknown key and matching digest fails load and CLI list; remove still works
#[test]
fn test_stored_manifest_unknown_key_is_refused_and_remove_still_works() {
    let reg = private_registry();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("test-tool.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#,
    )
    .expect("write manifest");

    let registry = Registry::open(reg.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");
    block_on(registry.install(&engine, fixture_wasm(), &manifest_path))
        .expect("install valid component");

    let entry = registry
        .get("test-tool")
        .expect("load lock")
        .expect("installed component");
    let old_digest = entry
        .manifest_sha256
        .clone()
        .expect("pinned manifest digest");
    let stored_path = registry.resolve_path(&entry.manifest_file);
    let stored = fs::read_to_string(&stored_path).expect("read stored manifest");
    let tampered = format!("{stored}\n[config]\nsecret_key = [\"api_key\"]\n");
    fs::write(&stored_path, &tampered).expect("write tampered manifest");
    let new_digest = canonical_manifest_sha256(&tampered).expect("canonical digest");

    let lock_path = registry.lock_path();
    let lock_raw = fs::read_to_string(&lock_path).expect("read registry.lock");
    assert!(lock_raw.contains(&old_digest), "{lock_raw}");
    let updated = lock_raw.replace(&old_digest, &new_digest);
    fs::write(&lock_path, updated).expect("update registry.lock");
    let entry = registry
        .get("test-tool")
        .expect("load lock")
        .expect("installed component");
    assert_eq!(entry.manifest_sha256.as_deref(), Some(new_digest.as_str()));

    let err = registry
        .load_verified_manifest(&entry)
        .expect_err("unknown key in stored manifest must be refused");
    assert!(
        matches!(&err, RuntimeError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    let expected_prefix = format!(
        "invalid stored manifest of component `test-tool` (`{}`)",
        stored_path.display()
    );
    assert!(msg.contains(&expected_prefix), "{msg}");
    assert!(msg.contains("secret_key"), "{msg}");
    assert!(
        msg.contains(
            "reinstall the component with a corrected manifest or run `wasmcp remove test-tool`"
        ),
        "{msg}"
    );

    let out = wasmcp_cmd(reg.path())
        .arg("list")
        .output()
        .expect("run list");
    assert!(
        !out.status.success(),
        "list must refuse a stored manifest with an unknown key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains(&expected_prefix), "{combined}");
    assert!(combined.contains("secret_key"), "{combined}");
    assert!(combined.contains("wasmcp remove test-tool"), "{combined}");

    let serve_err = run_serve_to_failure(reg.path());
    assert!(serve_err.contains(&expected_prefix), "{serve_err}");
    assert!(serve_err.contains("secret_key"), "{serve_err}");

    let info = wasmcp_cmd(reg.path())
        .args(["info", "test-tool"])
        .output()
        .expect("run info");
    assert!(
        !info.status.success(),
        "info must refuse a stored manifest with an unknown key"
    );
    let info_combined = format!(
        "{}{}",
        String::from_utf8_lossy(&info.stdout),
        String::from_utf8_lossy(&info.stderr)
    );
    assert!(info_combined.contains(&expected_prefix), "{info_combined}");
    assert!(info_combined.contains("secret_key"), "{info_combined}");

    let doctor = wasmcp_cmd(reg.path())
        .arg("doctor")
        .output()
        .expect("run doctor");
    assert!(
        !doctor.status.success(),
        "doctor must refuse a stored manifest with an unknown key"
    );
    let doctor_combined = format!(
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(
        doctor_combined.contains(&expected_prefix),
        "{doctor_combined}"
    );
    assert!(doctor_combined.contains("secret_key"), "{doctor_combined}");
    assert!(doctor_combined.contains("test-tool"), "{doctor_combined}");

    let call = wasmcp_cmd(reg.path())
        .args(["call", "bump_counter", "--input", "{}"])
        .output()
        .expect("run call");
    assert!(
        !call.status.success(),
        "call must refuse a stored manifest with an unknown key"
    );
    let call_combined = format!(
        "{}{}",
        String::from_utf8_lossy(&call.stdout),
        String::from_utf8_lossy(&call.stderr)
    );
    assert!(call_combined.contains(&expected_prefix), "{call_combined}");
    assert!(call_combined.contains("secret_key"), "{call_combined}");

    assert!(
        registry.remove("test-tool").expect("remove component"),
        "remove must succeed"
    );
    assert!(registry.get("test-tool").expect("load lock").is_none());
    assert!(!stored_path.exists());
}

fn valid_test_tool_manifest(dir: &Path) -> PathBuf {
    let manifest_path = dir.join("test-tool.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"
"#,
    )
    .expect("write manifest");
    manifest_path
}

fn install_test_tool(reg: &Path, manifest_path: &Path) {
    let registry = Registry::open(reg).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");
    block_on(registry.install(&engine, fixture_wasm(), manifest_path))
        .expect("install valid component");
}

fn store_broken_manifest(reg: &Path) -> PathBuf {
    let registry = Registry::open(reg).expect("open registry");
    let entry = registry
        .get("test-tool")
        .expect("load lock")
        .expect("installed component");
    let old_digest = entry
        .manifest_sha256
        .clone()
        .expect("pinned manifest digest");
    let stored_path = registry.resolve_path(&entry.manifest_file);
    let stored = fs::read_to_string(&stored_path).expect("read stored manifest");
    let tampered = format!("{stored}\n[config]\nsecret_key = [\"api_key\"]\n");
    fs::write(&stored_path, &tampered).expect("write tampered manifest");
    let new_digest = canonical_manifest_sha256(&tampered).expect("canonical digest");
    let lock_path = registry.lock_path();
    let lock_raw = fs::read_to_string(&lock_path).expect("read registry.lock");
    assert!(lock_raw.contains(&old_digest), "{lock_raw}");
    let updated = lock_raw.replace(&old_digest, &new_digest);
    fs::write(&lock_path, updated).expect("update registry.lock");
    stored_path
}

// manifest-strictness AC-1: wasmcp install refuses an unknown manifest key, names the file, and installs nothing
#[test]
fn test_cli_install_rejects_unknown_manifest_key() {
    let reg = private_registry();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("unknown.toml");
    fs::write(&manifest_path, unknown_key_manifest()).expect("write manifest");

    let out = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run install");
    assert!(
        !out.status.success(),
        "install must refuse an unknown manifest key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("outboud"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
    let path_str = manifest_path.display().to_string();
    assert!(
        combined.contains(&format!("invalid manifest file `{path_str}`:")),
        "{combined}"
    );
    assert!(combined.contains("invalid manifest (line "), "{combined}");

    let list = wasmcp_cmd(reg.path())
        .arg("list")
        .output()
        .expect("run list");
    assert!(
        list.status.success(),
        "list after refused install failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_out = format!(
        "{}{}",
        String::from_utf8_lossy(&list.stdout),
        String::from_utf8_lossy(&list.stderr)
    );
    assert!(!list_out.contains("demo"), "{list_out}");
    let lock_path = reg.path().join("registry.lock");
    if lock_path.exists() {
        let lock = fs::read_to_string(&lock_path).expect("read registry.lock");
        assert!(!lock.contains("demo"), "{lock}");
    }
}

// manifest-strictness AC-2: installing a corrected manifest over a broken component succeeds and list works again
#[test]
fn test_reinstall_over_broken_stored_manifest_restores_list() {
    let reg = private_registry();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = valid_test_tool_manifest(manifest_dir.path());
    install_test_tool(reg.path(), &manifest_path);
    let stored_path = store_broken_manifest(reg.path());

    let broken_list = wasmcp_cmd(reg.path())
        .arg("list")
        .output()
        .expect("run list");
    assert!(
        !broken_list.status.success(),
        "list must fail on a stored manifest with an unknown key"
    );

    let reinstall = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run install");
    assert!(
        reinstall.status.success(),
        "reinstall over broken component failed: {}",
        String::from_utf8_lossy(&reinstall.stderr)
    );
    let stored_after = fs::read_to_string(&stored_path).expect("read stored manifest");
    assert!(!stored_after.contains("secret_key"), "{stored_after}");

    let list = wasmcp_cmd(reg.path())
        .arg("list")
        .output()
        .expect("run list");
    assert!(
        list.status.success(),
        "list after reinstall failed: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_stdout = String::from_utf8_lossy(&list.stdout);
    assert!(list_stdout.contains("bump_counter"), "{list_stdout}");
}
