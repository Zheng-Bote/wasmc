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

fn validate_id(raw: &str, field: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(SdkToolError::permanent(
            "INVALID_ID",
            format!("{field} must be between 1 and 256 characters"),
        ));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err(SdkToolError::permanent(
            "INVALID_ID",
            format!("{field} contains invalid path characters"),
        ));
    }
    Ok(trimmed.to_owned())
}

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

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn agy_base_url(mode: ConnectorMode) -> Result<String, SdkToolError> {
    let raw = config::get("agy_address")
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SdkToolError::permanent("MISSING_CONFIG", "missing host config key `agy_address`")
        })?;
    if raw.starts_with("http://") || raw.starts_with("https://") {
        Ok(raw)
    } else {
        match mode {
            ConnectorMode::Local => Ok(format!("http://{raw}")),
            ConnectorMode::Cloud => Ok(format!("https://{raw}")),
        }
    }
}

fn call_conversation_service(method: &str, payload: &Value) -> Result<Value, SdkToolError> {
    let mode = parse_mode("agy_mode", ConnectorMode::Local)?;
    let base = agy_base_url(mode)?;
    let csrf = config::get("agy_csrf_token")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let api_key = config::get("agy_api_key")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if csrf.is_none() && api_key.is_none() {
        return Err(SdkToolError::permanent(
            "MISSING_CONFIG",
            "missing host config key `agy_csrf_token` or `agy_api_key`",
        ));
    }

    let url = format!("{base}/product.v1.ConversationService/{method}");

    logging::log(
        LogLevel::Info,
        &format!("agy-connect calling ConversationService/{method}"),
    );

    let body = serde_json::to_string(payload).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_ERROR", format!("JSON encode error: {e}"))
    })?;

    let mut headers = vec![
        HttpHeader {
            name: "content-type".to_owned(),
            value: "application/json".to_owned(),
        },
        HttpHeader {
            name: "connect-protocol-version".to_owned(),
            value: "1".to_owned(),
        },
    ];
    let mut secrets: Vec<&str> = Vec::new();
    if let Some(ref c) = csrf {
        secrets.push(c.as_str());
        headers.push(HttpHeader {
            name: "x-antigravity-csrf-token".to_owned(),
            value: c.clone(),
        });
    }
    if let Some(ref k) = api_key {
        secrets.push(k.as_str());
        headers.push(HttpHeader {
            name: "authorization".to_owned(),
            value: format!("Bearer {k}"),
        });
    }

    let resp = http::send(&HttpRequest {
        method: "POST".to_owned(),
        url,
        headers,
        body: Some(body),
        timeout_ms: None,
    })
    .map_err(|e| SdkToolError::retryable("AGY_HTTP_ERROR", scrub_secrets(&e, &secrets)))?;

    if resp.status == 429 || resp.status >= 500 {
        let safe_body = scrub_secrets(&resp.body, &secrets);
        return Err(SdkToolError::retryable(
            "AGY_UPSTREAM_TRANSIENT",
            format!(
                "Antigravity server returned HTTP {}: {safe_body}",
                resp.status
            ),
        ));
    }
    if resp.status >= 400 {
        let safe_body = scrub_secrets(&resp.body, &secrets);
        return Err(SdkToolError::permanent(
            "AGY_UPSTREAM_ERROR",
            format!(
                "Antigravity server returned HTTP {}: {safe_body}",
                resp.status
            ),
        ));
    }

    if resp.body.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&resp.body).map_err(|e| {
        SdkToolError::permanent(
            "AGY_INVALID_RESPONSE",
            format!("Antigravity returned invalid JSON: {e}"),
        )
    })
}

