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

/// A registry root with the `0700` mode that `wasmcp doctor` requires (ADR 0005). `TempDir`
/// follows the process umask (`0755` on a default macOS setup), so the mode is set explicitly.
fn private_registry_dir() -> TempDir {
    let dir = TempDir::new().expect("reg tempdir");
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
    let reg = private_registry_dir();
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

fn memory_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let manifest_path = root.join("components/memory/Cargo.toml");
        let target_dir = root.join("target/wasm-components");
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
            .expect("build memory component");
        assert!(
            output.status.success(),
            "memory build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_memory.wasm")
    })
    .as_path()
}

// v02-guardrails-and-memory AC-9: CLI serve and call support --read-only-mode, --shadow, and --session-id end-to-end
#[test]
fn test_cli_guardrail_flags_and_session_id() {
    let reg = private_registry_dir();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let manifest_path = root.join("components/memory/manifest.toml");

    // Install built-in memory.wasm via CLI.
    let install_out = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("install memory");
    assert!(
        install_out.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&install_out.stderr)
    );

    // 1. `call --shadow` intercepts mutating save_memory without writing to state.
    let shadow_out = wasmcp_cmd(reg.path())
        .args([
            "call",
            "save_memory",
            "--input",
            r#"{"key":"k1","value":"v1"}"#,
            "--session-id",
            "cli-sess-1",
            "--shadow",
        ])
        .output()
        .expect("call --shadow");
    assert!(
        shadow_out.status.success(),
        "call --shadow failed: {}",
        String::from_utf8_lossy(&shadow_out.stderr)
    );
    let shadow_json: Value =
        serde_json::from_str(String::from_utf8_lossy(&shadow_out.stdout).trim())
            .expect("shadow output json");
    assert_eq!(shadow_json["shadowed"], true);
    assert_eq!(shadow_json["executed"], false);

    // Confirm nothing was persisted.
    let retrieve_after_shadow = wasmcp_cmd(reg.path())
        .args([
            "call",
            "retrieve_memory",
            "--input",
            r#"{"key":"k1"}"#,
            "--session-id",
            "cli-sess-1",
        ])
        .output()
        .expect("retrieve after shadow");
    assert!(retrieve_after_shadow.status.success());
    let ret_json: Value =
        serde_json::from_str(String::from_utf8_lossy(&retrieve_after_shadow.stdout).trim())
            .expect("retrieve json");
    assert_eq!(ret_json["found"], false);

    // 2. `call --read-only-mode` blocks mutating save_memory with PermissionError.
    let ro_out = wasmcp_cmd(reg.path())
        .args([
            "call",
            "save_memory",
            "--input",
            r#"{"key":"k1","value":"v1"}"#,
            "--session-id",
            "cli-sess-1",
            "--read-only-mode",
        ])
        .output()
        .expect("call --read-only-mode");
    assert!(!ro_out.status.success());
    assert!(String::from_utf8_lossy(&ro_out.stderr).contains("PermissionError"));

    // 3. `serve --read-only-mode --session-id cli-serve-42` hides mutating tools and propagates session_id.
    let mut child = wasmcp_cmd(reg.path())
        .args(["serve", "--read-only-mode", "--session-id", "cli-serve-42"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).expect("write list");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"get_session_id","arguments":{{}}}}}}"#
        )
        .expect("write get_session_id");
    }

    let serve_out = child.wait_with_output().expect("wait serve");
    assert!(serve_out.status.success());
    let lines: Vec<Value> = String::from_utf8_lossy(&serve_out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json-rpc"))
        .collect();
    assert_eq!(lines.len(), 2);

    let listed = lines.iter().find(|r| r["id"] == 1).expect("list resp")["result"]["tools"]
        .as_array()
        .expect("tools array");
    // Only the 4 read_only memory tools are visible under --read-only-mode.
    assert_eq!(listed.len(), 4);
    assert!(
        listed
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );

    let sess_resp = lines
        .iter()
        .find(|r| r["id"] == 2)
        .expect("get_session_id resp");
    assert_eq!(sess_resp["result"]["isError"], false);
    assert_eq!(
        sess_resp["result"]["structuredContent"]["session_id"],
        "cli-serve-42"
    );
}

// v02-streamable-http-and-remote-mcp AC-8: CLI serve --transport http runs Streamable HTTP MCP 2025-11-25 server end-to-end
#[test]
fn test_cli_serve_streamable_http_transport() {
    let reg = private_registry_dir();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let manifest_path = root.join("components/memory/manifest.toml");

    // Install memory.wasm into temporary registry.
    let install_out = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("install memory");
    assert!(install_out.status.success());

    // Pick a free ephemeral local TCP port.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind free port")
        .local_addr()
        .expect("local addr")
        .port();

    let mut child = wasmcp_cmd(reg.path())
        .args([
            "serve",
            "--transport",
            "http",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wasmcp serve --transport http");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    rt.block_on(async {
        let client = reqwest::Client::new();
        let health_url = format!("http://127.0.0.1:{port}/healthz");
        let mcp_url = format!("http://127.0.0.1:{port}/mcp");

        // Poll /healthz until server is listening.
        let mut ready = false;
        for _ in 0..40 {
            if let Ok(resp) = client.get(&health_url).send().await
                && resp.status().is_success()
            {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(ready, "HTTP server did not become ready on port {port}");

        let init = client
            .post(&mcp_url)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-11-25" }
            }))
            .send()
            .await
            .expect("POST initialize");
        assert_eq!(init.status(), reqwest::StatusCode::OK);
        let sid = init
            .headers()
            .get("mcp-session-id")
            .expect("mcp-session-id header")
            .to_str()
            .expect("utf8 sid")
            .to_owned();

        let call = client
            .post(&mcp_url)
            .header("mcp-session-id", &sid)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "get_session_id", "arguments": {} }
            }))
            .send()
            .await
            .expect("POST tools/call");
        assert_eq!(call.status(), reqwest::StatusCode::OK);
        let body: Value = call.json().await.expect("call json");
        assert_eq!(body["result"]["isError"], false);
        assert_eq!(body["result"]["structuredContent"]["session_id"], sid);
    });

    let _ = child.kill();
    let _ = child.wait();
}

