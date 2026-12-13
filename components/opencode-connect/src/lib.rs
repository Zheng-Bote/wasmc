use serde_json::{Value, json};
use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, wasmcp_tool,
};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-http-tool",
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::config;
use wasmcp::tool::http::{self, HttpHeader, HttpRequest};
use wasmcp::tool::logging::{self, Level as LogLevel};
use wasmcp::tool::types::AccessLevel;

fn validate_session_id(raw: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(SdkToolError::permanent(
            "INVALID_SESSION_ID",
            "session_id must be between 1 and 256 characters",
        ));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(SdkToolError::permanent(
            "INVALID_SESSION_ID",
            "session_id must not be `.` or `..`",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(SdkToolError::permanent(
            "INVALID_SESSION_ID",
            "session_id may only contain ASCII letters, digits, `-`, `_`, and `.`",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Default address of the OpenCode v2.5 background service (`opencode service`).
const DEFAULT_LOCAL_OPENCODE_URL: &str = "http://127.0.0.1:49374";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectorMode {
    Local,
    Cloud,
}

fn parse_mode(key: &str, default_mode: ConnectorMode) -> Result<ConnectorMode, SdkToolError> {
    match config::get(key)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .as_deref()
    {
        None => Ok(default_mode),
        Some("local") => Ok(ConnectorMode::Local),
        Some("cloud") => Ok(ConnectorMode::Cloud),
        Some(other) => Err(SdkToolError::permanent(
            "INVALID_CONFIG",
            format!("invalid `{key}` value `{other}` (expected `local` or `cloud`)"),
        )),
    }
}

fn is_loopback_url(url: &str) -> bool {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// `scheme://host:port` of the configured base URL, without userinfo, path or query (for logs).
fn url_origin(base: &str) -> String {
    let (scheme, rest) = base.split_once("://").unwrap_or(("", base));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if scheme.is_empty() {
        host_port.to_owned()
    } else {
        format!("{scheme}://{host_port}")
    }
}

/// Maximum length of an upstream error body embedded into a tool error.
const MAX_UPSTREAM_ERROR_BODY: usize = 2048;

/// Truncates an upstream error body at a UTF-8 boundary so large payloads do not flood the
/// model context and telemetry.
fn truncate_upstream_body(body: &str) -> String {
    if body.len() <= MAX_UPSTREAM_ERROR_BODY {
        return body.to_owned();
    }
    let mut end = MAX_UPSTREAM_ERROR_BODY;
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [truncated, {} bytes total]", &body[..end], body.len())
}

/// Whether a host transport error reports a deadline. The host (`wasmcp:http`) reports its own
/// deadline as "HTTP request timed out …"; transport-level timeouts may say "timeout".
/// `test_wait_session_and_set_model` pins this coupling end to end.
fn is_timeout_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn opencode_base_url(mode: ConnectorMode) -> Result<String, SdkToolError> {
    if let Some(raw) = config::get("opencode_url")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
    {
        return Ok(raw);
    }
    match mode {
        ConnectorMode::Local => Ok(DEFAULT_LOCAL_OPENCODE_URL.to_owned()),
        ConnectorMode::Cloud => Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `opencode_url` required for cloud/remote OpenCode mode",
        )),
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };

        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Validates an OpenCode identifier (session, permission request, message) used in URL paths
/// or as an idempotency key.
fn validate_id(field: &str, raw: &str) -> Result<String, SdkToolError> {
    validate_session_id(raw)
        .map_err(|e| SdkToolError::permanent("INVALID_ID", format!("{field}: {}", e.message)))
}

/// Validates an OpenCode agent name (sent in the JSON body, not in a URL): non-empty, at most
/// 128 characters, no control characters.
fn validate_agent(raw: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control)
    {
        return Err(SdkToolError::permanent(
            "INVALID_AGENT",
            "agent must be a non-empty name of at most 128 characters without control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Parses a `"provider/model"` reference into the v2 `Model.Ref` object.
fn parse_model_ref(raw: &str) -> Result<Value, SdkToolError> {
    let trimmed = raw.trim();
    let invalid = || {
        SdkToolError::permanent(
            "INVALID_MODEL",
            "model must have the form `provider/model` (e.g. `anthropic/claude-sonnet-5-5`)",
        )
    };
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(invalid());
    }
    let (provider, model) = trimmed.split_once('/').ok_or_else(invalid)?;
    let (provider, model) = (provider.trim(), model.trim());
    if provider.is_empty() || model.is_empty() || provider.contains(char::is_whitespace) {
        return Err(invalid());
    }
    Ok(json!({ "providerID": provider, "id": model }))
}

/// Validates an absolute directory path for `location.directory`.
fn validate_directory(raw: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let is_windows_abs = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if trimmed.is_empty() || trimmed.len() > 4096 || !(trimmed.starts_with('/') || is_windows_abs) {
        return Err(SdkToolError::permanent(
            "INVALID_DIRECTORY",
            "directory must be an absolute path of at most 4096 characters",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Sends one request to the OpenCode server. `timeout_ms` bounds the host HTTP call below the
/// invocation deadline so that slow operations can be classified by the guest.
fn opencode_request(
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout_ms: Option<u64>,
) -> Result<Value, SdkToolError> {
    let mode = parse_mode("opencode_mode", ConnectorMode::Local)?;
    let base = opencode_base_url(mode)?;
    let url = format!("{base}{path}");

    let api_key = config::get("opencode_api_key")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let password = config::get("opencode_password").filter(|s| !s.is_empty());

    if api_key.is_none()
        && password.is_none()
        && (mode == ConnectorMode::Cloud || !is_loopback_url(&base))
    {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `opencode_api_key` or `opencode_password` required for cloud/remote OpenCode endpoints",
        ));
    }

    logging::log(
        LogLevel::Info,
        &format!("opencode-connect {method} {}{path}", url_origin(&base)),
    );

    let mut headers = vec![HttpHeader {
        name: "accept".to_owned(),
        value: "application/json".to_owned(),
    }];

    let mut secrets: Vec<String> = Vec::new();
    if let Some(ref key) = api_key {
        secrets.push(key.clone());
        headers.push(HttpHeader {
            name: "authorization".to_owned(),
            value: format!("Bearer {key}"),
        });
    } else if let Some(ref pass) = password {
        let username = config::get("opencode_username").unwrap_or_else(|| "opencode".to_owned());
        let encoded = base64_encode(format!("{username}:{pass}").as_bytes());
        // Only this guest scrubs the Base64 form: the host `Redactor` is seeded with the raw
        // `opencode_password`, not with `base64(user:password)`. Harmless while the host logs no
        // request headers; any host-side header logging must add the encoded form first.
        secrets.push(pass.clone());
        secrets.push(encoded.clone());
        headers.push(HttpHeader {
            name: "authorization".to_owned(),
            value: format!("Basic {encoded}"),
        });
    }

    let encoded_body = match body {
        Some(v) => {
            headers.push(HttpHeader {
                name: "content-type".to_owned(),
                value: "application/json".to_owned(),
            });
            Some(serde_json::to_string(v).map_err(|e| {
                SdkToolError::permanent("SERIALIZATION_ERROR", format!("JSON encode error: {e}"))
            })?)
        }
        None => None,
    };

    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let resp = http::send(&HttpRequest {
        method: method.to_owned(),
        url,
        headers,
        body: encoded_body,
        timeout_ms,
    })
    .map_err(|e| {
        let safe = scrub_secrets(&e, &secret_refs);
        if is_timeout_error(&safe) {
            SdkToolError::retryable("OPENCODE_TIMEOUT", safe)
        } else {
            SdkToolError::retryable("OPENCODE_HTTP_ERROR", safe)
        }
    })?;

    if resp.status == 429 || resp.status >= 500 {
        let safe_body = truncate_upstream_body(&scrub_secrets(&resp.body, &secret_refs));
        return Err(SdkToolError::retryable(
            "OPENCODE_UPSTREAM_TRANSIENT",
            format!("OpenCode server returned HTTP {}: {safe_body}", resp.status),
        ));
    }
    if resp.status >= 400 {
        let safe_body = truncate_upstream_body(&scrub_secrets(&resp.body, &secret_refs));
        return Err(SdkToolError::permanent(
            "OPENCODE_UPSTREAM_ERROR",
            format!("OpenCode server returned HTTP {}: {safe_body}", resp.status),
        ));
    }

    if resp.body.trim().is_empty() {
        return Ok(json!({ "status": resp.status }));
    }
    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "OPENCODE_INVALID_RESPONSE",
            format!("OpenCode server returned invalid JSON: {e}"),
        )
    })
}

fn build_query(pairs: &[(&str, Option<String>)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter_map(|(k, v)| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!("{k}={}", percent_encode_query(s)))
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeListSessionsInput {
    /// Optional maximum number of sessions to return (1-200).
    #[serde(default)]
    limit: Option<u32>,
    /// Optional search query filter.
    #[serde(default)]
    search: Option<String>,
    /// Optional working directory filter.
    #[serde(default)]
    directory: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct OpencodeJsonOutput {
    service: String,
    endpoint: String,
    result: Value,
}

#[derive(Serialize, JsonSchema)]
struct OpencodeMutationOutput {
    service: String,
    endpoint: String,
    dry_run: bool,
    applied: bool,
    result: Value,
}

fn read_output(endpoint: String, result: Value) -> OpencodeJsonOutput {
    OpencodeJsonOutput {
        service: "opencode".to_owned(),
        endpoint,
        result,
    }
}

fn mutation_output(endpoint: String, dry_run: bool, result: Value) -> OpencodeMutationOutput {
    OpencodeMutationOutput {
        service: "opencode".to_owned(),
        endpoint,
        dry_run,
        applied: !dry_run,
        result,
    }
}

#[wasmcp_tool(
    description = "List sessions from an OpenCode v2.5 server (GET /api/session)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_list_sessions(
    input: OpencodeListSessionsInput,
) -> Result<OpencodeJsonOutput, SdkToolError> {
    let query = build_query(&[
        ("limit", input.limit.map(|l| l.clamp(1, 200).to_string())),
        ("search", input.search),
        ("directory", input.directory),
    ]);
    let path = format!("/api/session{query}");
    let result = opencode_request("GET", &path, None, None)?;
    Ok(read_output(path, result))
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeSessionIdInput {
    /// Target OpenCode session identifier.
    session_id: String,
}

#[wasmcp_tool(
    description = "Inspect metadata and status of an OpenCode session (GET /api/session/{id})",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_get_session(input: OpencodeSessionIdInput) -> Result<OpencodeJsonOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let path = format!("/api/session/{sid}");
    let result = opencode_request("GET", &path, None, None)?;
    Ok(read_output(path, result))
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum MessageOrder {
    Asc,
    Desc,
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeGetMessagesInput {
    /// Target OpenCode session identifier.
    session_id: String,
    /// Optional maximum number of messages to return (1-200).
    #[serde(default)]
    limit: Option<u32>,
    /// Optional order of the first page: `desc` (newest first) or `asc`.
    #[serde(default)]
    order: Option<MessageOrder>,
}

#[wasmcp_tool(
    description = "Read the message transcript of an OpenCode session (GET /api/session/{id}/message); use order=desc to get the latest reply first",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_get_messages(
    input: OpencodeGetMessagesInput,
) -> Result<OpencodeJsonOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let query = build_query(&[
        ("limit", input.limit.map(|l| l.clamp(1, 200).to_string())),
        (
            "order",
            input.order.map(|o| match o {
                MessageOrder::Asc => "asc".to_owned(),
                MessageOrder::Desc => "desc".to_owned(),
            }),
        ),
    ]);
    let path = format!("/api/session/{sid}/message{query}");
    let result = opencode_request("GET", &path, None, None)?;
    Ok(read_output(path, result))
}

/// Default and maximum time `opencode_wait_session` blocks, kept below the tool's
/// 120 s invocation timeout so the guest can report a structured, retryable result.
const DEFAULT_WAIT_MS: u64 = 100_000;
const MAX_WAIT_MS: u64 = 110_000;

#[derive(Deserialize, JsonSchema)]
struct OpencodeWaitInput {
    /// Target OpenCode session identifier.
    session_id: String,
    /// Optional maximum wait in milliseconds (1000-110000, default 100000).
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[wasmcp_tool(
    description = "Wait until an OpenCode session is idle (POST /api/experimental/session/{id}/wait); returns OPENCODE_STILL_RUNNING (retryable) if the run takes longer",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_wait_session(input: OpencodeWaitInput) -> Result<OpencodeJsonOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let wait_ms = input
        .timeout_ms
        .unwrap_or(DEFAULT_WAIT_MS)
        .clamp(1_000, MAX_WAIT_MS);
    let path = format!("/api/experimental/session/{sid}/wait");
    match opencode_request("POST", &path, None, Some(wait_ms)) {
        Ok(_) => Ok(read_output(path, json!({ "idle": true }))),
        Err(e) if e.code == "OPENCODE_TIMEOUT" => Err(SdkToolError::retryable(
            "OPENCODE_STILL_RUNNING",
            format!(
                "session `{sid}` is still running after {wait_ms} ms; call opencode_wait_session again"
            ),
        )),
        Err(e) => Err(e),
    }
}

#[wasmcp_tool(
    description = "List pending permission requests of an OpenCode session (GET /api/session/{id}/permission)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_list_permissions(
    input: OpencodeSessionIdInput,
) -> Result<OpencodeJsonOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let path = format!("/api/session/{sid}/permission");
    let result = opencode_request("GET", &path, None, None)?;
    Ok(read_output(path, result))
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeCreateSessionInput {
    /// Optional human-readable session title.
    #[serde(default)]
    title: Option<String>,
    /// Optional absolute working directory (sent as `location.directory`; defaults to the server's directory).
    #[serde(default)]
    directory: Option<String>,
    /// Optional model as `provider/model`, e.g. `anthropic/claude-sonnet-5-5`.
    #[serde(default)]
    model: Option<String>,
    /// Optional OpenCode agent name (e.g. `build`, `plan`).
    #[serde(default)]
    agent: Option<String>,
    /// Optional parent session ID; creates a child session that reports back to its parent.
    #[serde(default)]
    parent_id: Option<String>,
    /// Optional idempotency key (`ses...`); retrying with the same ID returns the existing session.
    #[serde(default)]
    id: Option<String>,
}

#[wasmcp_tool(
    description = "Create a new OpenCode session (POST /api/session, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn opencode_create_session(
    ctx: &SdkInvocationContext,
    input: OpencodeCreateSessionInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let mut body = serde_json::Map::new();
    if let Some(id) = input.id {
        body.insert("id".to_owned(), json!(validate_id("id", &id)?));
    }
    if let Some(title) = input.title.filter(|t| !t.trim().is_empty()) {
        body.insert("title".to_owned(), json!(title));
    }
    if let Some(dir) = input.directory {
        body.insert(
            "location".to_owned(),
            json!({ "directory": validate_directory(&dir)? }),
        );
    }
    if let Some(model) = input.model {
        body.insert("model".to_owned(), parse_model_ref(&model)?);
    }
    if let Some(agent) = input.agent {
        body.insert("agent".to_owned(), json!(validate_agent(&agent)?));
    }
    if let Some(parent) = input.parent_id {
        body.insert(
            "parentID".to_owned(),
            json!(validate_id("parent_id", &parent)?),
        );
    }
    let payload = Value::Object(body);
    let path = "/api/session".to_owned();

    if ctx.dry_run {
        return Ok(mutation_output(
            path,
            true,
            json!({ "preview_request": payload }),
        ));
    }
    let result = opencode_request("POST", &path, Some(&payload), None)?;
    Ok(mutation_output(path, false, result))
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum PromptDelivery {
    /// Deliver before the agent's next model call, even mid-work (server default).
    Steer,
    /// Wait until the agent finishes its current work.
    Queue,
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeSendPromptInput {
    /// Target OpenCode session ID.
    session_id: String,
    /// Prompt text to dispatch to the OpenCode agent.
    text: String,
    /// Optional model as `provider/model`; switches the session model before sending.
    #[serde(default)]
    model: Option<String>,
    /// Optional delivery mode: `steer` (default) or `queue`.
    #[serde(default)]
    delivery: Option<PromptDelivery>,
    /// Optional idempotency key; resending the same ID does not add a second message.
    #[serde(default)]
    id: Option<String>,
}

#[wasmcp_tool(
    description = "Send a prompt to an OpenCode session (POST /api/session/{id}/prompt, supports dry-run); returns the enqueued item, use opencode_wait_session and opencode_get_messages for the reply",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn opencode_send_prompt(
    ctx: &SdkInvocationContext,
    input: OpencodeSendPromptInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    if input.text.trim().is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_PROMPT",
            "prompt `text` must not be empty",
        ));
    }
    let model_ref = input.model.as_deref().map(parse_model_ref).transpose()?;
    let mut body = serde_json::Map::new();
    body.insert("text".to_owned(), json!(input.text));
    if let Some(delivery) = input.delivery {
        let value = match delivery {
            PromptDelivery::Steer => "steer",
            PromptDelivery::Queue => "queue",
        };
        body.insert("delivery".to_owned(), json!(value));
    }
    if let Some(id) = input.id {
        body.insert("id".to_owned(), json!(validate_id("id", &id)?));
    }
    let payload = Value::Object(body);
    let path = format!("/api/session/{sid}/prompt");
    let model_path = format!("/api/session/{sid}/model");
    let model_payload = model_ref.map(|m| json!({ "model": m }));

    if ctx.dry_run {
        let mut preview = vec![json!({ "method": "POST", "endpoint": path, "body": payload })];
        if let Some(mp) = &model_payload {
            preview.insert(
                0,
                json!({ "method": "POST", "endpoint": model_path, "body": mp }),
            );
        }
        return Ok(mutation_output(
            path,
            true,
            json!({ "preview_requests": preview }),
        ));
    }

    if let Some(mp) = &model_payload {
        opencode_request("POST", &model_path, Some(mp), None)?;
    }
    let result = opencode_request("POST", &path, Some(&payload), None)?;
    Ok(mutation_output(path, false, result))
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeSetModelInput {
    /// Target OpenCode session ID.
    session_id: String,
    /// Model as `provider/model`, e.g. `anthropic/claude-sonnet-5-5`.
    model: String,
}

#[wasmcp_tool(
    description = "Switch the model of an OpenCode session (POST /api/session/{id}/model, supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn opencode_set_model(
    ctx: &SdkInvocationContext,
    input: OpencodeSetModelInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let payload = json!({ "model": parse_model_ref(&input.model)? });
    let path = format!("/api/session/{sid}/model");
    if ctx.dry_run {
        return Ok(mutation_output(
            path,
            true,
            json!({ "preview_request": payload }),
        ));
    }
    let result = opencode_request("POST", &path, Some(&payload), None)?;
    Ok(mutation_output(path, false, result))
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeInterruptInput {
    /// Target OpenCode session identifier.
    session_id: String,
    /// Optional: resume pending steering input after interrupting.
    #[serde(default)]
    resume: Option<bool>,
}

#[wasmcp_tool(
    description = "Interrupt an active OpenCode session run (POST /api/session/{id}/interrupt)",
    access = "mutating",
    idempotent = true,
    open_world = true
)]
fn opencode_interrupt_session(
    input: OpencodeInterruptInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let query = build_query(&[("resume", input.resume.map(|r| r.to_string()))]);
    let path = format!("/api/session/{sid}/interrupt{query}");
    let result = opencode_request("POST", &path, None, None)?;
    Ok(mutation_output(path, false, result))
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum PermissionDecision {
    /// Allow this single request.
    Once,
    /// Allow this request and persist an allow rule in OpenCode (durable).
    Always,
    /// Reject the request.
    Reject,
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeReplyPermissionInput {
    /// Target OpenCode session ID.
    session_id: String,
    /// Permission request ID from opencode_list_permissions.
    request_id: String,
    /// Decision: `once` (this request only), `always` (persists an allow rule in OpenCode), or `reject`.
    decision: PermissionDecision,
    /// Optional message to the agent explaining the decision.
    #[serde(default)]
    message: Option<String>,
}

#[wasmcp_tool(
    description = "Answer an OpenCode permission request (POST /api/session/{id}/permission/{requestID}/reply); requires out-of-band human approval. `always` stores a durable allow rule in OpenCode for this project; prefer `once`",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true,
    requires_approval = true
)]
fn opencode_reply_permission(
    ctx: &SdkInvocationContext,
    input: OpencodeReplyPermissionInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let rid = validate_id("request_id", &input.request_id)?;
    let decision = match input.decision {
        PermissionDecision::Once => "once",
        PermissionDecision::Always => "always",
        PermissionDecision::Reject => "reject",
    };
    let mut body = serde_json::Map::new();
    body.insert("decision".to_owned(), json!(decision));
    if let Some(message) = input.message.filter(|m| !m.trim().is_empty()) {
        body.insert("message".to_owned(), json!(message));
    }
    let payload = Value::Object(body);
    let path = format!("/api/session/{sid}/permission/{rid}/reply");
    if ctx.dry_run {
        return Ok(mutation_output(
            path,
            true,
            json!({ "preview_request": payload }),
        ));
    }
    let result = opencode_request("POST", &path, Some(&payload), None)?;
    Ok(mutation_output(path, false, result))
}

#[wasmcp_tool(
    description = "Permanently delete an OpenCode session (DELETE /api/session/{id}; requires HITL approval)",
    access = "destructive",
    idempotent = false,
    open_world = true,
    supports_dry_run = false,
    requires_approval = true
)]
fn opencode_delete_session(
    input: OpencodeSessionIdInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let path = format!("/api/session/{sid}");
    let result = opencode_request("DELETE", &path, None, None)?;
    Ok(mutation_output(path, false, result))
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(opencode_list_sessions_registration())
        .register(opencode_get_session_registration())
        .register(opencode_get_messages_registration())
        .register(opencode_wait_session_registration())
        .register(opencode_list_permissions_registration())
        .register(opencode_create_session_registration())
        .register(opencode_send_prompt_registration())
        .register(opencode_set_model_registration())
        .register(opencode_interrupt_session_registration())
        .register(opencode_reply_permission_registration())
        .register(opencode_delete_session_registration())
}

struct OpenCodeConnectComponent;

impl Guest for OpenCodeConnectComponent {
    fn get_tools() -> Vec<ToolInfo> {
        registry()
            .specs()
            .into_iter()
            .map(|spec| ToolInfo {
                name: spec.name,
                description: spec.description,
                input_schema: spec.input_schema,
                output_schema: spec.output_schema,
                access_level: match spec.access_level {
                    SdkAccessLevel::ReadOnly => AccessLevel::ReadOnly,
                    SdkAccessLevel::Mutating => AccessLevel::Mutating,
                    SdkAccessLevel::Destructive => AccessLevel::Destructive,
                },
                idempotent: spec.idempotent,
                open_world: spec.open_world,
                supports_dry_run: spec.supports_dry_run,
                requires_approval: spec.requires_approval,
            })
            .collect()
    }

    fn call_tool(
        ctx: InvocationContext,
        tool: String,
        input_json: String,
    ) -> Result<String, ToolError> {
        let sdk_ctx = SdkInvocationContext {
            trace_id: ctx.trace_id,
            span_id: ctx.span_id,
            session_id: ctx.session_id,
            agent_profile: ctx.agent_profile,
            dry_run: ctx.dry_run,
        };
        registry()
            .call(&sdk_ctx, &tool, &input_json)
            .map_err(|e| ToolError {
                code: e.code,
                message: e.message,
                retryable: e.retryable,
            })
    }
}

export!(OpenCodeConnectComponent);
