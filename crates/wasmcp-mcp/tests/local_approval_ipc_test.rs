//! Local out-of-band approval channel (ADR 0008, ADR 0009): `docs/archive/prd/local-approval-ipc.md`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use wasmcp_mcp::approval_ipc::client::{self, ReplyError};
use wasmcp_mcp::approval_ipc::{
    ApprovalIpcServer, IpcErrorCode, IpcRequest, MAX_REQUEST_LINE_BYTES, RunDir, cleanup_stale,
    handle_line, peer_allowed, prepare_run_dir, prepare_run_dir_for, socket_path,
};
use wasmcp_policy::{ApprovalDecision, ApprovalState, ApprovalStore};
use wasmcp_telemetry::{BufferSink, EventType, TelemetrySink};

fn registry() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
    dir
}

fn issue(store: &ApprovalStore, tool: &str) -> String {
    store
        .issue(
            tool,
            &json!({"path": "/tmp/x"}),
            Some("dev"),
            Duration::from_secs(60),
            "destructive",
        )
        .expect("issue")
        .approval_id
}

fn spawn_server(run: &RunDir, pid: u32, store: &Arc<ApprovalStore>) -> tokio::task::JoinHandle<()> {
    let server = ApprovalIpcServer::bind_in(run, pid, Arc::clone(store), None).expect("bind");
    tokio::spawn(async move {
        let _ = server.serve().await;
    })
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").mode() & 0o777
}

// local-approval-ipc AC-1: run/ is created 0700 and the socket is bound with mode 0600
#[tokio::test]
async fn test_run_dir_and_socket_permissions() {
    let reg = registry();
    let server =
        ApprovalIpcServer::bind(reg.path(), Arc::new(ApprovalStore::new()), None).expect("bind");
    let run = reg.path().join("run");
    assert_eq!(mode(&run), 0o700);
    let meta = fs::symlink_metadata(server.path()).expect("socket metadata");
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert_eq!(
        server.path(),
        run.join(format!("approvals-{}.sock", std::process::id()))
    );
}

// local-approval-ipc AC-1: an owned but looser run/ is tightened to 0700
#[test]
fn test_loose_run_dir_is_tightened() {
    let reg = registry();
    let run = reg.path().join("run");
    fs::create_dir(&run).expect("mkdir");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).expect("chmod");
    prepare_run_dir(reg.path()).expect("prepare");
    assert_eq!(mode(&run), 0o700);
}

// local-approval-ipc AC-1: a symlinked, non-directory or foreign-owned run/ is refused
#[test]
fn test_unsafe_run_dir_is_refused() {
    let reg = registry();
    let target = TempDir::new().expect("target");
    std::os::unix::fs::symlink(target.path(), reg.path().join("run")).expect("symlink");
    let err = prepare_run_dir(reg.path()).expect_err("symlink refused");
    assert!(err.contains("symlink"), "{err}");

    let reg = registry();
    fs::write(reg.path().join("run"), b"not a dir").expect("file");
    let err = prepare_run_dir(reg.path()).expect_err("file refused");
    assert!(err.contains("not a directory"), "{err}");

    let reg = registry();
    let own_uid = fs::metadata(reg.path()).expect("meta").uid();
    let err = prepare_run_dir_for(reg.path(), own_uid.wrapping_add(1)).expect_err("foreign");
    assert!(err.contains("owned by uid"), "{err}");
}

// local-approval-ipc AC-1: an unsafe run/ creates no endpoint and reports a WARN event
#[test]
fn test_unavailable_channel_is_reported() {
    let sink = Arc::new(BufferSink::new());
    let telemetry: Arc<dyn TelemetrySink> = Arc::clone(&sink) as Arc<dyn TelemetrySink>;
    wasmcp_mcp::approval_ipc::report_unavailable(&telemetry, "`run` is a symlink");
    let events = sink.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, EventType::SecurityApprovalChannel);
    assert!(
        events[0]
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("Admin API")
    );
}

// local-approval-ipc AC-2: only the registry owner's UID is allowed
#[test]
fn test_peer_uid_check() {
    assert!(peer_allowed(501, 501));
    assert!(!peer_allowed(502, 501));
    assert!(!peer_allowed(0, 501));
}

