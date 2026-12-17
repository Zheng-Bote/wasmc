use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockWriteGuard, Weak};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::stream;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use wasmcp_dispatcher::{DispatchRequest, Dispatcher, MCP_SESSION_ID_HEADER};
use wasmcp_policy::{HostLimits, SessionStore, Sweep};
use wasmcp_runtime::CancellationHandle;
use wasmcp_telemetry::resource_limit_event;

use crate::admin::extract_and_validate_session;
use crate::auth::bearer_matches;
use crate::calls::{CancelOnDrop, RunningCalls};

use crate::{
    DEFAULT_PROTOCOL_VERSION, ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_METHOD_NOT_FOUND, ERR_PARSE, ERR_RESOURCE_LIMIT, ERR_SESSION_INVALID,
    MAX_REQUEST_BODY_BYTES, build_initialize_result, build_progress_notification,
    build_tool_call_response, build_tools_list_changed_notification, build_tools_list_result,
    extract_progress_token, generate_session_id, jsonrpc_error, jsonrpc_result, modern,
    normalize_request_id, requested_session_id,
};

/// Configuration for the MCP Streamable HTTP server.
#[derive(Clone, Default)]
pub struct StreamableHttpConfig {
    /// Additional allowed `Origin` headers beyond localhost (`localhost`, `127.0.0.1`, `[::1]`).
    pub allowed_origins: Vec<String>,
    /// Optional scoped `SessionStore` enabling two-layer session-token authentication on `/mcp`.
    pub session_store: Option<Arc<SessionStore>>,
    /// Optional static Bearer token required on every `/mcp` request (`--mcp-bearer-token`);
    /// never logged or included in `Debug`. Empty or whitespace-only counts as unset.
    pub bearer_token: Option<String>,
}

impl std::fmt::Debug for StreamableHttpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamableHttpConfig")
            .field("allowed_origins", &self.allowed_origins)
            .field("session_store", &self.session_store)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl StreamableHttpConfig {
    fn configured_bearer(&self) -> Option<&str> {
        self.bearer_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }
}

/// The code of our session error in the era of the request, as far as the headers tell.
fn session_error_code(headers: &HeaderMap) -> i64 {
    if modern::has_modern_header(headers) {
        modern::ERR_MODERN_SESSION_INVALID
    } else {
        ERR_SESSION_INVALID
    }
}

/// The error for a message that was not read, so its id is unknown.
fn unread_error(headers: &HeaderMap, code: i64, message: &str) -> Json<Value> {
    Json(if modern::has_modern_header(headers) {
        modern::error_without_id(code, message)
    } else {
        jsonrpc_error(Value::Null, code, message)
    })
}

/// Bearer check (ADR 0003 decision 2): `401` + JSON-RPC error without echoing the token.
fn check_mcp_bearer(headers: &HeaderMap, config: &StreamableHttpConfig) -> Option<Response> {
    let expected = config.configured_bearer()?;
    if bearer_matches(headers, expected) {
        return None;
    }
    Some(
        (
            StatusCode::UNAUTHORIZED,
            unread_error(
                headers,
                session_error_code(headers),
                "Unauthorized: missing or invalid MCP Bearer token",
            ),
        )
            .into_response(),
    )
}

/// Validates the scoped session token if a `SessionStore` is enforced. With a static Bearer
/// configured, the session token must come via `X-Wasmcp-Session-Token` (two-layer model).
fn check_mcp_session(
    headers: &HeaderMap,
    config: &StreamableHttpConfig,
) -> Result<Option<wasmcp_policy::SessionSummary>, Response> {
    match &config.session_store {
        Some(store) => {
            let allow_bearer_fallback = config.configured_bearer().is_none();
            extract_and_validate_session(headers, store, allow_bearer_fallback)
                .map(Some)
                .map_err(|legacy| {
                    if !modern::has_modern_header(headers) {
                        return legacy;
                    }
                    let error = unread_error(
                        headers,
                        session_error_code(headers),
                        "SessionError: missing or invalid scoped session token",
                    );
                    (StatusCode::UNAUTHORIZED, error).into_response()
                })
        }
        None => Ok(None),
    }
}

