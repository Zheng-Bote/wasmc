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
use wasmcp::tool::http::{self, HttpHeader, HttpRequest, SecretFormat, SecretHeader};
use wasmcp::tool::logging::{self, Level as LogLevel};
use wasmcp::tool::types::AccessLevel;

const DEFAULT_OMLX_BASE_URL: &str = "http://127.0.0.1:8000";

fn omlx_base_url() -> String {
    let configured = config::get("omlx_base_url").unwrap_or_default();
    let base = configured.trim().trim_end_matches('/');
    // Other clients expect the address with `/v1`; the paths below contain it already.
    let base = base.strip_suffix("/v1").unwrap_or(base);
    if base.is_empty() {
        DEFAULT_OMLX_BASE_URL.to_owned()
    } else {
        base.to_owned()
    }
}

/// Encodes a model name as exactly one path segment, so that it cannot address another endpoint.
fn path_segment(model: &str) -> Result<String, SdkToolError> {
    // URL parsers resolve dot segments even when they are percent-encoded.
    if matches!(model, "." | "..") {
        return Err(SdkToolError::permanent(
            "INVALID_INPUT",
            "input `model` is not a model name",
        ));
    }
    let mut out = String::with_capacity(model.len());
    for byte in model.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(out)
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

fn omlx_request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, SdkToolError> {
    let base = omlx_base_url();
    let url = format!("{base}{path}");
    logging::log(LogLevel::Info, &format!("omlx-connect {method} {path}"));

    let has_api_key = config::is_set("omlx_api_key");
    if !has_api_key && !is_loopback_url(&base) {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `omlx_api_key` required for an oMLX server that is not on a loopback address",
        ));
    }

    let mut headers = vec![HttpHeader {
        name: "accept".to_owned(),
        value: "application/json".to_owned(),
    }];

    let secret_headers = if has_api_key {
        vec![SecretHeader {
            name: "authorization".to_owned(),
            secret_key: "omlx_api_key".to_owned(),
            format: SecretFormat::Prefixed("Bearer ".to_owned()),
        }]
    } else {
        Vec::new()
    };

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
        secret_headers,
        body: encoded_body,
        timeout_ms: None,
    })
    .map_err(|e| SdkToolError::retryable("OMLX_HTTP_ERROR", e))?;

    if resp.status == 429 || resp.status >= 500 {
        return Err(SdkToolError::retryable(
            "OMLX_UPSTREAM_TRANSIENT",
            format!("oMLX returned HTTP {}: {}", resp.status, resp.body),
        ));
    }
    if resp.status >= 400 {
        return Err(SdkToolError::permanent(
            "OMLX_UPSTREAM_ERROR",
            format!("oMLX returned HTTP {}: {}", resp.status, resp.body),
        ));
    }

    if resp.body.trim().is_empty() {
        return Ok(json!({}));
    }

    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "OMLX_INVALID_RESPONSE",
            format!("oMLX returned invalid JSON: {e}"),
        )
    })
}

fn require_non_empty(field: &str, value: &str) -> Result<String, SdkToolError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(SdkToolError::permanent(
            "INVALID_INPUT",
            format!("input `{field}` must not be empty"),
        ));
    }
    Ok(trimmed.to_owned())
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
            "no model specified; provide `model` argument or configure one of: {}",
            config_keys.join(", ")
        ),
    ))
}

/// Takes the list of the OpenAI-compatible response format.
fn data_list(raw: &Value, field: &str) -> Result<Vec<Value>, SdkToolError> {
    raw.get(field)
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| {
            SdkToolError::permanent(
                "OMLX_INVALID_RESPONSE",
                format!("oMLX response has no list `{field}`"),
            )
        })
}

fn usage(raw: &Value, field: &str) -> Option<u64> {
    raw.get("usage")?.get(field)?.as_u64()
}

fn response_model(raw: &Value, requested: String) -> String {
    raw.get("model")
        .and_then(Value::as_str)
        .map_or(requested, ToOwned::to_owned)
}

#[derive(Deserialize, JsonSchema)]
struct EmptyInput {}

