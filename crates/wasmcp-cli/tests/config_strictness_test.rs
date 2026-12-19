use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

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
    // A regression would start a server that never exits: fail instead of hanging.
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

// config-strictness AC-1: wasmcp serve fails on an unknown top-level key in config.toml before reading stdin
#[test]
fn test_cli_serve_rejects_unknown_config_key() {
    let reg = private_registry();
    let config = reg.path().join("config.toml");
    fs::write(&config, "defualt_profile = \"analyzer\"\n").expect("write config.toml");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }

    let combined = run_serve_to_failure(reg.path());
    assert!(combined.contains("defualt_profile"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");
}

// config-strictness AC-1: wasmcp doctor and serve fail on an unknown key in trusted_keys.toml without installed components
#[test]
fn test_cli_doctor_and_serve_reject_unknown_trusted_key() {
    let reg = private_registry();
    let trusted_keys = reg.path().join("trusted_keys.toml");
    fs::write(&trusted_keys, "require_signd = true\n").expect("write trusted_keys.toml");

    let out = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .arg("--registry")
        .arg(reg.path())
        .arg("doctor")
        .output()
        .expect("run doctor");
    assert!(
        !out.status.success(),
        "doctor must fail on an unknown trusted_keys.toml key"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("require_signd"), "{combined}");
    assert!(combined.contains("unknown field"), "{combined}");

    let combined = run_serve_to_failure(reg.path());
    assert!(combined.contains("require_signd"), "{combined}");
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
        if doc == "CHANGELOG.md" {
            let line = text
                .lines()
                .find(|line| line.to_lowercase().contains("unknown keys are refused"))
                .expect("CHANGELOG.md line stating that unknown keys are refused");
            assert!(
                line.contains("Breaking"),
                "CHANGELOG.md does not mark the entry as Breaking: {line}"
            );
        }
    }
}
