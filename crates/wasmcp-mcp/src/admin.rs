use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use wasmcp_policy::{
    ApprovalStore, DEFAULT_SESSION_TTL, PolicyError, SessionStore, SessionSummary,
};
use wasmcp_telemetry::{TelemetrySink, resource_limit_event};

use crate::auth::bearer_matches;
use crate::http::is_origin_allowed;
use crate::{ERR_SESSION_INVALID, MAX_REQUEST_BODY_BYTES, jsonrpc_error};

/// HTTP header carrying a short-TTL scoped session token issued by `AdminServer` (`POST /sessions`).
pub const SESSION_TOKEN_HEADER: &str = "x-wasmcp-session-token";

/// Configuration for the isolated Admin & Session API (`docs/requirements.md` §7.1 & §10.2).
#[derive(Clone)]
pub struct AdminConfig {
    /// Mandatory Bearer API key authenticating administrative requests (`Authorization: Bearer <token>`).
    pub bearer_token: String,
    /// Additional allowed `Origin` headers beyond localhost (`localhost`, `127.0.0.1`, `[::1]`).
    pub allowed_origins: Vec<String>,
}

impl fmt::Debug for AdminConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminConfig")
            .field("bearer_token", &"[REDACTED]")
            .field("allowed_origins", &self.allowed_origins)
            .finish()
    }
}

#[derive(Debug)]
struct AdminState {
    config: AdminConfig,
    session_store: Arc<SessionStore>,
    approval_store: Arc<ApprovalStore>,
    telemetry: Option<Arc<dyn TelemetrySink>>,
}

/// Isolated HTTP Admin & Session API server (`POST/GET/DELETE /sessions`, HITL confirmations, `/healthz`).
#[derive(Debug)]
pub struct AdminServer {
    state: Arc<AdminState>,
}

impl AdminServer {
    /// Creates a new `AdminServer` after validating that `config.bearer_token` is non-empty.
    pub fn new(
        config: AdminConfig,
        session_store: Arc<SessionStore>,
        approval_store: Arc<ApprovalStore>,
    ) -> Result<Self, String> {
        if config.bearer_token.trim().is_empty() {
            return Err("AdminServer requires a non-empty `bearer_token`".to_owned());
        }
        Ok(Self {
            state: Arc::new(AdminState {
                config,
                session_store,
                approval_store,
                telemetry: None,
            }),
        })
    }

    /// Reports `resource.limit_reached` to `sink` when the session store is full (ADR 0011).
    #[must_use]
    /// A router built before this call keeps the state it was built with.
    pub fn with_telemetry(self, sink: Arc<dyn TelemetrySink>) -> Self {
        let state = AdminState {
            config: self.state.config.clone(),
            session_store: Arc::clone(&self.state.session_store),
            approval_store: Arc::clone(&self.state.approval_store),
            telemetry: Some(sink),
        };
        Self {
            state: Arc::new(state),
        }
    }

    /// Builds an `axum::Router` exposing `/healthz`, `/sessions`, `/sessions/{id}`, `/approvals`,
    /// `/approvals/{id}/confirm`, and `/approvals/{id}/reject`.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/healthz", get(handle_admin_healthz))
            .route(
                "/sessions",
                post(handle_create_session).get(handle_list_sessions),
            )
            .route("/sessions/{id}", delete(handle_delete_session))
            .route("/approvals", get(handle_list_approvals))
            .route(
                "/approvals/{approval_id}/confirm",
                post(handle_confirm_approval),
            )
            .route(
                "/approvals/{approval_id}/reject",
                post(handle_reject_approval),
            )
            .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
            .with_state(Arc::clone(&self.state))
    }

    /// Serves Admin API traffic on an already-bound `TcpListener`.
    pub async fn serve_listener(&self, listener: TcpListener) -> io::Result<()> {
        let app = self.router();
        axum::serve(listener, app).await
    }

    /// Binds to `addr` and serves Admin API traffic.
    pub async fn serve_addr(&self, addr: SocketAddr) -> io::Result<()> {
        let listener = TcpListener::bind(addr).await?;
        self.serve_listener(listener).await
    }
}

