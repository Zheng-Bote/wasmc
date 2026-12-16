mod secret;

use std::fmt;
use std::io::{self, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};

pub use secret::SecretString;

/// Current SemVer schema version for emitted telemetry JSON records.
pub const SCHEMA_VERSION: &str = "1.0.0";

/// Redaction placeholder replacing sensitive values prior to serialization.
pub const REDACTED: &str = "[REDACTED]";

/// Severity level for structured telemetry events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// Standardized event taxonomy from `docs/requirements.md` §18.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventType {
    #[serde(rename = "tool.invoke")]
    ToolInvoke,
    #[serde(rename = "tool.complete")]
    ToolComplete,
    #[serde(rename = "policy.deny")]
    PolicyDeny,
    /// The server started without an active Agent Profile, so every installed tool is exposed
    /// (ADR 0006 decision 2).
    #[serde(rename = "policy.no_profile")]
    PolicyNoProfile,
    #[serde(rename = "guardrail.trigger")]
    GuardrailTrigger,
    #[serde(rename = "approval.requested")]
    ApprovalRequested,
    /// An operator confirmed a pending approval out of band.
    #[serde(rename = "approval.confirmed")]
    ApprovalConfirmed,
    /// An operator rejected a pending approval out of band.
    #[serde(rename = "approval.rejected")]
    ApprovalRejected,
    /// A pending approval expired without being used.
    #[serde(rename = "approval.expired")]
    ApprovalExpired,
    #[serde(rename = "error.occurred")]
    ErrorOccurred,
    #[serde(rename = "guest.log")]
    GuestLog,
    /// A component ran an operator-configured program, or was refused (ADR 0014).
    #[serde(rename = "program.run")]
    ProgramRun,
    /// A network listener was exposed on a non-loopback address without client
    /// authentication via `--insecure-bind` (ADR 0003).
    #[serde(rename = "security.insecure_bind")]
    SecurityInsecureBind,
    /// An AOT artifact was recompiled from the verified `.wasm` and its digest re-pinned
    /// because it was missing, tampered with, or not pinned yet (ADR 0005).
    #[serde(rename = "security.artifact_repinned")]
    SecurityArtifactRepinned,
    /// The registry root or `config.toml` is more permissive than `0700` / `0600`, which the
    /// verify-on-load trust model relies on (ADR 0005 decision 3).
    #[serde(rename = "security.registry_permissions")]
    SecurityRegistryPermissions,
    /// A component carries a deprecated `wasmcp-v1` signature that does not cover its manifest
    /// (ADR 0005 decision 4).
    #[serde(rename = "security.signature_deprecated")]
    SecuritySignatureDeprecated,
    /// The local approval channel was not created (unsafe `run/` directory, bind failure) or
    /// refused a peer whose UID differs from the registry owner (ADR 0008, ADR 0009).
    #[serde(rename = "security.approval_channel")]
    SecurityApprovalChannel,
    /// A component of an older ABI read a key of `[config] secret_keys` in plaintext (ADR 0013).
    #[serde(rename = "security.secret_read_deprecated")]
    SecuritySecretReadDeprecated,
    /// A host store refused a new entry because it is full, the shadow recorder dropped its
    /// first record, or a bridged frame exceeded `max_frame_bytes` (ADR 0011).
    #[serde(rename = "resource.limit_reached")]
    ResourceLimitReached,
}

/// Builds the `WARN` `resource.limit_reached` event (ADR 0011). `source` names the store
/// (`approvals`, `scoped_sessions`, ...) or the frame source (`legacy:<name>`, `stdio`, ...)
/// and is reported as `component`.
#[must_use]
pub fn resource_limit_event(
    source: &str,
    limit: usize,
    message: impl Into<String>,
) -> TelemetryEvent {
    let nanos = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let trace = format!("{nanos:032x}");
    let mut event = TelemetryEvent::new(
        LogLevel::Warn,
        EventType::ResourceLimitReached,
        trace.clone(),
        trace.get(16..).unwrap_or(&trace).to_owned(),
        "resource_limit_reached",
    );
    event.component = Some(source.to_owned());
    event.message = Some(format!("{} (limit {limit})", message.into()));
    event
}