#[derive(Deserialize, JsonSchema)]
struct AgyListConversationsInput {
    /// Maximum number of conversations to return (1..=100, default 20).
    #[serde(default)]
    page_size: Option<u32>,
    /// Optional pagination token from a previous response.
    #[serde(default)]
    page_token: Option<String>,
    /// Optional project ID filter (defaults to host `agy_project_id` if unset).
    #[serde(default)]
    project_id: Option<String>,
    /// Optional tags filter (all listed tags must match).
    #[serde(default)]
    tags: Option<Vec<String>>,
    /// Include archived conversations (default false).
    #[serde(default)]
    include_archived: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
struct AgyJsonOutput {
    service: String,
    method: String,
    result: Value,
}

#[wasmcp_tool(
    description = "List local Antigravity conversations via ConversationService/ListConversations",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn agy_list_conversations(input: AgyListConversationsInput) -> Result<AgyJsonOutput, SdkToolError> {
    let mut body = serde_json::Map::new();
    body.insert(
        "pageSize".to_owned(),
        json!(input.page_size.unwrap_or(20).clamp(1, 100)),
    );
    if let Some(tok) = input.page_token {
        body.insert("pageToken".to_owned(), json!(tok));
    }
    if let Some(proj) = input.project_id.or_else(|| config::get("agy_project_id")) {
        body.insert("projectId".to_owned(), json!(proj));
    }
    if let Some(tags) = input.tags {
        body.insert("tags".to_owned(), json!(tags));
    }
    if let Some(inc) = input.include_archived {
        body.insert("includeArchived".to_owned(), json!(inc));
    }

    let result = call_conversation_service("ListConversations", &Value::Object(body))?;
    Ok(AgyJsonOutput {
        service: "agy".to_owned(),
        method: "ListConversations".to_owned(),
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct AgyGetConversationInput {
    /// Target Antigravity conversation ID.
    conversation_id: String,
}

#[wasmcp_tool(
    description = "Inspect metadata, annotations, and run state of an Antigravity conversation",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn agy_get_conversation(input: AgyGetConversationInput) -> Result<AgyJsonOutput, SdkToolError> {
    let conversation_id = validate_id(&input.conversation_id, "conversation_id")?;
    let result = call_conversation_service(
        "GetConversation",
        &json!({ "conversationId": conversation_id }),
    )?;
    Ok(AgyJsonOutput {
        service: "agy".to_owned(),
        method: "GetConversation".to_owned(),
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct AgyCreateConversationInput {
    /// Optional human-readable conversation title.
    #[serde(default)]
    title: Option<String>,
    /// Optional initial prompt submitted immediately after creation.
    #[serde(default)]
    prompt: Option<String>,
    /// Optional model tier alias (`flash_lite`, `flash`, `pro`) or model ID.
    #[serde(default)]
    model: Option<String>,
    /// Optional tags recorded in `metadata.tags`.
    #[serde(default)]
    tags: Option<Vec<String>>,
    /// Optional Antigravity project ID (falls back to host `agy_project_id`).
    #[serde(default)]
    project_id: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct AgyMutationOutput {
    service: String,
    method: String,
    dry_run: bool,
    applied: bool,
    result: Value,
}

#[wasmcp_tool(
    description = "Create a new Antigravity conversation with an optional initial prompt (supports dry-run)",
    access = "mutating",
    idempotent = false,
    open_world = true,
    supports_dry_run = true
)]
fn agy_create_conversation(
    ctx: &SdkInvocationContext,
    input: AgyCreateConversationInput,
) -> Result<AgyMutationOutput, SdkToolError> {
    let mut body = serde_json::Map::new();
    if let Some(title) = input.title {
        body.insert("title".to_owned(), json!(title));
    }
    if let Some(model) = input.model.or_else(|| config::get("agy_default_model")) {
        body.insert("model".to_owned(), json!(model));
    }
    if let Some(proj) = input.project_id.or_else(|| config::get("agy_project_id")) {
        body.insert("projectId".to_owned(), json!(proj));
    }
    if let Some(tags) = input.tags {
        body.insert("tags".to_owned(), json!(tags));
    }
    if let Some(prompt) = input.prompt
        && !prompt.trim().is_empty()
    {
        body.insert("prompt".to_owned(), json!([{ "text": prompt }]));
    }
    let payload = Value::Object(body);

    if ctx.dry_run {
        return Ok(AgyMutationOutput {
            service: "agy".to_owned(),
            method: "CreateConversation".to_owned(),
            dry_run: true,
            applied: false,
            result: json!({ "preview_request": payload }),
        });
    }

    let result = call_conversation_service("CreateConversation", &payload)?;
    Ok(AgyMutationOutput {
        service: "agy".to_owned(),
        method: "CreateConversation".to_owned(),
        dry_run: false,
        applied: true,
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct AgyUpdateConversationInput {
    /// Target Antigravity conversation ID.
    conversation_id: String,
    /// Optional updated title.
    #[serde(default)]
    title: Option<String>,
    /// Optional archive flag.
    #[serde(default)]
    archived: Option<bool>,
    /// Optional pinned flag.
    #[serde(default)]
    pinned: Option<bool>,
    /// Optional starred flag.
    #[serde(default)]
    starred: Option<bool>,
    /// Optional tags replacement list.
    #[serde(default)]
    tags: Option<Vec<String>>,
}

#[wasmcp_tool(
    description = "Update annotations (title, archived, pinned, starred, tags) on an Antigravity conversation",
    access = "mutating",
    idempotent = true,
    open_world = true,
    supports_dry_run = true
)]
fn agy_update_conversation(
    ctx: &SdkInvocationContext,
    input: AgyUpdateConversationInput,
) -> Result<AgyMutationOutput, SdkToolError> {
    let conversation_id = validate_id(&input.conversation_id, "conversation_id")?;
    let mut annotations = serde_json::Map::new();
    if let Some(title) = input.title {
        annotations.insert("title".to_owned(), json!(title));
    }
    if let Some(archived) = input.archived {
        annotations.insert("archived".to_owned(), json!(archived));
    }
    if let Some(pinned) = input.pinned {
        annotations.insert("pinned".to_owned(), json!(pinned));
    }
    if let Some(starred) = input.starred {
        annotations.insert("starred".to_owned(), json!(starred));
    }
    if let Some(tags) = input.tags {
        annotations.insert("tags".to_owned(), json!(tags));
    }
    let payload = json!({
        "conversationId": conversation_id,
        "annotations": Value::Object(annotations),
    });

    if ctx.dry_run {
        return Ok(AgyMutationOutput {
            service: "agy".to_owned(),
            method: "UpdateConversation".to_owned(),
            dry_run: true,
            applied: false,
            result: json!({ "preview_request": payload }),
        });
    }

    let result = call_conversation_service("UpdateConversation", &payload)?;
    Ok(AgyMutationOutput {
        service: "agy".to_owned(),
        method: "UpdateConversation".to_owned(),
        dry_run: false,
        applied: true,
        result,
    })
}

#[derive(Deserialize, JsonSchema)]
struct AgyDeleteConversationInput {
    /// Target Antigravity conversation ID to permanently delete.
    conversation_id: String,
}

#[wasmcp_tool(
    description = "Permanently delete an Antigravity conversation (destructive; requires HITL approval)",
    access = "destructive",
    idempotent = false,
    open_world = true,
    supports_dry_run = false,
    requires_approval = true
)]
fn agy_delete_conversation(
    input: AgyDeleteConversationInput,
) -> Result<AgyMutationOutput, SdkToolError> {
    let conversation_id = validate_id(&input.conversation_id, "conversation_id")?;
    let result = call_conversation_service(
        "DeleteConversation",
        &json!({ "conversationId": conversation_id }),
    )?;
    Ok(AgyMutationOutput {
        service: "agy".to_owned(),
        method: "DeleteConversation".to_owned(),
        dry_run: false,
        applied: true,
        result,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(agy_list_conversations_registration())
        .register(agy_get_conversation_registration())
        .register(agy_create_conversation_registration())
        .register(agy_update_conversation_registration())
        .register(agy_delete_conversation_registration())
}

struct AgyConnectComponent;

impl Guest for AgyConnectComponent {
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
            "agy_list_conversations" => {
                ToolRegistry::new().register(agy_list_conversations_registration())
            }
            "agy_get_conversation" => {
                ToolRegistry::new().register(agy_get_conversation_registration())
            }
            "agy_create_conversation" => {
                ToolRegistry::new().register(agy_create_conversation_registration())
            }
            "agy_update_conversation" => {
                ToolRegistry::new().register(agy_update_conversation_registration())
            }
            "agy_delete_conversation" => {
                ToolRegistry::new().register(agy_delete_conversation_registration())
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

export!(AgyConnectComponent);