// v02-legacy-stdio-bridge AC-6: CLI doctor, list, and call work end-to-end with a wrapped legacy Python STDIO MCP server in config.toml
#[test]
fn test_cli_legacy_stdio_bridge_end_to_end() {
    let reg = private_registry_dir();
    let script_dir = TempDir::new().expect("script tempdir");
    let script_path = script_dir.path().join("legacy_cli.py");

    fs::write(
        &script_path,
        r#"
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m = req.get("method", "")
    i = req.get("id")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":i,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"cli-py","version":"1.0"}}}), flush=True)
    elif m == "tools/list":
        print(json.dumps({"jsonrpc":"2.0","id":i,"result":{"tools":[{"name":"greet","description":"Greet via legacy python","inputSchema":{"type":"object","properties":{"who":{"type":"string"}},"required":["who"],"additionalProperties":False},"annotations":{"readOnlyHint":True}}]}}), flush=True)
    elif m == "tools/call":
        who = (req.get("params") or {}).get("arguments", {}).get("who", "")
        print(json.dumps({"jsonrpc":"2.0","id":i,"result":{"content":[{"type":"text","text":json.dumps({"hello": who})}],"isError":False}}), flush=True)
"#,
    )
    .expect("write python server");

    fs::write(
        reg.path().join("config.toml"),
        format!(
            r#"
[legacy_stdio.cli_py]
command = "python3"
args = ["-u", "{}"]
tool_prefix = "py"
"#,
            script_path.display()
        ),
    )
    .expect("write config.toml");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            reg.path().join("config.toml"),
            fs::Permissions::from_mode(0o600),
        )
        .expect("chmod config.toml");
    }

    // 1. `wasmcp doctor` reports the configured legacy_stdio bridge.
    let doctor = wasmcp_cmd(reg.path())
        .args(["doctor"])
        .output()
        .expect("run doctor");
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("1 legacy_stdio configured"));

    // 2. `wasmcp list` discovers `py_greet`.
    let list = wasmcp_cmd(reg.path())
        .args(["list"])
        .output()
        .expect("run list");
    assert!(list.status.success());
    let list_stdout = String::from_utf8_lossy(&list.stdout);
    // component-risk-class: a bridge runs outside the sandbox.
    let line = list_stdout
        .lines()
        .find(|line| line.starts_with("py_greet\t"))
        .expect("py_greet");
    assert_eq!(line.split('\t').nth(3), Some("L4"), "{line}");

    // 3. `wasmcp call py_greet --input '{"who":"wasmcp"}'` invokes the wrapped Python server.
    let call = wasmcp_cmd(reg.path())
        .args(["call", "py_greet", "--input", r#"{"who":"wasmcp"}"#])
        .output()
        .expect("run call");
    assert!(
        call.status.success(),
        "call failed: {}",
        String::from_utf8_lossy(&call.stderr)
    );
    let out: Value =
        serde_json::from_str(String::from_utf8_lossy(&call.stdout).trim()).expect("json output");
    assert_eq!(out["hello"], "wasmcp");
}

// v02-pooling-and-multilang-ref AC-3: CLI doctor and call support --pooling and --pool-size end-to-end
#[test]
fn test_cli_pooling_flags_doctor_and_call() {
    let reg = private_registry_dir();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let manifest_path = root.join("components/memory/manifest.toml");

    let install_out = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("install memory");
    assert!(install_out.status.success());

    // `doctor --pooling --pool-size 4` reports pooling allocator cleanly.
    let doctor = wasmcp_cmd(reg.path())
        .args(["doctor", "--pooling", "--pool-size", "4"])
        .output()
        .expect("run doctor --pooling");
    assert!(
        doctor.status.success(),
        "doctor --pooling failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("allocator=pooling"));

    // `call --pooling --pool-size 4` executes tool cleanly under pooled engine.
    let call = wasmcp_cmd(reg.path())
        .args([
            "call",
            "get_session_id",
            "--input",
            "{}",
            "--session-id",
            "pool-sess-7",
            "--pooling",
            "--pool-size",
            "4",
        ])
        .output()
        .expect("run call --pooling");
    assert!(
        call.status.success(),
        "call --pooling failed: {}",
        String::from_utf8_lossy(&call.stderr)
    );
    let body: Value =
        serde_json::from_str(String::from_utf8_lossy(&call.stdout).trim()).expect("json");
    assert_eq!(body["session_id"], "pool-sess-7");
}

// v03-a2a-gateway AC-5, AC-6: CLI serve --transport http --a2a-port runs MCP Streamable HTTP and A2A Gateway concurrently
#[test]
fn test_cli_serve_dual_protocol_mcp_and_a2a_gateway() {
    let reg = private_registry_dir();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let manifest_path = root.join("components/memory/manifest.toml");

    let install_out = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("install memory");
    assert!(install_out.status.success());

    let mcp_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind mcp port")
        .local_addr()
        .expect("addr")
        .port();
    let a2a_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind a2a port")
        .local_addr()
        .expect("addr")
        .port();

    let mut child = wasmcp_cmd(reg.path())
        .args([
            "serve",
            "--transport",
            "http",
            "--host",
            "127.0.0.1",
            "--port",
            &mcp_port.to_string(),
            "--a2a-host",
            "127.0.0.1",
            "--a2a-port",
            &a2a_port.to_string(),
            "--agent-name",
            "dual-proto-agent",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dual-protocol wasmcp serve");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    rt.block_on(async {
        let client = reqwest::Client::new();
        let health_url = format!("http://127.0.0.1:{mcp_port}/healthz");
        let card_url = format!("http://127.0.0.1:{a2a_port}/.well-known/agent-card.json");
        let a2a_rpc_url = format!("http://127.0.0.1:{a2a_port}/");

        let mut ready = false;
        for _ in 0..40 {
            let mcp_ok = client
                .get(&health_url)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            let a2a_ok = client
                .get(&card_url)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if mcp_ok && a2a_ok {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(ready, "dual-protocol MCP + A2A endpoints did not come up");

        let card: Value = client
            .get(&card_url)
            .send()
            .await
            .expect("get card")
            .json()
            .await
            .expect("card json");
        assert_eq!(card["name"], "dual-proto-agent");
        assert_eq!(card["skills"].as_array().expect("skills").len(), 6);

        let rpc: Value = client
            .post(&a2a_rpc_url)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "get_session_id" },
                    "message": {
                        "role": "user",
                        "contextId": "cli-dual-ctx-1",
                        "parts": [{ "kind": "text", "text": "{}" }]
                    }
                }
            }))
            .send()
            .await
            .expect("a2a message/send")
            .json()
            .await
            .expect("rpc json");
        assert_eq!(rpc["result"]["status"]["state"], "completed");
        assert_eq!(
            rpc["result"]["artifacts"][0]["parts"][1]["data"]["session_id"],
            "cli-dual-ctx-1"
        );
    });

    let _ = child.kill();
    let _ = child.wait();
}

