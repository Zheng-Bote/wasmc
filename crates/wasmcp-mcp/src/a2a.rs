use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock, Weak};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use wasmcp_dispatcher::{
    AGENT_CARD_PATH, AgentCapabilities, AgentCard, AgentSkill, DispatchRequest, Dispatcher,
    TERMINAL_TASK_STATES,
};
use wasmcp_policy::{HostLimits, SessionStore, Sweep};
use wasmcp_runtime::CancellationHandle;
use wasmcp_telemetry::resource_limit_event;

use crate::admin::extract_and_validate_session;
use crate::auth::bearer_matches;
use crate::calls::RunningCalls;
use crate::http::is_origin_allowed;
use crate::{
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE, ERR_RESOURCE_LIMIT,
    MAX_REQUEST_BODY_BYTES, jsonrpc_error, jsonrpc_result, normalize_request_id,
};

/// JSON-RPC error code for unknown A2A tasks (`Task not found`).
pub const ERR_A2A_TASK_NOT_FOUND: i64 = -32001;

/// Configuration for the native `wasmcp` A2A Protocol Gateway (`/.well-known/agent-card.json` + JSON-RPC 2.0 / SSE).
#[derive(Clone)]
pub struct A2aGatewayConfig {
    /// Human-readable agent name advertised in the Agent Card.
    pub name: String,
    /// Agent description advertised in the Agent Card.
    pub description: String,
    /// Public endpoint URL advertised in the Agent Card (e.g. `http://127.0.0.1:9999/`).
    pub public_url: String,
    /// Additional allowed `Origin` headers beyond localhost (`localhost`, `127.0.0.1`, `[::1]`).
    pub allowed_origins: Vec<String>,
    /// Optional Bearer token required on `POST /` (never logged or included in `Debug`).
    pub bearer_token: Option<String>,
    /// Optional scoped `SessionStore` enabling two-layer session-token authentication on `POST /`.
    pub session_store: Option<Arc<SessionStore>>,
}

impl Default for A2aGatewayConfig {
    fn default() -> Self {
        Self {
            name: "wasmcp".to_owned(),
            description: "wasmcp multi-agent WebAssembly runtime".to_owned(),
            public_url: "http://127.0.0.1:9999/".to_owned(),
            allowed_origins: Vec::new(),
            bearer_token: None,
            session_store: None,
        }
    }
}

impl fmt::Debug for A2aGatewayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("A2aGatewayConfig")
            .field("name", &self.name)
            .field("description", &self.description)
            .field("public_url", &self.public_url)
            .field("allowed_origins", &self.allowed_origins)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct A2aTaskStatus {
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct A2aTask {
    id: String,
    context_id: String,
    status: A2aTaskStatus,
    #[serde(default)]
    artifacts: Vec<Value>,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    /// Last update, for retention (ADR 0011); never serialized.
    #[serde(skip)]
    updated_at: Option<Instant>,
}

#[derive(Debug)]
struct A2aState {
    dispatcher: Arc<Dispatcher>,
    config: A2aGatewayConfig,
    tasks: RwLock<BTreeMap<String, A2aTask>>,
    /// Running calls by task id.
    calls: Arc<RunningCalls>,
    max_tasks: usize,
    terminal_retention: Duration,
    active_retention: Duration,
}

impl A2aState {
    fn purge(&self, tasks: &mut BTreeMap<String, A2aTask>) -> usize {
        let now = Instant::now();
        let before = tasks.len();
        tasks.retain(|_, task| {
            let retention = if TERMINAL_TASK_STATES.contains(&task.status.state.as_str()) {
                self.terminal_retention
            } else {
                self.active_retention
            };
            task.updated_at
                .is_none_or(|at| now.saturating_duration_since(at) <= retention)
        });
        before - tasks.len()
    }

    /// Checks that a new task can be held, sweeping expired tasks first (ADR 0011).
    fn has_room_for(&self, task_id: &str) -> bool {
        let mut tasks = self
            .tasks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tasks.contains_key(task_id) || tasks.len() < self.max_tasks {
            return true;
        }
        self.purge(&mut tasks);
        tasks.len() < self.max_tasks
    }

    /// JSON-RPC error answered when the task map is full.
    fn task_store_full(&self, id: Value) -> Response {
        let limit = self.max_tasks;
        self.dispatcher.telemetry().emit(&resource_limit_event(
            "a2a_gateway_tasks",
            limit,
            "A2A gateway task map full; refused a new task",
        ));
        let mut body = jsonrpc_error(
            id,
            ERR_RESOURCE_LIMIT,
            &format!(
                "ResourceLimitError: host store `a2a_gateway_tasks` is full (limit {limit}); retry later"
            ),
        );
        body["error"]["data"] = json!({
            "error_category": "ResourceLimitError",
            "store": "a2a_gateway_tasks",
            "limit": limit,
            "retryable": true,
        });
        (StatusCode::OK, Json(body)).into_response()
    }
}

impl Sweep for A2aState {
    fn store_name(&self) -> &'static str {
        "a2a_gateway_tasks"
    }

    fn sweep(&self) -> usize {
        let mut tasks = self
            .tasks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.purge(&mut tasks)
    }
}

