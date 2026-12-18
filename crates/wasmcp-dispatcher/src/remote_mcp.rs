use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use wasmcp_policy::{HostLimits, PolicyError};
use wasmcp_runtime::{AccessLevel, CancellationHandle, RuntimeError, ToolMetadata};
use wasmcp_telemetry::{Redactor, SecretString};

use crate::access::{self, AccessNotices, AccessReview};
use crate::frame::{BodyError, FRAME_TOO_LARGE, read_bounded_body_until};
use crate::modern::{self, Era, MODERN_PROTOCOL_VERSION, ParamHeader};
use crate::tool_pages::{ToolListLimits, ToolPages};

const CLIENT_NAME: &str = "wasmcp-proxy";

/// Header name defined by MCP `2025-11-25` Streamable HTTP transport for session correlation.
pub const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

/// Protocol version sent with `initialize` to servers that do not speak `2026-07-28`.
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
#[serde(deny_unknown_fields)]
pub struct RemoteMcpServerConfig {
    /// Streamable HTTP MCP endpoint URL (e.g. `http://127.0.0.1:9001/mcp`).
    pub url: String,
    /// Optional Bearer token sent in outbound `Authorization` header (never logged).
    #[serde(default)]
    pub bearer_token: Option<SecretString>,
    /// Optional namespace prefix prepended as `<prefix>_<tool>` to discovered remote tools.
    #[serde(default)]
    pub tool_prefix: Option<String>,
    /// Strict timeout for startup discovery; finding the protocol version may take half of it.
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
    /// Whether the access levels that the server states are used as they are (ADR 0017).
    #[serde(default)]
    pub trust_annotations: bool,
    /// Levels by tool name of the server (A2A: skill id); they go before everything else.
    #[serde(default)]
    pub access_levels: BTreeMap<String, AccessLevel>,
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
            .field("trust_annotations", &self.trust_annotations)
            .field("access_levels", &self.access_levels)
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

/// What [`RemoteMcpClient::discover`] found.
#[derive(Debug, Clone, Default)]
pub struct RemoteDiscovery {
    pub tools: Vec<DiscoveredRemoteTool>,
    /// Tools left out because of an invalid `x-mcp-header` annotation: name and reason.
    pub rejected: Vec<(String, String)>,
    pub access: AccessNotices,
}

/// Result returned by a proxied remote Streamable HTTP `tools/call`.
#[derive(Debug, Clone)]
pub struct RemoteCallResult {
    pub output_json: String,
    pub duration_ms: u64,
}

/// Streamable HTTP client (`2026-07-28`, or `initialize` for older servers) for discovering and invoking tools on a remote MCP server.
pub struct RemoteMcpClient {
    name: String,
    config: RemoteMcpServerConfig,
    http: reqwest::Client,
    /// Set if the server speaks `2026-07-28`: the argument headers of its tools.
    modern: OnceLock<HashMap<String, Vec<ParamHeader>>>,
    session_id: Mutex<Option<String>>,
    max_frame_bytes: usize,
    tool_list_limits: ToolListLimits,
    /// The limit a response or the tool list exceeded, as `(key, value)`: `max_frame_bytes`
    /// (ADR 0011) or a tool-list limit (ADR 0018). Read after a failed discovery.
    limit_hit: Mutex<Option<(&'static str, usize)>>,
}

/// Error of a JSON-RPC POST to the remote server.
#[derive(Debug)]
enum PostError {
    /// The request could not be sent.
    Transport(String),
    /// The connection ended before the response was complete.
    Interrupted(String),
    /// An HTTP error status; the text names status and body.
    Status(String),
    /// A response that is no JSON-RPC message.
    Body(String),
    /// The response body exceeded `max_frame_bytes` (ADR 0011 decision 4).
    FrameTooLarge(usize),
}

impl fmt::Display for PostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(msg) | Self::Interrupted(msg) | Self::Status(msg) | Self::Body(msg) => {
                f.write_str(msg)
            }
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
            modern: OnceLock::new(),
            session_id: Mutex::new(None),
            max_frame_bytes: HostLimits::default().max_frame_bytes,
            tool_list_limits: ToolListLimits::default(),
            limit_hit: Mutex::new(None),
        })
    }

    /// Sets how much tool list this server may send (ADR 0018); this replaces the byte limit
    /// set by [`Self::with_max_frame_bytes`].
    #[must_use]
    pub fn with_tool_list_limits(mut self, limits: ToolListLimits) -> Self {
        self.tool_list_limits = limits;
        self
    }

    /// Sets the largest response body read from this server (ADR 0011 decision 4), and the
    /// largest tool list in all pages together (ADR 0018 decision 3).
    #[must_use]
    pub fn with_max_frame_bytes(mut self, max: usize) -> Self {
        self.max_frame_bytes = max;
        self.tool_list_limits.max_bytes = max;
        self
    }

    /// The limit a response or the tool list of this server exceeded, as `(key, value)`, so a
    /// failed discovery is reported from this and not from the error text (ADR 0011, ADR 0018).
    #[must_use]
    pub fn limit_hit(&self) -> Option<(&'static str, usize)> {
        *self
            .limit_hit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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

    /// Asks with `server/discover` which version the server speaks.
    async fn detect_era(&self) -> Result<Era, String> {
        let probe = self.post_modern("discover-probe", "server/discover", json!({}), &[]);
        let budget = Duration::from_millis(self.config.discovery_timeout_ms / 2);
        match tokio::time::timeout(budget, probe).await {
            Ok(Ok(response)) => Ok(modern::detect_era(&response)),
            // An answer that is no JSON-RPC, or none (in time).
            Ok(Err(PostError::Status(_) | PostError::Body(_) | PostError::Interrupted(_)))
            | Err(_) => Ok(Era::Legacy),
            Ok(Err(err)) => Err(err.to_string()),
        }
    }

    /// Finds the protocol version of the server and reads its tools under
    /// `config.discovery_timeout_ms`.
    pub async fn discover(&self) -> Result<RemoteDiscovery, String> {
        let timeout = Duration::from_millis(self.config.discovery_timeout_ms);
        let redactor = self.redactor();

        // Only a limit of this discovery counts.
        *self
            .limit_hit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let fut = async {
            match self.detect_era().await? {
                Era::Modern => {
                    let tools = self.read_pages(true).await?;
                    return self.read_tools(tools, true);
                }
                Era::Legacy => {}
                Era::Refused(reason) => return Err(reason),
            }

            // 1. initialize
            let init_payload = json!({
                "jsonrpc": "2.0",
                "id": "discover-init",
                "method": "initialize",
                "params": {
                    "protocolVersion": REMOTE_MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": CLIENT_NAME,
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

            // 3. tools/list, all pages
            let tools = self.read_pages(false).await?;
            self.read_tools(tools, false)
        };

        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(discovery)) => Ok(discovery),
            Ok(Err(msg)) => Err(redactor.redact_str(&msg)),
            Err(_) => Err(format!(
                "remote MCP server `{}` discovery timed out after {}ms",
                self.name, self.config.discovery_timeout_ms
            )),
        }
    }

    fn record_limit(&self, key: &'static str, limit: usize) {
        *self
            .limit_hit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((key, limit));
    }

    /// Reads all pages of `tools/list` within the limits of ADR 0018 and returns their entries.
    async fn read_pages(&self, is_modern: bool) -> Result<Vec<Value>, String> {
        let mut pages = ToolPages::new(self.tool_list_limits);
        let mut cursor: Option<String> = None;
        let mut page = 1_usize;
        loop {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let id = if page == 1 {
                "discover-tools".to_owned()
            } else {
                format!("discover-tools-{page}")
            };
            let response = if is_modern {
                self.post_modern(&id, "tools/list", params, &[]).await?
            } else {
                let payload = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/list",
                    "params": params
                });
                self.post_jsonrpc(&payload).await?.0
            };
            if is_modern
                && response.get("error").is_none()
                && let Some(result) = response.get("result")
            {
                modern::check_result_type(result, "REMOTE_PROTOCOL_ERROR")
                    .map_err(|err| format!("remote tools/list: {err}"))?;
            }
            let next = pages.add(response).map_err(|err| {
                if let Some((key, limit)) = err.limit() {
                    self.record_limit(key, limit);
                }
                format!("remote MCP server `{}`: {err}", self.name)
            })?;
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(pages.into_tools()),
            }
            page += 1;
        }
    }

    /// Maps the `tools/list` entries of all pages to catalog entries. For a modern server, this
    /// also reads the `x-mcp-header` annotations.
    fn read_tools(
        &self,
        tools_arr: Vec<Value>,
        is_modern: bool,
    ) -> Result<RemoteDiscovery, String> {
        let mut discovery = RemoteDiscovery::default();
        let mut headers = HashMap::new();
        let mut review =
            AccessReview::new(self.config.trust_annotations, &self.config.access_levels);
        for item in &tools_arr {
            let Some(remote_name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut param_headers = Vec::new();
            if is_modern {
                match modern::param_headers(item.get("inputSchema").unwrap_or(&Value::Null)) {
                    Ok(found) => param_headers = found,
                    Err(reason) => {
                        review.offered(remote_name);
                        discovery.rejected.push((remote_name.to_owned(), reason));
                        continue;
                    }
                }
            }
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

            headers.insert(remote_name.to_owned(), param_headers);
            let catalog_name = match &self.config.tool_prefix {
                Some(prefix) if !prefix.trim().is_empty() => {
                    format!("{}_{}", prefix.trim(), remote_name)
                }
                _ => remote_name.to_owned(),
            };

            discovery.tools.push(DiscoveredRemoteTool {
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

        discovery.access = review.finish();
        if is_modern {
            let _ = self.modern.set(headers);
        }
        Ok(discovery)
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

        let params = json!({ "name": remote_tool_name, "arguments": arguments });
        let modern_headers = match self.modern.get() {
            Some(tools) => Some(
                tools
                    .get(remote_tool_name)
                    .into_iter()
                    .flatten()
                    .filter_map(|header| header.of(arguments).transpose())
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        let send = async {
            match &modern_headers {
                Some(headers) => {
                    self.post_modern(request_id, "tools/call", params, headers)
                        .await
                }
                None => {
                    let payload = json!({
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "method": "tools/call",
                        "params": params
                    });
                    self.post_jsonrpc(&payload)
                        .await
                        .map(|(response, _)| response)
                }
            }
        };

        let timeout = Duration::from_millis(self.config.call_timeout_ms);
        let response_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                // Best-effort cancel propagation; for a modern server, dropping the request
                // closes the connection, which is the cancellation.
                if modern_headers.is_none() {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        self.post_notification(&json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/cancelled",
                            "params": { "requestId": request_id }
                        })),
                    ).await;
                }
                return Err(RuntimeError::Cancelled(
                    "remote MCP invocation cancelled by client".to_owned(),
                ));
            }
            timed = tokio::time::timeout(timeout, send) => {
                match timed {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(err @ PostError::FrameTooLarge(_))) => {
                        return Err(RuntimeError::Invocation {
                            code: FRAME_TOO_LARGE.to_owned(),
                            message: format!("remote MCP server `{}`: {err}", self.name),
                            retryable: false,
                        });
                    }
                    Ok(Err(err)) => {
                        return Err(RuntimeError::Invocation {
                            code: "REMOTE_TRANSPORT_ERROR".to_owned(),
                            message: redactor.redact_str(&err.to_string()),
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

        if modern_headers.is_some() {
            modern::check_result_type(result, "REMOTE_PROTOCOL_ERROR")?;
        }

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
        Ok(headers)
    }

    /// The headers with the session that `initialize` returned.
    fn build_legacy_headers(&self) -> Result<HeaderMap, String> {
        let mut headers = self.build_headers()?;
        if let Ok(guard) = self.session_id.lock()
            && let Some(sid) = guard.as_deref()
            && let Ok(val) = HeaderValue::from_str(sid)
        {
            headers.insert(MCP_SESSION_ID_HEADER, val);
        }
        Ok(headers)
    }

    async fn post_notification(&self, payload: &Value) -> Result<(), String> {
        let headers = self.build_legacy_headers()?;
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

    /// Sends a modern request. A JSON-RPC error is a response, whatever the HTTP status is.
    async fn post_modern(
        &self,
        id: &str,
        method: &str,
        params: Value,
        param_headers: &[(HeaderName, String)],
    ) -> Result<Value, PostError> {
        let value = |text: &str| {
            HeaderValue::from_str(text).map_err(|_| format!("invalid header value for {method}"))
        };
        let mut headers = self.build_headers()?;
        headers.insert(
            "mcp-protocol-version",
            HeaderValue::from_static(MODERN_PROTOCOL_VERSION),
        );
        headers.insert("mcp-method", value(method)?);
        if let Some(name) = params.get("name").and_then(Value::as_str) {
            headers.insert("mcp-name", value(&modern::encode_header(name))?);
        }
        for (name, text) in param_headers {
            headers.insert(name.clone(), value(text)?);
        }
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": modern::with_meta(params, CLIENT_NAME)
        });
        let reply = self.post(headers, &payload).await?;
        match &reply.message {
            Ok(message) if !reply.status.is_success() && !is_jsonrpc_error(message) => {
                Err(reply.status_error())
            }
            Err(_) if !reply.status.is_success() => Err(reply.status_error()),
            _ => reply.message,
        }
    }

    async fn post_jsonrpc(&self, payload: &Value) -> Result<(Value, Option<String>), PostError> {
        let reply = self.post(self.build_legacy_headers()?, payload).await?;
        if !reply.status.is_success() {
            return Err(reply.status_error());
        }
        Ok((reply.message?, reply.session))
    }

    async fn post(&self, headers: HeaderMap, payload: &Value) -> Result<Reply, PostError> {
        let resp = self
            .http
            .post(&self.config.url)
            .headers(headers)
            .json(payload)
            .send()
            .await
            .map_err(|e| {
                let msg = format!("HTTP request failed: {e}");
                if e.is_connect() {
                    PostError::Transport(msg)
                } else {
                    PostError::Interrupted(msg)
                }
            })?;

        let status = resp.status();
        let session = resp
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

        // A server may keep an event stream open after the response.
        let mut events = content_type
            .starts_with("text/event-stream")
            .then(SseReader::default);
        let is_done = |chunk: &[u8]| events.as_mut().is_some_and(|events| events.feed(chunk));
        let body = match read_bounded_body_until(resp, self.max_frame_bytes, is_done).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(BodyError::TooLarge { max }) => {
                self.record_limit("max_frame_bytes", max);
                return Err(PostError::FrameTooLarge(max));
            }
            Err(BodyError::Read(e)) => {
                return Err(PostError::Interrupted(format!(
                    "failed reading HTTP body: {e}"
                )));
            }
        };

        let message = match events {
            Some(events) => events.finish().ok_or_else(|| {
                PostError::Body("SSE stream contained no JSON-RPC response".to_owned())
            }),
            None => serde_json::from_str(&body)
                .map_err(|e| PostError::Body(format!("invalid JSON-RPC response body: {e}"))),
        };
        Ok(Reply {
            status,
            session,
            body,
            message,
        })
    }
}

/// An HTTP response; an event stream is read up to the JSON-RPC response.
struct Reply {
    status: StatusCode,
    session: Option<String>,
    body: String,
    message: Result<Value, PostError>,
}

impl Reply {
    fn status_error(&self) -> PostError {
        PostError::Status(format!("remote HTTP {}: {}", self.status, self.body))
    }
}

/// Tells an error of the MCP server from the JSON error page of a proxy.
fn is_jsonrpc_error(message: &Value) -> bool {
    message["jsonrpc"] == "2.0" && message["error"]["code"].is_i64()
}

/// Finds the JSON-RPC response in an SSE stream. The `data` lines of one event belong together.
#[derive(Default)]
struct SseReader {
    line: Vec<u8>,
    data: Vec<u8>,
    response: Option<Value>,
}

impl SseReader {
    /// Returns `true` once the response has been read.
    fn feed(&mut self, chunk: &[u8]) -> bool {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if self.response.is_some() {
                break;
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.end_line();
            }
        }
        self.response.is_some()
    }

    fn end_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        let line = line.trim_ascii_end();
        if let Some(text) = line.strip_prefix(b"data:") {
            self.data.extend_from_slice(text);
            self.data.push(b'\n');
        } else if line.is_empty() {
            self.response = serde_json::from_slice::<Value>(&self.data)
                .ok()
                .filter(|val| val.get("result").is_some() || val.get("error").is_some());
            self.data.clear();
        }
    }

    /// The response; the last event may lack its blank line.
    fn finish(mut self) -> Option<Value> {
        self.feed(b"\n\n");
        self.response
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