#[derive(Serialize, JsonSchema)]
struct OmlxListModelsOutput {
    service: String,
    models: Vec<String>,
}

#[wasmcp_tool(
    description = "List the names of all models of the local oMLX server (GET /v1/models)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn omlx_list_models(_input: EmptyInput) -> Result<OmlxListModelsOutput, SdkToolError> {
    let raw = omlx_request("GET", "/v1/models", None)?;
    Ok(OmlxListModelsOutput {
        service: "omlx".to_owned(),
        models: data_list(&raw, "data")?
            .iter()
            .filter_map(|m| m.get("id")?.as_str().map(ToOwned::to_owned))
            .collect(),
    })
}

/// Selected fields: the server also reports file paths of the host.
#[derive(Serialize, Deserialize, JsonSchema)]
struct OmlxModelState {
    id: String,
    #[serde(default)]
    loaded: bool,
    #[serde(default)]
    is_loading: bool,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    model_type: Option<String>,
    /// Estimated memory in bytes.
    #[serde(default)]
    estimated_size: Option<u64>,
    /// Used memory in bytes while the model is loaded.
    #[serde(default)]
    actual_size: Option<u64>,
    #[serde(default)]
    max_context_window: Option<u64>,
    #[serde(default)]
    max_tokens: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
struct OmlxModelStatusOutput {
    service: String,
    /// Memory limit for all models in bytes.
    memory_limit: Option<u64>,
    /// Memory used by loaded models in bytes.
    memory_used: Option<u64>,
    models: Vec<OmlxModelState>,
}

#[wasmcp_tool(
    description = "Show which oMLX models are loaded, with memory use and context size (GET /v1/models/status)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn omlx_model_status(_input: EmptyInput) -> Result<OmlxModelStatusOutput, SdkToolError> {
    let raw = omlx_request("GET", "/v1/models/status", None)?;
    let models = data_list(&raw, "models")?
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|e| {
            SdkToolError::permanent(
                "OMLX_INVALID_RESPONSE",
                format!("oMLX returned an unexpected model status: {e}"),
            )
        })?;
    Ok(OmlxModelStatusOutput {
        service: "omlx".to_owned(),
        memory_limit: raw.get("final_ceiling").and_then(Value::as_u64),
        memory_used: raw.get("current_model_memory").and_then(Value::as_u64),
        models,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OmlxModelInput {
    /// Name of the model as returned by `omlx_list_models`.
    model: String,
}

#[derive(Serialize, JsonSchema)]
struct OmlxModelActionOutput {
    service: String,
    model: String,
    dry_run: bool,
    /// Planned or sent request.
    request: String,
}

fn model_action(
    ctx: &SdkInvocationContext,
    input: &OmlxModelInput,
    action: &str,
) -> Result<OmlxModelActionOutput, SdkToolError> {
    let model = require_non_empty("model", &input.model)?;
    let path = format!("/v1/models/{}/{action}", path_segment(&model)?);
    if !ctx.dry_run {
        omlx_request("POST", &path, None)?;
    }
    Ok(OmlxModelActionOutput {
        service: "omlx".to_owned(),
        model,
        dry_run: ctx.dry_run,
        request: format!("POST {path}"),
    })
}

#[wasmcp_tool(
    description = "Load an oMLX model into memory and wait until it is ready; can take minutes (supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn omlx_load_model(
    ctx: &SdkInvocationContext,
    input: OmlxModelInput,
) -> Result<OmlxModelActionOutput, SdkToolError> {
    model_action(ctx, &input, "load")
}

#[wasmcp_tool(
    description = "Ask oMLX to remove a model from memory; its files stay installed. The memory is freed shortly afterwards: check with omlx_model_status (supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn omlx_unload_model(
    ctx: &SdkInvocationContext,
    input: OmlxModelInput,
) -> Result<OmlxModelActionOutput, SdkToolError> {
    model_action(ctx, &input, "unload")
}

