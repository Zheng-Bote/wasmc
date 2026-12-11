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

const DEFAULT_CLOUD_OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const DEFAULT_LOCAL_OPENROUTER_BASE_URL: &str = "http://127.0.0.1:11434/v1";
const DEFAULT_OPENROUTER_APP_NAME: &str = "wasmcp";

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

fn openrouter_request(
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, SdkToolError> {
    let mode = parse_mode("openrouter_mode", ConnectorMode::Cloud)?;
    let base = config::get("openrouter_base_url")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match mode {
            ConnectorMode::Cloud => DEFAULT_CLOUD_OPENROUTER_BASE_URL.to_owned(),
            ConnectorMode::Local => DEFAULT_LOCAL_OPENROUTER_BASE_URL.to_owned(),
        });
    let api_key = config::get("openrouter_api_key")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if api_key.is_none() && (mode == ConnectorMode::Cloud || !is_loopback_url(&base)) {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `openrouter_api_key` required for cloud/remote OpenRouter endpoints",
        ));
    }
    let app_name = config::get("openrouter_app_name")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_OPENROUTER_APP_NAME.to_owned());

    let url = format!("{base}{path}");
    logging::log(
        LogLevel::Info,
        &format!("openrouter-connect {method} {path}"),
    );

    let mut headers = vec![
        HttpHeader {
            name: "accept".to_owned(),
            value: "application/json".to_owned(),
        },
        HttpHeader {
            name: "x-title".to_owned(),
            value: app_name,
        },
    ];
    if let Some(ref key) = api_key {
        headers.push(HttpHeader {
            name: "authorization".to_owned(),
            value: format!("Bearer {key}"),
        });
    }
    if let Some(site_url) = config::get("openrouter_site_url")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        headers.push(HttpHeader {
            name: "http-referer".to_owned(),
            value: site_url,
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
        SdkToolError::retryable(
            "OPENROUTER_HTTP_ERROR",
            scrub_secret(&e, api_key.as_deref()),
        )
    })?;

    if resp.status == 429 || resp.status >= 500 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::retryable(
            "OPENROUTER_UPSTREAM_TRANSIENT",
            format!("OpenRouter API returned HTTP {}: {safe_body}", resp.status),
        ));
    }
    if resp.status >= 400 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::permanent(
            "OPENROUTER_UPSTREAM_ERROR",
            format!("OpenRouter API returned HTTP {}: {safe_body}", resp.status),
        ));
    }

    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "OPENROUTER_INVALID_RESPONSE",
            format!("OpenRouter API returned invalid JSON: {e}"),
        )
    })
}

fn resolve_model(
    input_model: Option<String>,
    config_keys: &[&str],
) -> Result<String, SdkToolError> {
    if let Some(model) = input_model
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Ok(model);
    }
    for key in config_keys {
        if let Some(model) = config::get(key)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            return Ok(model);
        }
    }
    Err(SdkToolError::permanent(
        "MISSING_MODEL",
        format!(
            "no model specified; provide `model` argument (e.g. `openai/gpt-4o-mini`) or configure one of: {}",
            config_keys.join(", ")
        ),
    ))
}

fn validate_generation_id(raw: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(SdkToolError::permanent(
            "INVALID_INPUT",
            "input `generation_id` must be non-empty and contain only ASCII letters, digits, `-`, `_`, `.`, or `:`",
        ));
    }
    Ok(trimmed.to_owned())
}

#[derive(Deserialize, JsonSchema)]
struct EmptyInput {}