// local-approval-ipc AC-2: a peer that is not the registry owner gets no response and changes nothing
#[tokio::test]
async fn test_foreign_peer_gets_no_response() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let own_uid = run.owner_uid;
    // Pretend the registry belongs to someone else: this process is then the foreign peer.
    let foreign = RunDir {
        path: run.path.clone(),
        owner_uid: own_uid.wrapping_add(1),
    };
    let store = Arc::new(ApprovalStore::new());
    let id = issue(&store, "wipe");
    let sink = Arc::new(BufferSink::new());
    let server = ApprovalIpcServer::bind_in(
        &foreign,
        4242,
        Arc::clone(&store),
        Some(Arc::clone(&sink) as Arc<dyn TelemetrySink>),
    )
    .expect("bind");
    let path = server.path().to_path_buf();
    let task = tokio::spawn(async move {
        let _ = server.serve().await;
    });

    let mut stream = UnixStream::connect(&path).await.expect("connect");
    let line = format!("{{\"op\":\"confirm\",\"approval_id\":\"{id}\"}}\n");
    let _ = stream.write_all(line.as_bytes()).await;
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut out))
        .await
        .expect("closed promptly");
    assert!(out.is_empty(), "foreign peer got a response");
    assert_eq!(store.list().expect("list")[0].state, ApprovalState::Pending);
    assert!(
        sink.events()
            .iter()
            .any(|e| e.event_type == EventType::SecurityApprovalChannel)
    );
    task.abort();
}

// local-approval-ipc AC-3: list, confirm and reject over the socket change the store and emit the store's events
#[tokio::test]
async fn test_round_trip_list_confirm_reject() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let sink = Arc::new(BufferSink::new());
    let store = Arc::new(ApprovalStore::with_telemetry(
        Arc::clone(&sink) as Arc<dyn TelemetrySink>
    ));
    let a = issue(&store, "wipe");
    let b = issue(&store, "drop_table");
    let task = spawn_server(&run, 7001, &store);

    let scan = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect("scan");
    assert_eq!(scan.replies.len(), 1);
    let reply = &scan.replies[0];
    assert_eq!(reply.pid, 7001);
    let resp = reply.result.as_ref().expect("reply");
    assert!(resp.ok);
    let pending = resp.pending.as_ref().expect("pending");
    assert_eq!(pending.len(), 2);
    assert!(pending.iter().all(|e| e.state == ApprovalState::Pending));

    let confirm = client::query_all(
        reg.path(),
        &IpcRequest::decide(ApprovalDecision::Confirm, &a),
    )
    .await
    .expect("confirm");
    assert!(confirm.replies[0].result.as_ref().expect("reply").ok);
    let reject = client::query_all(
        reg.path(),
        &IpcRequest::decide(ApprovalDecision::Reject, &b),
    )
    .await
    .expect("reject");
    assert!(reject.replies[0].result.as_ref().expect("reply").ok);

    let states: Vec<_> = store
        .list()
        .expect("list")
        .into_iter()
        .map(|e| (e.challenge.approval_id, e.state))
        .collect();
    assert!(states.contains(&(a.clone(), ApprovalState::Confirmed)));
    assert!(states.contains(&(b.clone(), ApprovalState::Rejected)));
    let kinds: Vec<_> = sink.events().iter().map(|e| e.event_type).collect();
    assert!(kinds.contains(&EventType::ApprovalConfirmed));
    assert!(kinds.contains(&EventType::ApprovalRejected));

    // Confirming a rejected challenge is a conflict, not "unknown".
    let conflict = client::query_all(
        reg.path(),
        &IpcRequest::decide(ApprovalDecision::Confirm, &b),
    )
    .await
    .expect("conflict");
    let resp = conflict.replies[0].result.as_ref().expect("reply");
    assert!(!resp.ok);
    assert_eq!(resp.code, Some(IpcErrorCode::Conflict));
    task.abort();
}