/// Whether a client may name the MCP session `sid`: with a scoped session token only the session
/// of that token (ADR 0016 decision 4). A foreign session is answered like an unknown one.
fn may_use_session(scoped: Option<&wasmcp_policy::SessionSummary>, sid: &str) -> bool {
    scoped.is_none_or(|s| s.session_id == sid)
}

#[derive(Debug)]
struct HttpSession {
    id: String,
    initialized: AtomicBool,
    notify_tx: broadcast::Sender<Value>,
    last_seen: Mutex<Instant>,
    calls: Arc<RunningCalls>,
}

impl HttpSession {
    fn new(id: String) -> Self {
        let (notify_tx, _) = broadcast::channel(64);
        Self {
            id,
            initialized: AtomicBool::new(false),
            notify_tx,
            last_seen: Mutex::new(Instant::now()),
            calls: Arc::default(),
        }
    }

    fn touch(&self) {
        *self
            .last_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
    }

    /// Idle: not named by a request for longer than `idle`, and no SSE stream open.
    fn is_idle(&self, now: Instant, idle: Duration) -> bool {
        let last = *self
            .last_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.notify_tx.receiver_count() == 0 && now.saturating_duration_since(last) > idle
    }
}

#[derive(Debug)]
struct HttpState {
    dispatcher: Arc<Dispatcher>,
    config: StreamableHttpConfig,
    sessions: RwLock<HashMap<String, Arc<HttpSession>>>,
    max_sessions: usize,
    session_idle: Duration,
}

impl HttpState {
    fn write_sessions(&self) -> RwLockWriteGuard<'_, HashMap<String, Arc<HttpSession>>> {
        self.sessions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn purge_idle(&self, sessions: &mut HashMap<String, Arc<HttpSession>>) -> usize {
        let now = Instant::now();
        let before = sessions.len();
        sessions.retain(|_, session| !session.is_idle(now, self.session_idle));
        before - sessions.len()
    }

    /// Registers a session; a new id over `max_sessions` is refused after an idle sweep
    /// (ADR 0011). Re-registering an existing id always succeeds.
    fn register_session(&self, session: Arc<HttpSession>) -> bool {
        let mut sessions = self.write_sessions();
        if !sessions.contains_key(&session.id) && sessions.len() >= self.max_sessions {
            self.purge_idle(&mut sessions);
            if sessions.len() >= self.max_sessions {
                return false;
            }
        }
        sessions.insert(session.id.clone(), session);
        true
    }

    fn broadcast_notification(&self, payload: Value) {
        let sessions: Vec<Arc<HttpSession>> = self
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for session in sessions {
            let _ = session.notify_tx.send(payload.clone());
        }
    }
}

impl Sweep for HttpState {
    fn store_name(&self) -> &'static str {
        "mcp_http_sessions"
    }

    /// Removes sessions idle longer than `mcp_http_session_idle_secs` without an SSE stream.
    fn sweep(&self) -> usize {
        let mut sessions = self.write_sessions();
        self.purge_idle(&mut sessions)
    }
}

/// Async MCP Streamable HTTP server (`2026-07-28` and older versions) backed by `Dispatcher`.
#[derive(Debug)]
pub struct StreamableHttpServer {
    state: Arc<HttpState>,
}

impl StreamableHttpServer {
    /// Creates a new Streamable HTTP server with localhost-only `Origin` protection.
    #[must_use]
    pub fn new(dispatcher: Arc<Dispatcher>) -> Self {
        Self::with_config(dispatcher, StreamableHttpConfig::default())
    }

    /// Creates a new Streamable HTTP server with custom `StreamableHttpConfig`.
    #[must_use]
    pub fn with_config(dispatcher: Arc<Dispatcher>, config: StreamableHttpConfig) -> Self {
        Self::with_config_and_limits(dispatcher, config, &HostLimits::default())
    }

    /// Creates a server whose session map is bounded by `max_mcp_http_sessions` and
    /// `mcp_http_session_idle_secs` (ADR 0011).
    #[must_use]
    pub fn with_config_and_limits(
        dispatcher: Arc<Dispatcher>,
        config: StreamableHttpConfig,
        limits: &HostLimits,
    ) -> Self {
        Self {
            state: Arc::new(HttpState {
                dispatcher,
                config,
                sessions: RwLock::new(HashMap::new()),
                max_sessions: limits.max_mcp_http_sessions.max(1),
                session_idle: Duration::from_secs(limits.mcp_http_session_idle_secs),
            }),
        }
    }

