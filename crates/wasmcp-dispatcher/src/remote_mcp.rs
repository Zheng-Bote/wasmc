use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use wasmcp_policy::{HostLimits, PolicyError};
use wasmcp_runtime::{AccessLevel, CancellationHandle, RuntimeError, ToolMetadata};
use wasmcp_telemetry::{Redactor, SecretString};

use crate::frame::{BodyError, FRAME_TOO_LARGE, read_bounded_body};

/// Header name defined by MCP `2025-11-25` Streamable HTTP transport for session correlation.
pub const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

/// Protocol version advertised when connecting to remote Streamable HTTP MCP servers.
pub const REMOTE_MCP_PROTOCOL_VERSION: &str = "2025-11-25";

fn default_discovery_timeout_ms() -> u64 {
    5_000
}

fn default_call_timeout_ms() -> u64 {
    30_000
}

fn default_max_output_bytes() -> usize {
    65_536
}

/// Declarative configuration for a remote Streamable HTTP MCP server (`[remote_mcp.<name>]`).
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct RemoteMcpServerConfig {
    /// Streamable HTTP MCP endpoint URL (e.g. `http://127.0.0.1:9001/mcp`).
    pub url: String,
    /// Optional Bearer token sent in outbound `Authorization` header (never logged).
    #[serde(default)]
    pub bearer_token: Option<SecretString>,
    /// Optional namespace prefix prepended as `<prefix>_<tool>` to discovered remote tools.
    #[serde(default)]
    pub tool_prefix: Option<String>,
    /// Strict timeout for startup discovery (`initialize` + `tools/list`).
    #[serde(default = "default_discovery_timeout_ms")]
    pub discovery_timeout_ms: u64,
    /// Wall-clock timeout for proxied `tools/call` invocations.
    #[serde(default = "default_call_timeout_ms")]
    pub call_timeout_ms: u64,
    /// Maximum output bytes retained after remote `tools/call` execution.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
    /// Optional ceiling filtering out discovered remote tools above this access level.
    #[serde(default)]
    pub max_access_level: Option<AccessLevel>,
}

impl fmt::Debug for RemoteMcpServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteMcpServerConfig")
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

impl RemoteMcpServerConfig {
    /// Validates remote MCP server configuration invariants.
    pub fn validate(&self, server_name: &str) -> Result<(), PolicyError> {
        if server_name.trim().is_empty() {
            return Err(PolicyError::Manifest(
                "remote MCP server name must not be empty".to_owned(),
            ));
        }
        let url = self.url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(PolicyError::Manifest(format!(
                "remote MCP server `{server_name}` url `{url}` must start with `http://` or `https://`"
            )));
        }
        if self.discovery_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote MCP server `{server_name}` discovery_timeout_ms must be greater than zero"
            )));
        }
        if self.call_timeout_ms == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote MCP server `{server_name}` call_timeout_ms must be greater than zero"
            )));
        }
        if self.max_output_bytes == 0 {
            return Err(PolicyError::Manifest(format!(
                "remote MCP server `{server_name}` max_output_bytes must be greater than zero"
            )));
        }
        Ok(())
    }
}

/// Discovered remote MCP tool mapped into `wasmcp`'s unified `ToolMetadata` representation.
#[derive(Debug, Clone)]
pub struct DiscoveredRemoteTool {
    /// Exact tool name exposed by the remote MCP server.
    pub remote_tool_name: String,
    /// Catalog metadata (with optional `tool_prefix` applied to `metadata.name`).
    pub metadata: ToolMetadata,
}

/// Result returned by a proxied remote Streamable HTTP `tools/call`.
#[derive(Debug, Clone)]
pub struct RemoteCallResult {
    pub output_json: String,
    pub duration_ms: u64,
}

/// Streamable HTTP (`2025-11-25`) client for discovering and invoking tools on a remote MCP server.
pub struct RemoteMcpClient {
    name: String,
    config: RemoteMcpServerConfig,
    http: reqwest::Client,
    session_id: Mutex<Option<String>>,
    max_frame_bytes: usize,
}

/// Error of a JSON-RPC POST to the remote server.
#[derive(Debug)]
enum PostError {
    Transport(String),
    /// The response body exceeded `max_frame_bytes` (ADR 0011 decision 4).
    FrameTooLarge(usize),
}

impl fmt::Display for PostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(msg) => f.write_str(msg),
            Self::FrameTooLarge(max) => write!(
                f,
                "remote MCP response larger than max_frame_bytes ({max}); the response was dropped"
            ),
        }
    }
}

impl From<PostError> for String {
    fn from(err: PostError) -> Self {
        err.to_string()
    }
}

impl From<String> for PostError {
    fn from(msg: String) -> Self {
        Self::Transport(msg)
    }
}