// local-approval-ipc AC-3: every malformed or refused request gets ok:false with a distinct code
#[test]
fn test_error_codes() {
    let store = ApprovalStore::new();
    let expired = store
        .issue("wipe", &json!({}), None, Duration::from_millis(1), "d")
        .expect("issue")
        .approval_id;
    std::thread::sleep(Duration::from_millis(20));
    let cases: Vec<(Vec<u8>, IpcErrorCode)> = vec![
        (b"{not json".to_vec(), IpcErrorCode::BadRequest),
        (b"[1,2]".to_vec(), IpcErrorCode::BadRequest),
        (
            br#"{"v":"1","op":"list"}"#.to_vec(),
            IpcErrorCode::BadRequest,
        ),
        (br#"{"op":"confirm"}"#.to_vec(), IpcErrorCode::BadRequest),
        (
            br#"{"op":"confirm","approval_id":""}"#.to_vec(),
            IpcErrorCode::BadRequest,
        ),
        (
            br#"{"v":2,"op":"list"}"#.to_vec(),
            IpcErrorCode::UnsupportedVersion,
        ),
        (br#"{"op":"delete"}"#.to_vec(), IpcErrorCode::UnknownOp),
        (
            br#"{"op":"reject","approval_id":"nope"}"#.to_vec(),
            IpcErrorCode::Unknown,
        ),
        (
            format!(r#"{{"op":"confirm","approval_id":"{expired}"}}"#).into_bytes(),
            IpcErrorCode::Expired,
        ),
        (
            vec![b' '; MAX_REQUEST_LINE_BYTES + 1],
            IpcErrorCode::TooLarge,
        ),
    ];
    for (line, code) in cases {
        let resp = handle_line(&store, &line);
        assert!(
            !resp.ok,
            "{:?}",
            String::from_utf8_lossy(&line[..line.len().min(60)])
        );
        assert_eq!(resp.code, Some(code));
        assert!(resp.error.is_some());
    }
    // An absent `v` means 1.
    assert!(handle_line(&store, br#"{"op":"list"}"#).ok);
}

// local-approval-ipc AC-3: a line over 64 KiB on the wire gets too_large; a silent client is disconnected after the timeout
#[tokio::test]
async fn test_wire_limits_and_timeout() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let store = Arc::new(ApprovalStore::new());
    let task = spawn_server(&run, 7002, &store);
    let path = socket_path(&run, 7002);

    let mut big = UnixStream::connect(&path).await.expect("connect");
    let payload = vec![b'x'; MAX_REQUEST_LINE_BYTES + 10];
    let _ = big.write_all(&payload).await;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(6), big.read_to_end(&mut out))
        .await
        .expect("answered")
        .expect("read");
    let resp: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(resp["ok"], false);
    assert_eq!(resp["code"], "too_large");

    let mut silent = UnixStream::connect(&path).await.expect("connect");
    let mut out = Vec::new();
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(8), silent.read_to_end(&mut out))
        .await
        .expect("disconnected by the server")
        .expect("read");
    assert!(out.is_empty());
    assert!(started.elapsed() >= Duration::from_secs(4));
    task.abort();
}

// local-approval-ipc AC-4: stale sockets are removed at startup; live sockets (even under our own pid) and other files are kept
#[tokio::test]
async fn test_stale_cleanup() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let stale = socket_path(&run, 900_001);
    drop(std::os::unix::net::UnixListener::bind(&stale).expect("bind stale"));
    assert!(stale.exists());
    let own = socket_path(&run, 900_002);
    let _own_listener = std::os::unix::net::UnixListener::bind(&own).expect("bind own");
    let live = socket_path(&run, 900_003);
    let _live_listener = std::os::unix::net::UnixListener::bind(&live).expect("bind live");
    let not_socket = run.path.join("approvals-900004.sock");
    fs::write(&not_socket, b"x").expect("file");

    let removed = cleanup_stale(&run);
    assert!(!stale.exists());
    assert!(own.exists(), "a live socket is never removed");
    assert!(live.exists());
    assert!(not_socket.exists());
    assert_eq!(removed, vec![stale]);
}

// local-approval-ipc AC-4: dropping the server (orderly shutdown) removes its socket
#[tokio::test]
async fn test_socket_removed_on_shutdown() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let store = Arc::new(ApprovalStore::new());
    let task = spawn_server(&run, 7003, &store);
    let path = socket_path(&run, 7003);
    assert!(path.exists());
    task.abort();
    let _ = task.await;
    assert!(!path.exists());
}

