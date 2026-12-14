use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_mcp::McpServer;
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle};
use wasmcp_runtime::{InstallOptions, Registry, RuntimeEngine, SqliteMode};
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
        "failed to build {name}:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join(format!("wasm32-wasip2/debug/{binary_name}.wasm"))
}

fn filesystem_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("filesystem", "wasmcp_filesystem"))
        .as_path()
}

fn git_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("git", "wasmcp_git"))
        .as_path()
}

fn sqlite_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build_component("sqlite", "wasmcp_sqlite"))
        .as_path()
}

fn install_all_builtins(registry: &Registry, engine: &RuntimeEngine) {
    let root = workspace_root();
    block_on(registry.install(
        engine,
        filesystem_wasm(),
        &root.join("components/filesystem/manifest.toml"),
    ))
    .expect("install filesystem");
    block_on(registry.install(
        engine,
        git_wasm(),
        &root.join("components/git/manifest.toml"),
    ))
    .expect("install git");
    block_on(registry.install_with_options(
        engine,
        sqlite_wasm(),
        &root.join("components/sqlite/manifest.toml"),
        &InstallOptions {
            db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
            ..InstallOptions::default()
        },
    ))
    .expect("install sqlite");
}

fn init_sample_git_repo(dir: &Path) {
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.com")
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init", "-b", "main"]);
    fs::write(dir.join("README.txt"), "line1\nline2\n").expect("write README");
    run_git(&["add", "README.txt"]);
    run_git(&["commit", "-m", "initial commit"]);

    fs::write(dir.join("app.txt"), "v1\n").expect("write app");
    run_git(&["add", "app.txt"]);
    run_git(&["commit", "-m", "second commit"]);

    // Working-tree modifications: modify README.txt and add an untracked file.
    fs::write(dir.join("README.txt"), "line1\nline2-edited\n").expect("edit README");
    fs::write(dir.join("untracked.txt"), "brand new\n").expect("write untracked");
}

async fn mcp_exchange(server: Arc<McpServer>, requests: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = requests
        .iter()
        .map(|v| serde_json::to_string(v).expect("serialize request"))
        .collect();
    let input = format!("{}\n", lines.join("\n"));
    let reader = BufReader::new(std::io::Cursor::new(input.into_bytes()));
    let (client_out, server_out) = tokio::io::duplex(256 * 1024);

    let srv = tokio::spawn(async move {
        server.serve(reader, server_out).await.expect("serve ok");
    });

    let mut out_lines = BufReader::new(client_out).lines();
    let mut responses = Vec::new();
    while let Some(line) = out_lines.next_line().await.expect("read response") {
        responses.push(serde_json::from_str(&line).expect("valid json-rpc"));
    }
    srv.await.expect("server joined");
    responses
}

