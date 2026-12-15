use std::collections::HashMap;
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
use crate::bindings::wasmcp::tool::{
    config as wit_config, http as wit_http, logging as wit_logging, postgres as wit_postgres,
    sqlite as wit_sqlite, types as wit_types,
};
use crate::http::{HostHttpClient, HostHttpRequest};
use crate::postgres::{
    ScopedPostgresDb, execute_mutation as execute_pg_mutation, execute_query as execute_pg_query,
};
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
    sqlite_dbs: HashMap<String, ScopedSqliteDb>,
    postgres_dbs: HashMap<String, ScopedPostgresDb>,
    http_client: Arc<HostHttpClient>,
    outbound_allowlist: Vec<OutboundAllowEntry>,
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
    pub sqlite_dbs: HashMap<String, ScopedSqliteDb>,
    pub postgres_dbs: HashMap<String, ScopedPostgresDb>,
    pub http_client: Arc<HostHttpClient>,
    pub outbound_allowlist: Vec<OutboundAllowEntry>,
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
            sqlite_dbs: cfg.sqlite_dbs,
            postgres_dbs: cfg.postgres_dbs,
            http_client: cfg.http_client,
            outbound_allowlist: cfg.outbound_allowlist,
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
        self.scoped_config.get(&key).map(|v| v.to_string())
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
        let mut event = TelemetryEvent::new(
            log_level,
            EventType::GuestLog,
            self.trace_id.clone(),
            self.span_id.clone(),
            "guest_log",
        );
        event.component = Some(self.component_id.clone());
        event.tool = Some(self.tool_name.clone());
        event.message = Some(message);
        self.telemetry.emit_with_redactor(&event, &self.redactor);
    }
}

impl wit_config::Host for HostState {
    async fn get(&mut self, key: String) -> Option<String> {
        self.scoped_config.get(&key).map(|v| v.to_string())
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
        let mut event = TelemetryEvent::new(
            log_level,
            EventType::GuestLog,
            self.trace_id.clone(),
            self.span_id.clone(),
            "guest_log",
        );
        event.component = Some(self.component_id.clone());
        event.tool = Some(self.tool_name.clone());
        event.message = Some(message);
        self.telemetry.emit_with_redactor(&event, &self.redactor);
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
        let host_req = HostHttpRequest {
            method: req.method,
            url: req.url,
            headers: req.headers.into_iter().map(|h| (h.name, h.value)).collect(),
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

/// Error returned to the guest for an effect-producing host call during a dry run.
fn dry_run_denied(what: &str) -> String {
    format!("{what} is denied during a dry run: the host enforces dry runs (ADR 0010)")
}
