//! Signature payload v2 over the canonical manifest
//! (`docs/archive/prd/manifest-signature-v2.md`, ADR 0005 decision 4).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use wasmcp_runtime::{
    CancellationHandle, ExecutionRequest, InstallOptions, InvocationContext, Registry,
    RuntimeEngine, RuntimeError, SigningKeyPair, SqliteMode, TRUSTED_KEYS_FILENAME,
    canonical_manifest_sha256, compute_sha256_hex,
};
use wasmcp_telemetry::{BufferSink, EventType, TelemetrySink};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn test_tool_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let target_dir = root.join("target/wasm-fixtures");
        let output = Command::new("cargo")
            .args(["build", "--manifest-path"])
            .arg(root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml"))
            .args(["--target", "wasm32-wasip2", "--target-dir"])
            .arg(&target_dir)
            .output()
            .expect("cargo build fixture");
        assert!(
            output.status.success(),
            "fixture build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
}

fn wasm_sha() -> String {
    compute_sha256_hex(&fs::read(test_tool_wasm()).expect("read wasm"))
}

fn unsigned_manifest(key: &SigningKeyPair, extra: &str) -> String {
    format!(
        "id = \"signed-tool\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\nsha256 = \"{}\"\nsigner_public_key = \"{}\"\n{extra}",
        wasm_sha(),
        key.public_key_hex()
    )
}

/// Inserts `signature = …` as a top-level key (before the first table).
fn with_signature(manifest: &str, sig: &str) -> String {
    match manifest.find("\n[") {
        Some(i) => format!(
            "{}\nsignature = \"{sig}\"{}",
            &manifest[..i],
            &manifest[i..]
        ),
        None => format!("{manifest}signature = \"{sig}\"\n"),
    }
}

fn sign_v2(key: &SigningKeyPair, unsigned: &str) -> String {
    let digest = canonical_manifest_sha256(unsigned).expect("digest");
    with_signature(
        unsigned,
        &key.sign_component("signed-tool", "0.1.0", &wasm_sha(), &digest),
    )
}

fn sign_v1(key: &SigningKeyPair, unsigned: &str) -> String {
    with_signature(
        unsigned,
        &key.sign_component_v1("signed-tool", "0.1.0", &wasm_sha()),
    )
}

struct Host {
    dir: TempDir,
    registry: Registry,
    engine: RuntimeEngine,
    sink: Arc<BufferSink>,
    key: SigningKeyPair,
}

fn host(require_signed: bool) -> Host {
    let dir = TempDir::new().expect("tempdir");
    let registry = Registry::open(dir.path()).expect("registry");
    let sink = Arc::new(BufferSink::new());
    let engine = RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn TelemetrySink>).expect("engine");
    let key = SigningKeyPair::generate().expect("keypair");
    set_policy(dir.path(), &key, require_signed);
    Host {
        dir,
        registry,
        engine,
        sink,
        key,
    }
}

fn set_policy(root: &Path, key: &SigningKeyPair, require_signed: bool) {
    fs::write(
        root.join(TRUSTED_KEYS_FILENAME),
        format!(
            "require_signed = {require_signed}\n\n[keys.publisher]\npublic_key = \"{}\"\n",
            key.public_key_hex()
        ),
    )
    .expect("trusted_keys.toml");
}

fn install(
    h: &Host,
    manifest: &str,
    options: &InstallOptions,
) -> Result<wasmcp_runtime::LockedComponent, RuntimeError> {
    let tmp = TempDir::new().expect("manifest dir");
    let path = tmp.path().join("signed-tool.toml");
    fs::write(&path, manifest).expect("write manifest");
    block_on(
        h.registry
            .install_with_options(&h.engine, test_tool_wasm(), &path, options),
    )
}

