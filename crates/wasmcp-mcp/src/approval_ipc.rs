//! Local out-of-band approval channel (ADR 0008, ADR 0009).
//!
//! Every `wasmcp serve` process listens on `<registry>/run/approvals-<pid>.sock`. `run/` is a
//! verified `0700` directory owned by the registry owner, the socket is `0600`, and every peer's
//! UID is checked against the registry owner. The protocol is one compact JSON line in and one
//! out per connection. The handler reaches only [`ApprovalStore::list`] and
//! [`ApprovalStore::decide`]; nothing in the MCP, A2A or legacy-bridge request paths can reach
//! this module.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use wasmcp_policy::{
    ApprovalDecision, ApprovalDecisionError, ApprovalEntry, ApprovalErrorKind, ApprovalStore,
};
use wasmcp_telemetry::{EventType, LogLevel, TelemetryEvent, TelemetrySink};

/// Maximum request line accepted by the server, newline excluded (ADR 0008 decision 3).
pub const MAX_REQUEST_LINE_BYTES: usize = 64 * 1024;
/// Maximum response line accepted by the client (a `list` of many large inputs).
pub const MAX_RESPONSE_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Read and write timeout of one connection, on both sides.
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Connect timeout of the client.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Connections handled at the same time by one server.
pub const MAX_CONCURRENT_CONNECTIONS: usize = 16;
/// Protocol version spoken by this build (an absent `v` means 1).
pub const PROTOCOL_VERSION: u64 = 1;
/// Longest `approval_id` accepted (ids are 64 hex characters).
const MAX_APPROVAL_ID_BYTES: usize = 256;

const RUN_DIR: &str = "run";
const SOCKET_PREFIX: &str = "approvals-";
const SOCKET_SUFFIX: &str = ".sock";

/// One request line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u64>,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

impl IpcRequest {
    /// `{"v":1,"op":"list"}`.
    #[must_use]
    pub fn list() -> Self {
        Self {
            v: Some(PROTOCOL_VERSION),
            op: "list".to_owned(),
            approval_id: None,
        }
    }

    /// `{"v":1,"op":"confirm"|"reject","approval_id":…}`.
    #[must_use]
    pub fn decide(decision: ApprovalDecision, approval_id: &str) -> Self {
        let op = match decision {
            ApprovalDecision::Confirm => "confirm",
            ApprovalDecision::Reject => "reject",
        };
        Self {
            v: Some(PROTOCOL_VERSION),
            op: op.to_owned(),
            approval_id: Some(approval_id.to_owned()),
        }
    }
}

/// Machine-readable reason of an `{"ok":false}` response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcErrorCode {
    /// The `approval_id` is not in this server's store.
    Unknown,
    Expired,
    /// Confirming a rejected challenge.
    Conflict,
    /// The store cannot be used; never to be shown as "nothing pending".
    Unavailable,
    BadRequest,
    UnsupportedVersion,
    UnknownOp,
    TooLarge,
    /// A code this build does not know (newer server).
    #[serde(other)]
    Other,
}

/// One response line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Vec<ApprovalEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<IpcErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    fn ok() -> Self {
        Self {
            ok: true,
            pending: None,
            code: None,
            error: None,
        }
    }

    fn err(code: IpcErrorCode, error: impl Into<String>) -> Self {
        Self {
            ok: false,
            pending: None,
            code: Some(code),
            error: Some(error.into()),
        }
    }
}

impl From<ApprovalDecisionError> for IpcResponse {
    fn from(err: ApprovalDecisionError) -> Self {
        let code = match err.kind {
            ApprovalErrorKind::Unknown => IpcErrorCode::Unknown,
            ApprovalErrorKind::Expired => IpcErrorCode::Expired,
            ApprovalErrorKind::Conflict => IpcErrorCode::Conflict,
            ApprovalErrorKind::Unavailable => IpcErrorCode::Unavailable,
        };
        Self::err(code, err.message)
    }
}

