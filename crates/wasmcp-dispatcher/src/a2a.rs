use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wasmcp_policy::PolicyError;
use wasmcp_runtime::{AccessLevel, CancellationHandle, ToolMetadata};
use wasmcp_telemetry::Redactor;

/// Well-known discovery path for an A2A Agent Card (`GET /.well-known/agent-card.json`).
pub const AGENT_CARD_PATH: &str = "/.well-known/agent-card.json";

fn default_discovery_timeout_ms() -> u64 {
    5_000
}

fn default_call_timeout_ms() -> u64 {
    30_000
}

fn default_max_output_bytes() -> usize {
    65_536
}

/// Declarative configuration for a remote A2A peer agent (`[remote_a2a.<name>]` in `~/.wasmcp/config.toml`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteA2aServerConfig {
    /// Base URL of the remote A2A server (e.g. `http://127.0.0.1:9999`).
    pub url: String,
    /// Optional Bearer token sent in outbound `Authorization` header (never logged).
    #[serde(default)]
    pub bearer_token: Option<String>,
    /// Optional namespace prefix prepended as `<prefix>_<skill_id>` (defaults to server name).
    #[serde(default)]
    pub tool_prefix: Option<String>,
    /// Strict timeout for startup Agent Card discovery (`GET /.well-known/agent-card.json`).
    #[serde(default = "default_discovery_timeout_ms")]
    pub discovery_timeout_ms: u64,
    /// Wall-clock timeout for proxied A2A JSON-RPC calls.
    #[serde(default = "default_call_timeout_ms")]
    pub call_timeout_ms: u64,
    /// Maximum output bytes retained after remote A2A execution.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
    /// Optional access-level ceiling filtering out discovered skills above this level.
    #[serde(default)]
    pub max_access_level: Option<AccessLevel>,
}

impl fmt::Debug for RemoteA2aServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteA2aServerConfig")
            .field("url", &self.url)
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("tool_prefix", &self.tool_prefix)
            .field("discovery_timeout_ms", &self.discovery_timeout_ms)
            .field("call_timeout_ms", &self.call_timeout_ms)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("max_access_level", &self.max_access_level)
            .finish()
    }
}

impl RemoteA2aServerConfig {
    /// Validates remote A2A server configuration invariants.
    pub fn validate(&self, server_name: &str) -> Result<(), PolicyError> {
        if server_name.trim().is_empty() {
            return Err(PolicyError::Manifest(
                "remote A2A server name must not be empty".to_owned(),
            ));
        }
        let url = self.url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(PolicyError::Manifest(format!(
                "remote A2A server `{server_name}` url `{url}` must start with `http://` or `https://`"
            )));
        }
        if self.discovery_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote A2A server `{server_name}` discovery_timeout_ms must be greater than zero"
            )));
        }
        if self.call_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote A2A server `{server_name}` call_timeout_ms must be greater than zero"
            )));
        }
        if self.max_output_bytes == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote A2A server `{server_name}` max_output_bytes must be greater than zero"
            )));
        }
        Ok(())
    }
}

/// Capabilities advertised by an A2A Agent Card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub push_notifications: bool,
    #[serde(default)]
    pub state_transition_history: bool,
}

/// Single skill advertised in an A2A Agent Card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkill {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub input_modes: Vec<String>,
    #[serde(default)]
    pub output_modes: Vec<String>,
}

/// Standard A2A Agent Card returned by `GET /.well-known/agent-card.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCard {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub url: String,
    #[serde(default)]
    pub version: String,
    #[serde(default = "default_preferred_transport")]
    pub preferred_transport: String,
    #[serde(default)]
    pub capabilities: AgentCapabilities,
    #[serde(default)]
    pub default_input_modes: Vec<String>,
    #[serde(default)]
    pub default_output_modes: Vec<String>,
    #[serde(default)]
    pub skills: Vec<AgentSkill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_schemes: Option<Value>,
}