    /// Weak handle for the periodic sweeper (ADR 0011 decision 3).
    #[must_use]
    pub fn sweep_handle(&self) -> Weak<dyn Sweep> {
        let state: Arc<dyn Sweep> = self.state.clone();
        Arc::downgrade(&state)
    }

    /// Builds an `axum::Router` exposing `/mcp` (`POST`, `GET`, `DELETE`) and `/healthz` (`GET`)
    /// and starts forwarding `notifications/tools/list_changed` events to active SSE sessions.
    pub fn router(&self) -> Router {
        let state_weak = Arc::downgrade(&self.state);
        let mut rx = self.state.dispatcher.subscribe_tools_changed();
        tokio::spawn(async move {
            while let Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) = rx.recv().await {
                let Some(state) = state_weak.upgrade() else {
                    break;
                };
                state.broadcast_notification(build_tools_list_changed_notification());
            }
        });

        Router::new()
            .route("/healthz", get(handle_healthz))
            .route(
                "/mcp",
                get(handle_get_sse)
                    .post(handle_post_mcp)
                    .delete(handle_delete_mcp),
            )
            .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
            .with_state(Arc::clone(&self.state))
    }

    /// Serves Streamable HTTP MCP traffic on an already-bound `TcpListener`.
    pub async fn serve_listener(&self, listener: TcpListener) -> io::Result<()> {
        let app = self.router();
        axum::serve(listener, app).await
    }

    /// Binds to `addr` and serves Streamable HTTP MCP traffic.
    pub async fn serve_addr(&self, addr: SocketAddr) -> io::Result<()> {
        let listener = TcpListener::bind(addr).await?;
        self.serve_listener(listener).await
    }
}

/// Validates the HTTP `Origin` header to protect against DNS rebinding attacks.
#[must_use]
pub fn is_origin_allowed(origin: &str, extra_allowed: &[String]) -> bool {
    let trimmed = origin.trim();
    if extra_allowed
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
    {
        return true;
    }

    let lower = trimmed.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };

    if matches!(rest, "localhost" | "127.0.0.1" | "[::1]") {
        return true;
    }

    for host in ["localhost:", "127.0.0.1:", "[::1]:"] {
        if let Some(port) = rest.strip_prefix(host) {
            return !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
        }
    }

    false
}

/// Whether any `Origin` header is not allowed; an unreadable one never is.
pub(crate) fn has_untrusted_origin(headers: &HeaderMap, extra_allowed: &[String]) -> bool {
    headers.get_all(header::ORIGIN).iter().any(|value| {
        !value
            .to_str()
            .is_ok_and(|origin| is_origin_allowed(origin, extra_allowed))
    })
}

fn check_origin(headers: &HeaderMap, config: &StreamableHttpConfig) -> Option<Response> {
    if has_untrusted_origin(headers, &config.allowed_origins) {
        return Some(
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "Forbidden: untrusted Origin header",
                })),
            )
                .into_response(),
        );
    }
    None
}

async fn handle_healthz(State(state): State<Arc<HttpState>>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "server": "wasmcp",
            "version": env!("CARGO_PKG_VERSION"),
            "tools": state.dispatcher.list_tools().len(),
            "read_only_mode": state.dispatcher.is_read_only_mode()
        })),
    )
}