impl fmt::Debug for RemoteMcpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteMcpClient")
            .field("name", &self.name)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl RemoteMcpClient {
    /// Creates a new `RemoteMcpClient` after validating `config`.
    pub fn new(name: String, config: RemoteMcpServerConfig) -> Result<Self, PolicyError> {
        config.validate(&name)?;
        let http = reqwest::Client::builder().build().map_err(|e| {
            PolicyError::Manifest(format!(
                "failed to initialize HTTP client for remote MCP `{name}`: {e}"
            ))
        })?;
        Ok(Self {
            name,
            config,
            http,
            session_id: Mutex::new(None),
            max_frame_bytes: HostLimits::default().max_frame_bytes,
        })
    }

    /// Sets the largest response body read from this server (ADR 0011 decision 4).
    #[must_use]
    pub fn with_max_frame_bytes(mut self, max: usize) -> Self {
        self.max_frame_bytes = max;
        self
    }

    /// Returns the configured logical server name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the validated server configuration.
    #[must_use]
    pub fn config(&self) -> &RemoteMcpServerConfig {
        &self.config
    }

    /// Builds a `Redactor` containing any configured remote secret token.
    #[must_use]
    pub fn redactor(&self) -> Redactor {
        let mut redactor = Redactor::new();
        if let Some(token) = &self.config.bearer_token {
            redactor.register_secret(token.clone());
        }
        redactor
    }

    /// Runs `initialize`, `notifications/initialized`, and `tools/list` under
    /// `config.discovery_timeout_ms`.
    pub async fn discover(&self) -> Result<Vec<DiscoveredRemoteTool>, String> {
        let timeout = Duration::from_millis(self.config.discovery_timeout_ms);
        let redactor = self.redactor();

        let fut = async {
            // 1. initialize
            let init_payload = json!({
                "jsonrpc": "2.0",
                "id": "discover-init",
                "method": "initialize",
                "params": {
                    "protocolVersion": REMOTE_MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "wasmcp-proxy",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            });
            let (init_resp, session_hdr) = self.post_jsonrpc(&init_payload).await?;
            if let Some(sid) = session_hdr
                && let Ok(mut guard) = self.session_id.lock()
            {
                *guard = Some(sid);
            }
            if let Some(err) = init_resp.get("error") {
                return Err(format!("remote initialize error: {err}"));
            }

            // 2. notifications/initialized (best-effort 202 Accepted)
            let _ = self
                .post_notification(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                }))
                .await;

            // 3. tools/list
            let list_payload = json!({
                "jsonrpc": "2.0",
                "id": "discover-tools",
                "method": "tools/list",
                "params": {}
            });
            let (list_resp, _) = self.post_jsonrpc(&list_payload).await?;
            if let Some(err) = list_resp.get("error") {
                return Err(format!("remote tools/list error: {err}"));
            }

            let tools_arr = list_resp
                .get("result")
                .and_then(|r| r.get("tools"))
                .and_then(Value::as_array)
                .ok_or_else(|| "remote tools/list missing `result.tools` array".to_owned())?;

            let mut discovered = Vec::with_capacity(tools_arr.len());
            for item in tools_arr {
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
                let destructive = annotations
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let read_only = annotations
                    .and_then(|a| a.get("readOnlyHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let idempotent = annotations
                    .and_then(|a| a.get("idempotentHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let open_world = annotations
                    .and_then(|a| a.get("openWorldHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                // Conservative default: absent annotations treat remote tools as mutating.
                let access_level = if destructive {
                    AccessLevel::Destructive
                } else if read_only {
                    AccessLevel::ReadOnly
                } else {
                    AccessLevel::Mutating
                };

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

                discovered.push(DiscoveredRemoteTool {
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

            Ok(discovered)
        };

        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(tools)) => Ok(tools),
            Ok(Err(msg)) => Err(redactor.redact_str(&msg)),
            Err(_) => Err(format!(
                "remote MCP server `{}` discovery timed out after {}ms",
                self.name, self.config.discovery_timeout_ms
            )),
        }
    }

    /// Invokes a remote tool via Streamable HTTP `tools/call` with wall-clock timeout and
    /// cooperative cancellation propagation.
    pub async fn call_tool(
        &self,
        remote_tool_name: &str,
        arguments: &Value,
        request_id: &str,
        cancel: &CancellationHandle,
    ) -> Result<RemoteCallResult, RuntimeError> {
        let start = Instant::now();
        let redactor = self.redactor();

        if cancel.is_cancelled() {
            return Err(RuntimeError::Cancelled(
                "cancelled before remote MCP invocation".to_owned(),
            ));
        }

        let call_payload = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "tools/call",
            "params": {
                "name": remote_tool_name,
                "arguments": arguments
            }
        });

        let timeout = Duration::from_millis(self.config.call_timeout_ms);
        let response_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                // Best-effort cancel propagation to remote server.
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    self.post_notification(&json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/cancelled",
                        "params": { "requestId": request_id }
                    })),
                ).await;
                return Err(RuntimeError::Cancelled(
                    "remote MCP invocation cancelled by client".to_owned(),
                ));
            }
            timed = tokio::time::timeout(timeout, self.post_jsonrpc(&call_payload)) => {
                match timed {
                    Ok(Ok((resp, _))) => resp,
                    Ok(Err(err @ PostError::FrameTooLarge(_))) => {
                        return Err(RuntimeError::Invocation {
                            code: FRAME_TOO_LARGE.to_owned(),
                            message: format!("remote MCP server `{}`: {err}", self.name),
                            retryable: false,
                        });
                    }
                    Ok(Err(PostError::Transport(msg))) => {
                        return Err(RuntimeError::Invocation {
                            code: "REMOTE_TRANSPORT_ERROR".to_owned(),
                            message: redactor.redact_str(&msg),
                            retryable: true,
                        });
                    }
                    Err(_) => {
                        return Err(RuntimeError::Timeout {
                            timeout_ms: self.config.call_timeout_ms,
                        });
                    }
                }
            }
        };

        if let Some(err_obj) = response_res.get("error") {
            let msg = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("remote JSON-RPC error");
            return Err(RuntimeError::Invocation {
                code: "REMOTE_JSONRPC_ERROR".to_owned(),
                message: redactor.redact_str(msg),
                retryable: false,
            });
        }

        let Some(result) = response_res.get("result") else {
            return Err(RuntimeError::Invocation {
                code: "REMOTE_PROTOCOL_ERROR".to_owned(),
                message: "remote response missing `result` object".to_owned(),
                retryable: true,
            });
        };

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = extract_mcp_result_text(result);
        let redacted_text = redactor.redact_str(&text);

        if is_error {
            return Err(RuntimeError::Invocation {
                code: "REMOTE_TOOL_ERROR".to_owned(),
                message: redacted_text,
                retryable: false,
            });
        }

        Ok(RemoteCallResult {
            output_json: redacted_text,
            duration_ms: start.elapsed().as_millis() as u64,
        })
    }

    fn build_headers(&self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        if let Some(token) = &self.config.bearer_token {
            let mut val =
                HeaderValue::from_str(&SecretString::from(format!("Bearer {}", &**token)))
                    .map_err(|_| "invalid bearer_token header value".to_owned())?;
            val.set_sensitive(true);
            headers.insert(AUTHORIZATION, val);
        }
        if let Ok(guard) = self.session_id.lock()
            && let Some(sid) = guard.as_deref()
            && let Ok(val) = HeaderValue::from_str(sid)
        {
            headers.insert(MCP_SESSION_ID_HEADER, val);
        }
        Ok(headers)
    }

    async fn post_notification(&self, payload: &Value) -> Result<(), String> {
        let headers = self.build_headers()?;
        let resp = self
            .http
            .post(&self.config.url)
            .headers(headers)
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("HTTP notification failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "remote notification returned HTTP {}",
                resp.status()
            ));
        }
        Ok(())
    }

    async fn post_jsonrpc(&self, payload: &Value) -> Result<(Value, Option<String>), PostError> {
        let headers = self.build_headers()?;
        let resp = self
            .http
            .post(&self.config.url)
            .headers(headers)
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("HTTP request failed: {e}"))?;

        let status = resp.status();
        let session_hdr = resp
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let body_text = match read_bounded_body(resp, self.max_frame_bytes).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(BodyError::TooLarge { max }) => return Err(PostError::FrameTooLarge(max)),
            Err(BodyError::Read(e)) => {
                return Err(PostError::Transport(format!(
                    "failed reading HTTP body: {e}"
                )));
            }
        };

        if !status.is_success() {
            return Err(PostError::Transport(format!(
                "remote HTTP {status}: {body_text}"
            )));
        }

        if content_type.starts_with("text/event-stream") {
            let parsed = parse_last_sse_jsonrpc_response(&body_text)
                .ok_or_else(|| "SSE stream contained no JSON-RPC response".to_owned())?;
            return Ok((parsed, session_hdr));
        }

        let parsed: Value = serde_json::from_str(&body_text)
            .map_err(|e| format!("invalid JSON-RPC response body: {e}"))?;
        Ok((parsed, session_hdr))
    }
}

fn parse_last_sse_jsonrpc_response(sse_body: &str) -> Option<Value> {
    let mut last_response = None;
    for line in sse_body.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:")
            && let Ok(val) = serde_json::from_str::<Value>(data.trim())
            && (val.get("result").is_some() || val.get("error").is_some())
        {
            last_response = Some(val);
        }
    }
    last_response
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