// v03-agent-tool-and-topologies AC-6: CLI `wasmcp validate` validates valid multi-agent topologies and fails non-zero on delegation cycles or capability overlaps
#[test]
fn test_cli_validate_multi_agent_topologies() {
    let reg = private_registry_dir();
    let topo_dir = TempDir::new().expect("topo tempdir");

    // 1. Valid topology succeeds and prints topological order
    let valid_path = topo_dir.path().join("valid-topology.toml");
    fs::write(
        &valid_path,
        r#"
[topology]
name = "ops-team"
pattern = "hierarchical"

[profile.coord]
max_access_level = "read_only"

[profile.worker]
max_access_level = "mutating"

[agents.coordinator]
profile = "coord"
delegates_to = ["fixer"]

[agents.fixer]
profile = "worker"
write_resources = ["$WORKSPACE/src"]
"#,
    )
    .expect("write valid topology");

    let valid_out = wasmcp_cmd(reg.path())
        .args(["validate", valid_path.to_str().expect("utf8")])
        .output()
        .expect("run validate valid");
    assert!(
        valid_out.status.success(),
        "valid topology failed: {}",
        String::from_utf8_lossy(&valid_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&valid_out.stdout);
    assert!(stdout.contains("valid multi-agent topology"));
    assert!(stdout.contains("coordinator -> fixer"));

    // 2. Cyclic topology fails non-zero with cycle diagnostic
    let cyclic_path = topo_dir.path().join("cyclic-topology.toml");
    fs::write(
        &cyclic_path,
        r#"
[topology]
name = "bad-cycle"
pattern = "sequential"

[profile.ro]
max_access_level = "read_only"

[agents.a]
profile = "ro"
delegates_to = ["b"]

[agents.b]
profile = "ro"
delegates_to = ["a"]
"#,
    )
    .expect("write cyclic topology");

    let cyclic_out = wasmcp_cmd(reg.path())
        .args(["validate", cyclic_path.to_str().expect("utf8")])
        .output()
        .expect("run validate cyclic");
    assert!(!cyclic_out.status.success());
    assert!(String::from_utf8_lossy(&cyclic_out.stderr).contains("delegation cycle detected"));

    // 3. Overlapping write resources fail non-zero with capability overlap diagnostic
    let overlap_path = topo_dir.path().join("overlap-topology.toml");
    fs::write(
        &overlap_path,
        r#"
[topology]
name = "bad-overlap"
pattern = "parallel"

[profile.ro]
max_access_level = "read_only"

[agents.w1]
profile = "ro"
write_resources = ["$WORKSPACE"]

[agents.w2]
profile = "ro"
write_resources = ["$WORKSPACE/db"]
"#,
    )
    .expect("write overlap topology");

    let overlap_out = wasmcp_cmd(reg.path())
        .args(["validate", overlap_path.to_str().expect("utf8")])
        .output()
        .expect("run validate overlap");
    assert!(!overlap_out.status.success());
    assert!(String::from_utf8_lossy(&overlap_out.stderr).contains("capability overlap"));
}

// v03-admin-api-and-signing AC-5, AC-6: CLI keygen, sign --in-place, trusted_keys require_signed install, and serve --admin-port --require-session-token end-to-end
#[test]
fn test_cli_signing_workflow_and_admin_two_layer_auth_serve() {
    let reg = private_registry_dir();
    let work = TempDir::new().expect("work tempdir");

    // 1. `wasmcp keygen --out <dir>` generates 0600 signing.key + signing.pub
    let keygen = wasmcp_cmd(reg.path())
        .args(["keygen", "--out", work.path().to_str().expect("utf8")])
        .output()
        .expect("run keygen");
    assert!(
        keygen.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let key_path = work.path().join("signing.key");
    let pub_path = work.path().join("signing.pub");
    assert!(key_path.exists());
    assert!(pub_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&key_path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "signing.key must have 0600 permissions");
    }
    let pub_hex = fs::read_to_string(&pub_path)
        .expect("read pub")
        .trim()
        .to_owned();

    // Configure strict `trusted_keys.toml` (`require_signed = true`)
    fs::write(
        reg.path().join("trusted_keys.toml"),
        format!(
            r#"
require_signed = true

[keys.cli_signer]
public_key = "{pub_hex}"
"#
        ),
    )
    .expect("write trusted_keys.toml");

    // Copy memory manifest into work dir
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let manifest_copy = work.path().join("memory.toml");
    fs::copy(root.join("components/memory/manifest.toml"), &manifest_copy)
        .expect("copy memory manifest");

    // 2. Installing unsigned manifest fails under require_signed = true
    let unsigned_install = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_copy.to_str().expect("utf8"),
        ])
        .output()
        .expect("unsigned install");
    assert!(!unsigned_install.status.success());

    // 3. `wasmcp sign --in-place` signs manifest, then `wasmcp install` succeeds
    let sign = wasmcp_cmd(reg.path())
        .args([
            "sign",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_copy.to_str().expect("utf8"),
            "--key",
            key_path.to_str().expect("utf8"),
            "--in-place",
        ])
        .output()
        .expect("run sign");
    assert!(
        sign.status.success(),
        "sign failed: {}",
        String::from_utf8_lossy(&sign.stderr)
    );

    let signed_install = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_copy.to_str().expect("utf8"),
        ])
        .output()
        .expect("signed install");
    assert!(
        signed_install.status.success(),
        "signed install failed: {}",
        String::from_utf8_lossy(&signed_install.stderr)
    );

    // 4. `wasmcp serve --transport http --port <p1> --admin-port <p2> --admin-bearer-token <tok> --require-session-token`
    let mcp_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind mcp")
        .local_addr()
        .expect("addr")
        .port();
    let admin_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind admin")
        .local_addr()
        .expect("addr")
        .port();
    let admin_token = "cli-admin-bearer-secret-42";

    let mut child = wasmcp_cmd(reg.path())
        .args([
            "serve",
            "--transport",
            "http",
            "--host",
            "127.0.0.1",
            "--port",
            &mcp_port.to_string(),
            "--admin-host",
            "127.0.0.1",
            "--admin-port",
            &admin_port.to_string(),
            "--admin-bearer-token",
            admin_token,
            "--require-session-token",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve with admin api");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    rt.block_on(async {
        let client = reqwest::Client::new();
        let mcp_url = format!("http://127.0.0.1:{mcp_port}/mcp");
        let admin_health = format!("http://127.0.0.1:{admin_port}/healthz");
        let admin_sessions = format!("http://127.0.0.1:{admin_port}/sessions");

        let mut ready = false;
        for _ in 0..40 {
            let ok = client
                .get(&admin_health)
                .bearer_auth(admin_token)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if ok {
                ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(ready, "Admin API did not come up");

        // Unauthenticated MCP call rejected with 401
        let unauth = client
            .post(&mcp_url)
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await
            .expect("unauth mcp");
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // Mint session via Admin API
        let issued: Value = client
            .post(&admin_sessions)
            .bearer_auth(admin_token)
            .json(&serde_json::json!({ "ttl_secs": 120, "label": "cli-e2e" }))
            .send()
            .await
            .expect("mint")
            .json()
            .await
            .expect("json");
        let sid = issued["session_id"].as_str().expect("sid").to_owned();
        let tok = issued["session_token"].as_str().expect("tok").to_owned();

        // Authenticated MCP call succeeds and propagates session_id
        let ok_call: Value = client
            .post(&mcp_url)
            .header("x-wasmcp-session-token", &tok)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "get_session_id", "arguments": {} }
            }))
            .send()
            .await
            .expect("auth mcp")
            .json()
            .await
            .expect("json");
        assert_eq!(ok_call["result"]["isError"], false);
        assert_eq!(ok_call["result"]["structuredContent"]["session_id"], sid);
    });

    let _ = child.kill();
    let _ = child.wait();
}

