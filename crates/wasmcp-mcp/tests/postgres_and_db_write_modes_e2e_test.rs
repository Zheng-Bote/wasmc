use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle};
use wasmcp_runtime::{
    ComponentManifest, InstallOptions, PostgresMode, Registry, RuntimeEngine, SqliteMode,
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
        .expect("build db component");
    assert!(
        output.status.success(),
        "failed to build components/{name}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join(format!("wasm32-wasip2/debug/{binary_name}.wasm"))
}

fn sqlite_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("sqlite", "wasmcp_sqlite"))
        .as_path()
}

fn postgres_wasm() -> &'static Path {
    static W: OnceLock<PathBuf> = OnceLock::new();
    W.get_or_init(|| build_component("postgres", "wasmcp_postgres"))
        .as_path()
}

// ---------------------------------------------------------------------------
// Minimal in-process PostgreSQL v3 wire-protocol mock server for real
// `tokio-postgres` E2E verification without requiring an external DB daemon.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct PgMockRecorder {
    simple_queries: Mutex<Vec<String>>,
    extended_queries: Mutex<Vec<(String, Vec<Option<String>>)>>,
    secret_to_echo_on_error: Mutex<Option<String>>,
}

async fn write_frame(stream: &mut TcpStream, tag: u8, body: &[u8]) -> std::io::Result<()> {
    let len = (body.len() + 4) as i32;
    let mut buf = Vec::with_capacity(5 + body.len());
    buf.push(tag);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(body);
    stream.write_all(&buf).await
}

fn read_cstr(data: &[u8], offset: &mut usize) -> String {
    let start = *offset;
    while *offset < data.len() && data[*offset] != 0 {
        *offset += 1;
    }
    let s = String::from_utf8_lossy(&data[start..*offset]).into_owned();
    if *offset < data.len() {
        *offset += 1;
    }
    s
}

fn count_pg_placeholders(sql: &str) -> usize {
    let bytes = sql.as_bytes();
    let mut max_idx = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let mut j = i + 1;
            let mut val = 0usize;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                val = val * 10 + (bytes[j] - b'0') as usize;
                j += 1;
            }
            if val > max_idx {
                max_idx = val;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    max_idx
}

fn encode_row_description(columns: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(columns.len() as i16).to_be_bytes());
    for col in columns {
        body.extend_from_slice(col.as_bytes());
        body.push(0);
        body.extend_from_slice(&0i32.to_be_bytes()); // table OID
        body.extend_from_slice(&0i16.to_be_bytes()); // col attr
        body.extend_from_slice(&25i32.to_be_bytes()); // TEXT OID
        body.extend_from_slice(&(-1i16).to_be_bytes()); // type size
        body.extend_from_slice(&(-1i32).to_be_bytes()); // type mod
        body.extend_from_slice(&0i16.to_be_bytes()); // text format
    }
    body
}

fn encode_data_row(values: &[Option<&str>]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(values.len() as i16).to_be_bytes());
    for val in values {
        match val {
            Some(s) => {
                body.extend_from_slice(&(s.len() as i32).to_be_bytes());
                body.extend_from_slice(s.as_bytes());
            }
            None => {
                body.extend_from_slice(&(-1i32).to_be_bytes());
            }
        }
    }
    body
}

fn encode_error_response(message: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(b'S');
    body.extend_from_slice(b"ERROR\0");
    body.push(b'C');
    body.extend_from_slice(b"42000\0");
    body.push(b'M');
    body.extend_from_slice(message.as_bytes());
    body.push(0);
    body.push(0);
    body
}