fn default_preferred_transport() -> String {
    "JSONRPC".to_owned()
}

/// Discovered remote A2A skill mapped into `wasmcp`'s unified `ToolMetadata` representation.
#[derive(Debug, Clone)]
pub struct DiscoveredA2aSkill {
    pub skill_id: String,
    pub metadata: ToolMetadata,
}

/// Result returned by a proxied remote A2A call.
#[derive(Debug, Clone)]
pub struct A2aCallResult {
    pub output_json: String,
    pub duration_ms: u64,
}

/// Error returned by `A2aClient` operations (converted into `DispatcherError::A2a`).
#[derive(Debug, Clone)]
pub struct A2aClientError {
    pub message: String,
    pub retryable: bool,
}

impl A2aClientError {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }

    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }
}

/// Summary of a remote A2A task tracked in host memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct A2aTaskRecord {
    pub task_id: String,
    pub server: String,
    pub skill: Option<String>,
    pub state: String,
    pub summary: Option<String>,
}

/// Thread-safe host registry tracking remote A2A tasks across tool invocations.
#[derive(Debug, Default)]
pub struct A2aTaskTracker {
    tasks: Mutex<BTreeMap<(String, String), A2aTaskRecord>>,
}

impl A2aTaskTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, record: A2aTaskRecord) {
        if let Ok(mut guard) = self.tasks.lock() {
            guard.insert((record.server.clone(), record.task_id.clone()), record);
        }
    }

    #[must_use]
    pub fn list(&self, server: Option<&str>, state: Option<&str>) -> Vec<A2aTaskRecord> {
        let Ok(guard) = self.tasks.lock() else {
            return Vec::new();
        };
        guard
            .values()
            .filter(|r| server.is_none_or(|s| r.server == s))
            .filter(|r| state.is_none_or(|st| r.state == st))
            .cloned()
            .collect()
    }
}

/// Host-managed async HTTP/JSON-RPC 2.0 client for a single remote A2A peer agent.
pub struct A2aClient {
    name: String,
    config: RemoteA2aServerConfig,
    http: reqwest::Client,
}

impl fmt::Debug for A2aClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("A2aClient")
            .field("name", &self.name)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Parameters for `A2aClient::send_message`.
#[derive(Debug, Clone, Copy)]
pub struct A2aSendRequest<'a> {
    pub skill_id: Option<&'a str>,
    pub message: &'a str,
    pub task_id: Option<&'a str>,
    pub arguments: Option<&'a Value>,
    pub request_id: &'a str,
}

impl A2aClient {
    /// Creates a validated `A2aClient`.
    pub fn new(name: String, config: RemoteA2aServerConfig) -> Result<Self, PolicyError> {
        config.validate(&name)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| PolicyError::Manifest(format!("failed to build A2A HTTP client: {e}")))?;
        Ok(Self { name, config, http })
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn config(&self) -> &RemoteA2aServerConfig {
        &self.config
    }