// mvp-sdk-and-builtin-tools AC-4: built-in filesystem.wasm supports read_file, list_directory, write_file (incl. dry_run) within $WORKSPACE
// dry-run-hitl-waiver AC-4: the write_file dry-run preview still works without approval under host enforcement
#[test]
fn test_builtin_filesystem_component() {
    let reg_dir = TempDir::new().expect("reg dir");
    let ws_dir = TempDir::new().expect("ws dir");
    fs::write(ws_dir.path().join("hello.txt"), "hello wasmcp").expect("write seed");

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );

    let root = workspace_root();
    block_on(registry.install(
        &engine,
        filesystem_wasm(),
        &root.join("components/filesystem/manifest.toml"),
    ))
    .expect("install filesystem");

    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        workspace_config: None,
        host_config: HostConfigFile::default(),
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: sink,
    })
    .expect("dispatcher");

    // 1. list_directory
    let list_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "list_directory".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("list_directory");
    let list_val: Value = serde_json::from_str(&list_out.text).expect("json");
    assert_eq!(list_val["entries"][0]["name"], "hello.txt");

    // 2. read_file
    let read_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "read_file".to_owned(),
        arguments: json!({"path": "hello.txt"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("read_file");
    let read_val: Value = serde_json::from_str(&read_out.text).expect("json");
    assert_eq!(read_val["content"], "hello wasmcp");

    // 3. write_file dry_run preview must not modify disk
    let dry_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "write_file".to_owned(),
        arguments: json!({"path": "sub/created.txt", "content": "preview-only"}),
        dry_run: true,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("write_file dry_run");
    let dry_val: Value = serde_json::from_str(&dry_out.text).expect("json");
    assert_eq!(dry_val["dry_run"], true);
    assert_eq!(dry_val["written"], false);
    assert!(!ws_dir.path().join("sub/created.txt").exists());

    // 4. write_file real write creates file inside workspace
    let write_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "write_file".to_owned(),
        arguments: json!({"path": "sub/created.txt", "content": "real-content"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("write_file");
    let write_val: Value = serde_json::from_str(&write_out.text).expect("json");
    assert_eq!(write_val["written"], true);
    assert_eq!(
        fs::read_to_string(ws_dir.path().join("sub/created.txt")).expect("read written"),
        "real-content"
    );

    // 5. Path traversal rejected
    let trav = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "read_file".to_owned(),
        arguments: json!({"path": "../etc/passwd"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("path traversal must fail");
    assert_eq!(trav.category(), "InvocationError");
}

// mvp-sdk-and-builtin-tools AC-5: built-in git.wasm executes git_status, git_log, and git_diff read-only against a real repo
#[test]
fn test_builtin_git_component() {
    let reg_dir = TempDir::new().expect("reg dir");
    let repo_dir = TempDir::new().expect("repo dir");
    init_sample_git_repo(repo_dir.path());

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );
    let root = workspace_root();
    block_on(registry.install(
        &engine,
        git_wasm(),
        &root.join("components/git/manifest.toml"),
    ))
    .expect("install git");

    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: Some(repo_dir.path().to_path_buf()),
        workspace_config: None,
        host_config: HostConfigFile::default(),
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: sink,
    })
    .expect("dispatcher");

    // 1. git_status
    let status_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "git_status".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("git_status");
    let status: Value = serde_json::from_str(&status_out.text).expect("json");
    assert_eq!(status["branch"], "main");
    assert_eq!(status["dirty"], true);
    let changed = status["changed_files"].as_array().expect("changed_files");
    assert!(
        changed
            .iter()
            .any(|f| f["path"] == "README.txt" && f["status"] == "modified")
    );
    assert!(
        changed
            .iter()
            .any(|f| f["path"] == "untracked.txt" && f["status"] == "untracked")
    );

    // 2. git_log
    let log_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "git_log".to_owned(),
        arguments: json!({"limit": 5}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("git_log");
    let log: Value = serde_json::from_str(&log_out.text).expect("json");
    let commits = log["commits"].as_array().expect("commits");
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0]["summary"], "second commit");
    assert_eq!(commits[1]["summary"], "initial commit");

    // 3. git_diff
    let diff_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "git_diff".to_owned(),
        arguments: json!({"file": "README.txt"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("git_diff");
    let diff: Value = serde_json::from_str(&diff_out.text).expect("json");
    let files = diff["files"].as_array().expect("files");
    assert_eq!(files.len(), 1);
    let text = files[0]["diff"].as_str().expect("diff text");
    assert!(text.contains("-line2"));
    assert!(text.contains("+line2-edited"));
}

// mvp-sdk-and-builtin-tools AC-6: built-in sqlite.wasm runs tables, read-only query, and HITL/dry-run execute via host wasmcp:sqlite
// dry-run-hitl-waiver AC-4: the destructive execute dry-run preview still works without approval under host enforcement
#[test]
fn test_builtin_sqlite_component() {
    let reg_dir = TempDir::new().expect("reg dir");
    let ws_dir = TempDir::new().expect("ws dir");

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );
    let root = workspace_root();
    block_on(registry.install_with_options(
        &engine,
        sqlite_wasm(),
        &root.join("components/sqlite/manifest.toml"),
        &InstallOptions {
            db_modes: BTreeMap::from([("main".to_owned(), SqliteMode::ReadWrite)]),
            ..InstallOptions::default()
        },
    ))
    .expect("install sqlite");

    let approvals = Arc::new(ApprovalStore::new());
    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: Some(ws_dir.path().to_path_buf()),
        workspace_config: None,
        host_config: HostConfigFile::default(),
        approval_store: Arc::clone(&approvals),
        guardrails: GuardrailConfig::default(),
        telemetry: sink,
    })
    .expect("dispatcher");

    // 1. execute dry_run preview succeeds without approval or DB mutation
    let dry = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "execute".to_owned(),
        arguments: json!({"sql": "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)"}),
        dry_run: true,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("execute dry_run");
    let dry_val: Value = serde_json::from_str(&dry.text).expect("json");
    assert_eq!(dry_val["dry_run"], true);
    assert!(!ws_dir.path().join("data.db").exists());

    // 2. execute without approval triggers ApprovalRequiredError, then succeeds once confirmed out-of-band
    let create_args = json!({"sql": "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)"});
    let err = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "execute".to_owned(),
        arguments: create_args.clone(),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("destructive execute must require approval");
    let approval_id = match err {
        wasmcp_dispatcher::DispatcherError::Policy(PolicyError::ApprovalRequired(ch)) => {
            ch.approval_id
        }
        other => panic!("expected ApprovalRequired, got {other:?}"),
    };
    approvals
        .confirm(&approval_id)
        .expect("out-of-band confirm");

    block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "execute".to_owned(),
        arguments: create_args,
        dry_run: false,
        approval_id: Some(approval_id),
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("confirmed CREATE TABLE succeeds");

    // Insert a row via confirmed execute
    let insert_args = json!({"sql": "INSERT INTO users (name) VALUES (?1)", "params": ["alice"]});
    let err2 = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "execute".to_owned(),
        arguments: insert_args.clone(),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("require approval for insert");
    let approval_id2 = match err2 {
        wasmcp_dispatcher::DispatcherError::Policy(PolicyError::ApprovalRequired(ch)) => {
            ch.approval_id
        }
        other => panic!("expected ApprovalRequired, got {other:?}"),
    };
    approvals.confirm(&approval_id2).expect("confirm insert");
    let ins_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "execute".to_owned(),
        arguments: insert_args,
        dry_run: false,
        approval_id: Some(approval_id2),
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("confirmed insert succeeds");
    assert!(ins_out.text.contains(r#""rows_affected":1"#));

    // 3. tables lists `users`
    let tables_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "tables".to_owned(),
        arguments: json!({}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("tables");
    let tables_val: Value = serde_json::from_str(&tables_out.text).expect("json");
    assert_eq!(tables_val["tables"][0]["name"], "users");

    // 4. query reads row and rejects write bypass
    let q_out = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "query".to_owned(),
        arguments: json!({"sql": "SELECT name FROM users WHERE name = ?1", "params": ["alice"]}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect("query");
    let q_val: Value = serde_json::from_str(&q_out.text).expect("json");
    assert_eq!(q_val["rows"][0]["name"], "alice");

    let write_via_query = block_on(dispatcher.invoke(DispatchRequest {
        request_id: None,
        tool_name: "query".to_owned(),
        arguments: json!({"sql": "DELETE FROM users"}),
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }))
    .expect_err("write via read-only query must fail");
    assert_eq!(write_via_query.category(), "InvocationError");
}

// mvp-sdk-and-builtin-tools AC-7: full MCP STDIO E2E across filesystem, git, and sqlite under analyzer vs fixer profiles + HITL
#[test]
fn test_mcp_e2e_all_builtin_components_with_profiles_and_hitl() {
    let reg_dir = TempDir::new().expect("reg dir");
    let ws_dir = TempDir::new().expect("ws dir");
    init_sample_git_repo(ws_dir.path());

    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let sink = Arc::new(BufferSink::new());
    let engine = Arc::new(
        RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
            .expect("engine"),
    );
    install_all_builtins(&registry, &engine);

    let profiles = ProfileBundle::parse_toml(
        r#"
[profile.analyzer]
description = "Read-only diagnostic agent"
max_access_level = "read_only"
enabled_tools = ["read_file", "list_directory", "git_status", "git_log", "git_diff", "tables", "query"]

[profile.fixer]
description = "Controlled remediation agent"
max_access_level = "destructive"
disabled_tools = []
require_approval_for = ["destructive"]
default_dry_run = false
"#,
    )
    .expect("parse team profiles");

    // 1. Analyzer MCP session: sees only 7 read-only tools; write_file & execute blocked with PermissionError.
    let analyzer_dispatcher = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry: registry.clone(),
            engine: Arc::clone(&engine),
            profile: profiles.get("analyzer"),
            workspace_dir: Some(ws_dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>,
        })
        .expect("analyzer dispatcher"),
    );
    let analyzer_server = Arc::new(McpServer::new(analyzer_dispatcher));

    let analyzer_resps = block_on(mcp_exchange(
        analyzer_server,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "git_status", "arguments": {}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "write_file", "arguments": {"path": "x.txt", "content": "nope"}}}),
        ],
    ));
    let r2 = analyzer_resps.iter().find(|r| r["id"] == 2).expect("r2");
    let r3 = analyzer_resps.iter().find(|r| r["id"] == 3).expect("r3");
    let r4 = analyzer_resps.iter().find(|r| r["id"] == 4).expect("r4");
    let listed = r2["result"]["tools"].as_array().expect("tools");
    assert_eq!(listed.len(), 7);
    assert!(
        listed
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    assert_eq!(r3["result"]["isError"], false);
    assert_eq!(r3["result"]["structuredContent"]["branch"], "main");
    assert_eq!(r4["result"]["isError"], true);
    assert!(
        r4["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("PermissionError")
    );

    // 2. Fixer MCP session: can write_file, gets HITL challenge on sqlite execute, confirms out-of-band, then executes & queries.
    let fixer_approvals = Arc::new(ApprovalStore::new());
    let fixer_dispatcher = Arc::new(
        Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: profiles.get("fixer"),
            workspace_dir: Some(ws_dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::clone(&fixer_approvals),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("fixer dispatcher"),
    );
    let fixer_server = Arc::new(McpServer::new(fixer_dispatcher));

    let phase1 = block_on(mcp_exchange(
        Arc::clone(&fixer_server),
        &[
            json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "write_file", "arguments": {"path": "fixed.txt", "content": "patched"}}}),
            json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "execute", "arguments": {"sql": "CREATE TABLE audit (msg TEXT)"}}}),
        ],
    ));
    let r10 = phase1.iter().find(|r| r["id"] == 10).expect("r10");
    let r11 = phase1.iter().find(|r| r["id"] == 11).expect("r11");
    assert_eq!(r10["result"]["isError"], false);
    assert_eq!(r10["result"]["structuredContent"]["written"], true);
    assert_eq!(r11["result"]["isError"], true);

    let err_json: Value = serde_json::from_str(
        r11["result"]["content"][0]["text"]
            .as_str()
            .expect("error text"),
    )
    .expect("json");
    assert_eq!(err_json["error_category"], "ApprovalRequiredError");
    let token = err_json["approval"]["approval_id"]
        .as_str()
        .expect("approval_id")
        .to_owned();

    // Out-of-band host confirmation followed by MCP re-execution with `_meta.approval_id`.
    fixer_approvals.confirm(&token).expect("confirm token");

    let phase2 = block_on(mcp_exchange(
        Arc::clone(&fixer_server),
        &[json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "execute",
                "arguments": {"sql": "CREATE TABLE audit (msg TEXT)"},
                "_meta": {"approval_id": token}
            }
        })],
    ));
    let r12 = phase2.iter().find(|r| r["id"] == 12).expect("r12");
    assert_eq!(r12["result"]["isError"], false);

    let phase3 = block_on(mcp_exchange(
        fixer_server,
        &[json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {"name": "tables", "arguments": {}}
        })],
    ));
    let r13 = phase3.iter().find(|r| r["id"] == 13).expect("r13");
    assert_eq!(r13["result"]["isError"], false);
    assert_eq!(
        r13["result"]["structuredContent"]["tables"][0]["name"],
        "audit"
    );
}