async fn handle_pg_conn(mut stream: TcpStream, recorder: Arc<PgMockRecorder>) {
    // 1. Read startup message: [len: i32][proto: i32][params...]
    let mut len_buf = [0u8; 4];
    if stream.read_exact(&mut len_buf).await.is_err() {
        return;
    }
    let startup_len = i32::from_be_bytes(len_buf) as usize;
    if startup_len < 8 {
        return;
    }
    let mut rest = vec![0u8; startup_len - 4];
    if stream.read_exact(&mut rest).await.is_err() {
        return;
    }

    // Send AuthenticationOk + ReadyForQuery('I')
    if write_frame(&mut stream, b'R', &0i32.to_be_bytes())
        .await
        .is_err()
    {
        return;
    }
    if write_frame(&mut stream, b'Z', b"I").await.is_err() {
        return;
    }

    let mut stmts: HashMap<String, String> = HashMap::new();
    let mut portals: HashMap<String, (String, Vec<Option<String>>)> = HashMap::new();
    let mut in_tx = false;

    loop {
        let mut hdr = [0u8; 5];
        if stream.read_exact(&mut hdr).await.is_err() {
            break;
        }
        let tag = hdr[0];
        let msg_len = i32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        if msg_len < 4 {
            break;
        }
        let mut payload = vec![0u8; msg_len - 4];
        if !payload.is_empty() && stream.read_exact(&mut payload).await.is_err() {
            break;
        }

        match tag {
            b'Q' => {
                let mut off = 0;
                let sql = read_cstr(&payload, &mut off);
                let upper = sql.to_ascii_uppercase();
                if upper.contains("BEGIN") {
                    in_tx = true;
                } else if upper.contains("COMMIT") || upper.contains("ROLLBACK") {
                    in_tx = false;
                }
                recorder
                    .simple_queries
                    .lock()
                    .expect("lock")
                    .push(sql.clone());
                let _ = write_frame(&mut stream, b'C', b"OK\0").await;
                let tx_flag = if in_tx { b"T" } else { b"I" };
                let _ = write_frame(&mut stream, b'Z', tx_flag).await;
            }
            b'P' => {
                let mut off = 0;
                let name = read_cstr(&payload, &mut off);
                let query = read_cstr(&payload, &mut off);
                stmts.insert(name, query);
                let _ = write_frame(&mut stream, b'1', &[]).await;
            }
            b'D' => {
                let kind = payload[0];
                let mut off = 1;
                let name = read_cstr(&payload, &mut off);
                let query = if kind == b'S' {
                    stmts.get(&name).cloned().unwrap_or_default()
                } else {
                    portals
                        .get(&name)
                        .map(|(q, _)| q.clone())
                        .unwrap_or_default()
                };
                if kind == b'S' {
                    let nparams = count_pg_placeholders(&query);
                    let mut pdesc = Vec::with_capacity(2 + nparams * 4);
                    pdesc.extend_from_slice(&(nparams as i16).to_be_bytes());
                    for _ in 0..nparams {
                        pdesc.extend_from_slice(&25i32.to_be_bytes());
                    }
                    let _ = write_frame(&mut stream, b't', &pdesc).await;
                }
                let lower = query.to_ascii_lowercase();
                if lower.trim_start().starts_with("select") {
                    let cols: &[&str] = if lower.contains("information_schema.tables") {
                        &["table_schema", "table_name", "table_type"]
                    } else if lower.contains("information_schema.columns") {
                        &["column_name", "data_type", "is_nullable", "column_default"]
                    } else {
                        &["id", "name"]
                    };
                    let _ = write_frame(&mut stream, b'T', &encode_row_description(cols)).await;
                } else {
                    let _ = write_frame(&mut stream, b'n', &[]).await;
                }
            }
            b'B' => {
                let mut off = 0;
                let portal = read_cstr(&payload, &mut off);
                let stmt = read_cstr(&payload, &mut off);
                let nfmt = i16::from_be_bytes([payload[off], payload[off + 1]]) as usize;
                off += 2 + nfmt * 2;
                let nvals = i16::from_be_bytes([payload[off], payload[off + 1]]) as usize;
                off += 2;
                let mut bound = Vec::with_capacity(nvals);
                for _ in 0..nvals {
                    let vlen = i32::from_be_bytes([
                        payload[off],
                        payload[off + 1],
                        payload[off + 2],
                        payload[off + 3],
                    ]);
                    off += 4;
                    if vlen < 0 {
                        bound.push(None);
                    } else {
                        let end = off + vlen as usize;
                        let s = String::from_utf8_lossy(&payload[off..end]).into_owned();
                        bound.push(Some(s));
                        off = end;
                    }
                }
                let query = stmts.get(&stmt).cloned().unwrap_or_default();
                portals.insert(portal, (query, bound));
                let _ = write_frame(&mut stream, b'2', &[]).await;
            }
            b'E' => {
                let mut off = 0;
                let portal = read_cstr(&payload, &mut off);
                let (query, params) = portals.get(&portal).cloned().unwrap_or_default();
                recorder
                    .extended_queries
                    .lock()
                    .expect("lock")
                    .push((query.clone(), params));

                if query.contains("TRIGGER_SECRET_ERROR") {
                    let secret = recorder
                        .secret_to_echo_on_error
                        .lock()
                        .expect("lock")
                        .clone()
                        .unwrap_or_default();
                    let msg = format!("upstream postgres error leaking secret={secret}");
                    let _ = write_frame(&mut stream, b'E', &encode_error_response(&msg)).await;
                    continue;
                }

                let lower = query.to_ascii_lowercase();
                if lower.trim_start().starts_with("select") {
                    if lower.contains("information_schema.tables") {
                        let _ = write_frame(
                            &mut stream,
                            b'D',
                            &encode_data_row(&[Some("public"), Some("users"), Some("BASE TABLE")]),
                        )
                        .await;
                        let _ = write_frame(&mut stream, b'C', b"SELECT 1\0").await;
                    } else if lower.contains("information_schema.columns") {
                        let _ = write_frame(
                            &mut stream,
                            b'D',
                            &encode_data_row(&[Some("id"), Some("integer"), Some("NO"), None]),
                        )
                        .await;
                        let _ = write_frame(
                            &mut stream,
                            b'D',
                            &encode_data_row(&[Some("name"), Some("text"), Some("NO"), None]),
                        )
                        .await;
                        let _ = write_frame(&mut stream, b'C', b"SELECT 2\0").await;
                    } else {
                        let _ = write_frame(
                            &mut stream,
                            b'D',
                            &encode_data_row(&[Some("42"), Some("Ada")]),
                        )
                        .await;
                        let _ = write_frame(&mut stream, b'C', b"SELECT 1\0").await;
                    }
                } else if lower.trim_start().starts_with("insert") {
                    let _ = write_frame(&mut stream, b'C', b"INSERT 0 1\0").await;
                } else if lower.trim_start().starts_with("update") {
                    let _ = write_frame(&mut stream, b'C', b"UPDATE 1\0").await;
                } else if lower.trim_start().starts_with("delete") {
                    let _ = write_frame(&mut stream, b'C', b"DELETE 1\0").await;
                } else {
                    let _ = write_frame(&mut stream, b'C', b"CREATE TABLE\0").await;
                }
            }
            b'C' => {
                let _ = write_frame(&mut stream, b'3', &[]).await;
            }
            b'S' => {
                let tx_flag = if in_tx { b"T" } else { b"I" };
                let _ = write_frame(&mut stream, b'Z', tx_flag).await;
            }
            b'X' => break,
            _ => {}
        }
    }
}