    /// Builds a `Redactor` registered with this peer's `bearer_token` (if any).
    #[must_use]
    pub fn redactor(&self) -> Redactor {
        let mut r = Redactor::new();
        if let Some(tok) = self
            .config
            .bearer_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            r.register_secret(tok);
        }
        r
    }

    fn base_url(&self) -> String {
        self.config.url.trim().trim_end_matches('/').to_owned()
    }

    fn auth_headers(&self, json_body: bool) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if json_body {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        if let Some(tok) = self
            .config
            .bearer_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            let value = HeaderValue::from_str(&format!("Bearer {}", tok.trim()))
                .map_err(|e| format!("invalid bearer token header: {e}"))?;
            headers.insert(AUTHORIZATION, value);
        }
        Ok(headers)
    }

    /// Discovers the remote Agent Card (`GET /.well-known/agent-card.json`) under `discovery_timeout_ms`
    /// and maps each permitted skill into a unified `A2ATool` entry.
    pub async fn discover(&self) -> Result<Vec<DiscoveredA2aSkill>, String> {
        let redactor = self.redactor();
        let url = format!("{}{AGENT_CARD_PATH}", self.base_url());
        let headers = self
            .auth_headers(false)
            .map_err(|e| redactor.redact_str(&e))?;
        let timeout = Duration::from_millis(self.config.discovery_timeout_ms);

        let resp = tokio::time::timeout(timeout, self.http.get(&url).headers(headers).send())
            .await
            .map_err(|_| {
                format!(
                    "A2A discovery timed out after {}ms for `{}`",
                    self.config.discovery_timeout_ms, self.name
                )
            })?
            .map_err(|e| redactor.redact_str(&format!("A2A discovery HTTP error: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| redactor.redact_str(&format!("A2A discovery body read error: {e}")))?;

        if !status.is_success() {
            return Err(redactor.redact_str(&format!(
                "A2A discovery HTTP {} for `{}`: {}",
                status.as_u16(),
                self.name,
                body
            )));
        }

        let card: AgentCard = serde_json::from_str(&body).map_err(|e| {
            redactor.redact_str(&format!(
                "invalid Agent Card JSON from `{}`: {e}",
                self.name
            ))
        })?;

        let prefix = self
            .config
            .tool_prefix
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(&self.name);

        let mut tools = Vec::new();
        for skill in card.skills {
            let access_level = infer_skill_access_level(&skill.tags);
            if let Some(ceiling) = self.config.max_access_level
                && access_level > ceiling
            {
                continue;
            }
            let tool_name = format!("{prefix}_{}", skill.id);
            let description = if skill.description.trim().is_empty() {
                format!("Invoke remote A2A skill `{}` on `{}`", skill.id, card.name)
            } else {
                format!("[A2A:{}] {}", card.name, skill.description)
            };
            let metadata = ToolMetadata {
                name: tool_name,
                description,
                input_schema: a2a_skill_input_schema(),
                output_schema: Some(a2a_task_output_schema()),
                access_level,
                idempotent: access_level == AccessLevel::ReadOnly,
                open_world: true,
                supports_dry_run: true,
                requires_approval: access_level == AccessLevel::Destructive,
            };
            tools.push(DiscoveredA2aSkill {
                skill_id: skill.id,
                metadata,
            });
        }
        Ok(tools)
    }

    /// Sends an A2A JSON-RPC 2.0 request to `POST <url>/` with timeout, cancellation, and redaction.
    async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        request_id: &str,
        cancel: &CancellationHandle,
    ) -> Result<(Value, u64), A2aClientError> {
        let start = Instant::now();
        let redactor = self.redactor();

        if cancel.is_cancelled() {
            return Err(A2aClientError::permanent("A2A request cancelled"));
        }

        let headers = self
            .auth_headers(true)
            .map_err(|e| A2aClientError::permanent(redactor.redact_str(&e)))?;
        let url = format!("{}/", self.base_url());
        let payload = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": params,
        });

        let timeout = Duration::from_millis(self.config.call_timeout_ms);
        let send_fut = async {
            let resp = self
                .http
                .post(&url)
                .headers(headers)
                .json(&payload)
                .send()
                .await
                .map_err(|e| {
                    A2aClientError::retryable(
                        redactor.redact_str(&format!("A2A HTTP transport error: {e}")),
                    )
                })?;

            let status = resp.status();
            let text = resp.text().await.map_err(|e| {
                A2aClientError::retryable(redactor.redact_str(&format!("A2A body read error: {e}")))
            })?;

            if status.as_u16() == 429 || status.is_server_error() {
                return Err(A2aClientError::retryable(redactor.redact_str(&format!(
                    "A2A server `{}` returned HTTP {}: {text}",
                    self.name,
                    status.as_u16()
                ))));
            }
            if !status.is_success() {
                return Err(A2aClientError::permanent(redactor.redact_str(&format!(
                    "A2A server `{}` returned HTTP {}: {text}",
                    self.name,
                    status.as_u16()
                ))));
            }

            let rpc_resp: Value = serde_json::from_str(&text).map_err(|e| {
                A2aClientError::permanent(redactor.redact_str(&format!(
                    "A2A server `{}` returned invalid JSON-RPC: {e}",
                    self.name
                )))
            })?;

            if let Some(err_obj) = rpc_resp.get("error") {
                let msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown A2A JSON-RPC error");
                let code = err_obj
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(-32000);
                return Err(A2aClientError::permanent(redactor.redact_str(&format!(
                    "A2A JSON-RPC error {code} from `{}`: {msg}",
                    self.name
                ))));
            }

            let result = rpc_resp.get("result").cloned().ok_or_else(|| {
                A2aClientError::permanent(format!(
                    "A2A server `{}` response missing `result`",
                    self.name
                ))
            })?;
            Ok(result)
        };

        let result = tokio::select! {
            biased;
            () = wait_for_cancel(cancel) => {
                return Err(A2aClientError::permanent("A2A request cancelled"));
            }
            timed = tokio::time::timeout(timeout, send_fut) => {
                match timed {
                    Ok(inner) => inner?,
                    Err(_) => {
                        return Err(A2aClientError::retryable(format!(
                            "A2A call `{method}` to `{}` timed out after {}ms",
                            self.name, self.config.call_timeout_ms
                        )));
                    }
                }
            }
        };

        Ok((result, start.elapsed().as_millis() as u64))
    }

    /// Invokes a remote A2A skill via `message/send` and updates the host `A2aTaskTracker`.
    pub async fn send_message(
        &self,
        req: A2aSendRequest<'_>,
        cancel: &CancellationHandle,
        tracker: &A2aTaskTracker,
    ) -> Result<A2aCallResult, A2aClientError> {
        let mut parts = vec![json!({ "kind": "text", "text": req.message })];
        if let Some(args) = req.arguments
            && args.is_object()
        {
            parts.push(json!({ "kind": "data", "data": args }));
        }

        let mut msg_obj = serde_json::Map::new();
        msg_obj.insert("role".to_owned(), json!("user"));
        msg_obj.insert("parts".to_owned(), Value::Array(parts));
        if let Some(tid) = req.task_id.filter(|t| !t.trim().is_empty()) {
            msg_obj.insert("taskId".to_owned(), json!(tid));
        }

        let mut metadata = serde_json::Map::new();
        if let Some(skill) = req.skill_id.filter(|s| !s.trim().is_empty()) {
            metadata.insert("skill".to_owned(), json!(skill));
        }

        let mut params = serde_json::Map::new();
        params.insert("message".to_owned(), Value::Object(msg_obj));
        if !metadata.is_empty() {
            params.insert("metadata".to_owned(), Value::Object(metadata));
        }

        let (task, duration_ms) = self
            .rpc_call(
                "message/send",
                Value::Object(params),
                req.request_id,
                cancel,
            )
            .await?;

        let record = extract_task_record(&self.name, req.skill_id, &task);
        if let Some(rec) = record {
            tracker.upsert(rec);
        }

        let output = json!({
            "server": self.name,
            "skill": req.skill_id,
            "task": task,
        });
        let output_json = serde_json::to_string(&output)
            .map_err(|e| A2aClientError::permanent(format!("JSON encode error: {e}")))?;

        Ok(A2aCallResult {
            output_json,
            duration_ms,
        })
    }

    /// Queries remote task status (`tasks/get`) and updates the host `A2aTaskTracker`.
    pub async fn get_task(
        &self,
        task_id: &str,
        request_id: &str,
        cancel: &CancellationHandle,
        tracker: &A2aTaskTracker,
    ) -> Result<A2aCallResult, A2aClientError> {
        let (task, duration_ms) = self
            .rpc_call("tasks/get", json!({ "id": task_id }), request_id, cancel)
            .await?;

        if let Some(rec) = extract_task_record(&self.name, None, &task) {
            tracker.upsert(rec);
        }

        let output = json!({
            "server": self.name,
            "task": task,
        });
        let output_json = serde_json::to_string(&output)
            .map_err(|e| A2aClientError::permanent(format!("JSON encode error: {e}")))?;

        Ok(A2aCallResult {
            output_json,
            duration_ms,
        })
    }

    /// Cancels a remote task (`tasks/cancel`) and updates the host `A2aTaskTracker`.
    pub async fn cancel_task(
        &self,
        task_id: &str,
        request_id: &str,
        cancel: &CancellationHandle,
        tracker: &A2aTaskTracker,
    ) -> Result<A2aCallResult, A2aClientError> {
        let (task, duration_ms) = self
            .rpc_call("tasks/cancel", json!({ "id": task_id }), request_id, cancel)
            .await?;

        if let Some(rec) = extract_task_record(&self.name, None, &task) {
            tracker.upsert(rec);
        }

        let output = json!({
            "server": self.name,
            "task": task,
        });
        let output_json = serde_json::to_string(&output)
            .map_err(|e| A2aClientError::permanent(format!("JSON encode error: {e}")))?;

        Ok(A2aCallResult {
            output_json,
            duration_ms,
        })
    }
}