// local-approval-ipc AC-5: the client fans out to every live server; the owning one accepts, the others answer unknown
#[tokio::test]
async fn test_client_fan_out() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let s1 = Arc::new(ApprovalStore::new());
    let s2 = Arc::new(ApprovalStore::new());
    let id1 = issue(&s1, "wipe");
    let id2 = issue(&s2, "drop_table");
    let t1 = spawn_server(&run, 7101, &s1);
    let t2 = spawn_server(&run, 7102, &s2);
    // A stale socket of a crashed server.
    drop(std::os::unix::net::UnixListener::bind(socket_path(&run, 7103)).expect("stale"));
    fs::set_permissions(socket_path(&run, 7103), fs::Permissions::from_mode(0o600))
        .expect("chmod stale");

    let scan = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect("scan");
    assert_eq!(scan.replies.len(), 3);
    assert_eq!(scan.live().count(), 2);
    let mut ids: Vec<(u32, String)> = scan
        .live()
        .flat_map(|r| {
            let pid = r.pid;
            r.result
                .as_ref()
                .ok()
                .and_then(|resp| resp.pending.clone())
                .unwrap_or_default()
                .into_iter()
                .map(move |e| (pid, e.challenge.approval_id))
        })
        .collect();
    ids.sort();
    assert_eq!(ids, vec![(7101, id1.clone()), (7102, id2.clone())]);
    assert!(
        scan.replies
            .iter()
            .any(|r| r.pid == 7103 && r.result == Err(ReplyError::Stale))
    );

    let scan = client::query_all(
        reg.path(),
        &IpcRequest::decide(ApprovalDecision::Reject, &id2),
    )
    .await
    .expect("reject");
    for reply in scan.live() {
        let resp = reply.result.as_ref().expect("reply");
        if reply.pid == 7102 {
            assert!(resp.ok);
        } else {
            assert_eq!(resp.code, Some(IpcErrorCode::Unknown));
        }
    }
    assert_eq!(s2.list().expect("list")[0].state, ApprovalState::Rejected);
    assert_eq!(s1.list().expect("list")[0].state, ApprovalState::Pending);
    t1.abort();
    t2.abort();
}

// local-approval-ipc AC-5: the client skips socket files that are not sockets or are more permissive than 0600
#[tokio::test]
async fn test_client_skips_unsafe_sockets() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let store = Arc::new(ApprovalStore::new());
    let task = spawn_server(&run, 7201, &store);
    fs::set_permissions(socket_path(&run, 7201), fs::Permissions::from_mode(0o666))
        .expect("loosen");
    fs::write(run.path.join("approvals-7202.sock"), b"x").expect("file");

    let scan = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect("scan");
    assert!(scan.replies.is_empty());
    assert_eq!(scan.skipped.len(), 2, "{:?}", scan.skipped);
    task.abort();
}

// local-approval-ipc AC-5: no registry or no run/ means no servers, not an error
#[tokio::test]
async fn test_client_without_servers() {
    let reg = registry();
    let scan = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect("scan");
    assert!(scan.replies.is_empty());
    let scan = client::query_all(&reg.path().join("missing"), &IpcRequest::list())
        .await
        .expect("scan");
    assert!(scan.replies.is_empty());
}

// docs-slim-readme AC-4: reads docs/explanation/security-model.md since README.md is a landing page
// local-approval-ipc AC-7: ADR 0009 is accepted and requirements, arc42, the security model explanation and CHANGELOG describe the implemented local channel
#[test]
fn test_docs_describe_local_channel() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let read = |p: &str| fs::read_to_string(root.join(p)).expect("read doc");
    let adr = read("docs/adr/0009-approval-socket-permissions-without-umask.md");
    assert!(
        adr.contains("status: accepted"),
        "ADR 0009 not accepted yet"
    );
    let requirements = read("docs/requirements.md");
    assert!(!requirements.contains("the local CLI channel follows ADR 0008"));
    assert!(requirements.contains("wasmcp approvals list"));
    let arc42 = read("docs/arc42.md");
    assert!(!arc42.contains("No STDIO Out-of-Band Approval Channel"));
    assert!(arc42.contains("ADR 0009"));
    assert!(arc42.contains("security.approval_channel"));
    let security_model = read("docs/explanation/security-model.md");
    assert!(security_model.contains("wasmcp approvals"));
    let changelog = read("CHANGELOG.md");
    assert!(changelog.contains("wasmcp approvals list"));
    assert!(changelog.contains("ADR 0009"));
}

