use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;
use wasmcp_policy::PolicyError;
use wasmcp_runtime::{AccessLevel, CancellationHandle, RuntimeError, ToolMetadata};
use wasmcp_telemetry::{
    EventType, LogLevel, Redactor, SecretString, TelemetryEvent, TelemetrySink,
    resource_limit_event,
};

use crate::access::{self, AccessNotices, AccessReview};
use crate::frame::{FRAME_TOO_LARGE, LineRead, Overflow, read_bounded_line};
use crate::modern::{self, Era};
use crate::remote_mcp::REMOTE_MCP_PROTOCOL_VERSION;
use crate::secret_refs::SECRETS_KEY_ENV;
use crate::tool_pages::{ToolListLimits, ToolPages};

const CLIENT_NAME: &str = "wasmcp-legacy-bridge";

fn default_discovery_timeout_ms() -> u64 {
    5_000
}

fn default_call_timeout_ms() -> u64 {
    30_000
}

fn default_max_output_bytes() -> usize {
    65_536
}

fn default_enabled() -> bool {
    true
}

/// Host-authorized configuration for a Legacy STDIO MCP Wrapper Bridge (`[legacy_stdio.<name>]`).
///
/// Parsed strictly from host-managed `~/.wasmcp/config.toml` (never project-local `.wasmcp.toml`).
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyStdioServerConfig {
    /// Executable path or binary name (spawned directly without shell interpolation).
    pub command: String,
    /// Explicit CLI arguments passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional working directory for the child process.
    #[serde(default)]
    pub working_dir: Option<PathBuf>,
    /// Explicit non-secret environment variables injected into the child process.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Secret environment variables injected into the child process and registered with `Redactor`.
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretString>,
    /// Optional allowlist of parent environment variable names inherited by the child process.
    #[serde(default)]
    pub inherit_env: Vec<String>,
    /// Optional namespace prefix prepended as `<prefix>_<tool>` to discovered legacy tools.
    #[serde(default)]
    pub tool_prefix: Option<String>,
    /// Strict timeout for startup discovery; finding the protocol version may take half of it.
    #[serde(default = "default_discovery_timeout_ms")]
    pub discovery_timeout_ms: u64,
    /// Wall-clock timeout for proxied `tools/call` invocations.
    #[serde(default = "default_call_timeout_ms")]
    pub call_timeout_ms: u64,
    /// Maximum output bytes retained after tool execution.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
    /// Optional ceiling filtering out discovered legacy tools above this access level.
    #[serde(default)]
    pub max_access_level: Option<AccessLevel>,
    /// Whether the access levels that the server states are used as they are (ADR 0017).
    #[serde(default)]
    pub trust_annotations: bool,
    /// Levels by tool name of the server (A2A: skill id); they go before everything else.
    #[serde(default)]
    pub access_levels: BTreeMap<String, AccessLevel>,
    /// Enables or disables this bridge without removing its config block.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

impl fmt::Debug for LegacyStdioServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_secrets: BTreeMap<&str, &str> = self
            .secrets
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();
        f.debug_struct("LegacyStdioServerConfig")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("working_dir", &self.working_dir)
            .field("env", &self.env)
            .field("secrets", &redacted_secrets)
            .field("inherit_env", &self.inherit_env)
            .field("tool_prefix", &self.tool_prefix)
            .field("discovery_timeout_ms", &self.discovery_timeout_ms)
            .field("call_timeout_ms", &self.call_timeout_ms)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("max_access_level", &self.max_access_level)
            .field("trust_annotations", &self.trust_annotations)
            .field("access_levels", &self.access_levels)
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl LegacyStdioServerConfig {
    /// Validates legacy STDIO bridge configuration invariants.
    pub fn validate(&self, server_name: &str) -> Result<(), PolicyError> {
        if server_name.trim().is_empty() {
            return Err(PolicyError::Manifest(
                "legacy STDIO bridge name must not be empty".to_owned(),
            ));
        }
        if self.command.trim().is_empty() {
            return Err(PolicyError::Manifest(format!(
                "legacy STDIO bridge `{server_name}` command must not be empty"
            )));
        }
        if self.inherit_env.iter().any(|v| v == SECRETS_KEY_ENV) {
            return Err(PolicyError::Manifest(format!(
                "legacy STDIO bridge `{server_name}` must not inherit `{SECRETS_KEY_ENV}`"
            )));
        }
        if self.discovery_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "legacy STDIO bridge `{server_name}` discovery_timeout_ms must be greater than zero"
            )));
        }
        if self.call_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "legacy STDIO bridge `{server_name}` call_timeout_ms must be greater than zero"
            )));
        }
        if self.max_output_bytes == 0 {
            return Err(PolicyError::Manifest(format!(
                "legacy STDIO bridge `{server_name}` max_output_bytes must be greater than zero"
            )));
        }
        Ok(())
    }
}

/// Discovered legacy STDIO MCP tool mapped into `wasmcp`'s unified `ToolMetadata`.
#[derive(Debug, Clone)]
pub struct DiscoveredLegacyTool {
    pub remote_tool_name: String,
    pub metadata: ToolMetadata,
}