/// Validates a scoped `session_token` from `X-Wasmcp-Session-Token` (or `Authorization: Bearer <token>`
/// when `allow_bearer_fallback` is true) against `SessionStore`, returning `401 Unauthorized` with
/// JSON-RPC `-32002` (`SessionError`) on failure.
pub(crate) fn extract_and_validate_session(
    headers: &HeaderMap,
    store: &SessionStore,
    allow_bearer_fallback: bool,
) -> Result<SessionSummary, Response> {
    let raw_token = headers
        .get(SESSION_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if allow_bearer_fallback {
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        });

    let Some(token) = raw_token else {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(jsonrpc_error(
                Value::Null,
                ERR_SESSION_INVALID,
                "SessionError: missing scoped session token",
            )),
        )
            .into_response());
    };

    store.validate(token).map_err(|err| {
        (
            StatusCode::UNAUTHORIZED,
            Json(jsonrpc_error(
                Value::Null,
                ERR_SESSION_INVALID,
                &format!("SessionError: {err}"),
            )),
        )
            .into_response()
    })
}

fn check_admin_origin(headers: &HeaderMap, config: &AdminConfig) -> Option<Response> {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed(origin, &config.allowed_origins)
    {
        return Some(
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Forbidden: untrusted Origin header" })),
            )
                .into_response(),
        );
    }
    None
}

fn check_admin_bearer(headers: &HeaderMap, config: &AdminConfig) -> Option<Response> {
    if !bearer_matches(headers, config.bearer_token.trim()) {
        return Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Unauthorized: missing or invalid admin Bearer token" })),
            )
                .into_response(),
        );
    }
    None
}

async fn handle_admin_healthz(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "service": "wasmcp-admin",
            "version": env!("CARGO_PKG_VERSION"),
            "active_sessions": state.session_store.list_active().len(),
        })),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
struct CreateSessionRequest {
    #[serde(default)]
    ttl_secs: Option<u64>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    agent_profile: Option<String>,
}

async fn handle_create_session(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }

    let req: CreateSessionRequest = if body.is_empty() {
        CreateSessionRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("invalid JSON body: {e}") })),
                )
                    .into_response();
            }
        }
    };

    let ttl = match req.ttl_secs {
        Some(secs) => Duration::from_secs(secs),
        None => DEFAULT_SESSION_TTL,
    };

    match state.session_store.issue(ttl, req.label, req.agent_profile) {
        Ok(issued) => (StatusCode::CREATED, Json(issued)).into_response(),
        Err(err @ PolicyError::ResourceLimit { store, limit }) => {
            if let Some(sink) = &state.telemetry {
                sink.emit(&resource_limit_event(
                    store,
                    limit,
                    "scoped session store full; refused POST /sessions",
                ));
            }
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": err.to_string(),
                    "error_category": "ResourceLimitError",
                    "store": store,
                    "limit": limit,
                    "retryable": true,
                })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn handle_list_sessions(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }

    let sessions = state.session_store.list_active();
    (StatusCode::OK, Json(json!({ "sessions": sessions }))).into_response()
}

async fn handle_delete_session(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }

    if state.session_store.revoke(&id) {
        (
            StatusCode::OK,
            Json(json!({ "revoked": true, "session": id })),
        )
            .into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("session `{id}` not found or already revoked") })),
        )
            .into_response()
    }
}

async fn handle_list_approvals(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }
    match state.approval_store.list() {
        Ok(approvals) => (StatusCode::OK, Json(json!({ "approvals": approvals }))).into_response(),
        // Never answer "nothing pending" when the store cannot be read.
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn handle_reject_approval(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    AxumPath(approval_id): AxumPath<String>,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }
    match state.approval_store.reject(&approval_id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "rejected": true, "approval_id": approval_id })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn handle_confirm_approval(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    AxumPath(approval_id): AxumPath<String>,
) -> Response {
    if let Some(resp) = check_admin_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_admin_bearer(&headers, &state.config) {
        return resp;
    }

    match state.approval_store.confirm(&approval_id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "confirmed": true, "approval_id": approval_id })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}