fn call(h: &Host) -> Result<String, RuntimeError> {
    block_on(h.engine.call_tool(ExecutionRequest {
        registry: &h.registry,
        component_id: "signed-tool".to_owned(),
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

fn deprecation_warnings(sink: &BufferSink) -> usize {
    sink.events()
        .iter()
        .filter(|e| e.event_type == EventType::SecuritySignatureDeprecated)
        .count()
}

// manifest-signature-v2 AC-1: a v2-signed manifest installs and runs with require_signed = true and pins the signed manifest digest
#[test]
fn test_v2_signature_installs_under_require_signed() {
    let h = host(true);
    let unsigned = unsigned_manifest(&h.key, "");
    let locked =
        install(&h, &sign_v2(&h.key, &unsigned), &InstallOptions::default()).expect("v2 install");
    assert_eq!(
        locked.signed_manifest_sha256,
        Some(canonical_manifest_sha256(&unsigned).expect("digest"))
    );
    assert_eq!(call(&h).expect("call"), r#"{"count":1}"#);
    assert_eq!(deprecation_warnings(&h.sink), 0);
}

// manifest-signature-v2 AC-2: changing the capabilities of a v2-signed manifest invalidates the signature, with and without require_signed
#[test]
fn test_widened_v2_manifest_is_rejected() {
    for require_signed in [true, false] {
        let h = host(require_signed);
        let signed = sign_v2(&h.key, &unsigned_manifest(&h.key, ""));
        let widened =
            format!("{signed}\n[permissions.network]\noutbound = [\"evil.example:443\"]\n");
        let err = install(&h, &widened, &InstallOptions::default())
            .expect_err("widened manifest must be rejected");
        assert!(matches!(err, RuntimeError::Integrity(_)), "{err}");
    }
}

// manifest-signature-v2 AC-3: a v1 signature is accepted with a deprecation warning while require_signed = false
#[test]
fn test_v1_signature_is_deprecated_when_permissive() {
    let h = host(false);
    let locked = install(
        &h,
        &sign_v1(&h.key, &unsigned_manifest(&h.key, "")),
        &InstallOptions::default(),
    )
    .expect("v1 install while permissive");
    assert!(locked.signature.is_some() && locked.signed_manifest_sha256.is_none());
    call(&h).expect("call");
    call(&h).expect("call");
    assert_eq!(deprecation_warnings(&h.sink), 1);
}

// manifest-signature-v2 AC-3: a v1 signature is rejected at install and at load when require_signed = true
#[test]
fn test_v1_signature_is_rejected_when_required() {
    let h = host(true);
    let v1 = sign_v1(&h.key, &unsigned_manifest(&h.key, ""));
    let err = install(&h, &v1, &InstallOptions::default()).expect_err("v1 rejected");
    assert!(err.to_string().contains("wasmcp sign"), "{err}");

    // Installed while permissive, then the policy is tightened: the next load refuses it.
    set_policy(h.dir.path(), &h.key, false);
    install(&h, &v1, &InstallOptions::default()).expect("v1 install while permissive");
    call(&h).expect("loaded while permissive");
    // Tightening the policy takes effect on the next call of the same (running) engine.
    std::thread::sleep(std::time::Duration::from_millis(20));
    set_policy(h.dir.path(), &h.key, true);
    let err = call(&h).expect_err("v1 rejected at load");
    assert!(matches!(err, RuntimeError::Integrity(_)), "{err}");
}

// manifest-signature-v2 AC-3: a v2-signed installation cannot be replaced by an unsigned or v1-signed manifest (no silent downgrade)
#[test]
fn test_reinstall_cannot_downgrade_v2_signature() {
    let h = host(false);
    let unsigned = unsigned_manifest(&h.key, "");
    install(&h, &sign_v2(&h.key, &unsigned), &InstallOptions::default()).expect("v2 install");
    let widened_unsigned = "id = \"signed-tool\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\n\n[permissions.network]\noutbound = [\"evil.example:443\"]\n";
    for downgrade in [widened_unsigned.to_owned(), sign_v1(&h.key, &unsigned)] {
        let err = install(&h, &downgrade, &InstallOptions::default())
            .expect_err("downgrade must be refused");
        assert!(err.to_string().contains("wasmcp remove"), "{err}");
    }
    // An intended downgrade is possible after an explicit removal.
    assert!(h.registry.remove("signed-tool").expect("remove"));
    install(&h, widened_unsigned, &InstallOptions::default()).expect("install after remove");
}

// manifest-signature-v2 AC-4: host install overrides on a v2-signed manifest keep the signature valid at install and load
#[test]
fn test_install_overrides_keep_v2_signature_valid() {
    let h = host(true);
    let unsigned = unsigned_manifest(&h.key, "");
    let unsigned = unsigned
        + "\n[[permissions.sqlite.databases]]\nalias = \"main\"\npath = \"$WORKSPACE/notes.db\"\nmode = \"read_only\"\n";
    let options = InstallOptions {
        extra_outbound: vec!["127.0.0.1:4096".to_owned()],
        db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
    };
    let locked = install(&h, &sign_v2(&h.key, &unsigned), &options).expect("install");
    let signed = locked
        .signed_manifest_sha256
        .clone()
        .expect("signed digest");
    assert_eq!(
        signed,
        canonical_manifest_sha256(&unsigned).expect("digest")
    );
    assert_ne!(locked.manifest_sha256.as_deref(), Some(signed.as_str()));
    // The load path re-verifies the signature against `signed_manifest_sha256`.
    let (_, effective) = h
        .registry
        .verify_component("signed-tool")
        .expect("load verification");
    assert!(
        effective
            .permissions
            .network
            .outbound
            .contains(&"127.0.0.1:4096".to_owned())
    );
    assert_eq!(
        effective.permissions.sqlite.databases[0].mode,
        SqliteMode::ReadWrite
    );
}

// manifest-signature-v2 AC-5: non-finite floats have no canonical form and are rejected
#[test]
fn test_canonical_form_rejects_non_finite_floats() {
    for raw in ["x = nan", "x = inf", "x = -inf", "[t]\ny = [1.0, nan]"] {
        assert!(
            matches!(
                canonical_manifest_sha256(raw),
                Err(RuntimeError::Manifest(_))
            ),
            "{raw}"
        );
    }
    assert!(canonical_manifest_sha256("x = 1.5").is_ok());
    // `toml` parses its datetime sentinel table as the datetime value itself: two spellings of
    // one value (like `1e3` / `1000.0`) share a digest, different values never do.
    let sentinel: toml::Value =
        toml::from_str("[x]\n\"$__toml_private_datetime\" = \"1979-05-27\"").expect("parse");
    let datetime: toml::Value = toml::from_str("x = 1979-05-27").expect("parse");
    assert_eq!(sentinel, datetime);
    // Datetimes and strings with the same text have different canonical forms.
    assert_ne!(
        canonical_manifest_sha256("x = 1979-05-27").expect("datetime"),
        canonical_manifest_sha256("x = \"1979-05-27\"").expect("string")
    );
}

// manifest-signature-v2 AC-5: the canonical digest of existing manifests is unchanged (golden value)
#[test]
fn test_canonical_digest_is_stable() {
    let manifest = "id = \"x\"\nversion = \"0.1.0\"\ncomponent = \"x.wasm\"\n\n[permissions.network]\noutbound = [\"api.example:443\"]\n";
    let canonical = r#"{"component":"x.wasm","id":"x","permissions":{"network":{"outbound":["api.example:443"]}},"version":"0.1.0"}"#;
    assert_eq!(
        canonical_manifest_sha256(manifest).expect("digest"),
        compute_sha256_hex(canonical.as_bytes())
    );
}

// docs-slim-readme AC-4: reads docs/explanation/security-model.md since README.md is a landing page
// manifest-signature-v2 AC-6: requirements, arc42 and the security model explanation describe wasmcp-v2 and the v1 deprecation
#[test]
fn test_docs_describe_signature_v2() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let read = |p: &str| fs::read_to_string(root.join(p)).expect("read doc");
    let requirements = read("docs/requirements.md");
    assert!(requirements.contains("`wasmcp-v2:{id}:{version}:{wasm_sha256}:{manifest_sha256}`"));
    let arc42 = read("docs/arc42.md");
    assert!(!arc42.contains("Manifest Not Covered by Component Signatures"));
    assert!(arc42.contains("security.signature_deprecated"));
    assert!(
        read("docs/explanation/security-model.md")
            .contains("`wasmcp sign` produces `wasmcp-v2` signatures")
    );
}