async fn spawn_mock_postgres(secret_on_error: Option<&str>) -> (SocketAddr, Arc<PgMockRecorder>) {
    let recorder = Arc::new(PgMockRecorder::default());
    if let Some(s) = secret_on_error {
        *recorder.secret_to_echo_on_error.lock().expect("lock") = Some(s.to_owned());
    }
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind pg mock");
    let addr = listener.local_addr().expect("addr");
    let rec = Arc::clone(&recorder);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let r = Arc::clone(&rec);
            tokio::spawn(handle_pg_conn(stream, r));
        }
    });
    (addr, recorder)
}

// postgres-and-db-write-modes AC-1: Registry::install_with_options overrides declared SQLite/PostgreSQL db_modes and rejects unknown aliases
#[test]
fn test_install_with_options_db_modes_validation() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let root = workspace_root();
        let pg_manifest = root.join("components/postgres/manifest.toml");

        // Unknown alias rejected fail-closed
        let err = registry
            .install_with_options(
                &engine,
                postgres_wasm(),
                &pg_manifest,
                &InstallOptions {
                    db_modes: BTreeMap::from([("analytics".to_owned(), SqliteMode::ReadWrite)]),
                    ..InstallOptions::default()
                },
            )
            .await
            .expect_err("unknown db alias must fail");
        assert!(err.to_string().contains("unknown database alias"));

        // Valid alias override persists read_write on postgres
        let installed = registry
            .install_with_options(
                &engine,
                postgres_wasm(),
                &pg_manifest,
                &InstallOptions {
                    db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install postgres read_write");
        let saved_raw = fs::read_to_string(reg_dir.path().join(&installed.manifest_file))
            .expect("read installed manifest");
        let saved = ComponentManifest::parse_toml(&saved_raw).expect("parse manifest");
        assert_eq!(
            saved.permissions.postgres.databases[0].mode,
            PostgresMode::ReadWrite
        );
    });
}