// connectors-cloud-local AC-1: CLI `wasmcp install --allow-outbound` persists explicit remote host:port and rejects wildcards
#[test]
fn test_cli_install_allow_outbound_flag() {
    let reg = private_registry_dir();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("test-tool.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.network]
outbound = ["127.0.0.1:*"]
"#,
    )
    .expect("write manifest");

    // Host wildcard must fail closed
    let bad = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--allow-outbound",
            "*:443",
        ])
        .output()
        .expect("run install wildcard");
    assert!(!bad.status.success(), "wildcard host must be rejected");

    // Explicit host:port succeeds and is persisted in the installed manifest
    let ok = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--allow-outbound",
            "custom-llm.internal:443",
        ])
        .output()
        .expect("run install allow-outbound");
    assert!(
        ok.status.success(),
        "install --allow-outbound failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains("extra outbound: custom-llm.internal:443"));

    let saved = fs::read_to_string(reg.path().join("manifests/test-tool.toml"))
        .expect("read installed manifest");
    assert!(saved.contains("127.0.0.1:*"));
    assert!(saved.contains("custom-llm.internal:443"));
}

// connector-loopback-ports AC-3: wasmcp validate, sign and install (with and without --allow-outbound) refuse an invalid outbound allowlist entry and name it
#[test]
fn test_cli_refuses_invalid_outbound_allowlist() {
    let reg = private_registry_dir();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("invalid-outbound.toml");
    fs::write(
        &manifest_path,
        r#"
id = "invalid-outbound"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.network]
outbound = ["*:443"]
"#,
    )
    .expect("write manifest");

    let validate = wasmcp_cmd(reg.path())
        .args(["validate", manifest_path.to_str().expect("utf8")])
        .output()
        .expect("run validate");
    assert!(
        !validate.status.success(),
        "validate must reject invalid outbound"
    );
    let stderr = String::from_utf8_lossy(&validate.stderr);
    assert!(stderr.contains("*:443"), "{stderr}");

    let key_dir = TempDir::new().expect("key dir");
    let keygen = wasmcp_cmd(reg.path())
        .args(["keygen", "--out", key_dir.path().to_str().expect("utf8")])
        .output()
        .expect("run keygen");
    assert!(
        keygen.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let key_path = key_dir.path().join("signing.key");
    let sign = wasmcp_cmd(reg.path())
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
    assert!(!sign.status.success(), "sign must reject invalid outbound");
    let stderr = String::from_utf8_lossy(&sign.stderr);
    assert!(stderr.contains("*:443"), "{stderr}");

    for extra in [None, Some("127.0.0.1:11434")] {
        let mut cmd = wasmcp_cmd(reg.path());
        cmd.args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
        ]);
        if let Some(extra) = extra {
            cmd.args(["--allow-outbound", extra]);
        }
        let out = cmd.output().expect("run install");
        assert!(
            !out.status.success(),
            "install ({extra:?}) must reject invalid outbound"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("*:443"), "{stderr}");
    }
}

// postgres-and-db-write-modes AC-1: CLI `wasmcp install --db-mode` overrides declared SQLite/PostgreSQL alias modes and rejects invalid modes or unknown aliases
#[test]
fn test_cli_install_db_mode_flag() {
    let reg = private_registry_dir();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("pg-test.toml");
    fs::write(
        &manifest_path,
        r#"
id = "pg-test"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[permissions.postgres]
databases = [
  { alias = "main", config_key = "postgres_url", mode = "read_only" }
]
"#,
    )
    .expect("write manifest");

    // Unknown alias fails closed
    let bad_alias = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--db-mode",
            "other=read_write",
        ])
        .output()
        .expect("run install bad alias");
    assert!(!bad_alias.status.success(), "unknown alias must fail");

    // Invalid mode string fails closed
    let bad_mode = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--db-mode",
            "main=admin",
        ])
        .output()
        .expect("run install bad mode");
    assert!(!bad_mode.status.success(), "invalid db mode must fail");

    // Valid `--db-mode main=read_write` persists in installed manifest
    let ok = wasmcp_cmd(reg.path())
        .args([
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest_path.to_str().expect("utf8"),
            "--db-mode",
            "main=read_write",
        ])
        .output()
        .expect("run install db-mode");
    assert!(
        ok.status.success(),
        "install --db-mode failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains("db modes: main=read_write"));

    let saved = fs::read_to_string(reg.path().join("manifests/pg-test.toml"))
        .expect("read installed manifest");
    assert!(saved.contains("read_write"));
}

/// Runs `wasmcp call` with optional `--profile`, host and workspace `default_profile`; no
/// profile exists, so the error names the profile that won the precedence.
fn profile_winner(cli: Option<&str>, host: Option<&str>, workspace: Option<&str>) -> String {
    let reg = private_registry_dir();
    let ws = TempDir::new().expect("ws");
    std::fs::create_dir_all(reg.path().join("profiles")).expect("profiles dir");
    if let Some(h) = host {
        let cfg = reg.path().join("config.toml");
        std::fs::write(&cfg, format!("default_profile = \"{h}\"\n")).expect("config.toml");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cfg, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        }
    }
    if let Some(w) = workspace {
        std::fs::write(
            ws.path().join(".wasmcp.toml"),
            format!("default_profile = \"{w}\"\n"),
        )
        .expect(".wasmcp.toml");
    }
    let mut cmd = wasmcp_cmd(reg.path());
    cmd.args(["call", "any_tool", "--workspace"]).arg(ws.path());
    if let Some(c) = cli {
        cmd.args(["--profile", c]);
    }
    let output = cmd.output().expect("run wasmcp call");
    assert!(!output.status.success());
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// workspace-config-least-privilege AC-6: profile precedence is --profile, then host default_profile, then workspace default_profile
#[test]
fn test_profile_precedence_cli_host_workspace() {
    let err = profile_winner(Some("p-cli"), Some("p-host"), Some("p-ws"));
    assert!(err.contains("`p-cli` not found"), "{err}");
    let err = profile_winner(None, Some("p-host"), Some("p-ws"));
    assert!(err.contains("`p-host` not found"), "{err}");
    let err = profile_winner(None, None, Some("p-ws"));
    assert!(err.contains("`p-ws` not found"), "{err}");
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind free port")
        .local_addr()
        .expect("local addr")
        .port()
}

