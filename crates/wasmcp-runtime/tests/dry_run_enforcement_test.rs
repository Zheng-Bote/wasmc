//! ADR 0010 decision 2: the host enforces dry runs of local components. The fixture
//! `dry-run-probe` claims dry-run support and ignores the flag, so every effect it tries in a
//! dry run must be refused by the host.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_runtime::{
    CancellationHandle, ExecutionRequest, InvocationContext, Registry, RuntimeEngine, RuntimeError,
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

fn probe_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let target_dir = root.join("target/wasm-fixtures-dry-run");
        let output = Command::new("cargo")
            .arg("build")
            .arg("--manifest-path")
            .arg(root.join("crates/wasmcp-runtime/tests/fixtures/dry-run-probe/Cargo.toml"))
            .arg("--target")
            .arg("wasm32-wasip2")
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("run cargo build for the dry-run probe");
        assert!(
            output.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_dry_run_probe.wasm")
    })
    .as_path()
}

fn ctx(dry_run: bool) -> InvocationContext {
    InvocationContext {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
        span_id: "00f067aa0ba902b7".to_owned(),
        parent_span_id: None,
        correlation_id: None,
        session_id: None,
        agent_profile: None,
        dry_run,
    }
}

/// Counts HTTP requests that reach the server.
async fn spawn_counting_server() -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let app = axum::Router::new().fallback(move || {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "ok"
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, hits)
}

struct Fixture {
    _registry_dir: TempDir,
    workspace: TempDir,
    registry: Registry,
    engine: RuntimeEngine,
}

impl Fixture {
    fn new(port: u16) -> Self {
        Self::with_outbound(&format!("127.0.0.1:{port}"))
    }

    fn with_outbound(outbound: &str) -> Self {
        let registry_dir = TempDir::new().expect("registry dir");
        let workspace = TempDir::new().expect("workspace");
        let registry = Registry::open(registry_dir.path()).expect("open registry");
        let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");

        // A database with one row, so a successful mutation would be visible.
        let conn = rusqlite::Connection::open(workspace.path().join("data.db")).expect("db");
        conn.execute_batch("CREATE TABLE t (v TEXT); INSERT INTO t VALUES ('kept');")
            .expect("seed db");
        drop(conn);

        let manifest = format!(
            r#"
id = "probe"
version = "0.1.0"
component = "wasmcp_dry_run_probe.wasm"

[permissions.filesystem]
read = ["$WORKSPACE"]
write = ["$WORKSPACE"]

[permissions.state]
enabled = true

[permissions.network]
outbound = ["{outbound}"]

[permissions.sqlite]
databases = [{{ alias = "main", path = "$WORKSPACE/data.db", mode = "read_write" }}]

[permissions.postgres]
databases = [{{ alias = "pg", config_key = "pg_url", mode = "read_write" }}]
"#
        );
        let manifest_dir = TempDir::new().expect("manifest dir");
        let manifest_path = manifest_dir.path().join("manifest.toml");
        fs::write(&manifest_path, manifest).expect("write manifest");
        block_on(registry.install(&engine, probe_wasm(), &manifest_path)).expect("install probe");

        Self {
            _registry_dir: registry_dir,
            workspace,
            registry,
            engine,
        }
    }

    fn call(&self, tool: &str, input: &str, dry_run: bool) -> Result<String, RuntimeError> {
        let host_config = HashMap::from([(
            "pg_url".to_owned(),
            "postgres://probe:probe@127.0.0.1:1/probe".to_owned(),
        )]);
        block_on(self.engine.call_tool(ExecutionRequest {
            registry: &self.registry,
            component_id: "probe".to_owned(),
            tool_name: tool.to_owned(),
            input_json: input.to_owned(),
            context: ctx(dry_run),
            workspace_dir: Some(self.workspace.path().to_path_buf()),
            host_config,
            cancel: CancellationHandle::new(),
            sqlite_overrides: Vec::new(),
        }))
        .map(|ok| ok.output_json)
    }