/// Structured, correlation-ID-linked telemetry event emitted as compact JSON to `stderr`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub schema_version: String,
    pub timestamp: String,
    pub level: LogLevel,
    pub event_type: EventType,
    pub trace_id: String,
    pub span_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuel_consumed: Option<u64>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl TelemetryEvent {
    /// Creates a new telemetry event stamped with the current UTC time and schema version.
    #[must_use]
    pub fn new(
        level: LogLevel,
        event_type: EventType,
        trace_id: impl Into<String>,
        span_id: impl Into<String>,
        status: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION.to_owned(),
            timestamp: format_utc_rfc3339(SystemTime::now()),
            level,
            event_type,
            trace_id: trace_id.into(),
            span_id: span_id.into(),
            parent_span_id: None,
            correlation_id: None,
            session_id: None,
            agent_profile: None,
            component: None,
            tool: None,
            access_level: None,
            duration_ms: None,
            fuel_consumed: None,
            status: status.into(),
            message: None,
        }
    }

    /// Returns a copy of this event with all free-text fields scrubbed by `redactor`.
    #[must_use]
    pub fn redacted(&self, redactor: &Redactor) -> Self {
        Self {
            schema_version: self.schema_version.clone(),
            timestamp: self.timestamp.clone(),
            level: self.level,
            event_type: self.event_type,
            trace_id: redactor.redact_str(&self.trace_id),
            span_id: redactor.redact_str(&self.span_id),
            parent_span_id: self
                .parent_span_id
                .as_deref()
                .map(|s| redactor.redact_str(s)),
            correlation_id: self
                .correlation_id
                .as_deref()
                .map(|s| redactor.redact_str(s)),
            session_id: self.session_id.as_deref().map(|s| redactor.redact_str(s)),
            agent_profile: self
                .agent_profile
                .as_deref()
                .map(|s| redactor.redact_str(s)),
            component: self.component.as_deref().map(|s| redactor.redact_str(s)),
            tool: self.tool.as_deref().map(|s| redactor.redact_str(s)),
            access_level: self.access_level.as_deref().map(|s| redactor.redact_str(s)),
            duration_ms: self.duration_ms,
            fuel_consumed: self.fuel_consumed,
            status: redactor.redact_str(&self.status),
            message: self.message.as_deref().map(|s| redactor.redact_str(s)),
        }
    }
}

struct BuiltinPatterns {
    bearer: Regex,
    known_tokens: Regex,
    kv_secrets: Regex,
}

fn builtin_patterns() -> &'static BuiltinPatterns {
    static PATTERNS: OnceLock<BuiltinPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| BuiltinPatterns {
        bearer: Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}")
            .expect("valid bearer redaction regex"),
        known_tokens: Regex::new(
            r"\b(?:sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16})\b",
        )
        .expect("valid known-token redaction regex"),
        kv_secrets: Regex::new(
            r#"(?i)\b(password|passwd|secret|api[_-]?key|access[_-]?token|auth[_-]?token)(\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;]+)"#,
        )
        .expect("valid key-value secret redaction regex"),
    })
}

/// Scrubs registered secret values, Bearer tokens, and common credential patterns.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    secrets: Vec<SecretString>,
}

impl Redactor {
    /// Creates a redactor with built-in credential patterns and no registered literal secrets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a redactor pre-populated with secret values (ignoring empty or very short values).
    #[must_use]
    pub fn with_secrets<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<SecretString>,
    {
        let mut redactor = Self::new();
        for secret in secrets {
            redactor.register_secret(secret);
        }
        redactor
    }

    /// Registers an exact secret value to be replaced with `[REDACTED]`.
    /// Values shorter than 4 characters are ignored to avoid corrupting normal text.
    pub fn register_secret(&mut self, secret: impl Into<SecretString>) {
        let s = secret.into();
        if s.len() >= 4 && !self.secrets.contains(&s) {
            self.secrets.push(s);
            // Sort longest-first so shorter substrings cannot leave fragments behind.
            self.secrets
                .sort_by_key(|item| std::cmp::Reverse(item.len()));
        }
    }

