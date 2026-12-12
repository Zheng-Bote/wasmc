use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use wasmcp_runtime::sqlite::{execute_mutation, execute_query, resolve_sqlite_databases};
use wasmcp_runtime::{
    CancellationHandle, ExecutionRequest, InstallOptions, InvocationContext, Registry,
    RuntimeEngine, RuntimeError, SqliteDatabasePermission, SqliteMode, SqlitePermissions,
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

fn build_component(name: &str, binary_name: &str) -> PathBuf {
    let root = workspace_root();
    let manifest_path = root.join(format!("components/{name}/Cargo.toml"));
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
        .expect("build component");
    assert!(
        output.status.success(),
        "failed to build {name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join(format!("wasm32-wasip2/debug/{binary_name}.wasm"))
}

fn fs_component_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("filesystem", "wasmcp_filesystem"))
        .as_path()
}

fn sqlite_component_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("sqlite", "wasmcp_sqlite"))
        .as_path()
}

// mvp-sdk-and-builtin-tools AC-2: RuntimeEngine seamlessly installs and executes both wasmcp-tool and wasmcp-sqlite-tool worlds
#[test]
fn test_runtime_loads_both_tool_and_sqlite_worlds() {
    let reg_dir = TempDir::new().expect("reg dir");
    let ws_dir = TempDir::new().expect("ws dir");
    std::fs::write(ws_dir.path().join("note.txt"), "dual-world-ok").expect("write note");

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("create engine");

    let root = workspace_root();
    let fs_locked = block_on(registry.install(
        &engine,
        fs_component_wasm(),
        &root.join("components/filesystem/manifest.toml"),
    ))
    .expect("install wasmcp-tool filesystem component");
    assert_eq!(fs_locked.tools.len(), 3);

    let sql_locked = block_on(registry.install_with_options(
        &engine,
        sqlite_component_wasm(),
        &root.join("components/sqlite/manifest.toml"),
        &InstallOptions {
            db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
            ..InstallOptions::default()
        },
    ))
    .expect("install wasmcp-sqlite-tool component");
    assert_eq!(sql_locked.tools.len(), 7);

    let ctx = || InvocationContext {
        trace_id: "trace-dual".to_owned(),
        span_id: "span-dual".to_owned(),
        parent_span_id: None,
        correlation_id: None,
        session_id: None,
        agent_profile: None,
        dry_run: false,
    };

    // Execute wasmcp-tool world component.
    let fs_res = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "filesystem".to_owned(),
        tool_name: "read_file".to_owned(),
        input_json: r#"{"path":"note.txt"}"#.to_owned(),
        context: ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("read_file succeeds");
    assert!(fs_res.output_json.contains("dual-world-ok"));

    // Execute wasmcp-sqlite-tool world component on the exact same engine.
    let sql_exec = block_on(engine.call_tool(ExecutionRequest {
        registry: &registry,
        component_id: "sqlite".to_owned(),
        tool_name: "execute".to_owned(),
        input_json: r#"{"sql":"CREATE TABLE t (x INTEGER)"}"#.to_owned(),
        context: ctx(),
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        host_config: HashMap::new(),
        cancel: CancellationHandle::new(),
        sqlite_overrides: Vec::new(),
    }))
    .expect("sqlite execute succeeds");
    assert!(sql_exec.output_json.contains(r#""dry_run":false"#));
}

// mvp-sdk-and-builtin-tools AC-3: host wasmcp:sqlite enforces $WORKSPACE scoping, native SQLITE_OPEN_READ_ONLY, parameterized queries, and timeout interruption
#[test]
fn test_host_sqlite_enforces_readonly_scoping_and_params() {
    let ws = TempDir::new().expect("workspace tempdir");

    // 1. Escape attempt outside $WORKSPACE is rejected with PermissionError.
    let escape_perms = SqlitePermissions {
        databases: vec![SqliteDatabasePermission {
            alias: "evil".to_owned(),
            path: "$WORKSPACE/../outside.db".to_owned(),
            mode: SqliteMode::ReadWrite,
        }],
    };
    assert!(matches!(
        resolve_sqlite_databases(&escape_perms, Some(ws.path())),
        Err(RuntimeError::Permission(_))
    ));

    // 2. Absolute path outside $WORKSPACE is rejected.
    let abs_perms = SqlitePermissions {
        databases: vec![SqliteDatabasePermission {
            alias: "abs".to_owned(),
            path: "/tmp/outside.db".to_owned(),
            mode: SqliteMode::ReadWrite,
        }],
    };
    assert!(matches!(
        resolve_sqlite_databases(&abs_perms, Some(ws.path())),
        Err(RuntimeError::Permission(_))
    ));

    // 3. Valid read_write DB inside $WORKSPACE: create table & insert rows via parameterized execute.
    let rw_perms = SqlitePermissions {
        databases: vec![SqliteDatabasePermission {
            alias: "main".to_owned(),
            path: "$WORKSPACE/app.db".to_owned(),
            mode: SqliteMode::ReadWrite,
        }],
    };
    let rw_dbs = resolve_sqlite_databases(&rw_perms, Some(ws.path())).expect("resolve rw db");
    let main_rw = &rw_dbs["main"];
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = Arc::new(AtomicBool::new(false));

    execute_mutation(
        main_rw,
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        "[]",
        deadline,
        Arc::clone(&cancel),
    )
    .expect("create table");
    let inserted = execute_mutation(
        main_rw,
        "INSERT INTO items (name) VALUES (?1)",
        r#"["alpha"]"#,
        deadline,
        Arc::clone(&cancel),
    )
    .expect("insert row");
    assert_eq!(inserted, 1);

    // 4. Query opens natively read-only and blocks INSERT / DROP / ATTACH / PRAGMA write bypasses.
    let queried = execute_query(
        main_rw,
        "SELECT id, name FROM items WHERE name = ?1",
        r#"["alpha"]"#,
        deadline,
        Arc::clone(&cancel),
    )
    .expect("read-only parameterized query succeeds");
    let parsed: serde_json::Value = serde_json::from_str(&queried).expect("valid JSON");
    assert_eq!(parsed["rows"][0]["name"], "alpha");

    assert!(
        execute_query(
            main_rw,
            "INSERT INTO items (name) VALUES ('hack')",
            "[]",
            deadline,
            Arc::clone(&cancel),
        )
        .is_err(),
        "query must reject INSERT"
    );
    assert!(
        execute_query(
            main_rw,
            "ATTACH DATABASE ':memory:' AS aux",
            "[]",
            deadline,
            Arc::clone(&cancel),
        )
        .is_err(),
        "query must reject ATTACH"
    );
    assert!(
        execute_query(
            main_rw,
            "PRAGMA query_only = OFF",
            "[]",
            deadline,
            Arc::clone(&cancel),
        )
        .is_err(),
        "query must reject non-readonly PRAGMA"
    );

    // 5. Database configured read_only rejects execute_mutation completely.
    let ro_perms = SqlitePermissions {
        databases: vec![SqliteDatabasePermission {
            alias: "ro".to_owned(),
            path: "$WORKSPACE/app.db".to_owned(),
            mode: SqliteMode::ReadOnly,
        }],
    };
    let ro_dbs = resolve_sqlite_databases(&ro_perms, Some(ws.path())).expect("resolve ro db");
    let ro_err = execute_mutation(
        &ro_dbs["ro"],
        "DELETE FROM items",
        "[]",
        deadline,
        Arc::clone(&cancel),
    )
    .expect_err("read_only DB must reject execute");
    assert!(ro_err.contains("read_only"));

    // 6. Expired deadline interrupts heavy recursive query via progress_handler.
    let expired_deadline = Instant::now() - Duration::from_secs(1);
    let timeout_err = execute_query(
        main_rw,
        "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt LIMIT 1000000) SELECT sum(x) FROM cnt",
        "[]",
        expired_deadline,
        Arc::clone(&cancel),
    )
    .expect_err("expired deadline must interrupt query");
    assert!(
        timeout_err.to_ascii_lowercase().contains("interrupt"),
        "expected sqlite interrupt error, got: {timeout_err}"
    );
}