#[derive(Deserialize, JsonSchema)]
struct OpenrouterListModelsInput {
    /// Optional case-insensitive substring filter matched against model `id` or `name`.
    #[serde(default)]
    search: Option<String>,
    /// Maximum number of models to return (1..=200, default 50).
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct OpenrouterModelsOutput {
    service: String,
    total_matched: usize,
    returned: usize,
    models: Vec<Value>,
}

#[wasmcp_tool(
    description = "List available OpenRouter models with optional substring search and limit (GET /api/v1/models)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn openrouter_list_models(
    input: OpenrouterListModelsInput,
) -> Result<OpenrouterModelsOutput, SdkToolError> {
    let raw = openrouter_request("GET", "/models", None)?;
    let needle = input
        .search
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let limit = input.limit.unwrap_or(50).clamp(1, 200) as usize;

    let all = raw
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let filtered: Vec<Value> = all
        .into_iter()
        .filter(|m| match &needle {
            None => true,
            Some(q) => {
                let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                let name = m.get("name").and_then(Value::as_str).unwrap_or("");
                id.to_ascii_lowercase().contains(q) || name.to_ascii_lowercase().contains(q)
            }
        })
        .collect();

    let total_matched = filtered.len();
    let models: Vec<Value> = filtered.into_iter().take(limit).collect();
    let returned = models.len();

    Ok(OpenrouterModelsOutput {
        service: "openrouter".to_owned(),
        total_matched,
        returned,
        models,
    })
}

#[derive(Serialize, JsonSchema)]
struct OpenrouterKeyInfoOutput {
    service: String,
    key: Value,
}