/// Result returned by a proxied legacy STDIO `tools/call`.
#[derive(Debug, Clone)]
pub struct LegacyCallResult {
    pub output_json: String,
    pub duration_ms: u64,
}

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

/// How long to wait for the rest of stdout before a process is replaced.
const STDOUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// How long writing `notifications/cancelled` may delay a result, as for remote HTTP servers.
const CANCEL_NOTIFY_TIMEOUT: Duration = Duration::from_millis(500);

/// Error code of a bridge that the host terminated because a write was interrupted.
const LEGACY_PROCESS_TERMINATED: &str = "LEGACY_PROCESS_TERMINATED";

/// Why the host terminated a bridge; later calls fail with this non-retryable error.
#[derive(Clone)]
struct Termination {
    code: &'static str,
    message: String,
}

/// Records `termination` unless an earlier reason exists: the first reason stays.
fn record_termination(store: &Mutex<Option<Termination>>, termination: Termination) {
    store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert(termination);
}

/// How a call ended before its response arrived.
enum Abandoned {
    Cancelled,
    TimedOut,
}

/// Kills the process now, or soon if another task holds the lock.
fn kill_child(child: &Arc<tokio::sync::Mutex<Child>>) {
    if let Ok(mut child) = child.try_lock() {
        let _ = child.start_kill();
    } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let child = Arc::clone(child);
        handle.spawn(async move {
            let _ = child.lock().await.start_kill();
        });
    }
}

/// Writes `frame` and counts the bytes written in `written`, also if the future is dropped:
/// `write` is cancel-safe, so a dropped attempt wrote nothing.
async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &[u8],
    written: &mut usize,
) -> std::io::Result<()> {
    while *written < frame.len() {
        let n = writer.write(&frame[*written..]).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        *written += n;
    }
    writer.flush().await
}

/// Terminates the bridge if a write ends after its first byte and before its last one, so the
/// next request never follows half a frame (issue #122).
struct WriteGuard<'a> {
    client: &'a LegacyStdioClient,
    len: usize,
    written: usize,
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        if self.written > 0 && self.written < self.len {
            self.client.terminate(format!(
                "legacy STDIO bridge `{}` terminated: a write was interrupted after {} of {} bytes",
                self.client.name, self.written, self.len
            ));
        }
    }
}

/// Managed async JSON-RPC 2.0 client wrapping a legacy STDIO MCP server subprocess.
pub struct LegacyStdioClient {
    name: String,
    config: LegacyStdioServerConfig,
    /// Killed when the client is dropped; shared with the stdout reader, which kills it on an oversized frame (ADR 0011).
    child: Arc<tokio::sync::Mutex<Child>>,
    /// Why the bridge was terminated by the host, if it was.
    terminated: Arc<Mutex<Option<Termination>>>,
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: PendingMap,
    next_id: AtomicU64,
    exited: Arc<AtomicBool>,
    stdout_reader: tokio::sync::Mutex<tokio::task::JoinHandle<()>>,
    /// Whether the server speaks `2026-07-28`; otherwise it was started with `initialize`.
    modern: AtomicBool,
    /// How much tool list the server may send (ADR 0018).
    tool_list_limits: ToolListLimits,
}

/// The task that reads stdout holds the child as well and ends only with the process, so
/// `kill_on_drop` alone would leave it running.
impl Drop for LegacyStdioClient {
    fn drop(&mut self) {
        kill_child(&self.child);
    }
}

type Discovered = (Vec<DiscoveredLegacyTool>, AccessNotices);

/// Why discovery failed.
enum DiscoveryError {
    /// The process ended or closed a pipe.
    ConnectionLost(String),
    Failed(String),
    /// The tool list exceeded a limit, whose value is `limit`; `message` names it (ADR 0018).
    Limit {
        message: String,
        limit: usize,
    },
}

impl From<DiscoveryError> for String {
    fn from(err: DiscoveryError) -> Self {
        match err {
            DiscoveryError::ConnectionLost(msg)
            | DiscoveryError::Failed(msg)
            | DiscoveryError::Limit { message: msg, .. } => msg,
        }
    }
}