/// Host-managed A2A bridge storing connected remote peers and tracked task handles.
#[derive(Debug, Default)]
pub struct A2aBridge {
    clients: BTreeMap<String, Arc<A2aClient>>,
    tracker: Arc<A2aTaskTracker>,
}

impl A2aBridge {
    #[must_use]
    pub fn new(clients: BTreeMap<String, Arc<A2aClient>>) -> Self {
        Self {
            clients,
            tracker: Arc::new(A2aTaskTracker::new()),
        }
    }

    #[must_use]
    pub fn client(&self, server: &str) -> Option<&Arc<A2aClient>> {
        self.clients.get(server)
    }

    #[must_use]
    pub fn tracker(&self) -> &Arc<A2aTaskTracker> {
        &self.tracker
    }

    #[must_use]
    pub fn redactor_for(&self, server: Option<&str>) -> Redactor {
        let mut r = Redactor::new();
        match server {
            Some(s) => {
                if let Some(c) = self.clients.get(s)
                    && let Some(tok) = c
                        .config()
                        .bearer_token
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                {
                    r.register_secret(tok);
                }
            }
            None => {
                for c in self.clients.values() {
                    if let Some(tok) = c
                        .config()
                        .bearer_token
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                    {
                        r.register_secret(tok);
                    }
                }
            }
        }
        r
    }

