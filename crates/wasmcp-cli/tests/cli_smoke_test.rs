use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde_json::Value;
use tempfile::TempDir;

fn fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let manifest_path = root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml");
        let target_dir = root.join("target/wasm-fixtures");
        let output = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                manifest_path.to_str().expect("utf8 path"),
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                target_dir.to_str().expect("utf8 path"),
            ])
            .output()
            .expect("build fixture");
        assert!(output.status.success());
        target_dir.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
    .as_path()
}

fn wasmcp_cmd(registry: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmcp"));
    cmd.arg("--registry").arg(registry);
    cmd
}

#[test]
fn binary_reports_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .arg("--version")
        .output()
        .expect("failed to execute wasmcp binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("wasmcp "));
    assert!(output.stderr.is_empty());
}

// mvp-policy-and-mcp-server AC-10: CLI install, list, info, validate, doctor, call (--dry-run), serve (STDIO), and remove work end-to-end
#[test]
fn test_cli_end_to_end_commands() {
    let reg = TempDir::new().expect("reg tempdir");
    let ws = TempDir::new().expect("ws tempdir");
    let manifest_dir = TempDir::new().expect("manifest dir");

    let manifest_path = manifest_dir.path().join("test-tool.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = []
"#,
    )
    .expect("write manifest");

    // 1. validate component manifest
    let validate_out = wasmcp_cmd(reg.path())
        .args(["validate", manifest_path.to_str().expect("utf8")])
        .output()
        .expect("run validate");
    assert!(
        validate_out.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&validate_out.stderr)
    );

    // 2. install component
    let install_out = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run install");
    assert!(
        install_out.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&install_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&install_out.stdout).contains("installed component `test-tool`")
    );

    // Add a profile under <registry>/profiles/team.toml and validate it.
    let profiles_dir = reg.path().join("profiles");
    fs::create_dir_all(&profiles_dir).expect("create profiles dir");
    let profile_file = profiles_dir.join("team.toml");
    fs::write(
        &profile_file,
        r#"
[profile.analyzer]
description = "Read-only profile"
max_access_level = "read_only"
enabled_tools = ["bump_counter", "read_workspace_file"]
"#,
    )
    .expect("write profile");

    let val_profile = wasmcp_cmd(reg.path())
        .args(["validate", profile_file.to_str().expect("utf8")])
        .output()
        .expect("validate profile");
    assert!(val_profile.status.success());

    // 3. list (profile-filtered)
    let list_out = wasmcp_cmd(reg.path())
        .args(["list", "--profile", "analyzer"])
        .output()
        .expect("run list");
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("bump_counter"));
    assert!(!list_stdout.contains("write_workspace_file"));

    // 4. info
    let info_out = wasmcp_cmd(reg.path())
        .args(["info", "test-tool"])
        .output()
        .expect("run info");
    assert!(info_out.status.success());
    assert!(String::from_utf8_lossy(&info_out.stdout).contains("sha256:"));

    // 5. doctor
    let doctor_out = wasmcp_cmd(reg.path())
        .args(["doctor", "--workspace", ws.path().to_str().expect("utf8")])
        .output()
        .expect("run doctor");
    assert!(
        doctor_out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor_stdout = String::from_utf8_lossy(&doctor_out.stdout);
    assert!(doctor_stdout.contains("engine: ok"));
    assert!(doctor_stdout.contains("registry: ok"));
    assert!(doctor_stdout.contains("profiles: ok"));

    // 6. call (with --dry-run and workspace)
    let call_out = wasmcp_cmd(reg.path())
        .args([
            "call",
            "bump_counter",
            "--input",
            "{}",
            "--profile",
            "analyzer",
            "--workspace",
            ws.path().to_str().expect("utf8"),
            "--dry-run",
        ])
        .output()
        .expect("run call");
    assert!(
        call_out.status.success(),
        "call failed: {}",
        String::from_utf8_lossy(&call_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&call_out.stdout).trim(),
        r#"{"count":1}"#
    );

    // 7. serve over real process STDIO (stdout stays pure compact JSON-RPC; logs go to stderr)
    let mut child = wasmcp_cmd(reg.path())
        .args([
            "serve",
            "--profile",
            "analyzer",
            "--workspace",
            ws.path().to_str().expect("utf8"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wasmcp serve");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25"}}}}"#
        )
        .expect("write init");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .expect("write initialized");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).expect("write list");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"bump_counter","arguments":{{}}}}}}"#
        )
        .expect("write call");
    }

    let serve_out = child.wait_with_output().expect("wait serve");
    assert!(serve_out.status.success());
    let stdout_str = String::from_utf8_lossy(&serve_out.stdout);
    let resp_lines: Vec<&str> = stdout_str.lines().collect();
    assert_eq!(
        resp_lines.len(),
        3,
        "stdout must contain only 3 JSON-RPC frames"
    );
    let resp_call: Value = serde_json::from_str(resp_lines[2]).expect("valid json-rpc");
    assert_eq!(resp_call["id"], 3);
    assert_eq!(resp_call["result"]["isError"], false);
    assert_eq!(resp_call["result"]["structuredContent"]["count"], 1);

    // Structured JSON telemetry emitted to stderr (never stdout).
    let stderr_str = String::from_utf8_lossy(&serve_out.stderr);
    assert!(stderr_str.contains("tool.complete"));

    // 8. remove component
    let remove_out = wasmcp_cmd(reg.path())
        .args(["remove", "test-tool"])
        .output()
        .expect("run remove");
    assert!(remove_out.status.success());
}
