use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use wasmcp_telemetry::{
    EventType, LogLevel, Redactor, SecretString, TelemetryEvent, TelemetrySink,
};
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxView, WasiView};

use crate::bindings::agent_bindings::wasmcp::agent::{
    config as agent_wit_config, logging as agent_wit_logging, types as agent_wit_types,
};
use crate::bindings::program_bindings::wasmcp::program::programs as wit_programs;
use crate::bindings::wasmcp::tool::{
    config as wit_config, http as wit_http, logging as wit_logging, postgres as wit_postgres,
    sqlite as wit_sqlite, types as wit_types,
};
use crate::http::{HostHttpClient, HostHttpRequest, HostSecretHeader, SecretFormat};
use crate::postgres::{
    ScopedPostgresDb, execute_mutation as execute_pg_mutation, execute_query as execute_pg_query,
};
use crate::program::{ProgramError, ProgramScope};
use crate::sqlite::{ScopedSqliteDb, execute_mutation, execute_query};
use crate::wasi::OutboundAllowEntry;

/// Reason an active invocation's epoch callback or limiter aborted execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    Timeout,
    Cancelled,
    MemoryLimit,
}

/// Wrapper around `StoreLimits` that records when a linear-memory or table cap was hit.
pub(crate) struct TrackingLimiter {
    inner: StoreLimits,
    abort_reason: Arc<Mutex<Option<AbortReason>>>,
}

impl ResourceLimiter for TrackingLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        if !allowed
            && let Ok(mut guard) = self.abort_reason.lock()
            && guard.is_none()
        {
            *guard = Some(AbortReason::MemoryLimit);
        }
        Ok(allowed)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let allowed = self.inner.table_growing(current, desired, maximum)?;
        if !allowed
            && let Ok(mut guard) = self.abort_reason.lock()
            && guard.is_none()
        {
            *guard = Some(AbortReason::MemoryLimit);
        }
        Ok(allowed)
    }
}

/// Per-invocation Wasmtime `Store` state holding isolated WASI, limits, config, and logging context.
pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    pub(crate) limits: TrackingLimiter,
    scoped_config: HashMap<String, SecretString>,
    secret_keys: HashSet<String>,
    secrets_readable: bool,
    warned_keys: HashSet<String>,
    sqlite_dbs: HashMap<String, ScopedSqliteDb>,
    postgres_dbs: HashMap<String, ScopedPostgresDb>,
    http_client: Arc<HostHttpClient>,
    outbound_allowlist: Vec<OutboundAllowEntry>,
    programs: ProgramScope,
    dry_run: bool,
    redactor: Redactor,
    telemetry: Arc<dyn TelemetrySink>,
    trace_id: String,
    span_id: String,
    component_id: String,
    tool_name: String,
    pub(crate) deadline: Instant,
    pub(crate) cancel_flag: Arc<AtomicBool>,
    pub(crate) abort_reason: Arc<Mutex<Option<AbortReason>>>,
}

impl fmt::Debug for HostState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostState")
            .field("trace_id", &self.trace_id)
            .field("span_id", &self.span_id)
            .field("component_id", &self.component_id)
            .field("tool_name", &self.tool_name)
            .finish_non_exhaustive()
    }
}

/// Construction parameters for `HostState`.
#[derive(Debug)]
pub struct HostStateConfig {
    pub max_memory_bytes: usize,
    pub scoped_config: HashMap<String, SecretString>,
    /// Keys of `[config] secret_keys`.
    pub secret_keys: HashSet<String>,
    /// True for components of an older ABI, which may still read secret keys (ADR 0013).
    pub secrets_readable: bool,
    pub sqlite_dbs: HashMap<String, ScopedSqliteDb>,
    pub postgres_dbs: HashMap<String, ScopedPostgresDb>,
    pub http_client: Arc<HostHttpClient>,
    pub outbound_allowlist: Vec<OutboundAllowEntry>,
    /// Programs this call may start (ADR 0014).
    pub programs: ProgramScope,
    /// Host-enforced dry run (ADR 0010): every effect-producing host call is refused. The
    /// capabilities passed in must already be reduced (read-only databases, no allowlist).
    pub dry_run: bool,
    pub redactor: Redactor,
    pub telemetry: Arc<dyn TelemetrySink>,
    pub trace_id: String,
    pub span_id: String,
    pub component_id: String,
    pub tool_name: String,
    pub deadline: Instant,
    pub cancel_flag: Arc<AtomicBool>,
    pub abort_reason: Arc<Mutex<Option<AbortReason>>>,
}

