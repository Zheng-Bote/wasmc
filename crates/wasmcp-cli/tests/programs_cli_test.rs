//! ADR 0014 at the command line: what the operator sees, and what happens when the host ends.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const MANIFEST: &str = r#"
id = "probe"
version = "0.1.0"
component = "wasmcp_program_probe.wasm"

[limits]
timeout_ms = 60000

[[permissions.process.programs]]
name = "sh"
[permissions.process.programs.operations.hang]
args = ["-c", "sleep 300 & echo $! > child.tmp; mv child.tmp child.pid; wait"]
"#;

/// Built once, because parallel builds replace the file while another test reads it.
fn probe_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(build_probe).as_path()
}

fn build_probe() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root");
    let target_dir = root.join("target/wasm-fixtures-program");
    let status = Command::new("cargo")
        .args(["build", "--quiet", "--target", "wasm32-wasip2"])
        .arg("--manifest-path")
        .arg(root.join("crates/wasmcp-runtime/tests/fixtures/program-probe/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .status()
        .expect("run cargo build for the program probe");
    assert!(status.success());
    target_dir.join("wasm32-wasip2/debug/wasmcp_program_probe.wasm")
}

struct Cli {
    registry: TempDir,
}

impl Cli {
    fn new() -> Self {
        let registry = TempDir::new().expect("registry");
        fs::set_permissions(registry.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        Self { registry }
    }

    fn configure(&self, path: &str) {
        let file = self.registry.path().join("config.toml");
        fs::write(
            &file,
            format!("[programs.sh]\npath = \"{path}\"\ncomponents = [\"probe\"]\n"),
        )
        .expect("config");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("chmod");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmcp"));
        cmd.arg("--registry").arg(self.registry.path()).args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run wasmcp")
    }

    fn stdout(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn install(&self) -> String {
        let dir = TempDir::new().expect("manifest dir");
        let manifest = dir.path().join("manifest.toml");
        fs::write(&manifest, MANIFEST).expect("manifest");
        let wasm = probe_wasm();
        self.stdout(&[
            "install",
            wasm.to_str().expect("utf-8 path"),
            "--manifest",
            manifest.to_str().expect("utf-8 path"),
        ])
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn kill(signal: &str, pid: &str) -> bool {
    Command::new("/bin/kill")
        .args([signal, pid])
        .stderr(Stdio::null())
        .status()
        .expect("run kill")
        .success()
}

// agy-cli-connect AC-7: install, info and doctor show the program, its path and its arguments
#[test]
fn test_cli_shows_programs() {
    let cli = Cli::new();
    let installed = cli.install();
    assert!(installed.contains("risk: L4"), "{installed}");
    assert!(
        installed.contains("program:   sh (not enabled; add `probe` to [programs.sh]"),
        "{installed}"
    );
    assert!(
        installed.contains(r#"- hang: ["-c","sleep 300 "#),
        "{installed}"
    );
    assert!(
        cli.stdout(&["doctor"])
            .contains("programs: ok (sh not enabled for probe)")
    );

    cli.configure("/bin/sh");
    let info = cli.stdout(&["info", "probe"]);
    assert!(info.contains("program:   sh (runs /bin/sh)"), "{info}");
    let doctor = cli.stdout(&["doctor"]);
    assert!(doctor.contains("programs: ok (sh = /"), "{doctor}");
    assert!(doctor.contains(" for probe)"), "{doctor}");

    cli.configure("sh");
    let info = cli.stdout(&["info", "probe"]);
    assert!(
        info.contains("sh (state unknown:") && info.contains("`path` must be absolute"),
        "{info}"
    );

    cli.configure("/nonexistent/sh");
    let out = cli.run(&["doctor"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("program `sh` check failed"),
        "{out:?}"
    );
}

// agy-cli-connect AC-1: a workspace file cannot add a program
#[test]
fn test_workspace_cannot_add_a_program() {
    let cli = Cli::new();
    let dir = TempDir::new().expect("workspace");
    let file = dir.path().join(".wasmcp.toml");
    let valid = "default_profile = \"dev\"\n";
    fs::write(&file, valid).expect("workspace config");
    let path = file.to_str().expect("utf-8 path");
    cli.stdout(&["validate", path]);
    fs::write(
        &file,
        format!("{valid}[programs.sh]\npath = \"/bin/sh\"\ncomponents = [\"probe\"]\n"),
    )
    .expect("workspace config");
    let out = cli.run(&["validate", path]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("programs"),
        "{out:?}"
    );
}

// agy-cli-connect AC-4: when the host is ended by a signal, the program and its children end too
#[test]
fn test_host_exit_ends_the_process_group() {
    let cli = Cli::new();
    cli.install();
    cli.configure("/bin/sh");
    for (signal, code) in [("-TERM", 143), ("-INT", 130), ("-HUP", 129)] {
        let workspace = TempDir::new().expect("workspace");
        let mut host = cli
            .command(&["call", "probe_run", "--workspace"])
            .arg(workspace.path())
            .args(["--input", r#"{"call":"sh\nhang"}"#])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start wasmcp");
        let pid_file = workspace.path().join("child.pid");
        wait_until("child started", || pid_file.exists());
        let child = fs::read_to_string(&pid_file).expect("pid");

        assert!(kill(signal, &host.id().to_string()));
        assert_eq!(host.wait().expect("wait").code(), Some(code), "{signal}");
        wait_until("child ended", || !kill("-0", child.trim()));
    }
}

// agy-cli-connect AC-4: the same for a server, where calls run in their own tasks
#[test]
fn test_server_exit_ends_the_process_group() {
    let cli = Cli::new();
    cli.install();
    cli.configure("/bin/sh");
    let workspace = TempDir::new().expect("workspace");
    let mut host = cli
        .command(&["serve", "--workspace"])
        .arg(workspace.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start wasmcp");
    let mut stdin = host.stdin.take().expect("stdin");
    for message in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"probe_run","arguments":{"call":"sh\nhang"}}}"#,
    ] {
        writeln!(stdin, "{message}").expect("send");
    }
    let pid_file = workspace.path().join("child.pid");
    wait_until("child started", || pid_file.exists());
    let child = fs::read_to_string(&pid_file).expect("pid");

    // `stdin` stays open: the server must end although it still waits for input.
    assert!(kill("-TERM", &host.id().to_string()));
    assert_eq!(host.wait().expect("wait").code(), Some(143));
    wait_until("child ended", || !kill("-0", child.trim()));
}

// agy-cli-connect AC-5: a wasmcp that was started by a program run starts no further program
#[test]
fn test_marker_in_the_environment_stops_recursion() {
    let cli = Cli::new();
    cli.install();
    cli.configure("/bin/sh");
    let workspace = TempDir::new().expect("workspace");
    let out = cli
        .command(&["call", "probe_run", "--workspace"])
        .arg(workspace.path())
        .args(["--input", r#"{"call":"sh\nhang"}"#])
        .env("WASMCP_PROGRAM_DEPTH", "1")
        .output()
        .expect("run wasmcp");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("starts no further programs"),
        "{out:?}"
    );
    assert!(!workspace.path().join("child.pid").exists());
}