/// Answers one request line (newline already stripped). Pure apart from the store.
#[must_use]
pub fn handle_line(store: &ApprovalStore, line: &[u8]) -> IpcResponse {
    if line.len() > MAX_REQUEST_LINE_BYTES {
        return IpcResponse::err(
            IpcErrorCode::TooLarge,
            format!("request line exceeds {MAX_REQUEST_LINE_BYTES} bytes"),
        );
    }
    let value: Value = match serde_json::from_slice(line) {
        Ok(v) => v,
        Err(e) => {
            return IpcResponse::err(IpcErrorCode::BadRequest, format!("malformed JSON: {e}"));
        }
    };
    let Some(obj) = value.as_object() else {
        return IpcResponse::err(IpcErrorCode::BadRequest, "request must be a JSON object");
    };
    match obj.get("v") {
        None => {}
        Some(v) => match v.as_u64() {
            Some(PROTOCOL_VERSION) => {}
            Some(other) => {
                return IpcResponse::err(
                    IpcErrorCode::UnsupportedVersion,
                    format!(
                        "unsupported protocol version {other}; this server speaks v{PROTOCOL_VERSION}"
                    ),
                );
            }
            None => return IpcResponse::err(IpcErrorCode::BadRequest, "`v` must be an integer"),
        },
    }
    let Some(op) = obj.get("op").and_then(Value::as_str) else {
        return IpcResponse::err(IpcErrorCode::BadRequest, "missing string field `op`");
    };
    let decision = match op {
        "list" => {
            return match store.list() {
                Ok(pending) => IpcResponse {
                    pending: Some(pending),
                    ..IpcResponse::ok()
                },
                Err(e) => IpcResponse::err(IpcErrorCode::Unavailable, e.to_string()),
            };
        }
        "confirm" => ApprovalDecision::Confirm,
        "reject" => ApprovalDecision::Reject,
        other => {
            return IpcResponse::err(
                IpcErrorCode::UnknownOp,
                format!("unknown op `{other}` (expected list, confirm or reject)"),
            );
        }
    };
    let approval_id = match obj.get("approval_id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() && id.len() <= MAX_APPROVAL_ID_BYTES => id,
        _ => {
            return IpcResponse::err(
                IpcErrorCode::BadRequest,
                format!("`{op}` needs a non-empty string field `approval_id`"),
            );
        }
    };
    match store.decide(approval_id, decision) {
        Ok(()) => IpcResponse::ok(),
        Err(e) => e.into(),
    }
}

/// The verified `run/` directory and the UID allowed to use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDir {
    pub path: PathBuf,
    pub owner_uid: u32,
}

/// UID owning the registry root: the only user allowed on the channel.
///
/// # Errors
/// The registry root cannot be read.
pub fn registry_owner_uid(registry_root: &Path) -> Result<u32, String> {
    fs::metadata(registry_root).map(|m| m.uid()).map_err(|e| {
        format!(
            "cannot read registry root `{}`: {e}",
            registry_root.display()
        )
    })
}

/// Creates or verifies `<registry>/run/` (ADR 0009): a real directory, not a symlink, owned by
/// the registry owner, mode `0700`. An owned but looser directory is tightened; anything else
/// is refused. The registry root itself must not be writable by group or others, otherwise
/// another user could swap `run/` between this check and `bind`.
///
/// # Errors
/// The registry root is writable by group or others or owned by another UID, or `run/` is a
/// symlink, not a directory, owned by another UID, or cannot be created or tightened.
pub fn prepare_run_dir(registry_root: &Path) -> Result<RunDir, String> {
    let owner_uid = registry_owner_uid(registry_root)?;
    prepare_run_dir_for(registry_root, owner_uid)
}