// postgres-and-db-write-modes AC-2: Production manifests for postgres and sqlite default to read_only with zero WASI fs/network/process permissions and export 7 non-colliding tools each
#[test]
fn test_postgres_and_sqlite_manifests_and_fourteen_tools_coexist() {
    block_on(async {
        let root = workspace_root();
        let pg_raw = fs::read_to_string(root.join("components/postgres/manifest.toml"))
            .expect("read pg manifest");
        let pg_manifest = ComponentManifest::parse_toml(&pg_raw).expect("parse pg manifest");
        assert_eq!(pg_manifest.id, "postgres");
        assert!(pg_manifest.permissions.filesystem.read.is_empty());
        assert!(pg_manifest.permissions.filesystem.write.is_empty());
        assert!(pg_manifest.permissions.network.outbound.is_empty());
        assert!(!pg_manifest.permissions.state.enabled);
        assert!(!pg_manifest.permissions.process.execute);
        assert_eq!(pg_manifest.permissions.postgres.databases.len(), 1);
        assert_eq!(pg_manifest.permissions.postgres.databases[0].alias, "main");
        assert_eq!(
            pg_manifest.permissions.postgres.databases[0].config_key,
            "postgres_url"
        );
        assert_eq!(
            pg_manifest.permissions.postgres.databases[0].mode,
            PostgresMode::ReadOnly
        );

        let sq_raw = fs::read_to_string(root.join("components/sqlite/manifest.toml"))
            .expect("read sqlite manifest");
        let sq_manifest = ComponentManifest::parse_toml(&sq_raw).expect("parse sqlite manifest");
        assert_eq!(sq_manifest.id, "sqlite");
        assert!(sq_manifest.permissions.filesystem.read.is_empty());
        assert!(sq_manifest.permissions.filesystem.write.is_empty());
        assert!(sq_manifest.permissions.network.outbound.is_empty());
        assert!(!sq_manifest.permissions.state.enabled);
        assert!(!sq_manifest.permissions.process.execute);
        assert_eq!(
            sq_manifest.permissions.sqlite.databases[0].mode,
            SqliteMode::ReadOnly
        );

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let pg_locked = registry
            .install(
                &engine,
                postgres_wasm(),
                &root.join("components/postgres/manifest.toml"),
            )
            .await
            .expect("install postgres");
        let sq_locked = registry
            .install(
                &engine,
                sqlite_wasm(),
                &root.join("components/sqlite/manifest.toml"),
            )
            .await
            .expect("install sqlite");

        assert_eq!(pg_locked.tools.len(), 7);
        assert_eq!(sq_locked.tools.len(), 7);

        let all_names: BTreeSet<&str> = pg_locked
            .tools
            .iter()
            .chain(sq_locked.tools.iter())
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(
            all_names.len(),
            14,
            "sqlite and postgres tools must not collide"
        );

        for tool in pg_locked.tools.iter().chain(sq_locked.tools.iter()) {
            let schema_lower = tool.input_schema.to_ascii_lowercase();
            for forbidden in ["password", "postgres_url", "secret", "api_key"] {
                assert!(
                    !schema_lower.contains(forbidden),
                    "tool `{}` schema must not expose `{forbidden}`",
                    tool.name
                );
            }
        }
    });
}