// fail-closed-listeners AC-1: `serve` refuses an unauthenticated non-loopback MCP HTTP or A2A listener and names the flag to add
#[test]
fn test_cli_serve_refuses_unauthenticated_non_loopback() {
    let reg = private_registry_dir();
    let port = free_port().to_string();
    for (args, flag) in [
        (
            vec![
                "serve",
                "--transport",
                "http",
                "--host",
                "0.0.0.0",
                "--port",
                &port,
            ],
            "--mcp-bearer-token",
        ),
        (
            vec!["serve", "--a2a-port", &port, "--a2a-host", "0.0.0.0"],
            "--a2a-bearer-token",
        ),
    ] {
        let mut child = wasmcp_cmd(reg.path())
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn serve");
        // A regression would start a server that never exits: fail instead of hanging.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                break status;
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{args:?} was not refused: the server kept running");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert!(!status.success(), "{args:?} must be refused");
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().expect("stderr"), &mut stderr)
            .expect("read stderr");
        assert!(
            stderr.contains("refusing to expose") && stderr.contains(flag),
            "{args:?}: {stderr}"
        );
    }
}

// fail-closed-listeners AC-4: `serve --insecure-bind` starts an unauthenticated non-loopback listener and emits a WARN security.insecure_bind event
#[test]
fn test_cli_serve_insecure_bind_warns() {
    use std::io::{BufRead, BufReader};
    let reg = private_registry_dir();
    let port = free_port().to_string();
    let mut child = wasmcp_cmd(reg.path())
        .args([
            "serve",
            "--transport",
            "http",
            "--host",
            "0.0.0.0",
            "--port",
            &port,
            "--insecure-bind",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");
    let stderr = child.stderr.take().expect("stderr");
    let mut seen_event = None;
    let mut listening = false;
    for line in BufReader::new(stderr).lines().take(50) {
        let line = line.expect("stderr line");
        if line.contains("security.insecure_bind") {
            seen_event = Some(line.clone());
        }
        if line.contains("listening on") {
            listening = true;
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let event = seen_event.expect("security.insecure_bind event before startup");
    let parsed: Value = serde_json::from_str(&event).expect("event is JSON");
    assert_eq!(parsed["level"], "WARN", "{event}");
    assert!(event.contains(&format!("0.0.0.0:{port}")), "{event}");
    assert!(listening, "server did not start with --insecure-bind");
}

// fail-closed-listeners AC-7: `wasmcp doctor` states that TLS must be terminated at a reverse proxy
#[test]
fn test_cli_doctor_prints_tls_note() {
    let reg = private_registry_dir();
    let out = wasmcp_cmd(reg.path())
        .arg("doctor")
        .output()
        .expect("run doctor");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("reverse proxy") && stdout.contains("ADR 0003"),
        "{stdout}"
    );
}

// artifact-digest-pinning AC-6: `wasmcp doctor` fails on a group/other-accessible registry root or a config.toml looser than 0600
#[cfg(unix)]
#[test]
fn test_cli_doctor_rejects_loose_registry_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let reg = private_registry_dir();
    let doctor = |reg: &Path| wasmcp_cmd(reg).arg("doctor").output().expect("run doctor");

    fs::set_permissions(reg.path(), fs::Permissions::from_mode(0o755)).expect("chmod 755");
    let out = doctor(reg.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("permissions check failed") && stderr.contains("700"),
        "{stderr}"
    );

    fs::set_permissions(reg.path(), fs::Permissions::from_mode(0o700)).expect("chmod 700");
    let config = reg.path().join("config.toml");
    fs::write(&config, "").expect("config.toml");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let out = doctor(reg.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("config.toml") && stderr.contains("600"),
        "{stderr}"
    );

    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    let out = doctor(reg.path());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("permissions: ok"));
}

// manifest-signature-v2 AC-1: `wasmcp sign` with and without --in-place produces wasmcp-v2 signatures that install under require_signed = true
#[test]
fn test_cli_sign_v2_both_modes_install_under_require_signed() {
    let work = TempDir::new().expect("work");
    let keygen = wasmcp_cmd(work.path())
        .args(["keygen", "--out", work.path().to_str().expect("utf8")])
        .output()
        .expect("keygen");
    assert!(keygen.status.success());
    let key_path = work.path().join("signing.key");
    let pub_hex = fs::read_to_string(work.path().join("signing.pub"))
        .expect("pub")
        .trim()
        .to_owned();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let original =
        fs::read_to_string(root.join("components/memory/manifest.toml")).expect("memory manifest");

    let install_strict = |manifest: &Path| {
        let reg = private_registry_dir();
        fs::write(
            reg.path().join("trusted_keys.toml"),
            format!("require_signed = true\n\n[keys.cli]\npublic_key = \"{pub_hex}\"\n"),
        )
        .expect("trusted_keys.toml");
        let out = wasmcp_cmd(reg.path())
            .args([
                "install",
                memory_wasm().to_str().expect("utf8"),
                "--manifest",
                manifest.to_str().expect("utf8"),
            ])
            .output()
            .expect("install");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            reg,
        )
    };
    let sign = |manifest: &Path, in_place: bool| {
        let mut cmd = wasmcp_cmd(work.path());
        cmd.args([
            "sign",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest.to_str().expect("utf8"),
            "--key",
            key_path.to_str().expect("utf8"),
        ]);
        if in_place {
            cmd.arg("--in-place");
        }
        let out = cmd.output().expect("sign");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // --in-place
    let in_place = work.path().join("in-place.toml");
    fs::write(&in_place, &original).expect("copy");
    sign(&in_place, true);
    let (ok, stderr, reg) = install_strict(&in_place);
    assert!(ok, "{stderr}");
    assert!(!stderr.contains("deprecated"), "{stderr}");
    // manifest-signature-v2 AC-6: doctor summarizes the signature versions
    let doctor = wasmcp_cmd(reg.path())
        .arg("doctor")
        .output()
        .expect("doctor");
    let stdout = String::from_utf8_lossy(&doctor.stdout);
    assert!(
        stdout.contains("signatures: 1 wasmcp-v2, 0 deprecated wasmcp-v1, 0 unsigned"),
        "{stdout}"
    );

    // printed lines pasted before the first table
    let pasted = work.path().join("pasted.toml");
    fs::write(&pasted, &original).expect("copy");
    let lines: String = sign(&pasted, false)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| format!("{l}\n"))
        .collect();
    let split = original.find("\n[").map_or(original.len(), |i| i + 1);
    fs::write(
        &pasted,
        format!("{}{lines}{}", &original[..split], &original[split..]),
    )
    .expect("paste");
    let (ok, stderr, _reg) = install_strict(&pasted);
    assert!(ok, "{stderr}");

    // printed mode refuses a manifest that already carries signing fields
    let out = wasmcp_cmd(work.path())
        .args([
            "sign",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            in_place.to_str().expect("utf8"),
            "--key",
            key_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("sign");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already contains"));

    // a capability added after signing breaks the signature
    let widened = work.path().join("widened.toml");
    fs::write(
        &widened,
        fs::read_to_string(&in_place)
            .expect("signed")
            .replacen(
                "[permissions.network]",
                "[permissions.network]\n# widened",
                1,
            )
            .replace("outbound = []", "outbound = [\"evil.example:443\"]"),
    )
    .expect("widen");
    let widened_text = fs::read_to_string(&widened).expect("widened");
    assert!(widened_text.contains("evil.example"), "{widened_text}");
    let (ok, stderr, _reg) = install_strict(&widened);
    assert!(!ok, "widened manifest must not install");
    assert!(stderr.contains("signature"), "{stderr}");
}

// manifest-signature-v2 AC-3: installing a v1-signed component warns, and doctor lists it as deprecated
#[test]
fn test_cli_v1_signature_install_warns_and_doctor_lists_it() {
    let reg = private_registry_dir();
    let work = TempDir::new().expect("work");
    let key = wasmcp_runtime::SigningKeyPair::generate().expect("key");
    let sha = wasmcp_runtime::compute_sha256_hex(&fs::read(memory_wasm()).expect("wasm"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let original =
        fs::read_to_string(root.join("components/memory/manifest.toml")).expect("memory manifest");
    let field = |name: &str| {
        original
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name} = \"")))
            .and_then(|l| l.strip_suffix('"'))
            .expect("manifest field")
            .to_owned()
    };
    let sig = key.sign_component_v1(&field("id"), &field("version"), &sha);
    let split = original.find("\n[").map_or(original.len(), |i| i + 1);
    let manifest = work.path().join("v1.toml");
    fs::write(
        &manifest,
        format!(
            "{}sha256 = \"{sha}\"\nsigner_public_key = \"{}\"\nsignature = \"{sig}\"\n{}",
            &original[..split],
            key.public_key_hex(),
            &original[split..]
        ),
    )
    .expect("manifest");
    let install = wasmcp_cmd(reg.path())
        .args([
            "install",
            memory_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest.to_str().expect("utf8"),
        ])
        .output()
        .expect("install");
    let stderr = String::from_utf8_lossy(&install.stderr);
    assert!(install.status.success(), "{stderr}");
    assert!(
        stderr.contains("deprecated wasmcp-v1 signature"),
        "{stderr}"
    );
    let doctor = wasmcp_cmd(reg.path())
        .arg("doctor")
        .output()
        .expect("doctor");
    let stdout = String::from_utf8_lossy(&doctor.stdout);
    assert!(
        stdout.contains("signatures: 0 wasmcp-v2, 1 deprecated wasmcp-v1, 0 unsigned"),
        "{stdout}"
    );
    assert!(
        stdout.contains("re-sign the component with `wasmcp sign`"),
        "{stdout}"
    );
}