/// Native Agent-to-Agent (A2A) protocol gateway backed by `Dispatcher`.
#[derive(Debug)]
pub struct A2aGateway {
    state: Arc<A2aState>,
}

impl A2aGateway {
    /// Creates a new A2A gateway with default localhost configuration.
    #[must_use]
    pub fn new(dispatcher: Arc<Dispatcher>) -> Self {
        Self::with_config(dispatcher, A2aGatewayConfig::default())
    }

    /// Creates a new A2A gateway with explicit `A2aGatewayConfig`.
    #[must_use]
    pub fn with_config(dispatcher: Arc<Dispatcher>, config: A2aGatewayConfig) -> Self {
        Self::with_config_and_limits(dispatcher, config, &HostLimits::default())
    }

    /// Creates a gateway whose task map is bounded by `max_a2a_tasks` and the A2A retention
    /// times (ADR 0011).
    #[must_use]
    pub fn with_config_and_limits(
        dispatcher: Arc<Dispatcher>,
        config: A2aGatewayConfig,
        limits: &HostLimits,
    ) -> Self {
        Self {
            state: Arc::new(A2aState {
                dispatcher,
                config,
                tasks: RwLock::new(BTreeMap::new()),
                calls: Arc::default(),
                max_tasks: limits.max_a2a_tasks.max(1),
                terminal_retention: Duration::from_secs(limits.a2a_terminal_task_retention_secs),
                active_retention: Duration::from_secs(limits.a2a_active_task_retention_secs),
            }),
        }
    }

    /// Weak handle for the periodic sweeper (ADR 0011 decision 3).
    #[must_use]
    pub fn sweep_handle(&self) -> Weak<dyn Sweep> {
        let state: Arc<dyn Sweep> = self.state.clone();
        Arc::downgrade(&state)
    }

    /// Builds an `axum::Router` serving `GET /.well-known/agent-card.json` and `POST /`.
    pub fn router(&self) -> Router {
        Router::new()
            .route(AGENT_CARD_PATH, get(handle_agent_card))
            .route("/", post(handle_post_rpc))
            .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
            .with_state(Arc::clone(&self.state))
    }

    /// Serves A2A traffic on an already-bound `TcpListener`.
    pub async fn serve_listener(&self, listener: TcpListener) -> io::Result<()> {
        let app = self.router();
        axum::serve(listener, app).await
    }

    /// Binds to `addr` and serves A2A traffic.
    pub async fn serve_addr(&self, addr: SocketAddr) -> io::Result<()> {
        let listener = TcpListener::bind(addr).await?;
        self.serve_listener(listener).await
    }
}

fn check_origin(headers: &HeaderMap, config: &A2aGatewayConfig) -> Option<Response> {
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

fn check_bearer_auth(headers: &HeaderMap, config: &A2aGatewayConfig) -> Option<Response> {
    let expected = config
        .bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())?;
    if !bearer_matches(headers, expected) {
        return Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Unauthorized: missing or invalid Bearer token" })),
            )
                .into_response(),
        );
    }
    None
}

