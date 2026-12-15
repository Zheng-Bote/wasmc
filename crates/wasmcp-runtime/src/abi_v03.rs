//! Compatibility with components of the frozen ABI `wasmcp:tool@0.3.0` (ADR 0013).
//!
//! Every import delegates to the implementation of the current ABI, so that limits, permissions
//! and redaction exist only once.

use wasmcp_telemetry::LogLevel;
use wasmtime::component::Component;

use crate::bindings::tool_v03_bindings::exports::wasmcp::tool::tool as v03_tool;
use crate::bindings::tool_v03_bindings::wasmcp::tool as v03;
use crate::bindings::wasmcp::tool as current;
use crate::error::RuntimeError;
use crate::host::HostState;

/// ABI version of a tool component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAbi {
    V03,
    V04,
}

impl ToolAbi {
    /// Detects the ABI from the interface that the component exports.
    pub(crate) fn detect(component: &Component) -> Result<Self, RuntimeError> {
        let exports = |name: &str| component.get_export_index(None, name).is_some();
        if exports("wasmcp:tool/tool@0.4.0") {
            Ok(Self::V04)
        } else if exports("wasmcp:tool/tool@0.3.0") {
            Ok(Self::V03)
        } else {
            Err(RuntimeError::Load(
                "the component exports neither `wasmcp:tool/tool@0.4.0` nor `wasmcp:tool/tool@0.3.0`"
                    .to_owned(),
            ))
        }
    }
}

impl From<v03::types::ToolInfo> for current::types::ToolInfo {
    fn from(info: v03::types::ToolInfo) -> Self {
        Self {
            name: info.name,
            description: info.description,
            input_schema: info.input_schema,
            output_schema: info.output_schema,
            access_level: match info.access_level {
                v03::types::AccessLevel::ReadOnly => current::types::AccessLevel::ReadOnly,
                v03::types::AccessLevel::Mutating => current::types::AccessLevel::Mutating,
                v03::types::AccessLevel::Destructive => current::types::AccessLevel::Destructive,
            },
            idempotent: info.idempotent,
            open_world: info.open_world,
            supports_dry_run: info.supports_dry_run,
            requires_approval: info.requires_approval,
        }
    }
}

impl From<v03_tool::ToolError> for current::types::ToolError {
    fn from(err: v03_tool::ToolError) -> Self {
        Self {
            code: err.code,
            message: err.message,
            retryable: err.retryable,
        }
    }
}

impl From<current::types::InvocationContext> for v03::types::InvocationContext {
    fn from(ctx: current::types::InvocationContext) -> Self {
        Self {
            trace_id: ctx.trace_id,
            span_id: ctx.span_id,
            session_id: ctx.session_id,
            agent_profile: ctx.agent_profile,
            dry_run: ctx.dry_run,
        }
    }
}

impl v03::types::Host for HostState {}

impl v03::config::Host for HostState {
    async fn get(&mut self, key: String) -> Option<String> {
        self.read_config(&key)
    }
}

impl v03::logging::Host for HostState {
    async fn log(&mut self, level: v03::logging::Level, message: String) {
        let level = match level {
            v03::logging::Level::Debug => LogLevel::Debug,
            v03::logging::Level::Info => LogLevel::Info,
            v03::logging::Level::Warn => LogLevel::Warn,
            v03::logging::Level::Error => LogLevel::Error,
        };
        self.emit_guest_log(level, message);
    }
}

impl v03::sqlite::Host for HostState {
    async fn query(&mut self, db: String, sql: String, params: String) -> Result<String, String> {
        current::sqlite::Host::query(self, db, sql, params).await
    }

    async fn execute(&mut self, db: String, sql: String, params: String) -> Result<u64, String> {
        current::sqlite::Host::execute(self, db, sql, params).await
    }
}

impl v03::postgres::Host for HostState {
    async fn query(&mut self, db: String, sql: String, params: String) -> Result<String, String> {
        current::postgres::Host::query(self, db, sql, params).await
    }

    async fn execute(&mut self, db: String, sql: String, params: String) -> Result<u64, String> {
        current::postgres::Host::execute(self, db, sql, params).await
    }
}

impl v03::http::Host for HostState {
    async fn send(
        &mut self,
        req: v03::http::HttpRequest,
    ) -> Result<v03::http::HttpResponse, String> {
        let req = current::http::HttpRequest {
            method: req.method,
            url: req.url,
            headers: req
                .headers
                .into_iter()
                .map(|h| current::http::HttpHeader {
                    name: h.name,
                    value: h.value,
                })
                .collect(),
            secret_headers: Vec::new(),
            body: req.body,
            timeout_ms: req.timeout_ms,
        };
        let resp = current::http::Host::send(self, req).await?;
        Ok(v03::http::HttpResponse {
            status: resp.status,
            headers: resp
                .headers
                .into_iter()
                .map(|h| v03::http::HttpHeader {
                    name: h.name,
                    value: h.value,
                })
                .collect(),
            body: resp.body,
        })
    }
}
