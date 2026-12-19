use wasmcp_runtime::{RuntimeError, TrustedKeyStore};

const PUBLIC_KEY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";

// config-strictness AC-1: trusted_keys.toml refuses unknown keys at the top level and in [keys.<alias>], naming the key
#[test]
fn test_trusted_keys_refuses_unknown_keys() {
    let valid = format!(
        "require_signed = true\n[keys.release]\npublic_key = \"{PUBLIC_KEY}\"\ndescription = \"release\"\n"
    );
    TrustedKeyStore::parse_toml(&valid).expect("valid trusted_keys.toml parses");

    let err = TrustedKeyStore::parse_toml("require_signd = true\n")
        .expect_err("unknown top-level key refused");
    assert!(
        matches!(&err, RuntimeError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("invalid trusted_keys.toml:"), "{msg}");
    assert!(msg.contains("require_signd"), "{msg}");

    let entry =
        format!("[keys.release]\npublic_key = \"{PUBLIC_KEY}\"\ndescripton = \"release\"\n");
    let err = TrustedKeyStore::parse_toml(&entry).expect_err("unknown entry key refused");
    assert!(
        matches!(&err, RuntimeError::Manifest(_)),
        "wrong error type: {err:?}"
    );
    let msg = err.to_string();
    assert!(msg.contains("invalid trusted_keys.toml:"), "{msg}");
    assert!(msg.contains("descripton"), "{msg}");
}