/// [`prepare_run_dir`] with an explicit owner UID (tests simulate a foreign owner).
#[doc(hidden)]
pub fn prepare_run_dir_for(registry_root: &Path, owner_uid: u32) -> Result<RunDir, String> {
    let root_meta = fs::metadata(registry_root).map_err(|e| {
        format!(
            "cannot read registry root `{}`: {e}",
            registry_root.display()
        )
    })?;
    if root_meta.uid() != owner_uid || root_meta.mode() & 0o022 != 0 {
        return Err(format!(
            "registry root `{}` (uid {}, mode {:o}) must be owned by uid {owner_uid} and not writable by group or others",
            registry_root.display(),
            root_meta.uid(),
            root_meta.mode() & 0o777
        ));
    }
    let path = registry_root.join(RUN_DIR);
    let shown = path.display();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                // Another server created it concurrently: verify it like any existing entry.
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("cannot create `{shown}`: {e}")),
            }
        }
        Err(e) => return Err(format!("cannot inspect `{shown}`: {e}")),
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("cannot inspect `{shown}`: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("`{shown}` is a symlink; refusing to use it"));
    }
    if !meta.is_dir() {
        return Err(format!("`{shown}` is not a directory"));
    }
    if meta.uid() != owner_uid {
        return Err(format!(
            "`{shown}` is owned by uid {}, not by the registry owner uid {owner_uid}",
            meta.uid()
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot restrict `{shown}` to 0700: {e}"))?;
    }
    Ok(RunDir { path, owner_uid })
}

/// Parses `approvals-<pid>.sock`.
fn socket_pid(file_name: &str) -> Option<u32> {
    let digits = file_name
        .strip_prefix(SOCKET_PREFIX)?
        .strip_suffix(SOCKET_SUFFIX)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Socket path of the server with `pid`.
#[must_use]
pub fn socket_path(run: &RunDir, pid: u32) -> PathBuf {
    run.path
        .join(format!("{SOCKET_PREFIX}{pid}{SOCKET_SUFFIX}"))
}

/// Removes sockets of servers that are gone (the connection is refused). Live sockets and files
/// that are not sockets are kept. Returns the removed paths. Call it while holding the startup
/// lock ([`ApprovalIpcServer::bind_in`] does), so a server between `bind` and `listen` is never
/// mistaken for a stale one.
pub fn cleanup_stale(run: &RunDir) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(&run.path) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().and_then(socket_pid).is_none() {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_socket() {
            continue;
        }
        if is_stale(&path) && fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

/// A socket whose server is gone refuses connections.
fn is_stale(path: &Path) -> bool {
    matches!(
        std::os::unix::net::UnixStream::connect(path),
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound)
    )
}

/// Exclusive lock on `run/.lock`, held while a server cleans up and binds, so concurrently
/// starting servers never see each other half-bound. Released when dropped (and by the kernel
/// if the process dies).
fn startup_lock(run: &RunDir) -> Result<fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = run.path.join(".lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("cannot open `{}`: {e}", path.display()))?;
    file.lock()
        .map_err(|e| format!("cannot lock `{}`: {e}", path.display()))?;
    Ok(file)
}

/// Whether a peer may use the channel (ADR 0008 decision 2).
#[must_use]
pub fn peer_allowed(peer_uid: u32, owner_uid: u32) -> bool {
    peer_uid == owner_uid
}

fn emit_channel_warning(telemetry: Option<&Arc<dyn TelemetrySink>>, message: String) {
    let Some(sink) = telemetry else {
        return;
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let digest = wasmcp_runtime::compute_sha256_hex(format!("{message}|{nanos}").as_bytes());
    let mut event = TelemetryEvent::new(
        LogLevel::Warn,
        EventType::SecurityApprovalChannel,
        digest.get(..32).unwrap_or(&digest),
        digest.get(32..48).unwrap_or(&digest),
        "approval_channel",
    );
    event.message = Some(message);
    sink.emit(&event);
}

/// Reports that the local approval channel could not be created (WARN
/// `security.approval_channel`). The server keeps running; approvals then expire unless
/// decided through the Admin API.
pub fn report_unavailable(telemetry: &Arc<dyn TelemetrySink>, reason: &str) {
    emit_channel_warning(
        Some(telemetry),
        format!(
            "local approval channel not created: {reason}; pending approvals can only be decided through the Admin API"
        ),
    );
}

/// Removes the socket file when the server is dropped (orderly shutdown).
#[derive(Debug)]
struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The per-process approval socket server.
pub struct ApprovalIpcServer {
    listener: UnixListener,
    socket: SocketFile,
    owner_uid: u32,
    store: Arc<ApprovalStore>,
    telemetry: Option<Arc<dyn TelemetrySink>>,
}

impl std::fmt::Debug for ApprovalIpcServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalIpcServer")
            .field("socket", &self.socket.0)
            .field("owner_uid", &self.owner_uid)
            .finish_non_exhaustive()
    }
}

impl ApprovalIpcServer {
    /// Prepares `run/`, removes stale sockets and binds `approvals-<pid>.sock` with mode `0600`.
    /// Must be called inside a Tokio runtime.
    ///
    /// # Errors
    /// `run/` is unsafe (see [`prepare_run_dir`]), or binding or `chmod` fails. No socket file
    /// is left behind on error.
    pub fn bind(
        registry_root: &Path,
        store: Arc<ApprovalStore>,
        telemetry: Option<Arc<dyn TelemetrySink>>,
    ) -> Result<Self, String> {
        let run = prepare_run_dir(registry_root)?;
        Self::bind_in(&run, std::process::id(), store, telemetry)
    }

    /// [`ApprovalIpcServer::bind`] into a prepared `run/` with an explicit pid (tests run
    /// several servers in one process).
    #[doc(hidden)]
    pub fn bind_in(
        run: &RunDir,
        pid: u32,
        store: Arc<ApprovalStore>,
        telemetry: Option<Arc<dyn TelemetrySink>>,
    ) -> Result<Self, String> {
        let lock = startup_lock(run)?;
        cleanup_stale(run);
        let path = socket_path(run, pid);
        // A live socket under our pid (a server in another PID namespace sharing this
        // registry) is never removed: we report the channel as unavailable instead.
        let listener = UnixListener::bind(&path).map_err(|e| {
            format!(
                "cannot bind `{}`: {e}{}",
                path.display(),
                if e.kind() == ErrorKind::AddrInUse {
                    " (a live server already uses this path)"
                } else {
                    ""
                }
            )
        })?;
        let socket = SocketFile(path);
        // ADR 0009: `run/` is a verified 0700 directory, so nobody else can reach the socket
        // before this chmod.
        fs::set_permissions(&socket.0, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict `{}` to 0600: {e}", socket.0.display()))?;
        drop(lock);
        Ok(Self {
            listener,
            socket,
            owner_uid: run.owner_uid,
            store,
            telemetry,
        })
    }

    /// Path of the bound socket.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.socket.0
    }

    /// Accepts connections until the task is dropped; the socket file is removed then.
    ///
    /// # Errors
    /// Never returns under normal operation; the `Result` lets callers join it with other
    /// listeners.
    pub async fn serve(self) -> Result<(), String> {
        let limit = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
        loop {
            // Take a slot before accepting: excess clients wait in the kernel backlog, and an
            // accepted connection's timeout starts immediately.
            let Ok(permit) = Arc::clone(&limit).acquire_owned().await else {
                continue;
            };
            let (stream, _) = match self.listener.accept().await {
                Ok(conn) => conn,
                Err(_) => {
                    // Transient (EMFILE, ECONNABORTED): back off instead of spinning.
                    drop(permit);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let store = Arc::clone(&self.store);
            let telemetry = self.telemetry.clone();
            let owner_uid = self.owner_uid;
            tokio::spawn(async move {
                handle_connection(stream, &store, owner_uid, telemetry.as_ref()).await;
                drop(permit);
            });
        }
    }
}

async fn handle_connection(
    mut stream: UnixStream,
    store: &ApprovalStore,
    owner_uid: u32,
    telemetry: Option<&Arc<dyn TelemetrySink>>,
) {
    match stream.peer_cred() {
        Ok(cred) if peer_allowed(cred.uid(), owner_uid) => {}
        Ok(cred) => {
            emit_channel_warning(
                telemetry,
                format!(
                    "approval channel refused a peer with uid {} (registry owner uid {owner_uid})",
                    cred.uid()
                ),
            );
            return;
        }
        Err(e) => {
            emit_channel_warning(
                telemetry,
                format!("approval channel refused a peer whose credentials are unreadable: {e}"),
            );
            return;
        }
    }
    let (mut read_half, mut write_half) = stream.split();
    let mut unread_input = false;
    let response = match tokio::time::timeout(
        IO_TIMEOUT,
        read_line(&mut read_half, MAX_REQUEST_LINE_BYTES),
    )
    .await
    {
        Err(_) => return, // silent client: disconnect after the read timeout
        Ok(Err(LineError::TooLarge)) => {
            unread_input = true;
            IpcResponse::err(
                IpcErrorCode::TooLarge,
                format!("request line exceeds {MAX_REQUEST_LINE_BYTES} bytes"),
            )
        }
        Ok(Err(LineError::Io(_))) => return,
        Ok(Ok(line)) => handle_line(store, &line),
    };
    let mut out = match serde_json::to_vec(&response) {
        Ok(out) if out.len() < MAX_RESPONSE_LINE_BYTES => out,
        Ok(_) => serde_json::to_vec(&IpcResponse::err(
            IpcErrorCode::TooLarge,
            format!(
                "response exceeds {MAX_RESPONSE_LINE_BYTES} bytes; decide by approval_id or use the Admin API"
            ),
        ))
        .unwrap_or_default(),
        Err(_) => return,
    };
    if out.is_empty() {
        return;
    }
    out.push(b'\n');
    let _ = tokio::time::timeout(IO_TIMEOUT, async {
        write_half.write_all(&out).await?;
        write_half.shutdown().await
    })
    .await;
    if unread_input {
        // Closing a Unix socket with unread input makes Linux reset the connection, and the
        // client would lose the `too_large` answer. Discard the rest of the request first,
        // bounded in bytes and time.
        drain(&mut read_half).await;
    }
}

/// Bytes discarded at most after an oversized request.
const MAX_DRAIN_BYTES: usize = 1024 * 1024;
/// Time spent at most discarding an oversized request.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

async fn drain<R: AsyncRead + Unpin>(reader: &mut R) {
    let mut buf = [0u8; 8192];
    let mut total = 0usize;
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while total < MAX_DRAIN_BYTES {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => total = total.saturating_add(n),
            }
        }
    })
    .await;
}