#[wasmcp_tool(
    description = "Inspect OpenRouter API key usage, credit limits, and free-tier status (GET /api/v1/key)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn openrouter_get_key_info(_input: EmptyInput) -> Result<OpenrouterKeyInfoOutput, SdkToolError> {
    let raw = openrouter_request("GET", "/key", None)?;
    let key = raw.get("data").cloned().unwrap_or(raw);
    Ok(OpenrouterKeyInfoOutput {
        service: "openrouter".to_owned(),
        key,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OpenrouterGetGenerationInput {
    /// OpenRouter generation ID returned by `openrouter_chat` (e.g. `gen-...`).
    generation_id: String,
}

#[derive(Serialize, JsonSchema)]
struct OpenrouterGenerationOutput {
    service: String,
    generation_id: String,
    generation: Value,
}

#[wasmcp_tool(
    description = "Fetch exact cost, latency, provider, and token accounting for a past OpenRouter generation (GET /api/v1/generation)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn openrouter_get_generation(
    input: OpenrouterGetGenerationInput,
) -> Result<OpenrouterGenerationOutput, SdkToolError> {
    let generation_id = validate_generation_id(&input.generation_id)?;
    let path = format!("/generation?id={generation_id}");
    let raw = openrouter_request("GET", &path, None)?;
    let generation = raw.get("data").cloned().unwrap_or(raw);
    Ok(OpenrouterGenerationOutput {
        service: "openrouter".to_owned(),
        generation_id,
        generation,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OpenrouterEmbeddingsInput {
    /// One or more text strings to embed.
    texts: Vec<String>,
    /// Optional OpenRouter embedding model ID (defaults to `openrouter_embed_model` or `openrouter_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Optional reduced vector dimensions if supported by the chosen embedding model.
    #[serde(default)]
    dimensions: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct OpenrouterEmbeddingsOutput {
    service: String,
    model: String,
    embeddings: Value,
    usage: Option<Value>,
}

#[wasmcp_tool(
    description = "Generate vector embeddings via OpenRouter (POST /api/v1/embeddings)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn openrouter_embeddings(
    input: OpenrouterEmbeddingsInput,
) -> Result<OpenrouterEmbeddingsOutput, SdkToolError> {
    if input.texts.is_empty() || input.texts.iter().all(|t| t.trim().is_empty()) {
        return Err(SdkToolError::permanent(
            "EMPTY_INPUT",
            "input `texts` must contain at least one non-empty string",
        ));
    }
    let model = resolve_model(
        input.model,
        &["openrouter_embed_model", "openrouter_default_model"],
    )?;

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("input".to_owned(), json!(input.texts));
    if let Some(dims) = input.dimensions {
        body.insert("dimensions".to_owned(), json!(dims));
    }

    let raw = openrouter_request("POST", "/embeddings", Some(&Value::Object(body)))?;
    let embeddings = raw.get("data").cloned().unwrap_or_else(|| json!([]));
    let resolved_model = raw
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&model)
        .to_owned();

    Ok(OpenrouterEmbeddingsOutput {
        service: "openrouter".to_owned(),
        model: resolved_model,
        embeddings,
        usage: raw.get("usage").cloned(),
    })
}

#[derive(Deserialize, JsonSchema)]
struct OpenrouterChatInput {
    /// User prompt sent to OpenRouter.
    prompt: String,
    /// Optional system instruction.
    #[serde(default)]
    system: Option<String>,
    /// Optional OpenRouter model slug (e.g. `openai/gpt-4o-mini`, `google/gemini-2.5-flash`; defaults to `openrouter_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Optional maximum output tokens.
    #[serde(default)]
    max_tokens: Option<u32>,
    /// Optional sampling temperature.
    #[serde(default)]
    temperature: Option<f64>,
    /// Optional response format (`"json_object"` or `"text"`).
    #[serde(default)]
    response_format: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct OpenrouterChatOutput {
    service: String,
    model: String,
    dry_run: bool,
    generation_id: Option<String>,
    finish_reason: Option<String>,
    text: String,
    usage: Option<Value>,
}

#[wasmcp_tool(
    description = "Send a non-streaming chat completion request via OpenRouter (POST /api/v1/chat/completions, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn openrouter_chat(
    ctx: &SdkInvocationContext,
    input: OpenrouterChatInput,
) -> Result<OpenrouterChatOutput, SdkToolError> {
    if input.prompt.trim().is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_PROMPT",
            "input `prompt` must not be empty",
        ));
    }
    let model = resolve_model(input.model, &["openrouter_default_model"])?;

    let mut messages = Vec::new();
    if let Some(system) = input.system.filter(|s| !s.trim().is_empty()) {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": input.prompt }));

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("messages".to_owned(), Value::Array(messages));
    body.insert("stream".to_owned(), json!(false));
    if let Some(max_tokens) = input.max_tokens {
        body.insert("max_tokens".to_owned(), json!(max_tokens.clamp(1, 128_000)));
    }
    if let Some(temp) = input.temperature {
        body.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(fmt) = input
        .response_format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match fmt {
            "json_object" | "text" => {
                body.insert("response_format".to_owned(), json!({ "type": fmt }));
            }
            other => {
                return Err(SdkToolError::permanent(
                    "INVALID_INPUT",
                    format!(
                        "unsupported `response_format` `{other}` (expected `json_object` or `text`)"
                    ),
                ));
            }
        }
    }
    let payload = Value::Object(body);

    if ctx.dry_run {
        return Ok(OpenrouterChatOutput {
            service: "openrouter".to_owned(),
            model,
            dry_run: true,
            generation_id: None,
            finish_reason: Some("dry_run".to_owned()),
            text: serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()),
            usage: None,
        });
    }

    let raw = openrouter_request("POST", "/chat/completions", Some(&payload))?;
    let choice = raw
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let text = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let finish_reason = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);

    Ok(OpenrouterChatOutput {
        service: "openrouter".to_owned(),
        model: raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&model)
            .to_owned(),
        dry_run: false,
        generation_id: raw.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
        finish_reason,
        text,
        usage: raw.get("usage").cloned(),
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(openrouter_list_models_registration())
        .register(openrouter_get_key_info_registration())
        .register(openrouter_get_generation_registration())
        .register(openrouter_embeddings_registration())
        .register(openrouter_chat_registration())
}

struct OpenrouterConnectComponent;

impl Guest for OpenrouterConnectComponent {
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
            "openrouter_list_models" => {
                ToolRegistry::new().register(openrouter_list_models_registration())
            }
            "openrouter_get_key_info" => {
                ToolRegistry::new().register(openrouter_get_key_info_registration())
            }
            "openrouter_get_generation" => {
                ToolRegistry::new().register(openrouter_get_generation_registration())
            }
            "openrouter_embeddings" => {
                ToolRegistry::new().register(openrouter_embeddings_registration())
            }
            "openrouter_chat" => ToolRegistry::new().register(openrouter_chat_registration()),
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

export!(OpenrouterConnectComponent);