// postgres-and-db-write-modes AC-3: Default read_only mode allows reads with native host read-only transactions and blocks all writes for both PostgreSQL and SQLite
#[test]
fn test_postgres_and_sqlite_default_read_only_enforcement() {
    block_on(async {
        let (pg_addr, pg_rec) = spawn_mock_postgres(None).await;
        let ws_dir = TempDir::new().expect("ws dir");

        // Pre-seed a SQLite database in workspace before opening read-only
        let db_path = ws_dir.path().join("data.db");
        {
            let seed_reg = TempDir::new().expect("seed reg");
            let reg = Registry::open(seed_reg.path()).expect("reg");
            let sink = Arc::new(BufferSink::new());
            let engine = Arc::new(
                RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                    .expect("engine"),
            );
            reg.install_with_options(
                &engine,
                sqlite_wasm(),
                &workspace_root().join("components/sqlite/manifest.toml"),
                &InstallOptions {
                    db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install seed sqlite");
            let approvals = Arc::new(ApprovalStore::new());
            let disp = Dispatcher::new(DispatcherConfig {
                registry: reg,
                engine,
                profile: None,
                workspace_dir: Some(ws_dir.path().to_path_buf()),
                workspace_config: None,
                host_config: HostConfigFile::default(),
                approval_store: Arc::clone(&approvals),
                guardrails: GuardrailConfig::default(),
                telemetry: sink,
            })
            .expect("seed disp");
            let err = disp
                .invoke(DispatchRequest {
                    request_id: Some("seed1".to_owned()),
                    tool_name: "execute".to_owned(),
                    arguments: json!({"sql": "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)"}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("HITL expected");
            let aid = match err {
                DispatcherError::Policy(PolicyError::ApprovalRequired(c)) => c.approval_id,
                other => panic!("unexpected: {other:?}"),
            };
            approvals.confirm(&aid).expect("confirm");
            disp.invoke(DispatchRequest {
                request_id: Some("seed2".to_owned()),
                tool_name: "execute".to_owned(),
                arguments: json!({"sql": "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)"}),
                dry_run: false,
                approval_id: Some(aid),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("create items");
            disp.invoke(DispatchRequest {
                request_id: Some("seed3".to_owned()),
                tool_name: "insert".to_owned(),
                arguments: json!({"table": "items", "values": {"id": 1, "name": "alpha"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("seed insert");
        }
        assert!(db_path.exists());

        // Install BOTH components with default production manifests (`mode = "read_only"`)
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let root = workspace_root();
        registry
            .install(
                &engine,
                postgres_wasm(),
                &root.join("components/postgres/manifest.toml"),
            )
            .await
            .expect("install pg ro");
        registry
            .install(
                &engine,
                sqlite_wasm(),
                &root.join("components/sqlite/manifest.toml"),
            )
            .await
            .expect("install sqlite ro");

        let mut components = BTreeMap::new();
        components.insert(
            "postgres".to_owned(),
            HashMap::from([(
                "postgres_url".to_owned(),
                format!("postgres://tester:pgpass@{pg_addr}/appdb?sslmode=disable").into(),
            )]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: Some(ws_dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile {
                components,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("ro dispatcher");

        // 1. PostgreSQL read-only tools succeed and issue BEGIN TRANSACTION READ ONLY + SET LOCAL statement_timeout
        let pg_tables = disp
            .invoke(DispatchRequest {
                request_id: Some("pg-t".to_owned()),
                tool_name: "pg_tables".to_owned(),
                arguments: json!({}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_tables");
        assert_eq!(
            pg_tables.structured_content.expect("sc")["tables"][0]["name"],
            "users"
        );

        let pg_desc = disp
            .invoke(DispatchRequest {
                request_id: Some("pg-d".to_owned()),
                tool_name: "pg_describe_table".to_owned(),
                arguments: json!({"table": "users"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_describe_table");
        assert_eq!(
            pg_desc.structured_content.expect("sc")["columns"]
                .as_array()
                .expect("cols")
                .len(),
            2
        );

        let pg_q = disp
            .invoke(DispatchRequest {
                request_id: Some("pg-q".to_owned()),
                tool_name: "pg_query".to_owned(),
                arguments: json!({"sql": "SELECT id, name FROM users WHERE id = $1", "params": [42]}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_query");
        assert_eq!(
            pg_q.structured_content.expect("sc")["rows"][0]["name"],
            "Ada"
        );

        {
            let simple = pg_rec.simple_queries.lock().expect("lock");
            assert!(
                simple
                    .iter()
                    .any(|q| q.to_ascii_uppercase().contains("READ ONLY")),
                "expected BEGIN TRANSACTION READ ONLY, got: {simple:?}"
            );
            assert!(
                simple
                    .iter()
                    .any(|q| q.to_ascii_lowercase().contains("statement_timeout")),
                "expected SET LOCAL statement_timeout, got: {simple:?}"
            );
        }

        // 2. PostgreSQL write attempt denied at host layer when mode = read_only
        let pg_write_err = disp
            .invoke(DispatchRequest {
                request_id: Some("pg-w".to_owned()),
                tool_name: "pg_insert".to_owned(),
                arguments: json!({"table": "users", "values": {"name": "Blocked"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("pg_insert must fail in read_only mode");
        assert!(
            pg_write_err.to_string().contains("read_only"),
            "unexpected error: {pg_write_err}"
        );

        // 3. SQLite read-only tools succeed (including describe_table) and insert is denied in read_only mode
        let sq_desc = disp
            .invoke(DispatchRequest {
                request_id: Some("sq-d".to_owned()),
                tool_name: "describe_table".to_owned(),
                arguments: json!({"table": "items"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("sqlite describe_table");
        assert_eq!(
            sq_desc.structured_content.expect("sc")["columns"]
                .as_array()
                .expect("cols")
                .len(),
            2
        );

        let sq_write_err = disp
            .invoke(DispatchRequest {
                request_id: Some("sq-w".to_owned()),
                tool_name: "insert".to_owned(),
                arguments: json!({"table": "items", "values": {"id": 2, "name": "blocked"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("sqlite insert must fail in read_only mode");
        assert!(
            sq_write_err.to_string().contains("read_only"),
            "unexpected error: {sq_write_err}"
        );
    });
}

// postgres-and-db-write-modes AC-4: Opt-in read_write enables parameterized insert/update under mutating profile, enforces HITL on delete/execute, and rejects invalid identifiers or empty filters
#[test]
fn test_postgres_and_sqlite_opt_in_read_write_profiles_hitl_and_validation() {
    block_on(async {
        let (pg_addr, pg_rec) = spawn_mock_postgres(None).await;
        let ws_dir = TempDir::new().expect("ws dir");
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );

        let root = workspace_root();
        let rw_opts = InstallOptions {
            db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
            ..InstallOptions::default()
        };
        registry
            .install_with_options(
                &engine,
                postgres_wasm(),
                &root.join("components/postgres/manifest.toml"),
                &rw_opts,
            )
            .await
            .expect("install pg rw");
        registry
            .install_with_options(
                &engine,
                sqlite_wasm(),
                &root.join("components/sqlite/manifest.toml"),
                &rw_opts,
            )
            .await
            .expect("install sqlite rw");

        let mut components = BTreeMap::new();
        components.insert(
            "postgres".to_owned(),
            HashMap::from([(
                "postgres_url".to_owned(),
                format!("postgres://tester:pgpass@{pg_addr}/appdb?sslmode=disable").into(),
            )]),
        );

        // 1. Create SQLite table via HITL-confirmed execute
        let approvals = Arc::new(ApprovalStore::new());
        let admin_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: None,
            workspace_dir: Some(ws_dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile {
                components: components.clone(),
                ..HostConfigFile::default()
            },
            approval_store: Arc::clone(&approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("admin disp");

        let create_sql = "CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL)";
        let err = admin_disp
            .invoke(DispatchRequest {
                request_id: Some("a0".to_owned()),
                tool_name: "execute".to_owned(),
                arguments: json!({"sql": create_sql}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("HITL required");
        let aid = match err {
            DispatcherError::Policy(PolicyError::ApprovalRequired(c)) => c.approval_id,
            other => panic!("unexpected: {other:?}"),
        };
        approvals.confirm(&aid).expect("confirm");
        admin_disp
            .invoke(DispatchRequest {
                request_id: Some("a1".to_owned()),
                tool_name: "execute".to_owned(),
                arguments: json!({"sql": create_sql}),
                dry_run: false,
                approval_id: Some(aid),
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("create tasks");

        // 2. Mutating Agent Profile allows insert/update (NO HITL) and blocks delete/execute!
        let writer_profile = ProfileBundle::parse_toml(
            r#"
[profile.db_writer]
description = "Parameterized INSERT/UPDATE only; destructive DELETE/DDL blocked"
max_access_level = "mutating"
"#,
        )
        .expect("profile")
        .get("db_writer");

        let writer_disp = Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: writer_profile,
            workspace_dir: Some(ws_dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile {
                components: components.clone(),
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("writer disp");

        // SQLite insert + update + verify via query
        let sq_ins = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w1".to_owned()),
                tool_name: "insert".to_owned(),
                arguments: json!({"table": "tasks", "values": {"id": 10, "title": "ship pg", "status": "open"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("sqlite insert");
        assert_eq!(sq_ins.structured_content.expect("sc")["rows_affected"], 1);

        let sq_upd = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w2".to_owned()),
                tool_name: "update".to_owned(),
                arguments: json!({"table": "tasks", "set": {"status": "done"}, "where_equals": {"id": 10}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("sqlite update");
        assert_eq!(sq_upd.structured_content.expect("sc")["rows_affected"], 1);

        let sq_check = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w3".to_owned()),
                tool_name: "query".to_owned(),
                arguments: json!({"sql": "SELECT status FROM tasks WHERE id = ?1", "params": [10]}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("sqlite query");
        assert_eq!(
            sq_check.structured_content.expect("sc")["rows"][0]["status"],
            "done"
        );

        // PostgreSQL dry_run + live insert & update
        let pg_dry = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w4".to_owned()),
                tool_name: "pg_insert".to_owned(),
                arguments: json!({"table": "users", "values": {"name": "Grace"}}),
                dry_run: true,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_insert dry_run");
        assert_eq!(pg_dry.structured_content.expect("sc")["dry_run"], true);
        assert!(pg_rec.extended_queries.lock().expect("lock").is_empty());

        let pg_ins = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w5".to_owned()),
                tool_name: "pg_insert".to_owned(),
                arguments: json!({"table": "users", "values": {"name": "Grace"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_insert");
        assert_eq!(pg_ins.structured_content.expect("sc")["rows_affected"], 1);

        let pg_upd = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("w6".to_owned()),
                tool_name: "pg_update".to_owned(),
                arguments: json!({"table": "users", "set": {"role": "staff"}, "where_equals": {"id": 42}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect("pg_update");
        assert_eq!(pg_upd.structured_content.expect("sc")["rows_affected"], 1);

        // Writer profile blocks destructive delete & pg_delete
        for blocked in ["delete", "pg_delete", "execute", "pg_execute"] {
            let denied = writer_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("deny-{blocked}")),
                    tool_name: blocked.to_owned(),
                    arguments: json!({"table": "users", "where_equals": {"id": 1}}),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("mutating profile must block destructive tool");
            assert_eq!(denied.category(), "PermissionError");
        }

        // 3. Invalid identifiers & empty where_equals rejected deterministically
        let bad_ident = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("val1".to_owned()),
                tool_name: "pg_insert".to_owned(),
                arguments: json!({"table": "users; DROP TABLE users", "values": {"name": "x"}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("SQL injection identifier must be rejected");
        assert_eq!(bad_ident.to_structured_json()["code"], "INVALID_IDENTIFIER");

        let empty_filter = writer_disp
            .invoke(DispatchRequest {
                request_id: Some("val2".to_owned()),
                tool_name: "update".to_owned(),
                arguments: json!({"table": "tasks", "set": {"status": "wip"}, "where_equals": {}}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("empty where_equals must be rejected");
        assert_eq!(empty_filter.to_structured_json()["code"], "EMPTY_FILTER");

        // 4. Destructive delete & pg_delete require HITL approval, then succeed once confirmed
        for (tool, args) in [
            (
                "delete",
                json!({"table": "tasks", "where_equals": {"id": 10}}),
            ),
            (
                "pg_delete",
                json!({"table": "users", "where_equals": {"id": 42}}),
            ),
        ] {
            let err = admin_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("hitl-{tool}-1")),
                    tool_name: tool.to_owned(),
                    arguments: args.clone(),
                    dry_run: false,
                    approval_id: None,
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect_err("destructive delete must require HITL");
            let aid = match err {
                DispatcherError::Policy(PolicyError::ApprovalRequired(c)) => c.approval_id,
                other => panic!("expected ApprovalRequired for {tool}, got {other:?}"),
            };
            approvals.confirm(&aid).expect("confirm");
            let deleted = admin_disp
                .invoke(DispatchRequest {
                    request_id: Some(format!("hitl-{tool}-2")),
                    tool_name: tool.to_owned(),
                    arguments: args,
                    dry_run: false,
                    approval_id: Some(aid),
                    trace_id: None,
                    parent_span_id: None,
                    session_id: None,
                })
                .await
                .expect("confirmed delete succeeds");
            assert_eq!(deleted.structured_content.expect("sc")["rows_affected"], 1);
        }
    });
}

// postgres-and-db-write-modes AC-5: PostgreSQL connection URI and embedded password are scrubbed from both returned errors and telemetry events
#[test]
fn test_postgres_uri_and_password_redaction() {
    block_on(async {
        let secret_pw = "pg-ultra-secret-pass-9182";
        let (pg_addr, _pg_rec) = spawn_mock_postgres(Some(secret_pw)).await;
        let uri = format!("postgres://appuser:{secret_pw}@{pg_addr}/prod?sslmode=disable");

        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        registry
            .install(
                &engine,
                postgres_wasm(),
                &workspace_root().join("components/postgres/manifest.toml"),
            )
            .await
            .expect("install pg");

        let mut components = BTreeMap::new();
        components.insert(
            "postgres".to_owned(),
            HashMap::from([("postgres_url".to_owned(), uri.clone().into())]),
        );

        let disp = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                components,
                ..HostConfigFile::default()
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("disp");

        let err = disp
            .invoke(DispatchRequest {
                request_id: Some("pg-sec".to_owned()),
                tool_name: "pg_query".to_owned(),
                arguments: json!({"sql": "SELECT 1 -- TRIGGER_SECRET_ERROR"}),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .expect_err("error expected");

        let msg = err.to_string();
        assert!(
            !msg.contains(secret_pw),
            "postgres password leaked into error: {msg}"
        );
        assert!(!msg.contains(&uri), "postgres URI leaked into error: {msg}");

        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("serialize");
            assert!(
                !line.contains(secret_pw),
                "postgres password leaked into telemetry: {line}"
            );
            assert!(
                !line.contains(&uri),
                "postgres URI leaked into telemetry: {line}"
            );
        }
    });
}

// postgres-and-db-write-modes AC-6: Root Cargo.toml excludes components/postgres and READMEs document Local/Cloud config, --db-mode, and all 7 tools
#[test]
fn test_postgres_and_sqlite_readmes_and_workspace_exclusion() {
    let root = workspace_root();
    let root_toml = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    assert!(root_toml.contains("\"components/postgres\""));

    let pg_readme =
        fs::read_to_string(root.join("components/postgres/README.md")).expect("pg readme");
    for needle in [
        "pg_tables",
        "pg_describe_table",
        "pg_query",
        "pg_insert",
        "pg_update",
        "pg_delete",
        "pg_execute",
        "--db-mode main=read_write",
        "sslmode=require",
        "postgres_url",
    ] {
        assert!(
            pg_readme.contains(needle),
            "postgres README missing `{needle}`"
        );
    }

    let sq_readme =
        fs::read_to_string(root.join("components/sqlite/README.md")).expect("sqlite readme");
    for needle in [
        "tables",
        "describe_table",
        "query",
        "insert",
        "update",
        "delete",
        "execute",
        "--db-mode main=read_write",
    ] {
        assert!(
            sq_readme.contains(needle),
            "sqlite README missing `{needle}`"
        );
    }

    let catalog = fs::read_to_string(root.join("components/README.md")).expect("catalog readme");
    assert!(catalog.contains("postgres/README.md"));
    assert!(catalog.contains("--db-mode"));
}