    /// Returns `input` with all registered secrets and credential patterns redacted.
    #[must_use]
    pub fn redact_str(&self, input: &str) -> String {
        let mut out = input.to_owned();
        for secret in &self.secrets {
            if out.contains(&**secret) {
                out = out.replace(&**secret, REDACTED);
            }
        }
        let patterns = builtin_patterns();
        let out = patterns
            .bearer
            .replace_all(&out, format!("Bearer {REDACTED}"));
        let out = patterns.known_tokens.replace_all(&out, REDACTED);
        let out = patterns
            .kv_secrets
            .replace_all(&out, format!("$1$2{REDACTED}"));
        out.into_owned()
    }
}

/// Destination for structured JSON telemetry events.
pub trait TelemetrySink: Send + Sync + fmt::Debug {
    /// Emits a telemetry event (implementations must apply redaction and never write to `stdout`).
    fn emit(&self, event: &TelemetryEvent);

    /// Emits an event after applying an additional invocation-scoped `Redactor`.
    fn emit_with_redactor(&self, event: &TelemetryEvent, redactor: &Redactor) {
        self.emit(&event.redacted(redactor));
    }
}

/// Emits compact newline-delimited JSON events strictly to `stderr`.
#[derive(Debug, Default)]
pub struct StderrSink {
    redactor: Redactor,
}

impl StderrSink {
    /// Creates a `stderr` sink with built-in credential redaction.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a `stderr` sink with additional pre-registered secret values.
    #[must_use]
    pub fn with_redactor(redactor: Redactor) -> Self {
        Self { redactor }
    }
}

impl TelemetrySink for StderrSink {
    fn emit(&self, event: &TelemetryEvent) {
        let safe = event.redacted(&self.redactor);
        if let Ok(line) = serde_json::to_string(&safe) {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "{line}");
        }
    }
}

/// Emits compact newline-delimited JSON events to an injected `Write` sink.
pub struct WriterSink<W: Write + Send> {
    writer: Mutex<W>,
    redactor: Redactor,
}

impl<W: Write + Send> fmt::Debug for WriterSink<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterSink")
            .field("redactor", &self.redactor)
            .finish_non_exhaustive()
    }
}

impl<W: Write + Send> WriterSink<W> {
    /// Creates a sink backed by `writer` and `redactor`.
    #[must_use]
    pub fn new(writer: W, redactor: Redactor) -> Self {
        Self {
            writer: Mutex::new(writer),
            redactor,
        }
    }

    /// Consumes the sink and returns the underlying writer.
    ///
    /// # Panics
    /// Panics if the internal mutex was poisoned.
    #[must_use]
    pub fn into_inner(self) -> W {
        self.writer
            .into_inner()
            .expect("telemetry writer mutex poisoned")
    }
}

impl<W: Write + Send> TelemetrySink for WriterSink<W> {
    fn emit(&self, event: &TelemetryEvent) {
        let safe = event.redacted(&self.redactor);
        if let Ok(line) = serde_json::to_string(&safe)
            && let Ok(mut guard) = self.writer.lock()
        {
            let _ = writeln!(guard, "{line}");
        }
    }
}

/// Thread-safe in-memory telemetry sink for deterministic test verification.
#[derive(Debug, Default)]
pub struct BufferSink {
    lines: Mutex<Vec<String>>,
    redactor: Redactor,
}

impl BufferSink {
    /// Creates an empty in-memory telemetry sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a sink with an initial redactor.
    #[must_use]
    pub fn with_redactor(redactor: Redactor) -> Self {
        Self {
            lines: Mutex::new(Vec::new()),
            redactor,
        }
    }

    /// Returns all emitted raw JSON lines.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Returns all emitted events deserialized back into `TelemetryEvent`.
    #[must_use]
    pub fn events(&self) -> Vec<TelemetryEvent> {
        self.lines()
            .into_iter()
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }
}

impl TelemetrySink for BufferSink {
    fn emit(&self, event: &TelemetryEvent) {
        let safe = event.redacted(&self.redactor);
        if let Ok(line) = serde_json::to_string(&safe)
            && let Ok(mut guard) = self.lines.lock()
        {
            guard.push(line);
        }
    }
}

/// Formats a `SystemTime` as a UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
#[must_use]
pub fn format_utc_rfc3339(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = duration.as_secs();
    let millis = duration.subsec_millis();

    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> (year, month, day)).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}