impl HostState {
    /// Creates an isolated per-invocation `HostState`.
    #[must_use]
    pub fn new(wasi: WasiCtx, cfg: HostStateConfig) -> Self {
        let inner = StoreLimitsBuilder::new()
            .memory_size(cfg.max_memory_bytes)
            .build();
        let limits = TrackingLimiter {
            inner,
            abort_reason: Arc::clone(&cfg.abort_reason),
        };
        Self {
            wasi,
            table: ResourceTable::new(),
            limits,
            scoped_config: cfg.scoped_config,
            secret_keys: cfg.secret_keys,
            secrets_readable: cfg.secrets_readable,
            warned_keys: HashSet::new(),
            sqlite_dbs: cfg.sqlite_dbs,
            postgres_dbs: cfg.postgres_dbs,
            http_client: cfg.http_client,
            outbound_allowlist: cfg.outbound_allowlist,
            programs: cfg.programs,
            dry_run: cfg.dry_run,
            redactor: cfg.redactor,
            telemetry: cfg.telemetry,
            trace_id: cfg.trace_id,
            span_id: cfg.span_id,
            component_id: cfg.component_id,
            tool_name: cfg.tool_name,
            deadline: cfg.deadline,
            cancel_flag: cfg.cancel_flag,
            abort_reason: cfg.abort_reason,
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    /// Reads a config value for a guest, whichever ABI it uses.
    pub(crate) fn read_config(&mut self, key: &str) -> Option<String> {
        let value = self.scoped_config.get(key)?;
        if self.secret_keys.contains(key) {
            if !self.secrets_readable {
                return None;
            }
            if self.warned_keys.insert(key.to_owned()) {
                self.emit(
                    LogLevel::Warn,
                    EventType::SecuritySecretReadDeprecated,
                    "secret_read_deprecated",
                    format!(
                        "the component read the secret `{key}` in plaintext; this ends with v1.0, migrate it to the secret headers of wasmcp:tool@0.4.0"
                    ),
                );
            }
        }
        Some(value.to_string())
    }

    pub(crate) fn emit_guest_log(&self, level: LogLevel, message: String) {
        self.emit(level, EventType::GuestLog, "guest_log", message);
    }

    fn emit(&self, level: LogLevel, event_type: EventType, name: &str, message: String) {
        let event = self.event(level, event_type, name, message);
        self.telemetry.emit_with_redactor(&event, &self.redactor);
    }

    fn event(
        &self,
        level: LogLevel,
        event_type: EventType,
        name: &str,
        message: String,
    ) -> TelemetryEvent {
        let mut event = TelemetryEvent::new(
            level,
            event_type,
            self.trace_id.clone(),
            self.span_id.clone(),
            name,
        );
        event.component = Some(self.component_id.clone());
        event.tool = Some(self.tool_name.clone());
        event.message = Some(message);
        event
    }

    /// Looks up the secret behind a `secret-header`.
    fn resolve_secret_header(
        &self,
        header: wit_http::SecretHeader,
    ) -> Result<HostSecretHeader, String> {
        let key = header.secret_key;
        if !self.secret_keys.contains(&key) {
            return Err(format!(
                "secret header refused: `{key}` is not listed in `[config] secret_keys`"
            ));
        }
        let secret = self
            .scoped_config
            .get(&key)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| format!("secret header refused: host config key `{key}` is not set"))?;
        Ok(HostSecretHeader {
            name: header.name,
            secret: secret.clone(),
            format: match header.format {
                wit_http::SecretFormat::Prefixed(prefix) => SecretFormat::Prefixed(prefix),
                wit_http::SecretFormat::Basic(username) => SecretFormat::Basic(username),
            },
        })
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wit_types::Host for HostState {}

impl agent_wit_types::Host for HostState {}

impl agent_wit_config::Host for HostState {
    async fn get(&mut self, key: String) -> Option<String> {
        self.read_config(&key)
    }
}

impl agent_wit_logging::Host for HostState {
    async fn log(&mut self, level: agent_wit_logging::Level, message: String) {
        let log_level = match level {
            agent_wit_logging::Level::Debug => LogLevel::Debug,
            agent_wit_logging::Level::Info => LogLevel::Info,
            agent_wit_logging::Level::Warn => LogLevel::Warn,
            agent_wit_logging::Level::Error => LogLevel::Error,
        };
        self.emit_guest_log(log_level, message);
    }
}

impl wit_config::Host for HostState {
    async fn get(&mut self, key: String) -> Option<String> {
        self.read_config(&key)
    }

    async fn is_set(&mut self, key: String) -> bool {
        self.scoped_config
            .get(&key)
            .is_some_and(|value| !value.trim().is_empty())
    }
}

impl wit_logging::Host for HostState {
    async fn log(&mut self, level: wit_logging::Level, message: String) {
        let log_level = match level {
            wit_logging::Level::Debug => LogLevel::Debug,
            wit_logging::Level::Info => LogLevel::Info,
            wit_logging::Level::Warn => LogLevel::Warn,
            wit_logging::Level::Error => LogLevel::Error,
        };
        self.emit_guest_log(log_level, message);
    }
}

impl wit_sqlite::Host for HostState {
    async fn query(
        &mut self,
        db_alias: String,
        sql: String,
        params_json: String,
    ) -> Result<String, String> {
        let Some(db) = self.sqlite_dbs.get(&db_alias) else {
            return Err(format!(
                "unknown or unpermitted sqlite db alias `{db_alias}`"
            ));
        };
        execute_query(
            db,
            &sql,
            &params_json,
            self.deadline,
            Arc::clone(&self.cancel_flag),
        )
    }

    async fn execute(
        &mut self,
        db_alias: String,
        sql: String,
        params_json: String,
    ) -> Result<u64, String> {
        if self.dry_run {
            return Err(dry_run_denied("sqlite execute"));
        }
        let Some(db) = self.sqlite_dbs.get(&db_alias) else {
            return Err(format!(
                "unknown or unpermitted sqlite db alias `{db_alias}`"
            ));
        };
        execute_mutation(
            db,
            &sql,
            &params_json,
            self.deadline,
            Arc::clone(&self.cancel_flag),
        )
    }
}

impl wit_postgres::Host for HostState {
    async fn query(
        &mut self,
        db_alias: String,
        sql: String,
        params_json: String,
    ) -> Result<String, String> {
        let Some(db) = self.postgres_dbs.get(&db_alias) else {
            return Err(format!(
                "unknown or unpermitted postgres db alias `{db_alias}`"
            ));
        };
        execute_pg_query(
            db,
            &sql,
            &params_json,
            self.deadline,
            Arc::clone(&self.cancel_flag),
            &self.redactor,
        )
        .await
    }

    async fn execute(
        &mut self,
        db_alias: String,
        sql: String,
        params_json: String,
    ) -> Result<u64, String> {
        if self.dry_run {
            return Err(dry_run_denied("postgres execute"));
        }
        let Some(db) = self.postgres_dbs.get(&db_alias) else {
            return Err(format!(
                "unknown or unpermitted postgres db alias `{db_alias}`"
            ));
        };
        execute_pg_mutation(
            db,
            &sql,
            &params_json,
            self.deadline,
            Arc::clone(&self.cancel_flag),
            &self.redactor,
        )
        .await
    }
}

impl wit_http::Host for HostState {
    async fn send(&mut self, req: wit_http::HttpRequest) -> Result<wit_http::HttpResponse, String> {
        if self.dry_run {
            return Err(dry_run_denied("outbound HTTP"));
        }
        let secret_headers = req
            .secret_headers
            .into_iter()
            .map(|header| self.resolve_secret_header(header))
            .collect::<Result<_, _>>()?;
        let host_req = HostHttpRequest {
            method: req.method,
            url: req.url,
            headers: req.headers.into_iter().map(|h| (h.name, h.value)).collect(),
            secret_headers,
            body: req.body,
            timeout_ms: req.timeout_ms,
        };
        let resp = self
            .http_client
            .send(
                host_req,
                &self.outbound_allowlist,
                self.deadline,
                &self.cancel_flag,
                &self.redactor,
            )
            .await?;
        Ok(wit_http::HttpResponse {
            status: resp.status,
            headers: resp
                .headers
                .into_iter()
                .map(|(name, value)| wit_http::HttpHeader { name, value })
                .collect(),
            body: resp.body,
        })
    }
}

/// Emits the `program.run` event when it is dropped, so a run that is ended from outside is
/// reported too.
struct ProgramRunReport {
    event: TelemetryEvent,
    start: Instant,
    telemetry: Arc<dyn TelemetrySink>,
    redactor: Redactor,
}

impl Drop for ProgramRunReport {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_millis();
        self.event.duration_ms = Some(u64::try_from(elapsed).unwrap_or(u64::MAX));
        self.telemetry
            .emit_with_redactor(&self.event, &self.redactor);
    }
}

/// Redacts program output. In a JSON document every text is redacted on its own, because the
/// patterns could otherwise remove the quote at the end of a text.
fn redact_output(redactor: &Redactor, text: &str) -> String {
    use serde_json::Value;
    fn walk(redactor: &Redactor, value: Value) -> Value {
        match value {
            Value::String(s) => Value::String(redactor.redact_str(&s)),
            Value::Array(items) => items.into_iter().map(|v| walk(redactor, v)).collect(),
            Value::Object(map) => map
                .into_iter()
                .map(|(k, v)| (redactor.redact_str(&k), walk(redactor, v)))
                .collect(),
            other => other,
        }
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => walk(redactor, value).to_string(),
        _ => redactor.redact_str(text),
    }
}

impl wit_programs::Host for HostState {
    async fn run(
        &mut self,
        req: wit_programs::RunRequest,
    ) -> Result<wit_programs::RunOutput, wit_programs::RunError> {
        let params: Vec<_> = req.params.into_iter().map(|p| (p.name, p.value)).collect();
        // Names come from the guest; only declared ones are repeated.
        let target = if self.programs.declares(&req.program, &req.operation) {
            format!("{} {}", req.program, req.operation)
        } else {
            "undeclared program".to_owned()
        };
        let mut report = ProgramRunReport {
            event: self.event(
                LogLevel::Warn,
                EventType::ProgramRun,
                "aborted",
                format!("{target}: ended by a time limit, a cancellation or the end of the host"),
            ),
            start: Instant::now(),
            telemetry: Arc::clone(&self.telemetry),
            redactor: self.redactor.clone(),
        };
        let result = self
            .programs
            .run(&req.program, &req.operation, &params)
            .await;
        let (level, status, message) = match &result {
            Ok(out) if out.exit_code == 0 => (LogLevel::Info, "ok", format!("{target}: exit 0")),
            Ok(out) => (
                LogLevel::Warn,
                "exit_code",
                format!("{target}: exit {}", out.exit_code),
            ),
            Err(e) => (LogLevel::Warn, e.status(), format!("{target}: {e}")),
        };
        report.event.level = level;
        status.clone_into(&mut report.event.status);
        report.event.message = Some(message);
        drop(report);

        match result {
            Ok(out) => Ok(wit_programs::RunOutput {
                exit_code: out.exit_code,
                stdout: redact_output(&self.redactor, &out.stdout),
                stderr: redact_output(&self.redactor, &out.stderr),
                truncated: out.truncated,
            }),
            Err(ProgramError::Denied(m)) => Err(wit_programs::RunError::Denied(m)),
            Err(ProgramError::InvalidParam(m)) => Err(wit_programs::RunError::InvalidParam(m)),
            Err(ProgramError::Busy(m)) => Err(wit_programs::RunError::Busy(m)),
            Err(ProgramError::Failed(m)) => Err(wit_programs::RunError::Failed(m)),
        }
    }
}

/// Error returned to the guest for an effect-producing host call during a dry run.
fn dry_run_denied(what: &str) -> String {
    format!("{what} is denied during a dry run: the host enforces dry runs (ADR 0010)")
}