// workspace-config-review-followups AC-3: `wasmcp validate .wasmcp.toml` reports the dispatcher's violations against installed manifests
#[test]
fn test_cli_validate_workspace_config_against_manifests() {
    let reg = private_registry_dir();
    let manifest_dir = TempDir::new().expect("manifest dir");
    let manifest_path = manifest_dir.path().join("test-tool.toml");
    fs::write(
        &manifest_path,
        r#"
id = "test-tool"
version = "0.1.0"
component = "wasmcp_test_tool.wasm"

[config]
optional_keys = ["greeting", "style"]
workspace_overridable_keys = ["greeting"]
"#,
    )
    .expect("write manifest");

    let validate_ws = |registry: &Path, body: &str| {
        let ws = TempDir::new().expect("ws tempdir");
        let path = ws.path().join(".wasmcp.toml");
        fs::write(&path, body).expect("write .wasmcp.toml");
        let out = wasmcp_cmd(registry)
            .args(["validate", path.to_str().expect("utf8")])
            .output()
            .expect("run validate");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    // Without a registry only the static checks run.
    let (ok, stdout, stderr) =
        validate_ws(reg.path(), "[components.test-tool.config]\nstyle = \"x\"\n");
    assert!(ok, "{stderr}");
    assert!(stdout.contains("static checks only"), "{stdout}");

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

    let (ok, stdout, stderr) = validate_ws(
        reg.path(),
        "[components.test-tool.config]\ngreeting = \"hi\"\n",
    );
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("checked against 1 installed components"),
        "{stdout}"
    );

    for (body, needle) in [
        (
            "[components.test-tool.config]\nstyle = \"x\"\n",
            "workspace_overridable_keys",
        ),
        (
            "[components.ghost.config]\ngreeting = \"hi\"\n",
            "not installed",
        ),
        (
            "[components.test-tool]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/a.db\", mode = \"read_only\" }]\n",
            "not declared",
        ),
    ] {
        let (ok, _, stderr) = validate_ws(reg.path(), body);
        assert!(!ok, "{body} must be rejected");
        assert!(
            stderr.contains(".wasmcp.toml") && stderr.contains(needle),
            "{needle}: {stderr}"
        );
    }
}

// local-approval-ipc AC-5: without a running server, list says so (exit 0) and confirm fails (exit 1)
#[cfg(unix)]
#[test]
fn approvals_without_running_server() {
    let reg = private_registry_dir();
    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "list"])
        .output()
        .expect("run list");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("no running wasmcp server"));

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "confirm", "abc"])
        .output()
        .expect("run confirm");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no running wasmcp server"));
}