    /// Executes one of the four host-managed A2A task lifecycle tools.
    pub async fn call_lifecycle_tool(
        &self,
        tool_name: &str,
        arguments: &Value,
        dry_run: bool,
        request_id: &str,
        cancel: &CancellationHandle,
    ) -> Result<A2aCallResult, A2aClientError> {
        match tool_name {
            "a2a_list_tasks" => {
                let server = arguments.get("server").and_then(Value::as_str);
                let state = arguments.get("state").and_then(Value::as_str);
                let tasks = self.tracker.list(server, state);
                let servers: Vec<&str> = self.clients.keys().map(String::as_str).collect();
                let payload = json!({
                    "servers": servers,
                    "tasks": tasks,
                });
                let output_json = serde_json::to_string(&payload)
                    .map_err(|e| A2aClientError::permanent(format!("JSON encode error: {e}")))?;
                Ok(A2aCallResult {
                    output_json,
                    duration_ms: 0,
                })
            }
            "a2a_task_status" => {
                let server = arguments
                    .get("server")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `server`"))?;
                let task_id = arguments
                    .get("task_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `task_id`"))?;
                let client = self.clients.get(server).ok_or_else(|| {
                    A2aClientError::permanent(format!("unknown remote A2A server `{server}`"))
                })?;
                client
                    .get_task(task_id, request_id, cancel, &self.tracker)
                    .await
            }
            "a2a_send_message" => {
                let server = arguments
                    .get("server")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `server`"))?;
                let message = arguments
                    .get("message")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `message`"))?;
                let skill = arguments.get("skill").and_then(Value::as_str);
                let task_id = arguments.get("task_id").and_then(Value::as_str);
                let extra_args = arguments.get("arguments");

                let client = self.clients.get(server).ok_or_else(|| {
                    A2aClientError::permanent(format!("unknown remote A2A server `{server}`"))
                })?;

                if dry_run {
                    let preview = json!({
                        "dry_run": true,
                        "server": server,
                        "skill": skill,
                        "task_id": task_id,
                        "message": message,
                        "arguments": extra_args,
                    });
                    let output_json = serde_json::to_string(&preview).map_err(|e| {
                        A2aClientError::permanent(format!("JSON encode error: {e}"))
                    })?;
                    return Ok(A2aCallResult {
                        output_json,
                        duration_ms: 0,
                    });
                }

                client
                    .send_message(
                        A2aSendRequest {
                            skill_id: skill,
                            message,
                            task_id,
                            arguments: extra_args,
                            request_id,
                        },
                        cancel,
                        &self.tracker,
                    )
                    .await
            }
            "a2a_cancel_task" => {
                let server = arguments
                    .get("server")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `server`"))?;
                let task_id = arguments
                    .get("task_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| A2aClientError::permanent("missing required field `task_id`"))?;
                let client = self.clients.get(server).ok_or_else(|| {
                    A2aClientError::permanent(format!("unknown remote A2A server `{server}`"))
                })?;
                if dry_run {
                    // Previewed locally like `a2a_send_message`: a dry run never reaches the
                    // peer, so the host enforces it (ADR 0010).
                    let preview = json!({
                        "dry_run": true,
                        "server": server,
                        "task_id": task_id,
                        "action": "cancel",
                    });
                    let output_json = serde_json::to_string(&preview).map_err(|e| {
                        A2aClientError::permanent(format!("JSON encode error: {e}"))
                    })?;
                    return Ok(A2aCallResult {
                        output_json,
                        duration_ms: 0,
                    });
                }
                client
                    .cancel_task(task_id, request_id, cancel, &self.tracker)
                    .await
            }
            other => Err(A2aClientError::permanent(format!(
                "unknown A2A lifecycle tool `{other}`"
            ))),
        }
    }
}

