use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn private_registry() -> TempDir {
    let dir = TempDir::new().expect("registry tempdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod 700");
    }
    dir
}

// config-strictness AC-1: wasmcp doctor fails on an unknown top-level key in config.toml and names the key
#[test]
fn test_cli_doctor_rejects_unknown_config_key() {
    let reg = private_registry();
    let config = reg.path().join("config.toml");
    fs::write(&config, "defualt_profile = \"analyzer\"\n").expect("write config.toml");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }

    let out = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .arg("--registry")
        .arg(reg.path())
        .arg("doctor")
        .output()
        .expect("run doctor");
    assert!(
        !out.status.success(),
        "doctor must fail on an unknown config key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("defualt_profile"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
}

// config-strictness AC-2: wasmcp serve --help says next to --require-session-token that a non-loopback A2A gateway still needs --a2a-bearer-token
#[test]
fn test_cli_serve_help_mentions_a2a_bearer_token() {
    let out = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .args(["serve", "--help"])
        .output()
        .expect("run serve --help");
    assert!(out.status.success());
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
    let start = flat
        .find("--require-session-token")
        .expect("serve --help lists --require-session-token");
    let tail = &flat[start..];
    let block = tail
        .find("--mcp-bearer-token")
        .map_or(tail, |end| &tail[..end]);
    assert!(block.contains("non-loopback"), "{help}");
    assert!(block.contains("A2A endpoints"), "{help}");
    assert!(block.contains("--a2a-bearer-token"), "{help}");
}

// config-strictness AC-4: reference pages and CHANGELOG say that unknown keys are refused
#[test]
#[ignore = "docs pending (config-strictness AC-4)"]
fn test_docs_state_unknown_keys_are_refused() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for doc in [
        "docs/reference/config-host.md",
        "docs/reference/profiles-and-topologies.md",
        "docs/reference/wasmcp-home.md",
        "CHANGELOG.md",
    ] {
        let text = fs::read_to_string(root.join(doc)).expect("read doc");
        assert!(
            text.to_lowercase().contains("unknown keys are refused"),
            "{doc} does not state that unknown keys are refused"
        );
    }
}
