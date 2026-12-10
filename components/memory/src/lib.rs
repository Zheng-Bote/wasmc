use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, wasmcp_tool,
};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-tool",
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::tool::types::AccessLevel;

const SESSIONS_DIR: &str = "/state/sessions";
const DEFAULT_SESSION_ID: &str = "default";

fn validate_session_id(raw: &str) -> Result<String, SdkToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SdkToolError::permanent(
            "INVALID_SESSION_ID",
            "session_id must be between 1 and 128 characters",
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

fn resolve_session_id(
    explicit: Option<&str>,
    ctx: &SdkInvocationContext,
) -> Result<String, SdkToolError> {
    if let Some(id) = explicit {
        return validate_session_id(id);
    }
    if let Some(id) = ctx.session_id.as_deref() {
        return validate_session_id(id);
    }
    Ok(DEFAULT_SESSION_ID.to_owned())
}

fn session_file_path(session_id: &str) -> PathBuf {
    PathBuf::from(SESSIONS_DIR).join(format!("{session_id}.json"))
}

fn read_session_map(session_id: &str) -> Result<Option<BTreeMap<String, String>>, SdkToolError> {
    let path = session_file_path(session_id);
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|e| {
        SdkToolError::permanent(
            "STATE_READ_FAILED",
            format!("failed to read session `{session_id}`: {e}"),
        )
    })?;
    let map: BTreeMap<String, String> = serde_json::from_str(&raw).map_err(|e| {
        SdkToolError::permanent(
            "STATE_CORRUPT",
            format!("failed to parse session `{session_id}` JSON: {e}"),
        )
    })?;
    Ok(Some(map))
}

fn write_session_map(session_id: &str, map: &BTreeMap<String, String>) -> Result<(), SdkToolError> {
    fs::create_dir_all(SESSIONS_DIR).map_err(|e| {
        SdkToolError::permanent(
            "STATE_WRITE_FAILED",
            format!("failed to create sessions directory: {e}"),
        )
    })?;
    let serialized = serde_json::to_string(map).map_err(|e| {
        SdkToolError::permanent("SERIALIZATION_FAILED", format!("failed to serialize: {e}"))
    })?;
    fs::write(session_file_path(session_id), serialized.as_bytes()).map_err(|e| {
        SdkToolError::permanent(
            "STATE_WRITE_FAILED",
            format!("failed to write session `{session_id}`: {e}"),
        )
    })
}

#[derive(Deserialize, JsonSchema)]
struct EmptyInput {}

#[derive(Serialize, JsonSchema)]
struct GetSessionIdOutput {
    session_id: Option<String>,
}

#[wasmcp_tool(
    description = "Return the active invocation session identifier",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn get_session_id(
    ctx: &SdkInvocationContext,
    _input: EmptyInput,
) -> Result<GetSessionIdOutput, SdkToolError> {
    Ok(GetSessionIdOutput {
        session_id: ctx.session_id.clone(),
    })
}

#[derive(Serialize, JsonSchema)]
struct ListSessionsOutput {
    sessions: Vec<String>,
}

#[wasmcp_tool(
    description = "List all persisted memory session identifiers",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn list_sessions(_input: EmptyInput) -> Result<ListSessionsOutput, SdkToolError> {
    let dir = PathBuf::from(SESSIONS_DIR);
    if !dir.exists() {
        return Ok(ListSessionsOutput {
            sessions: Vec::new(),
        });
    }
    let read_dir = fs::read_dir(&dir).map_err(|e| {
        SdkToolError::permanent(
            "STATE_READ_FAILED",
            format!("failed to list sessions directory: {e}"),
        )
    })?;
    let mut sessions = Vec::new();
    for item in read_dir {
        let entry = item.map_err(|e| {
            SdkToolError::permanent("STATE_READ_FAILED", format!("session entry error: {e}"))
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".json") {
            sessions.push(stem.to_owned());
        }
    }
    sessions.sort();
    Ok(ListSessionsOutput { sessions })
}

#[derive(Deserialize, JsonSchema)]
struct LoadSessionInput {
    /// Target session identifier to load.
    session_id: String,
}

#[derive(Serialize, JsonSchema)]
struct LoadSessionOutput {
    session_id: String,
    found: bool,
    entries: BTreeMap<String, String>,
}

#[wasmcp_tool(
    description = "Load all persisted key-value memory entries for a session",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn load_session(input: LoadSessionInput) -> Result<LoadSessionOutput, SdkToolError> {
    let session_id = validate_session_id(&input.session_id)?;
    match read_session_map(&session_id)? {
        Some(entries) => Ok(LoadSessionOutput {
            session_id,
            found: true,
            entries,
        }),
        None => Ok(LoadSessionOutput {
            session_id,
            found: false,
            entries: BTreeMap::new(),
        }),
    }
}

#[derive(Deserialize, JsonSchema)]
struct SaveMemoryInput {
    /// Memory key within the target session.
    key: String,
    /// UTF-8 memory value to store.
    value: String,
    /// Optional target session ID (defaults to active invocation session_id).
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct SaveMemoryOutput {
    session_id: String,
    key: String,
    dry_run: bool,
    saved: bool,
}

#[wasmcp_tool(
    description = "Persist a key-value memory entry into component-scoped durable state",
    access = "mutating",
    idempotent = true,
    open_world = false,
    supports_dry_run = true
)]
fn save_memory(
    ctx: &SdkInvocationContext,
    input: SaveMemoryInput,
) -> Result<SaveMemoryOutput, SdkToolError> {
    if input.key.trim().is_empty() || input.key.len() > 256 {
        return Err(SdkToolError::permanent(
            "INVALID_KEY",
            "memory key must be between 1 and 256 characters",
        ));
    }
    let session_id = resolve_session_id(input.session_id.as_deref(), ctx)?;
    if ctx.dry_run {
        return Ok(SaveMemoryOutput {
            session_id,
            key: input.key,
            dry_run: true,
            saved: false,
        });
    }
    let mut entries = read_session_map(&session_id)?.unwrap_or_default();
    entries.insert(input.key.clone(), input.value);
    write_session_map(&session_id, &entries)?;
    Ok(SaveMemoryOutput {
        session_id,
        key: input.key,
        dry_run: false,
        saved: true,
    })
}