/// Returns `ToolMetadata` definitions for the 4 host-managed A2A task lifecycle tools.
#[must_use]
pub fn a2a_lifecycle_tool_specs() -> Vec<ToolMetadata> {
    vec![
        ToolMetadata {
            name: "a2a_list_tasks".to_owned(),
            description: "List remote A2A tasks tracked by the host A2A bridge".to_owned(),
            input_schema: serde_json::to_string(&json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "server": { "type": "string", "description": "Optional remote A2A server filter" },
                    "state": { "type": "string", "description": "Optional task state filter (e.g. working, completed, failed, canceled, input-required)" }
                }
            }))
            .expect("schema json"),
            output_schema: Some(
                serde_json::to_string(&json!({
                    "type": "object",
                    "properties": {
                        "servers": { "type": "array", "items": { "type": "string" } },
                        "tasks": { "type": "array" }
                    }
                }))
                .expect("schema json"),
            ),
            access_level: AccessLevel::ReadOnly,
            idempotent: true,
            open_world: false,
            supports_dry_run: false,
            requires_approval: false,
        },
        ToolMetadata {
            name: "a2a_task_status".to_owned(),
            description: "Fetch the current status and artifacts of a remote A2A task (tasks/get)"
                .to_owned(),
            input_schema: serde_json::to_string(&json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["server", "task_id"],
                "properties": {
                    "server": { "type": "string", "description": "Configured remote A2A server name" },
                    "task_id": { "type": "string", "description": "Remote A2A task identifier" }
                }
            }))
            .expect("schema json"),
            output_schema: Some(a2a_task_output_schema()),
            access_level: AccessLevel::ReadOnly,
            idempotent: true,
            open_world: true,
            supports_dry_run: false,
            requires_approval: false,
        },
        ToolMetadata {
            name: "a2a_send_message".to_owned(),
            description:
                "Send a message to a remote A2A agent (message/send, supports optional skill & dry-run)"
                    .to_owned(),
            input_schema: serde_json::to_string(&json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["server", "message"],
                "properties": {
                    "server": { "type": "string", "description": "Configured remote A2A server name" },
                    "message": { "type": "string", "description": "Natural-language task message or JSON payload" },
                    "skill": { "type": "string", "description": "Optional target skill ID on the remote agent" },
                    "task_id": { "type": "string", "description": "Optional existing task ID to continue" },
                    "arguments": { "type": "object", "additionalProperties": true, "description": "Optional structured JSON arguments attached as a DataPart" }
                }
            }))
            .expect("schema json"),
            output_schema: Some(a2a_task_output_schema()),
            access_level: AccessLevel::Mutating,
            idempotent: false,
            open_world: true,
            supports_dry_run: true,
            requires_approval: false,
        },
        ToolMetadata {
            name: "a2a_cancel_task".to_owned(),
            description: "Request cancellation of an in-flight remote A2A task (tasks/cancel)"
                .to_owned(),
            input_schema: serde_json::to_string(&json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["server", "task_id"],
                "properties": {
                    "server": { "type": "string", "description": "Configured remote A2A server name" },
                    "task_id": { "type": "string", "description": "Remote A2A task identifier to cancel" }
                }
            }))
            .expect("schema json"),
            output_schema: Some(a2a_task_output_schema()),
            access_level: AccessLevel::Mutating,
            idempotent: true,
            open_world: true,
            supports_dry_run: true,
            requires_approval: false,
        },
    ]
}

