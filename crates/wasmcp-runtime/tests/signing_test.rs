use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use wasmcp_runtime::{
    Registry, RuntimeEngine, RuntimeError, SigningKeyPair, TRUSTED_KEYS_FILENAME,
    canonical_manifest_sha256, compute_sha256_hex, verify_component_signature,
};
use wasmcp_telemetry::BufferSink;

/// A test-tool manifest signed with a `wasmcp-v2` signature by `key`.
fn signed_manifest(key: &SigningKeyPair, sha: &str) -> String {
    let unsigned = format!(
        "id = \"test-tool\"\nversion = \"0.3.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\nsha256 = \"{sha}\"\nsigner_public_key = \"{}\"\n",
        key.public_key_hex()
    );
    let digest = canonical_manifest_sha256(&unsigned).expect("canonical digest");
    let sig = key.sign_component("test-tool", "0.3.0", sha, &digest);
    format!("{unsigned}signature = \"{sig}\"\n")
}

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

fn test_tool_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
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
            .expect("build test-tool");
        assert!(
            output.status.success(),
            "test-tool build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

// v03-admin-api-and-signing AC-1: Ed25519 keygen/sign/verify prevents tampering/swapping and Registry enforces trusted_keys.toml require_signed policy
#[test]
fn test_ed25519_signing_and_trusted_key_registry_enforcement() {
    block_on(async {
        let trusted = SigningKeyPair::generate().expect("generate trusted keypair");
        let untrusted = SigningKeyPair::generate().expect("generate untrusted keypair");

        // Debug redacts secret key material
        let dbg = format!("{trusted:?}");
        assert!(!dbg.contains(&trusted.secret_key_hex()));
        assert!(dbg.contains("[REDACTED]"));

        // Round-trip secret key hex
        let reloaded = SigningKeyPair::from_secret_hex(&trusted.secret_key_hex()).expect("reload");
        assert_eq!(reloaded.public_key_hex(), trusted.public_key_hex());

        let wasm_bytes = fs::read(test_tool_wasm()).expect("read wasm");
        let sha = compute_sha256_hex(&wasm_bytes);
        let sig = trusted.sign_component_v1("test-tool", "0.3.0", &sha);

        // Valid signature passes
        verify_component_signature(&trusted.public_key_hex(), "test-tool", "0.3.0", &sha, &sig)
            .expect("valid signature");

        // Swapped component ID, version rollback, or wrong key fail with IntegrityError
        assert!(matches!(
            verify_component_signature(
                &trusted.public_key_hex(),
                "other-tool",
                "0.3.0",
                &sha,
                &sig
            ),
            Err(RuntimeError::Integrity(_))
        ));
        assert!(matches!(
            verify_component_signature(&trusted.public_key_hex(), "test-tool", "0.2.0", &sha, &sig),
            Err(RuntimeError::Integrity(_))
        ));
        assert!(matches!(
            verify_component_signature(
                &untrusted.public_key_hex(),
                "test-tool",
                "0.3.0",
                &sha,
                &sig
            ),
            Err(RuntimeError::Integrity(_))
        ));

        // Configure Registry with strict `trusted_keys.toml` (`require_signed = true`)
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");

        fs::write(
            reg_dir.path().join(TRUSTED_KEYS_FILENAME),
            format!(
                r#"
require_signed = true

[keys.release_bot]
public_key = "{}"
description = "Official release signing key"
"#,
                trusted.public_key_hex()
            ),
        )
        .expect("write trusted_keys.toml");

        let manifest_dir = TempDir::new().expect("manifest dir");

        // 1. Unsigned component rejected under `require_signed = true`
        let unsigned_manifest = manifest_dir.path().join("unsigned.toml");
        fs::write(
            &unsigned_manifest,
            r#"
id = "test-tool"
version = "0.3.0"
component = "wasmcp_test_tool.wasm"
"#,
        )
        .expect("write unsigned manifest");
        let err_unsigned = registry
            .install(&engine, test_tool_wasm(), &unsigned_manifest)
            .await
            .expect_err("unsigned must fail");
        assert!(matches!(err_unsigned, RuntimeError::Integrity(_)));

        // 2. Component signed by untrusted key rejected
        let untrusted_manifest = manifest_dir.path().join("untrusted.toml");
        fs::write(&untrusted_manifest, signed_manifest(&untrusted, &sha))
            .expect("write untrusted manifest");
        let err_untrusted = registry
            .install(&engine, test_tool_wasm(), &untrusted_manifest)
            .await
            .expect_err("untrusted key must fail");
        assert!(matches!(err_untrusted, RuntimeError::Integrity(_)));

        // 3. Component signed (wasmcp-v2) by trusted key installs & verifies cleanly
        let signed_manifest_path = manifest_dir.path().join("signed.toml");
        let signed = signed_manifest(&trusted, &sha);
        fs::write(&signed_manifest_path, &signed).expect("write signed manifest");
        let locked = registry
            .install(&engine, test_tool_wasm(), &signed_manifest_path)
            .await
            .expect("trusted signed install succeeds");
        assert!(
            locked.signature.is_some()
                && signed.contains(locked.signature.as_deref().unwrap_or("-"))
        );
        assert!(locked.signed_manifest_sha256.is_some());

        let (verified, _) = registry
            .verify_component("test-tool")
            .expect("verify_component passes");
        assert_eq!(
            verified.signer_public_key.as_deref(),
            Some(trusted.public_key_hex().as_str())
        );
    });
}