#[derive(Deserialize, JsonSchema)]
struct OmlxChatInput {
    /// User prompt sent to the model.
    prompt: String,
    /// Optional system instruction.
    #[serde(default)]
    system: Option<String>,
    /// Optional model name (defaults to host `omlx_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Optional sampling temperature.
    #[serde(default)]
    temperature: Option<f64>,
    /// Optional maximum number of generated tokens, including reasoning.
    #[serde(default)]
    max_tokens: Option<u32>,
    /// Switch the reasoning of the model on or off (default: setting of the model).
    #[serde(default)]
    enable_thinking: Option<bool>,
    /// Force a JSON object as answer when true.
    #[serde(default)]
    json: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct OmlxChatOutput {
    service: String,
    model: String,
    dry_run: bool,
    /// Answer of the model, or the planned request in a dry run.
    text: String,
    /// Reasoning text, if the model returns it separately.
    reasoning: Option<String>,
    /// `length` means that `max_tokens` cut the answer off.
    finish_reason: Option<String>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

#[wasmcp_tool(
    description = "Send a prompt to a local oMLX model and return the full answer (POST /v1/chat/completions, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn omlx_chat(
    ctx: &SdkInvocationContext,
    input: OmlxChatInput,
) -> Result<OmlxChatOutput, SdkToolError> {
    require_non_empty("prompt", &input.prompt)?;
    let model = resolve_model(input.model, &["omlx_default_model"])?;
    let mut messages = Vec::new();
    if let Some(system) = input.system.filter(|s| !s.trim().is_empty()) {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": input.prompt }));
    let mut payload = json!({ "model": model, "messages": messages, "stream": false });
    if let Some(temperature) = input.temperature {
        payload["temperature"] = json!(temperature);
    }
    if let Some(max_tokens) = input.max_tokens {
        payload["max_tokens"] = json!(max_tokens);
    }
    if let Some(enable_thinking) = input.enable_thinking {
        payload["enable_thinking"] = json!(enable_thinking);
    }
    if input.json == Some(true) {
        payload["response_format"] = json!({ "type": "json_object" });
    }

    if ctx.dry_run {
        return Ok(OmlxChatOutput {
            service: "omlx".to_owned(),
            model,
            dry_run: true,
            text: payload.to_string(),
            reasoning: None,
            finish_reason: None,
            prompt_tokens: None,
            completion_tokens: None,
        });
    }

    let raw = omlx_request("POST", "/v1/chat/completions", Some(&payload))?;
    let choices = data_list(&raw, "choices")?;
    let Some(choice) = choices.first() else {
        return Err(SdkToolError::permanent(
            "OMLX_INVALID_RESPONSE",
            "oMLX response contains no answer",
        ));
    };
    let message = |field: &str| {
        choice
            .get("message")?
            .get(field)?
            .as_str()
            .map(ToOwned::to_owned)
    };
    Ok(OmlxChatOutput {
        service: "omlx".to_owned(),
        model: response_model(&raw, model),
        dry_run: false,
        text: message("content").unwrap_or_default(),
        reasoning: message("reasoning_content").filter(|s| !s.is_empty()),
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        prompt_tokens: usage(&raw, "prompt_tokens"),
        completion_tokens: usage(&raw, "completion_tokens"),
    })
}

fn require_texts(field: &str, texts: &[String]) -> Result<(), SdkToolError> {
    if texts.is_empty() || texts.iter().any(|t| t.trim().is_empty()) {
        return Err(SdkToolError::permanent(
            "INVALID_INPUT",
            format!("input `{field}` must contain at least one text and no empty texts"),
        ));
    }
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
struct OmlxEmbedInput {
    /// One or more texts to embed.
    texts: Vec<String>,
    /// Optional model name (defaults to host `omlx_embed_model` or `omlx_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Optional number of vector dimensions, if the model supports it.
    #[serde(default)]
    dimensions: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
struct OmlxEmbedOutput {
    service: String,
    model: String,
    /// One vector for each text, in the order of the input.
    embeddings: Vec<Value>,
    prompt_tokens: Option<u64>,
}

#[wasmcp_tool(
    description = "Generate embedding vectors with a local oMLX model (POST /v1/embeddings)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn omlx_embed(input: OmlxEmbedInput) -> Result<OmlxEmbedOutput, SdkToolError> {
    require_texts("texts", &input.texts)?;
    let model = resolve_model(input.model, &["omlx_embed_model", "omlx_default_model"])?;
    let mut payload = json!({ "model": model, "input": input.texts, "encoding_format": "float" });
    if let Some(dimensions) = input.dimensions {
        payload["dimensions"] = json!(dimensions);
    }
    let raw = omlx_request("POST", "/v1/embeddings", Some(&payload))?;
    let mut data = data_list(&raw, "data")?;
    data.sort_by_key(|entry| entry.get("index").and_then(Value::as_u64));
    if data.len() != input.texts.len() {
        return Err(SdkToolError::permanent(
            "OMLX_INVALID_RESPONSE",
            "oMLX returned a different number of vectors than texts",
        ));
    }
    Ok(OmlxEmbedOutput {
        service: "omlx".to_owned(),
        model: response_model(&raw, model),
        embeddings: data
            .iter_mut()
            .map(|entry| entry["embedding"].take())
            .collect(),
        prompt_tokens: usage(&raw, "prompt_tokens"),
    })
}

#[derive(Deserialize, JsonSchema)]
struct OmlxRerankInput {
    /// Question or search text.
    query: String,
    /// Texts to sort by relevance.
    documents: Vec<String>,
    /// Optional model name (defaults to host `omlx_rerank_model` or `omlx_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Return only the best results.
    #[serde(default)]
    top_n: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct OmlxRerankResult {
    /// Position of the text in `documents`, starting at 0.
    index: u64,
    relevance_score: f64,
}

#[derive(Serialize, JsonSchema)]
struct OmlxRerankOutput {
    service: String,
    model: String,
    /// Best result first.
    results: Vec<OmlxRerankResult>,
}

#[wasmcp_tool(
    description = "Sort texts by relevance to a query with a local oMLX reranker model (POST /v1/rerank)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn omlx_rerank(input: OmlxRerankInput) -> Result<OmlxRerankOutput, SdkToolError> {
    let query = require_non_empty("query", &input.query)?;
    require_texts("documents", &input.documents)?;
    let model = resolve_model(input.model, &["omlx_rerank_model", "omlx_default_model"])?;
    let mut payload = json!({
        "model": model,
        "query": query,
        "documents": input.documents,
        "return_documents": false,
    });
    if let Some(top_n) = input.top_n {
        payload["top_n"] = json!(top_n);
    }
    let raw = omlx_request("POST", "/v1/rerank", Some(&payload))?;
    let mut results: Vec<OmlxRerankResult> = data_list(&raw, "results")?
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|e| {
            SdkToolError::permanent(
                "OMLX_INVALID_RESPONSE",
                format!("oMLX returned an unexpected result: {e}"),
            )
        })?;
    results.sort_by(|a, b| b.relevance_score.total_cmp(&a.relevance_score));
    Ok(OmlxRerankOutput {
        service: "omlx".to_owned(),
        model: response_model(&raw, model),
        results,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(omlx_list_models_registration())
        .register(omlx_model_status_registration())
        .register(omlx_load_model_registration())
        .register(omlx_unload_model_registration())
        .register(omlx_chat_registration())
        .register(omlx_embed_registration())
        .register(omlx_rerank_registration())
}

struct OmlxConnectComponent;

impl Guest for OmlxConnectComponent {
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
            "omlx_list_models" => ToolRegistry::new().register(omlx_list_models_registration()),
            "omlx_model_status" => ToolRegistry::new().register(omlx_model_status_registration()),
            "omlx_load_model" => ToolRegistry::new().register(omlx_load_model_registration()),
            "omlx_unload_model" => ToolRegistry::new().register(omlx_unload_model_registration()),
            "omlx_chat" => ToolRegistry::new().register(omlx_chat_registration()),
            "omlx_embed" => ToolRegistry::new().register(omlx_embed_registration()),
            "omlx_rerank" => ToolRegistry::new().register(omlx_rerank_registration()),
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

export!(OmlxConnectComponent);
