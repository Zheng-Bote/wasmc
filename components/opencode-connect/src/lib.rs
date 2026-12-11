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

const DEFAULT_LOCAL_OPENCODE_URL: &str = "http://127.0.0.1:4096";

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

fn opencode_request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, SdkToolError> {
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

    logging::log(LogLevel::Info, &format!("opencode-connect {method} {path}"));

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
        timeout_ms: None,
    })
    .map_err(|e| SdkToolError::retryable("OPENCODE_HTTP_ERROR", scrub_secrets(&e, &secret_refs)))?;

    if resp.status == 429 || resp.status >= 500 {
        let safe_body = scrub_secrets(&resp.body, &secret_refs);
        return Err(SdkToolError::retryable(
            "OPENCODE_UPSTREAM_TRANSIENT",
            format!("OpenCode server returned HTTP {}: {safe_body}", resp.status),
        ));
    }
    if resp.status >= 400 {
        let safe_body = scrub_secrets(&resp.body, &secret_refs);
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

#[derive(Deserialize, JsonSchema)]
struct OpencodeListSessionsInput {
    /// Optional maximum number of sessions to return.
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

#[wasmcp_tool(
    description = "List sessions from an OpenCode V2 HTTP server (GET /api/session)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_list_sessions(
    input: OpencodeListSessionsInput,
) -> Result<OpencodeJsonOutput, SdkToolError> {
    let mut query = Vec::new();
    if let Some(limit) = input.limit {
        query.push(format!("limit={}", limit.clamp(1, 200)));
    }
    if let Some(search) = input.search
        && !search.trim().is_empty()
    {
        query.push(format!("search={}", percent_encode_query(&search)));
    }
    if let Some(dir) = input.directory
        && !dir.trim().is_empty()
    {
        query.push(format!("directory={}", percent_encode_query(&dir)));
    }
    let path = if query.is_empty() {
        "/api/session".to_owned()
    } else {
        format!("/api/session?{}", query.join("&"))
    };
    let result = opencode_request("GET", &path, None)?;
    Ok(OpencodeJsonOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        result,
    })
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
    let result = opencode_request("GET", &path, None)?;
    Ok(OpencodeJsonOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        result,
    })
}

#[wasmcp_tool(
    description = "Read message transcript for an OpenCode session (GET /api/session/{id}/message)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn opencode_get_messages(
    input: OpencodeSessionIdInput,
) -> Result<OpencodeJsonOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let path = format!("/api/session/{sid}/message");
    let result = opencode_request("GET", &path, None)?;
    Ok(OpencodeJsonOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeCreateSessionInput {
    /// Optional human-readable session title.
    #[serde(default)]
    title: Option<String>,
    /// Optional working directory for the new OpenCode session.
    #[serde(default)]
    directory: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct OpencodeMutationOutput {
    service: String,
    endpoint: String,
    dry_run: bool,
    applied: bool,
    result: Value,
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
    if let Some(title) = input.title {
        body.insert("title".to_owned(), json!(title));
    }
    if let Some(dir) = input.directory {
        body.insert("directory".to_owned(), json!(dir));
    }
    let payload = Value::Object(body);
    let path = "/api/session";

    if ctx.dry_run {
        return Ok(OpencodeMutationOutput {
            service: "opencode".to_owned(),
            endpoint: path.to_owned(),
            dry_run: true,
            applied: false,
            result: json!({ "preview_request": payload }),
        });
    }

    let result = opencode_request("POST", path, Some(&payload))?;
    Ok(OpencodeMutationOutput {
        service: "opencode".to_owned(),
        endpoint: path.to_owned(),
        dry_run: false,
        applied: true,
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OpencodeSendPromptInput {
    /// Target OpenCode session ID.
    session_id: String,
    /// Prompt text to dispatch to the OpenCode agent.
    text: String,
    /// Optional model override identifier.
    #[serde(default)]
    model: Option<String>,
}

#[wasmcp_tool(
    description = "Send a prompt to an OpenCode session (POST /api/session/{id}/prompt, supports dry-run)",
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
    let mut body = serde_json::Map::new();
    body.insert("text".to_owned(), json!(input.text));
    if let Some(model) = input.model {
        body.insert("model".to_owned(), json!(model));
    }
    let payload = Value::Object(body);
    let path = format!("/api/session/{sid}/prompt");

    if ctx.dry_run {
        return Ok(OpencodeMutationOutput {
            service: "opencode".to_owned(),
            endpoint: path,
            dry_run: true,
            applied: false,
            result: json!({ "preview_request": payload }),
        });
    }

    let result = opencode_request("POST", &path, Some(&payload))?;
    Ok(OpencodeMutationOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        dry_run: false,
        applied: true,
        result,
    })
}

#[wasmcp_tool(
    description = "Interrupt an active OpenCode session run (POST /api/session/{id}/interrupt)",
    access = "mutating",
    idempotent = true,
    open_world = true
)]
fn opencode_interrupt_session(
    input: OpencodeSessionIdInput,
) -> Result<OpencodeMutationOutput, SdkToolError> {
    let sid = validate_session_id(&input.session_id)?;
    let path = format!("/api/session/{sid}/interrupt");
    let result = opencode_request("POST", &path, Some(&json!({})))?;
    Ok(OpencodeMutationOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        dry_run: false,
        applied: true,
        result,
    })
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
    let result = opencode_request("DELETE", &path, None)?;
    Ok(OpencodeMutationOutput {
        service: "opencode".to_owned(),
        endpoint: path,
        dry_run: false,
        applied: true,
        result,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(opencode_list_sessions_registration())
        .register(opencode_get_session_registration())
        .register(opencode_get_messages_registration())
        .register(opencode_create_session_registration())
        .register(opencode_send_prompt_registration())
        .register(opencode_interrupt_session_registration())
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
        let reg = match tool.as_str() {
            "opencode_list_sessions" => {
                ToolRegistry::new().register(opencode_list_sessions_registration())
            }
            "opencode_get_session" => {
                ToolRegistry::new().register(opencode_get_session_registration())
            }
            "opencode_get_messages" => {
                ToolRegistry::new().register(opencode_get_messages_registration())
            }
            "opencode_create_session" => {
                ToolRegistry::new().register(opencode_create_session_registration())
            }
            "opencode_send_prompt" => {
                ToolRegistry::new().register(opencode_send_prompt_registration())
            }
            "opencode_interrupt_session" => {
                ToolRegistry::new().register(opencode_interrupt_session_registration())
            }
            "opencode_delete_session" => {
                ToolRegistry::new().register(opencode_delete_session_registration())
            }
            _ => ToolRegistry::new(),
        };
        reg.call(&sdk_ctx, &tool, &input_json)
            .map_err(|e| ToolError {
                code: e.code,
                message: e.message,
                retryable: e.retryable,
            })
    }
}

export!(OpenCodeConnectComponent);