impl fmt::Debug for LegacyStdioClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LegacyStdioClient")
            .field("name", &self.name)
            .field("config", &self.config)
            .field("exited", &self.exited.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl LegacyStdioClient {
    /// Spawns the legacy STDIO MCP subprocess with scoped environment, attaches redacted `stderr`
    /// telemetry draining and `stdout` JSON-RPC multiplexing, finds the protocol version and
    /// reads the tools under `config.discovery_timeout_ms`.
    pub async fn spawn_and_discover(
        name: String,
        config: LegacyStdioServerConfig,
        telemetry: Arc<dyn TelemetrySink>,
    ) -> Result<(Arc<Self>, Vec<DiscoveredLegacyTool>), String> {
        Self::spawn_and_discover_with_limits(name, config, telemetry, ToolListLimits::default())
            .await
    }

    /// Like [`Self::spawn_and_discover`], reading stdout and stderr lines of at most
    /// `limits.max_bytes` (`max_frame_bytes`, ADR 0011 decision 4) and a tool list within
    /// `limits` (ADR 0018). An oversized stdout line terminates the bridge.
    pub async fn spawn_and_discover_with_limits(
        name: String,
        config: LegacyStdioServerConfig,
        telemetry: Arc<dyn TelemetrySink>,
        limits: ToolListLimits,
    ) -> Result<(Arc<Self>, Vec<DiscoveredLegacyTool>), String> {
        config.validate(&name).map_err(|e| e.to_string())?;
        let redactor = build_redactor(&config);
        let timeout_ms = config.discovery_timeout_ms;

        // A tool list over a limit is reported here, from the structured error (ADR 0018).
        let report = |err: DiscoveryError| {
            if let DiscoveryError::Limit { message, limit, .. } = &err {
                telemetry.emit(&resource_limit_event(
                    &format!("legacy:{name}"),
                    *limit,
                    redactor.redact_str(message),
                ));
            }
            String::from(err)
        };
        let discovery = async {
            let spawn = || Self::spawn(&name, &config, &telemetry, limits);
            let client = spawn().await?;
            match client.run_discovery().await {
                Ok(tools) => Ok((client, tools)),
                // Some legacy servers exit if the first message is not `initialize`.
                Err(DiscoveryError::ConnectionLost(msg)) if !client.is_modern() => {
                    client.drain_stdout().await;
                    if client.terminated_error().is_some() {
                        return Err(msg);
                    }
                    drop(client);
                    let client = spawn().await?;
                    let tools = client.run_legacy_discovery().await.map_err(report)?;
                    Ok((client, tools))
                }
                Err(err) => Err(report(err)),
            }
        };
        match tokio::time::timeout(Duration::from_millis(timeout_ms), discovery).await {
            Ok(Ok((client, (tools, notices)))) => {
                notices.report(telemetry.as_ref(), &format!("legacy:{name}"), &redactor);
                Ok((client, tools))
            }
            Ok(Err(msg)) => Err(redactor.redact_str(&msg)),
            Err(_) => Err(format!(
                "legacy STDIO bridge `{name}` discovery timed out after {timeout_ms}ms"
            )),
        }
    }

    /// Starts the process and the tasks that read its output.
    async fn spawn(
        name: &str,
        config: &LegacyStdioServerConfig,
        telemetry: &Arc<dyn TelemetrySink>,
        limits: ToolListLimits,
    ) -> Result<Arc<Self>, String> {
        let redactor = build_redactor(config);
        let max_frame_bytes = limits.max_bytes;

        let mut cmd = Command::new(&config.command);
        cmd.args(&config.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        // Preserve PATH so standard interpreters (python3, node, etc.) resolve cleanly.
        if let Ok(path_val) = std::env::var("PATH") {
            cmd.env("PATH", path_val);
        }
        for var_name in &config.inherit_env {
            if let Ok(val) = std::env::var(var_name) {
                cmd.env(var_name, val);
            }
        }
        for (k, v) in &config.env {
            cmd.env(k, v);
        }
        for (k, v) in &config.secrets {
            cmd.env(k, &**v);
        }
        if let Some(dir) = &config.working_dir {
            cmd.current_dir(dir);
        }

        let mut child = wasmcp_runtime::process::spawn(&mut cmd)
            .await
            .map_err(|e| {
                redactor.redact_str(&format!(
                    "failed to spawn legacy STDIO bridge `{name}` (`{}`): {e}",
                    config.command
                ))
            })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("legacy STDIO bridge `{name}` missing piped stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("legacy STDIO bridge `{name}` missing piped stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| format!("legacy STDIO bridge `{name}` missing piped stderr"))?;

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let exited = Arc::new(AtomicBool::new(false));
        let child = Arc::new(tokio::sync::Mutex::new(child));
        let terminated: Arc<Mutex<Option<Termination>>> = Arc::new(Mutex::new(None));

        // Background stderr drain -> structured redacted `guest.log` telemetry.
        {
            let bridge_comp = format!("legacy:{name}");
            let telemetry_stderr = Arc::clone(telemetry);
            let redactor_stderr = redactor.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                loop {
                    let line = match read_bounded_line(
                        &mut reader,
                        max_frame_bytes,
                        Overflow::DiscardRest,
                    )
                    .await
                    {
                        Ok(LineRead::Line(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                        Ok(LineRead::TooLong { kept }) => {
                            telemetry_stderr.emit(&resource_limit_event(
                                &bridge_comp,
                                max_frame_bytes,
                                "legacy STDIO stderr line truncated",
                            ));
                            format!("{} [truncated]", String::from_utf8_lossy(&kept))
                        }
                        Ok(LineRead::Eof) | Err(_) => break,
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut ev = TelemetryEvent::new(
                        LogLevel::Warn,
                        EventType::GuestLog,
                        "legacy-stderr",
                        "stderr",
                        "legacy_stdio_stderr",
                    );
                    ev.component = Some(bridge_comp.clone());
                    ev.message = Some(trimmed.to_owned());
                    telemetry_stderr.emit_with_redactor(&ev, &redactor_stderr);
                }
            });
        }

        // Background stdout JSON-RPC 2.0 response multiplexer.
        let stdout_reader = {
            let bridge_comp = format!("legacy:{name}");
            let pending_out = Arc::clone(&pending);
            let exited_out = Arc::clone(&exited);
            let telemetry_out = Arc::clone(telemetry);
            let redactor_out = redactor.clone();
            let child_out = Arc::clone(&child);
            let terminated_out = Arc::clone(&terminated);
            let bridge_name = name.to_owned();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut exit_reason = "legacy STDIO process exited unexpectedly".to_owned();
                loop {
                    let line = match read_bounded_line(&mut reader, max_frame_bytes, Overflow::Stop)
                        .await
                    {
                        Ok(LineRead::Line(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                        Ok(LineRead::TooLong { .. }) => {
                            exit_reason = format!(
                                "legacy STDIO bridge `{bridge_name}` terminated: a frame exceeded max_frame_bytes ({max_frame_bytes})"
                            );
                            telemetry_out.emit(&resource_limit_event(
                                &bridge_comp,
                                max_frame_bytes,
                                exit_reason.clone(),
                            ));
                            // An interrupted write may have come first; its reason stays.
                            record_termination(
                                &terminated_out,
                                Termination {
                                    code: FRAME_TOO_LARGE,
                                    message: exit_reason.clone(),
                                },
                            );
                            let _ = child_out.lock().await.start_kill();
                            break;
                        }
                        Ok(LineRead::Eof) | Err(_) => break,
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let parsed: Value = match serde_json::from_str(trimmed) {
                        Ok(v) => v,
                        Err(_) => {
                            let mut ev = TelemetryEvent::new(
                                LogLevel::Warn,
                                EventType::GuestLog,
                                "legacy-stdout",
                                "stdout",
                                "legacy_stdio_non_json",
                            );
                            ev.component = Some(bridge_comp.clone());
                            ev.message = Some(trimmed.to_owned());
                            telemetry_out.emit_with_redactor(&ev, &redactor_out);
                            continue;
                        }
                    };

                    // A request of the server may use the same id as one of ours.
                    if parsed.get("method").is_none()
                        && let Some(id_key) = parsed.get("id").and_then(normalize_json_id)
                        && let Some(tx) = pending_out
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&id_key)
                    {
                        let _ = tx.send(Ok(parsed));
                    }
                }

                // Close under the pending lock: a call either registers before this point and
                // is drained here, or sees `exited` in `register_pending` and never waits.
                let drained: Vec<_> = {
                    let mut pending = pending_out
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    exited_out.store(true, Ordering::SeqCst);
                    pending.drain().collect()
                };
                for (_, tx) in drained {
                    let _ = tx.send(Err(exit_reason.clone()));
                }
            })
        };

        Ok(Arc::new(Self {
            name: name.to_owned(),
            config: config.clone(),
            child,
            terminated,
            stdin: tokio::sync::Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            exited,
            stdout_reader: tokio::sync::Mutex::new(stdout_reader),
            modern: AtomicBool::new(false),
            tool_list_limits: limits,
        }))
    }

    /// Waits until the reader has seen the rest of stdout, so an oversized frame is noticed. A
    /// process that keeps stdout open is not waited for.
    async fn drain_stdout(&self) {
        let mut reader = self.stdout_reader.lock().await;
        let _ = tokio::time::timeout(STDOUT_DRAIN_TIMEOUT, &mut *reader).await;
    }

    fn is_modern(&self) -> bool {
        self.modern.load(Ordering::SeqCst)
    }

    /// `params` with the metadata that a modern server needs.
    fn params(&self, params: Value) -> Value {
        if self.is_modern() {
            modern::with_meta(params, CLIENT_NAME)
        } else {
            params
        }
    }

    /// Returns the configured logical bridge name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the validated bridge configuration.
    #[must_use]
    pub fn config(&self) -> &LegacyStdioServerConfig {
        &self.config
    }

    /// Builds a `Redactor` containing all configured bridge secrets.
    #[must_use]
    pub fn redactor(&self) -> Redactor {
        build_redactor(&self.config)
    }

    /// Returns `true` if the child subprocess has terminated.
    #[must_use]
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Registers a waiter for response `key`, unless the stdout reader has already closed the
    /// bridge (checked under the same lock the reader closes it with).
    fn register_pending(
        &self,
        key: &str,
        tx: oneshot::Sender<Result<Value, String>>,
    ) -> Result<(), String> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.exited.load(Ordering::SeqCst) {
            return Err(self.termination().map_or_else(
                || format!("legacy STDIO bridge `{}` is no longer running", self.name),
                |t| t.message,
            ));
        }
        pending.insert(key.to_owned(), tx);
        Ok(())
    }

    fn termination(&self) -> Option<Termination> {
        self.terminated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The non-retryable error (`FRAME_TOO_LARGE` or `LEGACY_PROCESS_TERMINATED`) if the host
    /// terminated this bridge.
    fn terminated_error(&self) -> Option<RuntimeError> {
        self.termination().map(|t| RuntimeError::Invocation {
            code: t.code.to_owned(),
            message: t.message,
            retryable: false,
        })
    }

    /// Records why the bridge ends, unless an earlier reason exists, and kills the process.
    fn terminate(&self, message: String) {
        record_termination(
            &self.terminated,
            Termination {
                code: LEGACY_PROCESS_TERMINATED,
                message,
            },
        );
        kill_child(&self.child);
    }

    /// Asks with `server/discover` which version the server speaks, then reads its tools.
    async fn run_discovery(&self) -> Result<Discovered, DiscoveryError> {
        let probe = self.send_request("server/discover", modern::with_meta(json!({}), CLIENT_NAME));
        let budget = Duration::from_millis(self.config.discovery_timeout_ms / 2);
        let era = match tokio::time::timeout(budget, probe).await {
            Ok(Ok(response)) => modern::detect_era(&response),
            Ok(Err(msg)) => return Err(DiscoveryError::ConnectionLost(msg)),
            Err(_) => Era::Legacy,
        };
        match era {
            Era::Modern => {
                self.modern.store(true, Ordering::SeqCst);
                self.read_tools().await
            }
            Era::Legacy => self.run_legacy_discovery().await,
            Era::Refused(reason) => Err(DiscoveryError::Failed(reason)),
        }
    }

    async fn run_legacy_discovery(&self) -> Result<Discovered, DiscoveryError> {
        // 1. initialize
        let init_resp = self
            .send_request(
                "initialize",
                json!({
                    "protocolVersion": REMOTE_MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": CLIENT_NAME,
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
            .await
            .map_err(DiscoveryError::ConnectionLost)?;
        if let Some(err) = init_resp.get("error") {
            return Err(DiscoveryError::Failed(format!(
                "legacy initialize error: {err}"
            )));
        }

        // 2. notifications/initialized
        self.send_notification("notifications/initialized", None)
            .await
            .map_err(DiscoveryError::ConnectionLost)?;

        // 3. tools/list
        self.read_tools().await
    }

    /// Reads all pages of `tools/list` within the limits of ADR 0018 and returns their entries.
    async fn read_pages(&self) -> Result<Vec<Value>, DiscoveryError> {
        let mut pages = ToolPages::new(self.tool_list_limits);
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let response = self
                .send_request("tools/list", self.params(params))
                .await
                .map_err(DiscoveryError::ConnectionLost)?;
            if self.is_modern()
                && response.get("error").is_none()
                && let Some(result) = response.get("result")
            {
                modern::check_result_type(result, "LEGACY_PROTOCOL_ERROR")
                    .map_err(|err| DiscoveryError::Failed(format!("legacy tools/list: {err}")))?;
            }
            let next = pages.add(response).map_err(|err| {
                let message = format!("legacy STDIO bridge `{}`: {err}", self.name);
                match err.limit() {
                    Some((_, limit)) => DiscoveryError::Limit { message, limit },
                    None => DiscoveryError::Failed(message),
                }
            })?;
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(pages.into_tools()),
            }
        }
    }

    async fn read_tools(&self) -> Result<Discovered, DiscoveryError> {
        let tools_arr = self.read_pages().await?;
        let mut discovered = Vec::with_capacity(tools_arr.len());
        let mut review =
            AccessReview::new(self.config.trust_annotations, &self.config.access_levels);
        for item in &tools_arr {
            let Some(remote_name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let input_schema = item
                .get("inputSchema")
                .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".to_owned()))
                .unwrap_or_else(|| r#"{"type":"object"}"#.to_owned());
            let output_schema = item
                .get("outputSchema")
                .and_then(|v| serde_json::to_string(v).ok());

            let annotations = item.get("annotations");
            let idempotent = annotations
                .and_then(|a| a.get("idempotentHint"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let open_world = annotations
                .and_then(|a| a.get("openWorldHint"))
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let claimed = access::claimed_by_annotations(annotations);
            let access_level = review.level(remote_name, claimed);

            if let Some(cap) = self.config.max_access_level
                && access_level > cap
            {
                continue;
            }

            let catalog_name = match &self.config.tool_prefix {
                Some(prefix) if !prefix.trim().is_empty() => {
                    format!("{}_{}", prefix.trim(), remote_name)
                }
                _ => remote_name.to_owned(),
            };

            discovered.push(DiscoveredLegacyTool {
                remote_tool_name: remote_name.to_owned(),
                metadata: ToolMetadata {
                    name: catalog_name,
                    description,
                    input_schema,
                    output_schema,
                    access_level,
                    idempotent,
                    open_world,
                    supports_dry_run: false,
                    requires_approval: access_level == AccessLevel::Destructive,
                },
            });
        }

        Ok((discovered, review.finish()))
    }

    /// Invokes a tool on the wrapped legacy STDIO MCP server with wall-clock timeout and
    /// cooperative `notifications/cancelled` propagation.
    pub async fn call_tool(
        &self,
        remote_tool_name: &str,
        arguments: &Value,
        cancel: &CancellationHandle,
    ) -> Result<LegacyCallResult, RuntimeError> {
        let start = Instant::now();
        let redactor = self.redactor();

        if cancel.is_cancelled() {
            return Err(RuntimeError::Cancelled(
                "cancelled before legacy STDIO invocation".to_owned(),
            ));
        }
        if let Some(err) = self.terminated_error() {
            return Err(err);
        }
        if self.has_exited() {
            return Err(RuntimeError::Invocation {
                code: "LEGACY_PROCESS_EXITED".to_owned(),
                message: format!("legacy STDIO bridge `{}` is no longer running", self.name),
                retryable: true,
            });
        }

        // One deadline for the lock on stdin, the write and the response (issue #122).
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(self.config.call_timeout_ms);
        let req_id_num = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req_id_key = req_id_num.to_string();
        let (tx, rx) = oneshot::channel();
        if self.register_pending(&req_id_key, tx).is_err() {
            return Err(self
                .terminated_error()
                .unwrap_or_else(|| RuntimeError::Invocation {
                    code: "LEGACY_PROCESS_EXITED".to_owned(),
                    message: format!("legacy STDIO bridge `{}` is no longer running", self.name),
                    retryable: true,
                }));
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": req_id_num,
            "method": "tools/call",
            "params": self.params(json!({
                "name": remote_tool_name,
                "arguments": arguments
            }))
        });
        let written = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Abandoned::Cancelled),
            res = tokio::time::timeout_at(deadline, self.write_json_line(&payload)) => {
                res.map_err(|_| Abandoned::TimedOut)
            }
        };
        match written {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                self.forget(&req_id_key);
                if let Some(terminated) = self.terminated_error() {
                    return Err(terminated);
                }
                return Err(RuntimeError::Invocation {
                    code: "LEGACY_PROCESS_EXITED".to_owned(),
                    message: redactor.redact_str(&err),
                    retryable: true,
                });
            }
            // The request did not reach the server whole, so there is nothing to cancel.
            Err(abandoned) => {
                self.forget(&req_id_key);
                return Err(self.abandoned_error(abandoned));
            }
        }

        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(self.abandon(&req_id_key, req_id_num, Abandoned::Cancelled).await);
            }
            timed = tokio::time::timeout_at(deadline, rx) => {
                match timed {
                    Ok(Ok(Ok(val))) => val,
                    Ok(Ok(Err(msg))) => {
                        if let Some(err) = self.terminated_error() {
                            return Err(err);
                        }
                        return Err(RuntimeError::Invocation {
                            code: "LEGACY_PROCESS_EXITED".to_owned(),
                            message: redactor.redact_str(&msg),
                            retryable: true,
                        });
                    }
                    Ok(Err(_)) => {
                        return Err(RuntimeError::Invocation {
                            code: "LEGACY_PROCESS_EXITED".to_owned(),
                            message: format!("legacy STDIO bridge `{}` closed response channel", self.name),
                            retryable: true,
                        });
                    }
                    Err(_) => {
                        return Err(self.abandon(&req_id_key, req_id_num, Abandoned::TimedOut).await);
                    }
                }
            }
        };

        if let Some(err_obj) = response.get("error") {
            let msg = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("legacy JSON-RPC error");
            return Err(RuntimeError::Invocation {
                code: "LEGACY_JSONRPC_ERROR".to_owned(),
                message: redactor.redact_str(msg),
                retryable: false,
            });
        }

        let Some(result) = response.get("result") else {
            return Err(RuntimeError::Invocation {
                code: "LEGACY_PROTOCOL_ERROR".to_owned(),
                message: "legacy STDIO response missing `result` object".to_owned(),
                retryable: true,
            });
        };

        if self.is_modern() {
            modern::check_result_type(result, "LEGACY_PROTOCOL_ERROR")?;
        }

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = extract_mcp_result_text(result);
        let redacted_text = redactor.redact_str(&text);

        if is_error {
            return Err(RuntimeError::Invocation {
                code: "LEGACY_TOOL_ERROR".to_owned(),
                message: redacted_text,
                retryable: false,
            });
        }

        Ok(LegacyCallResult {
            output_json: redacted_text,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }

    async fn send_request(&self, method: &str, params: Value) -> Result<Value, String> {
        let req_id_num = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req_id_key = req_id_num.to_string();
        let (tx, rx) = oneshot::channel();
        self.register_pending(&req_id_key, tx)?;

        let payload = json!({
            "jsonrpc": "2.0",
            "id": req_id_num,
            "method": method,
            "params": params
        });
        if let Err(err) = self.write_json_line(&payload).await {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&req_id_key);
            return Err(err);
        }

        rx.await
            .map_err(|_| "legacy STDIO response channel dropped".to_owned())?
    }

    async fn send_notification(&self, method: &str, params: Option<Value>) -> Result<(), String> {
        let payload = match params {
            Some(p) => json!({ "jsonrpc": "2.0", "method": method, "params": p }),
            None => json!({ "jsonrpc": "2.0", "method": method }),
        };
        self.write_json_line(&payload).await
    }

    /// Removes the waiter for `key`; returns whether it was still there, that is, whether the
    /// response has not arrived.
    fn forget(&self, key: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key)
            .is_some()
    }

    fn abandoned_error(&self, abandoned: Abandoned) -> RuntimeError {
        match abandoned {
            Abandoned::Cancelled => {
                RuntimeError::Cancelled("legacy STDIO invocation cancelled by client".to_owned())
            }
            Abandoned::TimedOut => RuntimeError::Timeout {
                timeout_ms: self.config.call_timeout_ms,
            },
        }
    }

    /// Gives up a request that the server received: tells it with `notifications/cancelled`,
    /// for at most [`CANCEL_NOTIFY_TIMEOUT`], unless the response has arrived already.
    async fn abandon(&self, key: &str, request_id: u64, abandoned: Abandoned) -> RuntimeError {
        if self.forget(key) {
            let _ = tokio::time::timeout(
                CANCEL_NOTIFY_TIMEOUT,
                self.send_notification(
                    "notifications/cancelled",
                    Some(json!({ "requestId": request_id })),
                ),
            )
            .await;
        }
        self.abandoned_error(abandoned)
    }

    /// Writes one frame. The future may be dropped at any point; see [`WriteGuard`].
    async fn write_json_line(&self, value: &Value) -> Result<(), String> {
        let mut line =
            serde_json::to_vec(value).map_err(|e| format!("JSON serialization error: {e}"))?;
        line.push(b'\n');
        if let Some(t) = self.termination() {
            return Err(t.message);
        }
        let mut stdin = self.stdin.lock().await;
        // The write before this one may have been interrupted while this one waited.
        if let Some(t) = self.termination() {
            return Err(t.message);
        }
        let mut guard = WriteGuard {
            client: self,
            len: line.len(),
            written: 0,
        };
        write_frame(&mut *stdin, &line, &mut guard.written)
            .await
            .map_err(|e| format!("failed writing to legacy STDIO stdin: {e}"))
    }
}

fn build_redactor(config: &LegacyStdioServerConfig) -> Redactor {
    let mut redactor = Redactor::new();
    for secret in config.secrets.values() {
        redactor.register_secret(secret.clone());
    }
    redactor
}

fn normalize_json_id(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_mcp_result_text(result: &Value) -> String {
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        let texts: Vec<&str> = content
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    if let Some(structured) = result.get("structuredContent") {
        return serde_json::to_string(structured).unwrap_or_else(|_| "{}".to_owned());
    }
    serde_json::to_string(result).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    /// Answers discovery and appends every line it reads to the file `$OUT`.
    const RECORDING_SERVER: &str = r#"
while read -r line; do
  printf '%s\n' "$line" >> "$OUT"
  id=${line##*\"id\":}; id=${id%%[,\}]*}
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"s","version":"1"}}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":'$id',"result":{"tools":[{"name":"t","inputSchema":{"type":"object"}}]}}' ;;
    *'"id"'*) echo '{"jsonrpc":"2.0","id":'$id',"error":{"code":-32601,"message":"unknown"}}' ;;
  esac
done
"#;

    async fn recording_client(
        out: &std::path::Path,
        call_timeout_ms: u64,
    ) -> Arc<LegacyStdioClient> {
        let toml =
            format!("[legacy_stdio.s]\ncommand = \"sh\"\ncall_timeout_ms = {call_timeout_ms}");
        let mut config = crate::HostConfigFile::parse_toml(&toml)
            .expect("config")
            .legacy_stdio
            .remove("s")
            .expect("server");
        config.args = vec!["-c".to_owned(), RECORDING_SERVER.to_owned()];
        config.env = BTreeMap::from([("OUT".to_owned(), out.to_string_lossy().into_owned())]);
        let sink = Arc::new(wasmcp_telemetry::BufferSink::new());
        let (client, _) = LegacyStdioClient::spawn_and_discover("s".to_owned(), config, sink)
            .await
            .expect("discovery");
        client
    }

    // stdio-write-timeout AC-3: notifications/cancelled is not sent once the response has arrived, and is sent while it is awaited
    #[cfg(unix)]
    #[tokio::test]
    async fn no_notification_after_the_response() {
        let dir = tempfile::TempDir::new().expect("dir");
        let out = dir.path().join("lines");
        let client = recording_client(&out, 30_000).await;

        // The reader has taken the waiter for 900: its response arrived.
        let err = client.abandon("900", 900, Abandoned::TimedOut).await;
        assert!(matches!(err, RuntimeError::Timeout { .. }), "{err:?}");
        let (tx, _rx) = oneshot::channel();
        client.register_pending("901", tx).expect("register");
        let err = client.abandon("901", 901, Abandoned::Cancelled).await;
        assert!(matches!(err, RuntimeError::Cancelled(_)), "{err:?}");

        // The server reads in order, so once 901 is there, 900 would be there before it.
        let deadline = Instant::now() + Duration::from_secs(5);
        let lines = loop {
            let lines = std::fs::read_to_string(&out).unwrap_or_default();
            if lines.contains("\"requestId\":901") || Instant::now() > deadline {
                break lines;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(lines.contains("\"requestId\":901"), "{lines}");
        assert!(!lines.contains("\"requestId\":900"), "{lines}");
    }

    // stdio-write-timeout AC-4: a write dropped in the middle of a frame knows how many bytes it wrote
    #[tokio::test]
    async fn a_dropped_write_counts_its_bytes() {
        let (mut writer, _reader) = tokio::io::duplex(64);
        let frame = vec![b'x'; 1000];
        let mut written = 0;
        let res = tokio::time::timeout(
            Duration::from_millis(50),
            write_frame(&mut writer, &frame, &mut written),
        )
        .await;
        assert!(res.is_err());
        assert_eq!(written, 64);
    }

    // stdio-write-timeout AC-4: a frame that fits is written whole, and a dropped wait for room writes nothing
    #[tokio::test]
    async fn a_frame_that_fits_is_written_whole() {
        let (mut writer, mut reader) = tokio::io::duplex(64);
        let mut written = 0;
        write_frame(&mut writer, b"hello\n", &mut written)
            .await
            .expect("write");
        assert_eq!(written, 6);

        let full = vec![b'y'; 58];
        let mut written_full = 0;
        write_frame(&mut writer, &full, &mut written_full)
            .await
            .expect("fill");
        let mut blocked = 0;
        let res = tokio::time::timeout(
            Duration::from_millis(50),
            write_frame(&mut writer, b"z\n", &mut blocked),
        )
        .await;
        assert!(res.is_err());
        assert_eq!(blocked, 0);

        let mut buf = vec![0; 64];
        reader.read_exact(&mut buf).await.expect("read");
        assert_eq!(&buf[..6], b"hello\n");
    }
    // stdio-write-timeout AC-3: a notification that cannot be written delays a timed-out or cancelled result by at most 500 ms and leaves the bridge usable
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_blocked_notification_is_given_up_after_500_ms() {
        let dir = tempfile::TempDir::new().expect("dir");
        let client = recording_client(&dir.path().join("lines"), 30_000).await;
        for (id, abandoned) in [(902, Abandoned::TimedOut), (903, Abandoned::Cancelled)] {
            let key = id.to_string();
            let (tx, _rx) = oneshot::channel();
            client.register_pending(&key, tx).expect("register");

            // Another write holds stdin, as a write into a full pipe would.
            let stdin = client.stdin.lock().await;
            let begin = Instant::now();
            let err = client.abandon(&key, id, abandoned).await;
            let elapsed = begin.elapsed();
            drop(stdin);
            assert!(
                matches!(
                    err,
                    RuntimeError::Timeout { .. } | RuntimeError::Cancelled(_)
                ),
                "{err:?}"
            );
            assert!(elapsed >= CANCEL_NOTIFY_TIMEOUT, "{elapsed:?}");
            assert!(
                elapsed < CANCEL_NOTIFY_TIMEOUT + Duration::from_millis(1500),
                "{elapsed:?}"
            );
        }
        assert!(client.termination().is_none());
    }

    // stdio-write-timeout AC-1: a call that waits for stdin ends after its own call_timeout_ms and leaves the bridge usable
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn waiting_for_stdin_ends_after_the_call_timeout() {
        let dir = tempfile::TempDir::new().expect("dir");
        let client = recording_client(&dir.path().join("lines"), 300).await;
        let stdin = client.stdin.lock().await;
        let begin = Instant::now();
        let res = client
            .call_tool("t", &json!({}), &CancellationHandle::new())
            .await;
        let elapsed = begin.elapsed();
        drop(stdin);
        assert!(
            matches!(res, Err(RuntimeError::Timeout { timeout_ms: 300 })),
            "{res:?}"
        );
        assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(300 + 1500), "{elapsed:?}");
        assert!(client.termination().is_none());
    }

    // stdio-write-timeout AC-2: cancelling a call that waits for stdin ends it at once
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_a_wait_for_stdin_ends_it_at_once() {
        let dir = tempfile::TempDir::new().expect("dir");
        let client = recording_client(&dir.path().join("lines"), 30_000).await;
        let stdin = client.stdin.lock().await;
        let cancel = CancellationHandle::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let begin = Instant::now();
        let res = client.call_tool("t", &json!({}), &cancel).await;
        let elapsed = begin.elapsed();
        drop(stdin);
        assert!(matches!(res, Err(RuntimeError::Cancelled(_))), "{res:?}");
        assert!(elapsed < Duration::from_millis(100 + 1500), "{elapsed:?}");
        assert!(client.termination().is_none());
    }

    // stdio-write-timeout AC-4: the first reason of a termination stays, in either order
    #[test]
    fn the_first_termination_reason_stays() {
        for (first, second) in [
            (FRAME_TOO_LARGE, LEGACY_PROCESS_TERMINATED),
            (LEGACY_PROCESS_TERMINATED, FRAME_TOO_LARGE),
        ] {
            let store = Mutex::new(None);
            for code in [first, second] {
                record_termination(
                    &store,
                    Termination {
                        code,
                        message: code.to_owned(),
                    },
                );
            }
            let kept = store.lock().expect("lock").clone().expect("termination");
            assert_eq!(kept.code, first);
            assert_eq!(kept.message, first);
        }
    }
}