async fn handle_agent_card(State(state): State<Arc<A2aState>>, headers: HeaderMap) -> Response {
    if let Some(resp) = check_origin(&headers, &state.config) {
        return resp;
    }

    let skills: Vec<AgentSkill> = state
        .dispatcher
        .list_tools()
        .into_iter()
        .map(|tool| AgentSkill {
            id: tool.metadata.name.clone(),
            name: tool.metadata.name,
            description: tool.metadata.description,
            tags: vec![tool.metadata.access_level.as_str().to_owned()],
            input_modes: vec!["application/json".to_owned(), "text/plain".to_owned()],
            output_modes: vec!["application/json".to_owned(), "text/plain".to_owned()],
        })
        .collect();

    let security_schemes = state
        .config
        .bearer_token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|_| {
            json!({
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            })
        });

    let card = AgentCard {
        name: state.config.name.clone(),
        description: state.config.description.clone(),
        url: state.config.public_url.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        preferred_transport: "JSONRPC".to_owned(),
        capabilities: AgentCapabilities {
            streaming: true,
            push_notifications: false,
            state_transition_history: true,
        },
        default_input_modes: vec!["text/plain".to_owned(), "application/json".to_owned()],
        default_output_modes: vec!["text/plain".to_owned(), "application/json".to_owned()],
        skills,
        security_schemes,
    };

    (StatusCode::OK, Json(card)).into_response()
}

async fn handle_post_rpc(
    State(state): State<Arc<A2aState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(resp) = check_origin(&headers, &state.config) {
        return resp;
    }
    if let Some(resp) = check_bearer_auth(&headers, &state.config) {
        return resp;
    }
    let validated_session = if let Some(store) = &state.config.session_store {
        let allow_bearer_fallback = state
            .config
            .bearer_token
            .as_deref()
            .is_none_or(|t| t.trim().is_empty());
        match extract_and_validate_session(&headers, store, allow_bearer_fallback) {
            Ok(summary) => Some(summary),
            Err(resp) => return resp,
        }
    } else {
        None
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(jsonrpc_error(
                    Value::Null,
                    ERR_PARSE,
                    &format!("parse error: {err}"),
                )),
            )
                .into_response();
        }
    };

    let Some(obj) = parsed.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "JSON-RPC request must be an object",
            )),
        )
            .into_response();
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = obj.get("id").cloned().unwrap_or(Value::Null);
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc_error(
                id,
                ERR_INVALID_REQUEST,
                "missing or invalid `jsonrpc` version",
            )),
        )
            .into_response();
    }

    let id = obj.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc_error(
                id,
                ERR_INVALID_REQUEST,
                "missing string `method`",
            )),
        )
            .into_response();
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "message/send" | "tasks/send" => {
            handle_message_send(state, id, params, validated_session.map(|s| s.session_id)).await
        }
        "message/stream" | "tasks/sendSubscribe" => {
            handle_message_stream(state, id, params, validated_session.map(|s| s.session_id)).await
        }
        "tasks/get" => handle_tasks_get(&state, id, &params),
        "tasks/list" => handle_tasks_list(&state, id, &params),
        "tasks/cancel" => handle_tasks_cancel(&state, id, &params),
        other => (
            StatusCode::OK,
            Json(jsonrpc_error(
                id,
                ERR_METHOD_NOT_FOUND,
                &format!("method not found: `{other}`"),
            )),
        )
            .into_response(),
    }
}

struct ParsedMessageInput {
    task_id: String,
    context_id: String,
    skill: String,
    arguments: Value,
    dry_run: bool,
    approval_id: Option<String>,
    user_message: Value,
}