#[derive(Debug)]
enum LineError {
    TooLarge,
    Io(std::io::Error),
}

impl std::fmt::Display for LineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => f.write_str("line exceeds the size limit"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Reads one line of at most `max` bytes (newline excluded). EOF ends the line.
async fn read_line<R: AsyncRead + Unpin>(reader: R, max: usize) -> Result<Vec<u8>, LineError> {
    let limit = u64::try_from(max).map_or(u64::MAX, |m| m.saturating_add(1));
    let mut reader = BufReader::new(reader.take(limit));
    let mut buf = Vec::new();
    reader
        .read_until(b'\n', &mut buf)
        .await
        .map_err(LineError::Io)?;
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    if buf.len() > max {
        return Err(LineError::TooLarge);
    }
    Ok(buf)
}

/// Client side of the channel, used by `wasmcp approvals`.
pub mod client {
    use super::LineError;
    use super::{
        CONNECT_TIMEOUT, ErrorKind, FileTypeExt, IO_TIMEOUT, IpcRequest, IpcResponse,
        MAX_RESPONSE_LINE_BYTES, MetadataExt, Path, PathBuf, RUN_DIR, fs, read_line,
        registry_owner_uid, socket_pid,
    };
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;

    /// Servers asked at the same time.
    const MAX_PARALLEL_QUERIES: usize = 16;

    /// Why one server gave no usable answer.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum ReplyError {
        /// The socket refuses connections: the server is gone.
        Stale,
        /// The server's socket is owned by another UID.
        ForeignServer(u32),
        Io(String),
        Protocol(String),
    }

    /// One server's answer.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ServerReply {
        pub pid: u32,
        pub socket: PathBuf,
        pub result: Result<IpcResponse, ReplyError>,
    }

    /// The answers of every server in `run/`, plus the entries that were not contacted.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Scan {
        pub replies: Vec<ServerReply>,
        /// Human-readable reasons for skipped files (wrong type, owner or mode).
        pub skipped: Vec<String>,
    }

    impl Scan {
        /// Replies from servers that answered (stale sockets excluded).
        pub fn live(&self) -> impl Iterator<Item = &ServerReply> {
            self.replies
                .iter()
                .filter(|r| !matches!(r.result, Err(ReplyError::Stale)))
        }
    }

    /// Sends `request` to every live approval socket under `<registry_root>/run/` in parallel.
    ///
    /// Socket files that are not sockets, are owned by another UID, or are more permissive
    /// than `0600` are skipped and listed in [`Scan::skipped`].
    ///
    /// # Errors
    /// The registry root cannot be read, or `run/` is a symlink, not a directory, or owned by
    /// another UID.
    pub async fn query_all(registry_root: &Path, request: &IpcRequest) -> Result<Scan, String> {
        match fs::symlink_metadata(registry_root) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Scan::default()),
            Err(e) => {
                return Err(format!(
                    "cannot read registry root `{}`: {e}",
                    registry_root.display()
                ));
            }
        }
        let owner_uid = registry_owner_uid(registry_root)?;
        let run = registry_root.join(RUN_DIR);
        let meta = match fs::symlink_metadata(&run) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Scan::default()),
            Err(e) => return Err(format!("cannot inspect `{}`: {e}", run.display())),
        };
        if meta.file_type().is_symlink()
            || !meta.is_dir()
            || meta.uid() != owner_uid
            || meta.mode() & 0o077 != 0
        {
            return Err(format!(
                "`{}` is not a 0700 directory owned by the registry owner; refusing to use it",
                run.display()
            ));
        }
        let mut line = serde_json::to_vec(request)
            .map_err(|e| format!("cannot serialize approval channel request: {e}"))?;
        line.push(b'\n');

        let mut scan = Scan::default();
        let mut targets = Vec::new();
        let entries =
            fs::read_dir(&run).map_err(|e| format!("cannot read `{}`: {e}", run.display()))?;
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(socket_pid) else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_socket() {
                scan.skipped
                    .push(format!("{}: not a socket", path.display()));
            } else if meta.uid() != owner_uid {
                scan.skipped
                    .push(format!("{}: owned by uid {}", path.display(), meta.uid()));
            } else if meta.mode() & 0o077 != 0 {
                scan.skipped.push(format!(
                    "{}: mode {:o} is more permissive than 0600",
                    path.display(),
                    meta.mode() & 0o777
                ));
            } else {
                targets.push((pid, path));
            }
        }
        let futures = targets.into_iter().map(|(pid, socket)| {
            let line = line.clone();
            async move {
                let result = ask(&socket, &line, owner_uid).await;
                ServerReply {
                    pid,
                    socket,
                    result,
                }
            }
        });
        let mut replies: Vec<ServerReply> = futures_util::stream::iter(futures)
            .buffer_unordered(MAX_PARALLEL_QUERIES)
            .collect()
            .await;
        replies.sort_by_key(|r| r.pid);
        scan.replies = replies;
        Ok(scan)
    }

    async fn ask(socket: &Path, line: &[u8], owner_uid: u32) -> Result<IpcResponse, ReplyError> {
        let mut stream =
            match tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(socket)).await {
                Err(_) => return Err(ReplyError::Io("connect timed out".to_owned())),
                Ok(Err(e))
                    if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) =>
                {
                    return Err(ReplyError::Stale);
                }
                Ok(Err(e)) => return Err(ReplyError::Io(e.to_string())),
                Ok(Ok(s)) => s,
            };
        match stream.peer_cred() {
            Ok(cred) if cred.uid() == owner_uid => {}
            Ok(cred) => return Err(ReplyError::ForeignServer(cred.uid())),
            Err(e) => return Err(ReplyError::Io(format!("peer credentials: {e}"))),
        }
        let exchange = async {
            stream
                .write_all(line)
                .await
                .map_err(|e| ReplyError::Io(e.to_string()))?;
            let (read_half, _) = stream.split();
            read_line(read_half, MAX_RESPONSE_LINE_BYTES)
                .await
                .map_err(|e| match e {
                    LineError::TooLarge => ReplyError::Protocol(format!(
                        "response exceeds {MAX_RESPONSE_LINE_BYTES} bytes"
                    )),
                    LineError::Io(e) => ReplyError::Io(e.to_string()),
                })
        };
        let raw = tokio::time::timeout(IO_TIMEOUT, exchange)
            .await
            .map_err(|_| ReplyError::Io("no response within the timeout".to_owned()))??;
        if raw.is_empty() {
            return Err(ReplyError::Protocol(
                "connection closed without a response".to_owned(),
            ));
        }
        serde_json::from_slice(&raw).map_err(|e| ReplyError::Protocol(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_pid_parses_only_exact_names() {
        assert_eq!(socket_pid("approvals-123.sock"), Some(123));
        assert_eq!(socket_pid("approvals-.sock"), None);
        assert_eq!(socket_pid("approvals-12a.sock"), None);
        assert_eq!(socket_pid("approvals-+1.sock"), None);
        assert_eq!(socket_pid("other-1.sock"), None);
    }

    #[tokio::test]
    async fn read_line_enforces_the_limit() {
        let ok = read_line(&b"abc\nrest"[..], 3).await;
        assert!(matches!(ok, Ok(ref l) if l == b"abc"));
        let eof = read_line(&b"abc"[..], 3).await;
        assert!(matches!(eof, Ok(ref l) if l == b"abc"));
        let big = read_line(&b"abcd\n"[..], 3).await;
        assert!(matches!(big, Err(LineError::TooLarge)));
    }
}
