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

const DEFAULT_LOCAL_OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_CLOUD_OLLAMA_BASE_URL: &str = "https://ollama.com";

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

fn ollama_base_url(mode: ConnectorMode) -> String {
    config::get("ollama_base_url")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match mode {
            ConnectorMode::Local => DEFAULT_LOCAL_OLLAMA_BASE_URL.to_owned(),
            ConnectorMode::Cloud => DEFAULT_CLOUD_OLLAMA_BASE_URL.to_owned(),
        })
}

fn scrub_secret(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|s| !s.is_empty()) {
        Some(s) => text.replace(s, "[REDACTED]"),
        None => text.to_owned(),
    }
}

fn ollama_request(method: &str, path: &str, body: Option<&Value>) -> Result<Value, SdkToolError> {
    let mode = parse_mode("ollama_mode", ConnectorMode::Local)?;
    let base = ollama_base_url(mode);
    let url = format!("{base}{path}");
    logging::log(LogLevel::Info, &format!("ollama-connect {method} {path}"));

    let api_key = config::get("ollama_api_key")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if api_key.is_none() && (mode == ConnectorMode::Cloud || !is_loopback_url(&base)) {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `ollama_api_key` required for cloud/remote Ollama endpoints",
        ));
    }

    let mut headers = vec![HttpHeader {
        name: "accept".to_owned(),
        value: "application/json".to_owned(),
    }];

    if let Some(ref key) = api_key {
        headers.push(HttpHeader {
            name: "authorization".to_owned(),
            value: format!("Bearer {key}"),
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
        SdkToolError::retryable("OLLAMA_HTTP_ERROR", scrub_secret(&e, api_key.as_deref()))
    })?;

    if resp.status == 429 || resp.status >= 500 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::retryable(
            "OLLAMA_UPSTREAM_TRANSIENT",
            format!("Ollama API returned HTTP {}: {safe_body}", resp.status),
        ));
    }
    if resp.status >= 400 {
        let safe_body = scrub_secret(&resp.body, api_key.as_deref());
        return Err(SdkToolError::permanent(
            "OLLAMA_UPSTREAM_ERROR",
            format!("Ollama API returned HTTP {}: {safe_body}", resp.status),
        ));
    }

    if resp.body.trim().is_empty() {
        return Ok(json!({}));
    }

    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "OLLAMA_INVALID_RESPONSE",
            format!("Ollama API returned invalid JSON: {e}"),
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

#[derive(Deserialize, JsonSchema)]
struct EmptyInput {}

#[derive(Serialize, JsonSchema)]
struct OllamaModelsOutput {
    service: String,
    models: Value,
}

#[wasmcp_tool(
    description = "List locally installed Ollama models (GET /api/tags)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn ollama_list_models(_input: EmptyInput) -> Result<OllamaModelsOutput, SdkToolError> {
    let raw = ollama_request("GET", "/api/tags", None)?;
    let models = raw.get("models").cloned().unwrap_or(raw);
    Ok(OllamaModelsOutput {
        service: "ollama".to_owned(),
        models,
    })
}

