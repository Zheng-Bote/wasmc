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

const DEFAULT_CLOUD_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
const DEFAULT_LOCAL_ANTHROPIC_BASE_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_CLAUDE_MODEL: &str = "claude-sonnet-4-20250514";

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

fn scrub_secret(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|s| !s.is_empty()) {
        Some(s) => text.replace(s, "[REDACTED]"),
        None => text.to_owned(),
    }
}

fn anthropic_request(
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, SdkToolError> {
    let mode = parse_mode("claude_mode", ConnectorMode::Cloud)?;
    let base = config::get("anthropic_base_url")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match mode {
            ConnectorMode::Cloud => DEFAULT_CLOUD_ANTHROPIC_BASE_URL.to_owned(),
            ConnectorMode::Local => DEFAULT_LOCAL_ANTHROPIC_BASE_URL.to_owned(),
        });
    let api_key = config::get("anthropic_api_key")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if api_key.is_none() && (mode == ConnectorMode::Cloud || !is_loopback_url(&base)) {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `anthropic_api_key` required for cloud/remote Anthropic endpoints",
        ));
    }
    let version = config::get("anthropic_version")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ANTHROPIC_VERSION.to_owned());

    let url = format!("{base}{path}");
    logging::log(LogLevel::Info, &format!("claude-connect {method} {path}"));

    let mut headers = vec![
        HttpHeader {
            name: "anthropic-version".to_owned(),
            value: version,
        },
        HttpHeader {
            name: "accept".to_owned(),
            value: "application/json".to_owned(),
        },
    ];
    if let Some(ref key) = api_key {
        headers.push(HttpHeader {
            name: "x-api-key".to_owned(),
            value: key.clone(),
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

    let resp = http::send(&HttpRequest {
        method: method.to_owned(),
        url,
        headers,
        body: encoded_body,
        timeout_ms: None,
    })
    .map_err(|e| {
        SdkToolError::retryable("CLAUDE_HTTP_ERROR", scrub_secret(&e, api_key.as_deref()))
    })?;

    if resp.status == 429 || resp.status == 529 || resp.status >= 500 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::retryable(
            "CLAUDE_UPSTREAM_TRANSIENT",
            format!("Anthropic API returned HTTP {}: {safe_body}", resp.status),
        ));
    }
    if resp.status >= 400 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::permanent(
            "CLAUDE_UPSTREAM_ERROR",
            format!("Anthropic API returned HTTP {}: {safe_body}", resp.status),
        ));
    }

    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "CLAUDE_INVALID_RESPONSE",
            format!("Anthropic API returned invalid JSON: {e}"),
        )
    })
}

#[derive(Deserialize, JsonSchema)]
struct EmptyInput {}

#[derive(Serialize, JsonSchema)]
struct ClaudeModelsOutput {
    service: String,
    models: Value,
}

#[wasmcp_tool(
    description = "List available Claude models via the Anthropic Models API (GET /v1/models)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn claude_list_models(_input: EmptyInput) -> Result<ClaudeModelsOutput, SdkToolError> {
    let models = anthropic_request("GET", "/v1/models", None)?;
    Ok(ClaudeModelsOutput {
        service: "claude".to_owned(),
        models,
    })
}

#[derive(Deserialize, JsonSchema)]
struct ClaudeSendMessageInput {
    /// User prompt sent to Claude.
    prompt: String,
    /// Optional system instruction.
    #[serde(default)]
    system: Option<String>,
    /// Optional Claude model ID (defaults to host `claude_default_model` or `claude-sonnet-4-20250514`).
    #[serde(default)]
    model: Option<String>,
    /// Maximum output tokens (default 1024).
    #[serde(default)]
    max_tokens: Option<u32>,
    /// Optional sampling temperature (`0.0..=1.0`).
    #[serde(default)]
    temperature: Option<f64>,
}

#[derive(Serialize, JsonSchema)]
struct ClaudeMessageOutput {
    service: String,
    model: String,
    dry_run: bool,
    message_id: Option<String>,
    stop_reason: Option<String>,
    text: String,
    usage: Option<Value>,
}

#[wasmcp_tool(
    description = "Send a prompt to Claude via the Anthropic Messages API (POST /v1/messages, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn claude_send_message(
    ctx: &SdkInvocationContext,
    input: ClaudeSendMessageInput,
) -> Result<ClaudeMessageOutput, SdkToolError> {
    if input.prompt.trim().is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_PROMPT",
            "input `prompt` must not be empty",
        ));
    }

    let model = input
        .model
        .or_else(|| config::get("claude_default_model"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_CLAUDE_MODEL.to_owned());
    let max_tokens = input.max_tokens.unwrap_or(1024).clamp(1, 64_000);

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("max_tokens".to_owned(), json!(max_tokens));
    body.insert(
        "messages".to_owned(),
        json!([{ "role": "user", "content": input.prompt }]),
    );
    if let Some(system) = input.system
        && !system.trim().is_empty()
    {
        body.insert("system".to_owned(), json!(system));
    }
    if let Some(temp) = input.temperature {
        body.insert("temperature".to_owned(), json!(temp));
    }
    let payload = Value::Object(body);

    if ctx.dry_run {
        return Ok(ClaudeMessageOutput {
            service: "claude".to_owned(),
            model,
            dry_run: true,
            message_id: None,
            stop_reason: Some("dry_run".to_owned()),
            text: serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()),
            usage: None,
        });
    }

    let raw = anthropic_request("POST", "/v1/messages", Some(&payload))?;
    let text = raw
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    Ok(ClaudeMessageOutput {
        service: "claude".to_owned(),
        model: raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&model)
            .to_owned(),
        dry_run: false,
        message_id: raw.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
        stop_reason: raw
            .get("stop_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        text,
        usage: raw.get("usage").cloned(),
    })
}

#[derive(Deserialize, JsonSchema)]
struct ClaudeCountTokensInput {
    /// Prompt text to count tokens for.
    prompt: String,
    /// Optional system prompt.
    #[serde(default)]
    system: Option<String>,
    /// Optional Claude model ID.
    #[serde(default)]
    model: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct ClaudeCountTokensOutput {
    service: String,
    model: String,
    input_tokens: u64,
}

#[wasmcp_tool(
    description = "Count input tokens for a Claude prompt (POST /v1/messages/count_tokens)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn claude_count_tokens(
    input: ClaudeCountTokensInput,
) -> Result<ClaudeCountTokensOutput, SdkToolError> {
    let model = input
        .model
        .or_else(|| config::get("claude_default_model"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_CLAUDE_MODEL.to_owned());

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert(
        "messages".to_owned(),
        json!([{ "role": "user", "content": input.prompt }]),
    );
    if let Some(system) = input.system
        && !system.trim().is_empty()
    {
        body.insert("system".to_owned(), json!(system));
    }

    let raw = anthropic_request(
        "POST",
        "/v1/messages/count_tokens",
        Some(&Value::Object(body)),
    )?;
    let input_tokens = raw.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);

    Ok(ClaudeCountTokensOutput {
        service: "claude".to_owned(),
        model,
        input_tokens,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(claude_list_models_registration())
        .register(claude_send_message_registration())
        .register(claude_count_tokens_registration())
}

struct ClaudeConnectComponent;

impl Guest for ClaudeConnectComponent {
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
            "claude_list_models" => ToolRegistry::new().register(claude_list_models_registration()),
            "claude_send_message" => {
                ToolRegistry::new().register(claude_send_message_registration())
            }
            "claude_count_tokens" => {
                ToolRegistry::new().register(claude_count_tokens_registration())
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

export!(ClaudeConnectComponent);