fn a2a_skill_input_schema() -> String {
    serde_json::to_string(&json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["message"],
        "properties": {
            "message": { "type": "string", "description": "Task prompt or instruction for the remote A2A skill" },
            "task_id": { "type": "string", "description": "Optional existing A2A task identifier to continue" },
            "arguments": { "type": "object", "additionalProperties": true, "description": "Optional structured JSON arguments sent as an A2A DataPart" }
        }
    }))
    .expect("schema json")
}

fn a2a_task_output_schema() -> String {
    serde_json::to_string(&json!({
        "type": "object",
        "properties": {
            "server": { "type": "string" },
            "skill": { "type": ["string", "null"] },
            "task": { "type": "object" }
        }
    }))
    .expect("schema json")
}

fn infer_skill_access_level(tags: &[String]) -> AccessLevel {
    for tag in tags {
        match tag.trim().to_ascii_lowercase().as_str() {
            "destructive" => return AccessLevel::Destructive,
            "mutating" => return AccessLevel::Mutating,
            "read_only" | "read-only" | "readonly" => return AccessLevel::ReadOnly,
            _ => {}
        }
    }
    AccessLevel::Mutating
}

fn extract_task_record(server: &str, skill: Option<&str>, task: &Value) -> Option<A2aTaskRecord> {
    let task_id = task.get("id").and_then(Value::as_str)?.to_owned();
    let state = task
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let summary = task
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(A2aTaskRecord {
        task_id,
        server: server.to_owned(),
        skill: skill.map(ToOwned::to_owned),
        state,
        summary,
    })
}

async fn wait_for_cancel(cancel: &CancellationHandle) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