#[wasmcp_tool(
    description = "List Ollama models currently loaded in memory (GET /api/ps)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn ollama_list_running(_input: EmptyInput) -> Result<OllamaModelsOutput, SdkToolError> {
    let raw = ollama_request("GET", "/api/ps", None)?;
    let models = raw.get("models").cloned().unwrap_or(raw);
    Ok(OllamaModelsOutput {
        service: "ollama".to_owned(),
        models,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OllamaShowModelInput {
    /// Name of the Ollama model to inspect (e.g. `llama3.2` or `qwen2.5-coder:7b`).
    model: String,
    /// Return full verbose fields such as model tensors/info when true.
    #[serde(default)]
    verbose: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct OllamaShowModelOutput {
    service: String,
    model: String,
    details: Value,
}

#[wasmcp_tool(
    description = "Show metadata, template, parameters, and capabilities for an Ollama model (POST /api/show)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn ollama_show_model(input: OllamaShowModelInput) -> Result<OllamaShowModelOutput, SdkToolError> {
    let model = require_non_empty("model", &input.model)?;
    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    if let Some(verbose) = input.verbose {
        body.insert("verbose".to_owned(), json!(verbose));
    }

    let details = ollama_request("POST", "/api/show", Some(&Value::Object(body)))?;
    Ok(OllamaShowModelOutput {
        service: "ollama".to_owned(),
        model,
        details,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OllamaEmbedInput {
    /// One or more text inputs to embed.
    texts: Vec<String>,
    /// Optional embedding model name (defaults to host `ollama_embed_model` or `ollama_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Truncate inputs exceeding the model context length when true.
    #[serde(default)]
    truncate: Option<bool>,
    /// Optional output vector dimensions for Matryoshka-capable models.
    #[serde(default)]
    dimensions: Option<u32>,
    /// Optional keep-alive duration (e.g. `5m`, `0`).
    #[serde(default)]
    keep_alive: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct OllamaEmbedOutput {
    service: String,
    model: String,
    embeddings: Value,
    prompt_eval_count: Option<u64>,
}

#[wasmcp_tool(
    description = "Generate vector embeddings using an Ollama model (POST /api/embed)",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn ollama_embed(input: OllamaEmbedInput) -> Result<OllamaEmbedOutput, SdkToolError> {
    if input.texts.is_empty() || input.texts.iter().all(|t| t.trim().is_empty()) {
        return Err(SdkToolError::permanent(
            "EMPTY_INPUT",
            "input `texts` must contain at least one non-empty string",
        ));
    }
    let model = resolve_model(input.model, &["ollama_embed_model", "ollama_default_model"])?;

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("input".to_owned(), json!(input.texts));
    if let Some(truncate) = input.truncate {
        body.insert("truncate".to_owned(), json!(truncate));
    }
    if let Some(dimensions) = input.dimensions {
        body.insert("dimensions".to_owned(), json!(dimensions));
    }
    if let Some(keep_alive) = input.keep_alive.filter(|s| !s.trim().is_empty()) {
        body.insert("keep_alive".to_owned(), json!(keep_alive));
    }

    let raw = ollama_request("POST", "/api/embed", Some(&Value::Object(body)))?;
    let embeddings = raw.get("embeddings").cloned().unwrap_or_else(|| json!([]));
    let prompt_eval_count = raw.get("prompt_eval_count").and_then(Value::as_u64);
    let resolved_model = raw
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&model)
        .to_owned();

    Ok(OllamaEmbedOutput {
        service: "ollama".to_owned(),
        model: resolved_model,
        embeddings,
        prompt_eval_count,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OllamaChatInput {
    /// User prompt sent to the Ollama model.
    prompt: String,
    /// Optional system instruction.
    #[serde(default)]
    system: Option<String>,
    /// Optional model name (defaults to host `ollama_default_model`).
    #[serde(default)]
    model: Option<String>,
    /// Optional sampling temperature.
    #[serde(default)]
    temperature: Option<f64>,
    /// Optional maximum tokens to predict (`options.num_predict`).
    #[serde(default)]
    num_predict: Option<u32>,
    /// Optional response format (e.g. `"json"`).
    #[serde(default)]
    format: Option<String>,
    /// Optional keep-alive duration (e.g. `"5m"`, `"0"`).
    #[serde(default)]
    keep_alive: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct OllamaChatOutput {
    service: String,
    model: String,
    dry_run: bool,
    done_reason: Option<String>,
    text: String,
    prompt_eval_count: Option<u64>,
    eval_count: Option<u64>,
}

#[wasmcp_tool(
    description = "Send a non-streaming chat prompt to an Ollama model (POST /api/chat, supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn ollama_chat(
    ctx: &SdkInvocationContext,
    input: OllamaChatInput,
) -> Result<OllamaChatOutput, SdkToolError> {
    if input.prompt.trim().is_empty() {
        return Err(SdkToolError::permanent(
            "EMPTY_PROMPT",
            "input `prompt` must not be empty",
        ));
    }
    let model = resolve_model(input.model, &["ollama_default_model"])?;

    let mut messages = Vec::new();
    if let Some(system) = input.system.filter(|s| !s.trim().is_empty()) {
        messages.push(json!({ "role": "system", "content": system }));
    }
    messages.push(json!({ "role": "user", "content": input.prompt }));

    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("messages".to_owned(), Value::Array(messages));
    body.insert("stream".to_owned(), json!(false));

    let mut options = serde_json::Map::new();
    if let Some(temp) = input.temperature {
        options.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(num_predict) = input.num_predict {
        options.insert("num_predict".to_owned(), json!(num_predict));
    }
    if !options.is_empty() {
        body.insert("options".to_owned(), Value::Object(options));
    }
    if let Some(format) = input.format.filter(|s| !s.trim().is_empty()) {
        body.insert("format".to_owned(), json!(format));
    }
    if let Some(keep_alive) = input.keep_alive.filter(|s| !s.trim().is_empty()) {
        body.insert("keep_alive".to_owned(), json!(keep_alive));
    }
    let payload = Value::Object(body);

    if ctx.dry_run {
        return Ok(OllamaChatOutput {
            service: "ollama".to_owned(),
            model,
            dry_run: true,
            done_reason: Some("dry_run".to_owned()),
            text: serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()),
            prompt_eval_count: None,
            eval_count: None,
        });
    }

    let raw = ollama_request("POST", "/api/chat", Some(&payload))?;
    let text = raw
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    Ok(OllamaChatOutput {
        service: "ollama".to_owned(),
        model: raw
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&model)
            .to_owned(),
        dry_run: false,
        done_reason: raw
            .get("done_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        text,
        prompt_eval_count: raw.get("prompt_eval_count").and_then(Value::as_u64),
        eval_count: raw.get("eval_count").and_then(Value::as_u64),
    })
}

#[derive(Deserialize, JsonSchema)]
struct OllamaPullModelInput {
    /// Model name/tag to pull from the Ollama registry (e.g. `llama3.2:latest`).
    model: String,
    /// Allow insecure registry connections when true.
    #[serde(default)]
    insecure: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct OllamaPullModelOutput {
    service: String,
    model: String,
    dry_run: bool,
    status: String,
    details: Value,
}

#[wasmcp_tool(
    description = "Pull an Ollama model from the registry (POST /api/pull, stream=false, supports dry-run)",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn ollama_pull_model(
    ctx: &SdkInvocationContext,
    input: OllamaPullModelInput,
) -> Result<OllamaPullModelOutput, SdkToolError> {
    let model = require_non_empty("model", &input.model)?;
    let mut body = serde_json::Map::new();
    body.insert("model".to_owned(), json!(model));
    body.insert("stream".to_owned(), json!(false));
    if let Some(insecure) = input.insecure {
        body.insert("insecure".to_owned(), json!(insecure));
    }
    let payload = Value::Object(body);

    if ctx.dry_run {
        return Ok(OllamaPullModelOutput {
            service: "ollama".to_owned(),
            model,
            dry_run: true,
            status: "dry_run".to_owned(),
            details: payload,
        });
    }

    let raw = ollama_request("POST", "/api/pull", Some(&payload))?;
    let status = raw
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("success")
        .to_owned();

    Ok(OllamaPullModelOutput {
        service: "ollama".to_owned(),
        model,
        dry_run: false,
        status,
        details: raw,
    })
}

#[derive(Deserialize, JsonSchema)]
struct OllamaDeleteModelInput {
    /// Name of the local Ollama model to delete.
    model: String,
}

#[derive(Serialize, JsonSchema)]
struct OllamaDeleteModelOutput {
    service: String,
    model: String,
    dry_run: bool,
    deleted: bool,
}

#[wasmcp_tool(
    description = "Delete a locally installed Ollama model (DELETE /api/delete, destructive, requires approval)",
    access = "destructive",
    idempotent = false,
    open_world = true,
    supports_dry_run = true,
    requires_approval = true
)]
fn ollama_delete_model(
    ctx: &SdkInvocationContext,
    input: OllamaDeleteModelInput,
) -> Result<OllamaDeleteModelOutput, SdkToolError> {
    let model = require_non_empty("model", &input.model)?;
    if ctx.dry_run {
        return Ok(OllamaDeleteModelOutput {
            service: "ollama".to_owned(),
            model,
            dry_run: true,
            deleted: false,
        });
    }

    let payload = json!({ "model": model });
    let _ = ollama_request("DELETE", "/api/delete", Some(&payload))?;
    Ok(OllamaDeleteModelOutput {
        service: "ollama".to_owned(),
        model,
        dry_run: false,
        deleted: true,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(ollama_list_models_registration())
        .register(ollama_list_running_registration())
        .register(ollama_show_model_registration())
        .register(ollama_embed_registration())
        .register(ollama_chat_registration())
        .register(ollama_pull_model_registration())
        .register(ollama_delete_model_registration())
}

struct OllamaConnectComponent;

impl Guest for OllamaConnectComponent {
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
            "ollama_list_models" => ToolRegistry::new().register(ollama_list_models_registration()),
            "ollama_list_running" => {
                ToolRegistry::new().register(ollama_list_running_registration())
            }
            "ollama_show_model" => ToolRegistry::new().register(ollama_show_model_registration()),
            "ollama_embed" => ToolRegistry::new().register(ollama_embed_registration()),
            "ollama_chat" => ToolRegistry::new().register(ollama_chat_registration()),
            "ollama_pull_model" => ToolRegistry::new().register(ollama_pull_model_registration()),
            "ollama_delete_model" => {
                ToolRegistry::new().register(ollama_delete_model_registration())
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

export!(OllamaConnectComponent);