fn parse_message_params(state: &A2aState, params: &Value) -> Result<ParsedMessageInput, String> {
    let message = params
        .get("message")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| "missing object `params.message`".to_owned())?;

    let metadata = params.get("metadata");

    let task_id = message
        .get("taskId")
        .and_then(Value::as_str)
        .or_else(|| params.get("id").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(generate_task_id);

    let context_id = message
        .get("contextId")
        .and_then(Value::as_str)
        .or_else(|| params.get("contextId").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("ctx-{task_id}"));

    let parts = message
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut data_part: Option<Value> = None;
    let mut text_parts: Vec<String> = Vec::new();
    for part in &parts {
        if let Some(data) = part.get("data").filter(|v| v.is_object()) {
            data_part = Some(data.clone());
        } else if let Some(text) = part.get("text").and_then(Value::as_str) {
            text_parts.push(text.to_owned());
        }
    }
    let combined_text = text_parts.join("\n");

    let explicit_skill = metadata
        .and_then(|m| m.get("skill"))
        .and_then(Value::as_str)
        .or_else(|| params.get("skill").and_then(Value::as_str))
        .or_else(|| {
            data_part
                .as_ref()
                .and_then(|d| d.get("skill"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let skill = match explicit_skill {
        Some(s) => s,
        None => {
            let visible = state.dispatcher.list_tools();
            if visible.len() == 1 {
                visible[0].metadata.name.clone()
            } else {
                return Err(
                    "missing target `skill` in `params.metadata.skill` (multiple tools available)"
                        .to_owned(),
                );
            }
        }
    };

    let arguments = if let Some(data) = data_part {
        if let Some(inner) = data.get("arguments").filter(|v| v.is_object()) {
            inner.clone()
        } else {
            data
        }
    } else if !combined_text.trim().is_empty() {
        serde_json::from_str::<Value>(&combined_text)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };

    let dry_run = metadata
        .and_then(|m| m.get("dryRun").or_else(|| m.get("dry_run")))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let approval_id = metadata
        .and_then(|m| m.get("approvalId").or_else(|| m.get("approval_id")))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    Ok(ParsedMessageInput {
        task_id,
        context_id,
        skill,
        arguments,
        dry_run,
        approval_id,
        user_message: message,
    })
}

fn upsert_task(state: &A2aState, mut task: A2aTask) {
    task.updated_at = Some(Instant::now());
    if let Ok(mut guard) = state.tasks.write() {
        // A new task over the limit (a race after `has_room_for`) is not tracked; existing
        // tasks are never evicted (ADR 0011).
        if guard.contains_key(&task.id) || guard.len() < state.max_tasks {
            guard.insert(task.id.clone(), task);
        }
    }
}

fn build_agent_text_message(text: &str) -> Value {
    json!({
        "role": "agent",
        "parts": [{ "kind": "text", "text": text }]
    })
}

fn build_artifact(skill: &str, text: &str, structured: Option<&Value>) -> Value {
    let mut parts = vec![json!({ "kind": "text", "text": text })];
    if let Some(sc) = structured {
        parts.push(json!({ "kind": "data", "data": sc }));
    }
    json!({
        "artifactId": format!("art-{}", generate_task_id()),
        "name": skill,
        "parts": parts,
    })
}

async fn execute_task(
    state: Arc<A2aState>,
    parsed: ParsedMessageInput,
) -> (A2aTask, Option<Value>) {
    let mut task = A2aTask {
        id: parsed.task_id.clone(),
        context_id: parsed.context_id.clone(),
        status: A2aTaskStatus {
            state: "working".to_owned(),
            message: Some(build_agent_text_message(&format!(
                "Executing skill `{}`",
                parsed.skill
            ))),
            metadata: None,
        },
        artifacts: Vec::new(),
        history: vec![parsed.user_message.clone()],
        metadata: Some(json!({ "skill": parsed.skill })),
        updated_at: None,
    };
    // Registered before the task is visible, so `tasks/cancel` always finds the call.
    let cancel = CancellationHandle::new();
    let running = state.calls.register(parsed.task_id.clone(), cancel.clone());
    upsert_task(&state, task.clone());

    let res = state
        .dispatcher
        .invoke_with_cancel(
            DispatchRequest {
                request_id: Some(parsed.task_id.clone()),
                tool_name: parsed.skill.clone(),
                arguments: parsed.arguments,
                dry_run: parsed.dry_run,
                approval_id: parsed.approval_id,
                trace_id: None,
                parent_span_id: None,
                session_id: Some(parsed.context_id.clone()),
            },
            cancel,
        )
        .await;
    drop(running);

    // Preserve `canceled` state if `tasks/cancel` raced while executing.
    let was_canceled = state
        .tasks
        .read()
        .ok()
        .and_then(|guard| guard.get(&task.id).map(|t| t.status.state == "canceled"))
        .unwrap_or(false);

    let mut emitted_artifact: Option<Value> = None;

    match res {
        Ok(output) if !was_canceled => {
            let artifact = build_artifact(
                &parsed.skill,
                &output.text,
                output.structured_content.as_ref(),
            );
            emitted_artifact = Some(artifact.clone());
            task.artifacts.push(artifact);
            let agent_msg = build_agent_text_message(&output.text);
            task.history.push(agent_msg.clone());
            task.status = A2aTaskStatus {
                state: "completed".to_owned(),
                message: Some(agent_msg),
                metadata: Some(json!({
                    "duration_ms": output.duration_ms,
                    "truncated": output.truncated,
                })),
            };
        }
        Ok(_) => {
            task.status = A2aTaskStatus {
                state: "canceled".to_owned(),
                message: Some(build_agent_text_message("Task canceled")),
                metadata: None,
            };
        }
        Err(err) => {
            let err_json = err.to_structured_json();
            let next_state = if was_canceled || err.category() == "CancelledError" {
                "canceled"
            } else if err.category() == "ApprovalRequiredError" {
                "input-required"
            } else {
                "failed"
            };
            let agent_msg = build_agent_text_message(&err.to_string());
            task.history.push(agent_msg.clone());
            task.status = A2aTaskStatus {
                state: next_state.to_owned(),
                message: Some(agent_msg),
                metadata: Some(err_json),
            };
        }
    }

    upsert_task(&state, task.clone());
    (task, emitted_artifact)
}

async fn handle_message_send(
    state: Arc<A2aState>,
    id: Value,
    params: Value,
    scoped_session_id: Option<String>,
) -> Response {
    let mut parsed = match parse_message_params(&state, &params) {
        Ok(p) => p,
        Err(msg) => {
            return (
                StatusCode::OK,
                Json(jsonrpc_error(id, ERR_INVALID_PARAMS, &msg)),
            )
                .into_response();
        }
    };
    if let Some(sid) = scoped_session_id {
        parsed.context_id = sid;
    }
    if !state.has_room_for(&parsed.task_id) {
        return state.task_store_full(id);
    }

    let (task, _) = execute_task(state, parsed).await;
    (
        StatusCode::OK,
        Json(jsonrpc_result(
            id,
            serde_json::to_value(task).unwrap_or(json!({})),
        )),
    )
        .into_response()
}

async fn handle_message_stream(
    state: Arc<A2aState>,
    id: Value,
    params: Value,
    scoped_session_id: Option<String>,
) -> Response {
    let mut parsed = match parse_message_params(&state, &params) {
        Ok(p) => p,
        Err(msg) => {
            return (
                StatusCode::OK,
                Json(jsonrpc_error(id, ERR_INVALID_PARAMS, &msg)),
            )
                .into_response();
        }
    };
    if let Some(sid) = scoped_session_id {
        parsed.context_id = sid;
    }
    if !state.has_room_for(&parsed.task_id) {
        return state.task_store_full(id);
    }

    let (tx, rx) = mpsc::channel::<Value>(16);
    let task_id = parsed.task_id.clone();
    let context_id = parsed.context_id.clone();
    let skill_name = parsed.skill.clone();
    let req_id_str = normalize_request_id(&id);

    tokio::spawn(async move {
        let working_event = jsonrpc_result(
            id.clone(),
            json!({
                "kind": "status-update",
                "taskId": task_id,
                "contextId": context_id,
                "status": {
                    "state": "working",
                    "message": build_agent_text_message(&format!("Executing skill `{skill_name}`"))
                },
                "final": false,
                "metadata": { "requestId": req_id_str }
            }),
        );
        let _ = tx.send(working_event).await;

        let (task, artifact) = execute_task(state, parsed).await;

        if let Some(art) = artifact {
            let artifact_event = jsonrpc_result(
                id.clone(),
                json!({
                    "kind": "artifact-update",
                    "taskId": task.id,
                    "contextId": task.context_id,
                    "artifact": art,
                    "lastChunk": true
                }),
            );
            let _ = tx.send(artifact_event).await;
        }

        let final_event = jsonrpc_result(
            id,
            json!({
                "kind": "status-update",
                "taskId": task.id,
                "contextId": task.context_id,
                "status": task.status,
                "final": true
            }),
        );
        let _ = tx.send(final_event).await;
    });

    let event_stream = stream::unfold(rx, |mut rx| async move {
        let payload = rx.recv().await?;
        let data = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
        Some((Ok::<Event, Infallible>(Event::default().data(data)), rx))
    });

    Sse::new(event_stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

fn handle_tasks_get(state: &A2aState, id: Value, params: &Value) -> Response {
    let Some(task_id) = params.get("id").and_then(Value::as_str) else {
        return (
            StatusCode::OK,
            Json(jsonrpc_error(
                id,
                ERR_INVALID_PARAMS,
                "missing string `params.id`",
            )),
        )
            .into_response();
    };

    let task = state
        .tasks
        .read()
        .ok()
        .and_then(|guard| guard.get(task_id).cloned());
    match task {
        Some(t) => (
            StatusCode::OK,
            Json(jsonrpc_result(
                id,
                serde_json::to_value(t).unwrap_or(json!({})),
            )),
        )
            .into_response(),
        None => (
            StatusCode::OK,
            Json(jsonrpc_error(
                id,
                ERR_A2A_TASK_NOT_FOUND,
                &format!("task `{task_id}` not found"),
            )),
        )
            .into_response(),
    }
}

fn handle_tasks_list(state: &A2aState, id: Value, params: &Value) -> Response {
    let context_filter = params.get("contextId").and_then(Value::as_str);
    let state_filter = params.get("state").and_then(Value::as_str);

    let tasks: Vec<A2aTask> = state
        .tasks
        .read()
        .map(|guard| {
            guard
                .values()
                .filter(|t| context_filter.is_none_or(|c| t.context_id == c))
                .filter(|t| state_filter.is_none_or(|s| t.status.state == s))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    (
        StatusCode::OK,
        Json(jsonrpc_result(id, json!({ "tasks": tasks }))),
    )
        .into_response()
}

fn handle_tasks_cancel(state: &A2aState, id: Value, params: &Value) -> Response {
    let Some(task_id) = params.get("id").and_then(Value::as_str) else {
        return (
            StatusCode::OK,
            Json(jsonrpc_error(
                id,
                ERR_INVALID_PARAMS,
                "missing string `params.id`",
            )),
        )
            .into_response();
    };

    state.calls.cancel(task_id);

    let updated = state.tasks.write().ok().and_then(|mut guard| {
        let task = guard.get_mut(task_id)?;
        task.status = A2aTaskStatus {
            state: "canceled".to_owned(),
            message: Some(build_agent_text_message("Task canceled by client")),
            metadata: None,
        };
        Some(task.clone())
    });

    match updated {
        Some(t) => (
            StatusCode::OK,
            Json(jsonrpc_result(
                id,
                serde_json::to_value(t).unwrap_or(json!({})),
            )),
        )
            .into_response(),
        None => (
            StatusCode::OK,
            Json(jsonrpc_error(
                id,
                ERR_A2A_TASK_NOT_FOUND,
                &format!("task `{task_id}` not found"),
            )),
        )
            .into_response(),
    }
}

fn generate_task_id() -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    format!("task-{}", hex::encode(buf))
}