// local-approval-ipc AC-5: the CLI lists, rejects and refuses against a live approval channel
#[cfg(unix)]
#[test]
fn approvals_cli_against_live_channel() {
    use std::sync::Arc;
    use wasmcp_mcp::approval_ipc::{ApprovalIpcServer, prepare_run_dir};
    use wasmcp_policy::ApprovalStore;

    let reg = private_registry_dir();
    let store = Arc::new(ApprovalStore::new());
    let id = store
        .issue(
            "wipe",
            &serde_json::json!({"path": "/tmp/x"}),
            Some("dev"),
            std::time::Duration::from_secs(60),
            "destructive",
        )
        .expect("issue")
        .approval_id;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let run = prepare_run_dir(reg.path()).expect("run dir");
    let server = rt.block_on(async {
        ApprovalIpcServer::bind_in(&run, 4711, Arc::clone(&store), None).expect("bind")
    });
    rt.spawn(async move {
        let _ = server.serve().await;
    });

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "list", "--json"])
        .output()
        .expect("list");
    assert!(output.status.success(), "{output:?}");
    let listed: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(listed[0]["approval_id"], id.as_str());
    assert_eq!(listed[0]["pid"], 4711);
    assert_eq!(listed[0]["state"], "pending");

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "list"])
        .output()
        .expect("table");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains(&id));

    let confirm_id = store
        .issue(
            "drop_table",
            &serde_json::json!({}),
            None,
            std::time::Duration::from_secs(60),
            "destructive",
        )
        .expect("issue")
        .approval_id;
    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "confirm", &confirm_id])
        .output()
        .expect("confirm");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("confirmed"));
    assert_eq!(
        store
            .list()
            .expect("list")
            .iter()
            .find(|e| e.challenge.approval_id == confirm_id)
            .map(|e| e.state),
        Some(wasmcp_policy::ApprovalState::Confirmed)
    );

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "reject", &id])
        .output()
        .expect("reject");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("rejected"));

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "confirm", &id])
        .output()
        .expect("confirm rejected");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("refused"));

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "confirm", "0000"])
        .output()
        .expect("confirm unknown");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown on all 1"));
}

// local-approval-ipc AC-4: `wasmcp serve` over STDIO creates its 0600 socket and removes it when stdin closes
#[cfg(unix)]
#[test]
fn approvals_socket_lifecycle_of_stdio_serve() {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let reg = private_registry_dir();
    let mut child = wasmcp_cmd(reg.path())
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve");
    let socket = reg
        .path()
        .join("run")
        .join(format!("approvals-{}.sock", child.id()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !socket.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let meta = fs::symlink_metadata(&socket).expect("socket created");
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.mode() & 0o777, 0o600);

    drop(child.stdin.take());
    let status = child.wait().expect("serve exits on EOF");
    assert!(status.success(), "{status:?}");
    assert!(!socket.exists(), "socket removed on orderly shutdown");
}

// dry-run-hitl-waiver AC-5: `wasmcp approvals list` shows whether a challenge is for a dry run
#[cfg(unix)]
#[test]
fn approvals_list_shows_execution_mode() {
    use std::sync::Arc;
    use wasmcp_mcp::approval_ipc::{ApprovalIpcServer, prepare_run_dir};
    use wasmcp_policy::ApprovalStore;

    let reg = private_registry_dir();
    let store = Arc::new(ApprovalStore::new());
    let ttl = std::time::Duration::from_secs(60);
    let dry = store
        .issue_for_mode("wipe", &serde_json::json!({}), None, true, ttl, "dry run")
        .expect("issue dry")
        .approval_id;
    let real = store
        .issue_for_mode("wipe", &serde_json::json!({}), None, false, ttl, "real")
        .expect("issue real")
        .approval_id;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let run = prepare_run_dir(reg.path()).expect("run dir");
    let server = rt.block_on(async {
        ApprovalIpcServer::bind_in(&run, 4712, Arc::clone(&store), None).expect("bind")
    });
    rt.spawn(async move {
        let _ = server.serve().await;
    });

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "list", "--json"])
        .output()
        .expect("list");
    assert!(output.status.success(), "{output:?}");
    let listed: Value = serde_json::from_slice(&output.stdout).expect("json");
    let mode_of = |id: &str| {
        listed
            .as_array()
            .expect("array")
            .iter()
            .find(|e| e["approval_id"] == id)
            .map(|e| e["dry_run"].clone())
    };
    assert_eq!(mode_of(&dry), Some(Value::Bool(true)));
    assert_eq!(mode_of(&real), Some(Value::Bool(false)));

    let output = wasmcp_cmd(reg.path())
        .args(["approvals", "list"])
        .output()
        .expect("table");
    assert!(output.status.success());
    let table = String::from_utf8_lossy(&output.stdout);
    assert!(table.contains("MODE"), "{table}");
    let line_of = |id: &str| {
        table
            .lines()
            .find(|l| l.contains(id))
            .map(ToOwned::to_owned)
            .unwrap_or_default()
    };
    assert!(line_of(&dry).contains(" dry-run "), "{table}");
    assert!(line_of(&real).contains(" real "), "{table}");
    drop(rt);
}

// secret-handles AC-2: `validate` points out a credential that the component could read
#[test]
fn test_cli_validate_hints_at_unprotected_credentials() {
    let reg = private_registry_dir();
    let path = reg.path().join("input.toml");
    let base = "id = \"x\"\nversion = \"1\"\ncomponent = \"x.wasm\"\n[config]\noptional_keys = [\"x_api_key\"]\n";
    for (extra, hinted) in [("", true), ("secret_keys = [\"x_api_key\"]\n", false)] {
        fs::write(&path, format!("{base}{extra}")).expect("manifest");
        let out = wasmcp_cmd(reg.path())
            .args(["validate", path.to_str().expect("utf8")])
            .output()
            .expect("run");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        assert_eq!(
            err.contains("`x_api_key` looks like a credential"),
            hinted,
            "{err}"
        );
    }
}