    fn rows(&self) -> Vec<String> {
        let conn = rusqlite::Connection::open(self.workspace.path().join("data.db")).expect("db");
        let mut stmt = conn.prepare("SELECT v FROM t ORDER BY v").expect("prepare");
        stmt.query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows")
    }
}

/// The probe maps every refusal to `DENIED`; `host_message` pins the refusal to the host.
fn assert_denied(res: Result<String, RuntimeError>, what: &str, host_message: &str) {
    match res {
        Err(RuntimeError::Invocation { code, message, .. }) if code == "DENIED" => {
            assert!(
                message.contains(host_message),
                "{what}: unexpected refusal `{message}`"
            );
        }
        other => panic!("{what} must be refused in a dry run, got {other:?}"),
    }
}

/// Message of the host's explicit dry-run refusal (`HostState`, ADR 0010).
const HOST_DRY_RUN: &str = "denied during a dry run";

// dry-run-hitl-waiver AC-3: a component that ignores dry_run cannot write files or /state in a dry run
#[test]
fn test_dry_run_denies_filesystem_and_state_writes() {
    let f = Fixture::new(1);
    let state = f.registry.component_state_dir("probe");
    fs::write(f.workspace.path().join("seen.txt"), "visible").expect("seed file");

    // Reads stay possible: a dry run is read-only, not blind.
    assert_eq!(
        f.call("probe_read_file", r#"{"path":"/workspace/seen.txt"}"#, true)
            .expect("read in a dry run"),
        r#"{"content":"visible"}"#
    );

    // WASI refuses the write on the read-only preopen (the OS error text varies).
    assert_denied(
        f.call("probe_write_file", r#"{"path":"/workspace/dry.txt"}"#, true),
        "workspace write",
        "",
    );
    assert!(!f.workspace.path().join("dry.txt").exists());

    // Without a state directory a dry run creates none and mounts no /state.
    assert_denied(
        f.call("probe_write_file", r#"{"path":"/state/dry.txt"}"#, true),
        "state write",
        "",
    );
    assert!(
        !state.exists(),
        "a dry run must not create the state directory"
    );

    // Control: the same calls without dry_run succeed, so the grants are real.
    f.call(
        "probe_write_file",
        r#"{"path":"/workspace/real.txt"}"#,
        false,
    )
    .expect("real workspace write");
    assert!(f.workspace.path().join("real.txt").exists());
    f.call("probe_write_file", r#"{"path":"/state/real.txt"}"#, false)
        .expect("real state write");
    assert!(state.join("real.txt").exists());

    // With an existing state directory, /state is mounted read-only in a dry run.
    assert_eq!(
        f.call("probe_read_file", r#"{"path":"/state/real.txt"}"#, true)
            .expect("state read in a dry run"),
        r#"{"content":"probe"}"#
    );
    assert_denied(
        f.call("probe_write_file", r#"{"path":"/state/dry.txt"}"#, true),
        "state write",
        "",
    );
    assert!(!state.join("dry.txt").exists());
}

// dry-run-hitl-waiver AC-3: a component that ignores dry_run sends no HTTP request in a dry run
#[test]
fn test_dry_run_denies_outbound_http() {
    // The server must outlive the calls, which each run on their own runtime.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("server runtime");
    let (port, hits) = rt.block_on(spawn_counting_server());

    let f = Fixture::new(port);
    let input = format!(r#"{{"url":"http://127.0.0.1:{port}/"}}"#);

    assert_denied(
        f.call("probe_http", &input, true),
        "outbound HTTP",
        HOST_DRY_RUN,
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "no request may reach the server"
    );

    // Control: without dry_run the request goes out.
    f.call("probe_http", &input, false).expect("real HTTP call");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    drop(rt);
}

// dry-run-hitl-waiver AC-3: a component that ignores dry_run cannot mutate SQLite or PostgreSQL in a dry run
#[test]
fn test_dry_run_denies_database_mutations() {
    let f = Fixture::new(1);

    assert_denied(
        f.call(
            "probe_sqlite",
            r#"{"alias":"main","sql":"INSERT INTO t VALUES ('dry')"}"#,
            true,
        ),
        "sqlite execute",
        HOST_DRY_RUN,
    );
    assert_eq!(f.rows(), vec!["kept".to_owned()]);

    // Refused before any connection attempt; the configured server does not exist.
    let pg = f.call(
        "probe_postgres",
        r#"{"alias":"pg","sql":"DELETE FROM users"}"#,
        true,
    );
    assert_denied(pg, "postgres execute", HOST_DRY_RUN);

    // Control: without dry_run the SQLite mutation is applied.
    f.call(
        "probe_sqlite",
        r#"{"alias":"main","sql":"INSERT INTO t VALUES ('real')"}"#,
        false,
    )
    .expect("real sqlite execute");
    assert_eq!(f.rows(), vec!["kept".to_owned(), "real".to_owned()]);
}

// dry-run-hitl-waiver AC-3: a component that ignores dry_run cannot open a raw WASI socket in a dry run
#[test]
fn test_dry_run_denies_wasi_sockets() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("listener runtime");
    let accepted = Arc::new(AtomicUsize::new(0));
    let port = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let counter = Arc::clone(&accepted);
        tokio::spawn(async move {
            while let Ok((_stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        });
        port
    });

    let f = Fixture::new(port);
    let input = format!(r#"{{"url":"127.0.0.1:{port}"}}"#);
    assert_denied(
        f.call("probe_tcp", &input, true),
        "WASI socket",
        "Permission denied",
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "no connection may be accepted"
    );

    // Outside a dry run raw sockets are refused as well, see
    // `test_raw_wasi_sockets_are_refused_despite_allowlist`.
    drop(rt);
}

// Issue #75 AC-1: raw WASI sockets (TCP connect, TCP listen, UDP) and name lookup are refused outside a dry run too, whatever the outbound allowlist says; `wasmcp:http` to the same address works
#[test]
fn test_raw_wasi_sockets_are_refused_despite_allowlist() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("server runtime");
    let (port, hits) = rt.block_on(spawn_counting_server());
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind udp");
    udp.set_nonblocking(true).expect("nonblocking udp");
    let udp_port = udp.local_addr().expect("udp addr").port();

    let exact = format!("127.0.0.1:{port}");
    let mut opened = Vec::new();
    for outbound in [exact.as_str(), "127.0.0.1:*"] {
        let f = Fixture::with_outbound(outbound);
        for (tool, addr) in [
            ("probe_tcp", exact.clone()),
            ("probe_tcp_listen", "127.0.0.1:0".to_owned()),
            ("probe_udp", format!("127.0.0.1:{udp_port}")),
        ] {
            // Only a capability denial counts; any other error would hide a broken probe.
            match f.call(tool, &format!(r#"{{"url":"{addr}"}}"#), false) {
                Err(RuntimeError::Invocation { code, message, .. })
                    if code == "DENIED" && message.contains("Permission denied") => {}
                other => opened.push(format!("{tool} with outbound `{outbound}`: {other:?}")),
            }
        }
        // A refused lookup is a resolver failure, not "Permission denied"; `localhost` always
        // resolves on the host, so an enabled lookup would succeed here.
        match f.call("probe_resolve", r#"{"url":"localhost:80"}"#, false) {
            Err(RuntimeError::Invocation { code, message, .. })
                if code == "DENIED" && message.starts_with("lookup: ") => {}
            other => opened.push(format!(
                "probe_resolve with outbound `{outbound}`: {other:?}"
            )),
        }
        // Control: the allowlist entry itself is valid and serves `wasmcp:http`.
        f.call(
            "probe_http",
            &format!(r#"{{"url":"http://{exact}/"}}"#),
            false,
        )
        .expect("wasmcp:http to the allowlisted address");
    }
    assert!(opened.is_empty(), "raw sockets not denied: {opened:#?}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "only the HTTP controls");
    assert!(
        udp.recv_from(&mut [0_u8; 16]).is_err(),
        "no datagram may arrive"
    );
    drop(rt);
}