// local-approval-ipc AC-1: a registry root writable by group or others gets no channel (run/ could be swapped before bind)
#[test]
fn test_group_writable_registry_root_is_refused() {
    let reg = registry();
    fs::set_permissions(reg.path(), fs::Permissions::from_mode(0o770)).expect("chmod");
    let err = prepare_run_dir(reg.path()).expect_err("refused");
    assert!(err.contains("not writable by group or others"), "{err}");
    assert!(!reg.path().join("run").exists());
    // A read-only-for-others root (0755, typical for old installs) is accepted.
    fs::set_permissions(reg.path(), fs::Permissions::from_mode(0o755)).expect("chmod");
    prepare_run_dir(reg.path()).expect("0755 root accepted");
}

// local-approval-ipc AC-1: servers starting at the same time on a fresh registry all get a valid run/
#[test]
fn test_concurrent_run_dir_creation() {
    let reg = registry();
    let results: Vec<Result<RunDir, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|_| s.spawn(|| prepare_run_dir(reg.path())))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect()
    });
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(mode(&reg.path().join("run")), 0o700);
}

// local-approval-ipc AC-1: bind through an unsafe run/ fails, so serve reports the channel unavailable instead of creating it
#[tokio::test]
async fn test_bind_refuses_unsafe_run_dir() {
    let reg = registry();
    let target = TempDir::new().expect("target");
    std::os::unix::fs::symlink(target.path(), reg.path().join("run")).expect("symlink");
    let err = ApprovalIpcServer::bind(reg.path(), Arc::new(ApprovalStore::new()), None)
        .expect_err("refused");
    assert!(err.contains("symlink"), "{err}");
    assert_eq!(fs::read_dir(target.path()).expect("read").count(), 0);
}

// local-approval-ipc AC-4: a live socket under our own pid (another PID namespace) is kept and the channel reported unavailable
#[tokio::test]
async fn test_live_socket_with_same_pid_is_not_removed() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    let store = Arc::new(ApprovalStore::new());
    let first = spawn_server(&run, 7301, &store);
    let err = ApprovalIpcServer::bind_in(&run, 7301, Arc::clone(&store), None)
        .expect_err("second bind refused");
    assert!(err.contains("live server"), "{err}");
    let scan = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect("scan");
    assert_eq!(scan.live().count(), 1, "first server still reachable");
    first.abort();
}

// local-approval-ipc AC-3: an unusable store answers code unavailable, never an empty list
#[test]
fn test_unavailable_maps_to_code() {
    use wasmcp_mcp::approval_ipc::IpcResponse;
    use wasmcp_policy::{ApprovalDecisionError, ApprovalErrorKind};
    let resp: IpcResponse = ApprovalDecisionError {
        kind: ApprovalErrorKind::Unavailable,
        message: "approval store lock poisoned".to_owned(),
    }
    .into();
    assert!(!resp.ok);
    assert!(resp.pending.is_none());
    assert_eq!(resp.code, Some(IpcErrorCode::Unavailable));
}

// local-approval-ipc AC-5: the client refuses a run/ directory that is not 0700
#[tokio::test]
async fn test_client_refuses_loose_run_dir() {
    let reg = registry();
    let run = prepare_run_dir(reg.path()).expect("prepare");
    fs::set_permissions(&run.path, fs::Permissions::from_mode(0o755)).expect("loosen");
    let err = client::query_all(reg.path(), &IpcRequest::list())
        .await
        .expect_err("refused");
    assert!(err.contains("0700"), "{err}");
}