#[derive(Deserialize, JsonSchema)]
struct RetrieveMemoryInput {
    /// Memory key to retrieve.
    key: String,
    /// Optional target session ID (defaults to active invocation session_id).
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct RetrieveMemoryOutput {
    session_id: String,
    key: String,
    found: bool,
    value: Option<String>,
}

#[wasmcp_tool(
    description = "Retrieve a previously persisted memory entry by key",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn retrieve_memory(
    ctx: &SdkInvocationContext,
    input: RetrieveMemoryInput,
) -> Result<RetrieveMemoryOutput, SdkToolError> {
    let session_id = resolve_session_id(input.session_id.as_deref(), ctx)?;
    let value = read_session_map(&session_id)?.and_then(|mut map| map.remove(&input.key));
    Ok(RetrieveMemoryOutput {
        session_id,
        key: input.key,
        found: value.is_some(),
        value,
    })
}

#[derive(Deserialize, JsonSchema)]
struct DeleteSessionInput {
    /// Target session identifier to permanently delete (must not be the active session).
    session_id: String,
}

#[derive(Serialize, JsonSchema)]
struct DeleteSessionOutput {
    session_id: String,
    deleted: bool,
}

#[wasmcp_tool(
    description = "Delete a persisted memory session (forbids deleting the currently active session)",
    access = "destructive",
    idempotent = false,
    open_world = false,
    supports_dry_run = false,
    requires_approval = true
)]
fn delete_session(
    ctx: &SdkInvocationContext,
    input: DeleteSessionInput,
) -> Result<DeleteSessionOutput, SdkToolError> {
    let session_id = validate_session_id(&input.session_id)?;
    if ctx.session_id.as_deref() == Some(session_id.as_str()) {
        return Err(SdkToolError::permanent(
            "ACTIVE_SESSION_GUARD",
            format!("refusing to delete the currently active session `{session_id}`"),
        ));
    }

    let path = session_file_path(&session_id);
    if !path.exists() {
        return Ok(DeleteSessionOutput {
            session_id,
            deleted: false,
        });
    }
    fs::remove_file(&path).map_err(|e| {
        SdkToolError::permanent(
            "STATE_DELETE_FAILED",
            format!("failed to delete session `{session_id}`: {e}"),
        )
    })?;
    Ok(DeleteSessionOutput {
        session_id,
        deleted: true,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(get_session_id_registration())
        .register(list_sessions_registration())
        .register(load_session_registration())
        .register(save_memory_registration())
        .register(retrieve_memory_registration())
        .register(delete_session_registration())
}

struct MemoryComponent;

impl Guest for MemoryComponent {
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
            "get_session_id" => ToolRegistry::new().register(get_session_id_registration()),
            "list_sessions" => ToolRegistry::new().register(list_sessions_registration()),
            "load_session" => ToolRegistry::new().register(load_session_registration()),
            "save_memory" => ToolRegistry::new().register(save_memory_registration()),
            "retrieve_memory" => ToolRegistry::new().register(retrieve_memory_registration()),
            "delete_session" => ToolRegistry::new().register(delete_session_registration()),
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

export!(MemoryComponent);