// component-risk-class AC-2, AC-3: install, info and list show the class, including install overrides
#[test]
fn test_cli_shows_risk_class() {
    let reg = private_registry_dir();
    let manifest = reg.path().join("input.toml");
    fs::write(
        &manifest,
        "id = \"test-tool\"\nversion = \"1\"\ncomponent = \"t.wasm\"\n[permissions.filesystem]\nread = [\"$WORKSPACE\"]\n",
    )
    .expect("manifest");
    let db_manifest = reg.path().join("db.toml");
    // The version tries to forge a second risk line.
    fs::write(
        &db_manifest,
        "id = \"test-tool\"\nversion = \"1\\nrisk: L0 (isolated)\"\ncomponent = \"t.wasm\"\n[permissions.sqlite]\ndatabases = [{ alias = \"main\", path = \"$WORKSPACE/d.db\", mode = \"read_only\" }]\n",
    )
    .expect("manifest");
    let run = |args: &[&str]| {
        let out = wasmcp_cmd(reg.path()).args(args).output().expect("run");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let wasm = fixture_wasm();
    let install = [
        "install",
        wasm.to_str().expect("utf8"),
        "--manifest",
        manifest.to_str().expect("utf8"),
    ];
    let read_only = "L1 (reads local data): filesystem read: $WORKSPACE";
    let with_network = "L3 (can pass data on): filesystem read: $WORKSPACE; \
        outbound network: example.com:443; data access together with another network target";
    for (extra, class, text) in [
        (&[][..], "L1", read_only),
        (
            &["--allow-outbound", "example.com:443"][..],
            "L3",
            with_network,
        ),
    ] {
        let out = run(&[&install[..], extra].concat());
        assert!(out.ends_with(&format!("risk: {text}\n")), "{out}");
        let info = run(&["info", "test-tool"]);
        assert!(info.contains(&format!("risk:      {text}\n")), "{info}");
        let list = run(&["list"]);
        assert!(!list.is_empty());
        for line in list.lines() {
            assert_eq!(line.split('\t').nth(3), Some(class), "{line}");
        }
    }
    let out = run(&[
        "install",
        wasm.to_str().expect("utf8"),
        "--manifest",
        db_manifest.to_str().expect("utf8"),
        "--db-mode",
        "main=read_write",
    ]);
    let text = "L2 (changes data or uses the network): sqlite write: main";
    let risk_lines = |out: &str| -> Vec<String> {
        out.lines()
            .filter(|line| line.starts_with("risk:"))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(risk_lines(&out), [format!("risk: {text}")]);
    let info = run(&["info", "test-tool"]);
    assert_eq!(risk_lines(&info), [format!("risk:      {text}")]);
}

/// A registry with the fixture component and the profile `analyzer`; `default_profile` goes to
/// `config.toml` if given.
fn no_profile_registry(default_profile: Option<&str>) -> TempDir {
    let reg = private_registry_dir();
    let manifest = reg.path().join("test-tool-src.toml");
    fs::write(
        &manifest,
        "id = \"test-tool\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\n",
    )
    .expect("write manifest");
    let out = wasmcp_cmd(reg.path())
        .arg("install")
        .arg(fixture_wasm())
        .arg("--manifest")
        .arg(&manifest)
        .output()
        .expect("run install");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    fs::create_dir_all(reg.path().join("profiles")).expect("profiles dir");
    fs::write(
        reg.path().join("profiles/team.toml"),
        "[profile.analyzer]\nmax_access_level = \"read_only\"\n",
    )
    .expect("write profile");
    if let Some(name) = default_profile {
        let cfg = reg.path().join("config.toml");
        fs::write(&cfg, format!("default_profile = \"{name}\"\n")).expect("config.toml");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg, fs::Permissions::from_mode(0o600)).expect("chmod");
        }
    }
    reg
}

/// Runs `serve` over STDIO until end of input and returns its `policy.no_profile` events.
fn no_profile_events(registry: &Path, args: &[&str]) -> Vec<Value> {
    let out = wasmcp_cmd(registry)
        .arg("serve")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run serve");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event_type"] == "policy.no_profile")
        .collect()
}

// no-profile-notice AC-1: `serve` without a profile emits one INFO event with the highest reachable access level
#[test]
fn test_cli_serve_reports_missing_profile() {
    let reg = no_profile_registry(None);
    let events = no_profile_events(reg.path(), &[]);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["level"], "INFO");
    let message = events[0]["message"].as_str().expect("message");
    assert!(
        message.contains("highest reachable access level: destructive"),
        "{message}"
    );

    let events = no_profile_events(reg.path(), &["--read-only-mode"]);
    let message = events[0]["message"].as_str().expect("message");
    assert!(
        message.contains("highest reachable access level: read_only"),
        "{message}"
    );
}

// no-profile-notice AC-2: `serve` with a profile from `--profile` or config.toml emits no policy.no_profile event
#[test]
fn test_cli_serve_with_profile_stays_quiet() {
    let reg = no_profile_registry(None);
    assert!(no_profile_events(reg.path(), &["--profile", "analyzer"]).is_empty());
    let reg = no_profile_registry(Some("analyzer"));
    assert!(no_profile_events(reg.path(), &[]).is_empty());
}

// no-profile-notice AC-3: `doctor` reports the missing profile, or the default profile and where it is set
#[test]
fn test_cli_doctor_reports_default_profile() {
    let doctor = |reg: &Path, ws: &Path| {
        let out = wasmcp_cmd(reg)
            .args(["doctor", "--workspace"])
            .arg(ws)
            .output()
            .expect("run doctor");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let ws = TempDir::new().expect("ws");
    let reg = no_profile_registry(None);
    let out = doctor(reg.path(), ws.path());
    assert!(
        out.contains("no profile active") && out.contains("highest access level: destructive"),
        "{out}"
    );

    fs::write(
        ws.path().join(".wasmcp.toml"),
        "default_profile = \"analyzer\"\n",
    )
    .expect(".wasmcp.toml");
    let out = doctor(reg.path(), ws.path());
    assert!(
        out.contains("`analyzer` active by default (from .wasmcp.toml)"),
        "{out}"
    );

    let reg = no_profile_registry(Some("analyzer"));
    let out = doctor(reg.path(), ws.path());
    assert!(
        out.contains("`analyzer` active by default (from config.toml)"),
        "{out}"
    );
}

// no-profile-notice AC-4: `doctor` fails when the default profile does not exist
#[test]
fn test_cli_doctor_rejects_unknown_default_profile() {
    let reg = no_profile_registry(Some("missing"));
    let out = wasmcp_cmd(reg.path())
        .arg("doctor")
        .output()
        .expect("run doctor");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("agent profile `missing` not found"),
        "{stderr}"
    );
}

// docs-slim-readme AC-4: reads docs/explanation/component-model.md since README.md is a landing page
// no-profile-notice AC-5: requirements, the component model explanation, arc42 and CHANGELOG describe the event
#[test]
fn test_docs_describe_no_profile_notice() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for doc in [
        "docs/requirements.md",
        "docs/explanation/component-model.md",
        "docs/arc42.md",
        "CHANGELOG.md",
    ] {
        let text = fs::read_to_string(root.join(doc)).expect("read doc");
        assert!(text.contains("policy.no_profile"), "{doc}");
    }
    let arc42 = fs::read_to_string(root.join("docs/arc42.md")).expect("arc42");
    assert!(!arc42.contains("ADR 0006 decision 2 are not implemented"));
}