async fn handle_post_mcp(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    if let Some(resp) = check_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_mcp_bearer(&headers, &state.config) {
        return resp;
    }
    let validated_scoped_session = match check_mcp_session(&headers, &state.config) {
        Ok(summary) => summary,
        Err(resp) => return resp,
    };

    // Only now is the body read (ADR 0016 decision 3).
    let body = match Bytes::from_request(request, &state).await {
        Ok(body) => body,
        Err(rejection) => return rejection.into_response(),
    };
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                unread_error(&headers, ERR_PARSE, &format!("Parse error: {err}")),
            )
                .into_response();
        }
    };

    let Some(obj) = parsed.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            unread_error(
                &headers,
                ERR_INVALID_REQUEST,
                "Invalid Request: expected JSON object",
            ),
        )
            .into_response();
    };

    let id = obj.get("id").cloned();
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    let method = obj.get("method").and_then(Value::as_str);
    let modern = modern::has_modern_header(&headers)
        || modern::is_modern(method.unwrap_or_default(), &params);
    let malformed = |message: &str| {
        let error = match &id {
            Some(id) if !modern || modern::is_valid_id(id) => {
                jsonrpc_error(id.clone(), ERR_INVALID_REQUEST, message)
            }
            None if !modern => jsonrpc_error(Value::Null, ERR_INVALID_REQUEST, message),
            _ => modern::error_without_id(ERR_INVALID_REQUEST, message),
        };
        (StatusCode::BAD_REQUEST, Json(error)).into_response()
    };
    let Some(method) = method else {
        return malformed("Invalid Request: missing `method`");
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return malformed("Invalid Request: missing `jsonrpc: \"2.0\"`");
    }

    if modern {
        let Some(req_id) = &id else {
            // This version defines no client notification over HTTP; a disconnect cancels.
            return StatusCode::ACCEPTED.into_response();
        };
        let tool_schema = |tool: &str| {
            let entry = state.dispatcher.find_tool(tool)?;
            serde_json::from_str(&entry.metadata.input_schema).ok()
        };
        if let Err(error) =
            modern::check_http_request(req_id, &headers, method, &params, tool_schema)
        {
            let status = if error["error"]["code"] == ERR_METHOD_NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            return (status, Json(error)).into_response();
        }
    }

    // `initialize` allocates a fresh MCP HTTP session and returns `Mcp-Session-Id`.
    if method == "initialize" {
        let Some(req_id) = id else {
            return StatusCode::ACCEPTED.into_response();
        };
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        let session_id = validated_scoped_session
            .as_ref()
            .map(|s| s.session_id.clone())
            .unwrap_or_else(generate_session_id);
        let session = Arc::new(HttpSession::new(session_id.clone()));
        if !state.register_session(session) {
            let limit = state.max_sessions;
            state.dispatcher.telemetry().emit(&resource_limit_event(
                "mcp_http_sessions",
                limit,
                "MCP HTTP session map full; refused initialize",
            ));
            let mut body = jsonrpc_error(
                req_id,
                ERR_RESOURCE_LIMIT,
                &format!(
                    "ResourceLimitError: host store `mcp_http_sessions` is full (limit {limit}); retry later"
                ),
            );
            body["error"]["data"] = json!({
                "error_category": "ResourceLimitError",
                "store": "mcp_http_sessions",
                "limit": limit,
                "retryable": true,
            });
            return (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
        }

        let mut resp_headers = HeaderMap::new();
        if let Ok(hdr_val) = HeaderValue::from_str(&session_id) {
            resp_headers.insert(MCP_SESSION_ID_HEADER, hdr_val);
        }
        return (
            StatusCode::OK,
            resp_headers,
            Json(jsonrpc_result(req_id, build_initialize_result(requested))),
        )
            .into_response();
    }

    // Validate `Mcp-Session-Id` if provided; modern requests have no session.
    let session_hdr = headers
        .get(MCP_SESSION_ID_HEADER)
        .filter(|_| !modern)
        .and_then(|v| v.to_str().ok());
    let session: Option<Arc<HttpSession>> = match session_hdr {
        Some(sid) => {
            // Touch under the read lock so the sweeper (write lock) cannot expire the session
            // between lookup and touch.
            let found = state
                .sessions
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(sid)
                .filter(|_| may_use_session(validated_scoped_session.as_ref(), sid))
                .map(|s| {
                    s.touch();
                    Arc::clone(s)
                });
            match found {
                Some(s) => Some(s),
                None => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(jsonrpc_error(
                            id.unwrap_or(Value::Null),
                            ERR_SESSION_INVALID,
                            &format!("SessionError: unknown or terminated session `{sid}`"),
                        )),
                    )
                        .into_response();
                }
            }
        }
        None => None,
    };

    match method {
        "server/discover" => match id {
            Some(req_id) => {
                let result = modern::build_discover_result();
                (StatusCode::OK, Json(jsonrpc_result(req_id, result))).into_response()
            }
            None => StatusCode::ACCEPTED.into_response(),
        },
        "notifications/initialized" => {
            if let Some(sess) = session {
                sess.initialized.store(true, Ordering::SeqCst);
            }
            StatusCode::ACCEPTED.into_response()
        }
        "notifications/cancelled" => {
            // Without a session there is nobody to attribute the cancellation to.
            if let Some(sess) = &session
                && let Some(req_id) = params.get("requestId").and_then(normalize_request_id)
            {
                sess.calls.cancel(&req_id);
            }
            StatusCode::ACCEPTED.into_response()
        }
        "ping" => match id {
            Some(req_id) => {
                (StatusCode::OK, Json(jsonrpc_result(req_id, json!({})))).into_response()
            }
            None => StatusCode::ACCEPTED.into_response(),
        },
        "tools/list" => match id {
            Some(req_id) => {
                let mut result = build_tools_list_result(&state.dispatcher);
                if modern {
                    result = modern::cacheable(result);
                }
                (StatusCode::OK, Json(jsonrpc_result(req_id, result))).into_response()
            }
            None => StatusCode::ACCEPTED.into_response(),
        },
        "tools/call" => {
            let Some(req_id) = id else {
                return StatusCode::ACCEPTED.into_response();
            };
            let Some(name) = params
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                return (
                    StatusCode::OK,
                    Json(jsonrpc_error(
                        req_id,
                        ERR_INVALID_PARAMS,
                        "Invalid params: `name` must be a string",
                    )),
                )
                    .into_response();
            };

            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let dry_run = params
                .get("_meta")
                .and_then(|m| m.get("dry_run"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let approval_id = params
                .get("_meta")
                .and_then(|m| m.get("approval_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let requested_session = requested_session_id(&params);
            let call_session_id = match &validated_scoped_session {
                Some(scoped) => {
                    if requested_session.is_some_and(|sid| sid != scoped.session_id) {
                        return (
                            StatusCode::OK,
                            Json(jsonrpc_error(
                                req_id,
                                ERR_INVALID_PARAMS,
                                "Invalid params: `_meta.session_id` is not the session of the session token",
                            )),
                        )
                            .into_response();
                    }
                    Some(scoped.session_id.clone())
                }
                None => requested_session.or_else(|| session.as_ref().map(|s| s.id.clone())),
            };
            let progress_token = extract_progress_token(&params);
            let request_key = normalize_request_id(&req_id);

            let cancel = CancellationHandle::new();
            let running = session
                .as_ref()
                .zip(request_key.clone())
                .map(|(sess, key)| sess.calls.register(key, cancel.clone()));
            let request = DispatchRequest {
                request_id: request_key,
                tool_name: name.clone(),
                arguments,
                dry_run,
                approval_id,
                trace_id: None,
                parent_span_id: None,
                session_id: call_session_id,
            };
            // Dropped together with the response when the client disconnects. The call runs in its
            // own task, so it can still forward the cancellation and clean up.
            let disconnect = CancelOnDrop(cancel.clone());
            let dispatcher = Arc::clone(&state.dispatcher);

            let aborted_id = req_id.clone();
            let respond = move |outcome| {
                let response = build_tool_call_response(req_id, outcome);
                if modern {
                    modern::complete_response(response)
                } else {
                    response
                }
            };

            let wants_sse = headers
                .get_all(header::ACCEPT)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(|a| a.to_ascii_lowercase().contains("text/event-stream"));

            if wants_sse && let Some(token) = progress_token {
                let (ev_tx, ev_rx) = mpsc::channel::<Value>(8);
                tokio::spawn(async move {
                    let _running = running;
                    let _ = ev_tx
                        .send(build_progress_notification(
                            &token,
                            0,
                            100,
                            &format!("invoking {name}"),
                        ))
                        .await;
                    let outcome = dispatcher.invoke_with_cancel(request, cancel).await;
                    let _ = ev_tx
                        .send(build_progress_notification(
                            &token,
                            100,
                            100,
                            &format!("completed {name}"),
                        ))
                        .await;
                    let _ = ev_tx.send(respond(outcome)).await;
                });

                let sse_stream =
                    stream::unfold((ev_rx, disconnect), |(mut rx, disconnect)| async move {
                        rx.recv().await.map(|val| {
                            let ev = Event::default().event("message").data(val.to_string());
                            (Ok::<Event, Infallible>(ev), (rx, disconnect))
                        })
                    });
                let mut response = Sse::new(sse_stream).into_response();
                if modern {
                    // Proxies must pass on each event at once.
                    response
                        .headers_mut()
                        .insert("x-accel-buffering", HeaderValue::from_static("no"));
                }
                return response;
            }

            if let (Some(token), Some(sess)) = (&progress_token, &session) {
                let _ = sess.notify_tx.send(build_progress_notification(
                    token,
                    0,
                    100,
                    &format!("invoking {name}"),
                ));
            }

            let call = tokio::spawn(async move {
                let _running = running;
                dispatcher.invoke_with_cancel(request, cancel).await
            });
            let outcome = call.await;
            drop(disconnect);

            if let (Some(token), Some(sess)) = (&progress_token, &session) {
                let _ = sess.notify_tx.send(build_progress_notification(
                    token,
                    100,
                    100,
                    &format!("completed {name}"),
                ));
            }

            let body = match outcome {
                Ok(outcome) => respond(outcome),
                Err(_) => jsonrpc_error(
                    aborted_id,
                    ERR_INTERNAL,
                    "Internal error: tool call aborted",
                ),
            };
            (StatusCode::OK, Json(body)).into_response()
        }
        other => match id {
            Some(req_id) => (
                StatusCode::OK,
                Json(jsonrpc_error(
                    req_id,
                    ERR_METHOD_NOT_FOUND,
                    &format!("Method not found: {other}"),
                )),
            )
                .into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

/// GET and DELETE act on sessions, which modern MCP does not have.
fn session_method_not_allowed() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}

async fn handle_get_sse(State(state): State<Arc<HttpState>>, headers: HeaderMap) -> Response {
    if let Some(resp) = check_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_mcp_bearer(&headers, &state.config) {
        return resp;
    }
    let scoped = match check_mcp_session(&headers, &state.config) {
        Ok(summary) => summary,
        Err(resp) => return resp,
    };
    if modern::has_modern_header(&headers) {
        return session_method_not_allowed();
    }

    let Some(sid) = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "missing required `Mcp-Session-Id` header for SSE stream",
            )),
        )
            .into_response();
    };

    // Touch and subscribe under the read lock: once subscribed, the sweeper keeps the session.
    let subscribed = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(sid)
        .filter(|_| may_use_session(scoped.as_ref(), sid))
        .map(|s| {
            s.touch();
            s.notify_tx.subscribe()
        });
    let Some(rx) = subscribed else {
        return (
            StatusCode::NOT_FOUND,
            Json(jsonrpc_error(
                Value::Null,
                ERR_SESSION_INVALID,
                &format!("SessionError: unknown or terminated session `{sid}`"),
            )),
        )
            .into_response();
    };

    let sse_stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(val) => {
                    let ev = Event::default().event("message").data(val.to_string());
                    return Some((Ok::<Event, Infallible>(ev), rx));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(sse_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn handle_delete_mcp(State(state): State<Arc<HttpState>>, headers: HeaderMap) -> Response {
    if let Some(resp) = check_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_mcp_bearer(&headers, &state.config) {
        return resp;
    }
    let scoped = match check_mcp_session(&headers, &state.config) {
        Ok(summary) => summary,
        Err(resp) => return resp,
    };
    if modern::has_modern_header(&headers) {
        return session_method_not_allowed();
    }

    let Some(sid) = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "missing required `Mcp-Session-Id` header",
            )),
        )
            .into_response();
    };

    let removed =
        may_use_session(scoped.as_ref(), sid) && state.write_sessions().remove(sid).is_some();
    if removed {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(jsonrpc_error(
                Value::Null,
                ERR_SESSION_INVALID,
                &format!("SessionError: unknown or terminated session `{sid}`"),
            )),
        )
            .into_response()
    }
}
