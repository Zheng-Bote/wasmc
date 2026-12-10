use std::fs;
use std::path::{Component, Path, PathBuf};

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

const WORKSPACE_ROOT: &str = "/workspace";

fn resolve_workspace_path(raw: &str) -> Result<PathBuf, SdkToolError> {
    let trimmed = raw.trim();
    let rel = if trimmed.is_empty() || trimmed == "." || trimmed == "/" || trimmed == WORKSPACE_ROOT
    {
        ""
    } else if let Some(stripped) = trimmed.strip_prefix("/workspace/") {
        stripped
    } else if trimmed.starts_with('/') {
        return Err(SdkToolError::permanent(
            "PATH_OUTSIDE_WORKSPACE",
            format!("path `{trimmed}` must be relative or under `/workspace`"),
        ));
    } else {
        trimmed
    };

    let mut resolved = PathBuf::from(WORKSPACE_ROOT);
    for comp in Path::new(rel).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SdkToolError::permanent(
                    "PATH_TRAVERSAL",
                    format!("path `{trimmed}` must not contain traversal segments"),
                ));
            }
        }
    }
    Ok(resolved)
}

#[derive(Deserialize, JsonSchema)]
struct ReadFileInput {
    /// Relative path inside workspace (or `/workspace/...`).
    path: String,
}

#[derive(Serialize, JsonSchema)]
struct ReadFileOutput {
    path: String,
    content: String,
    bytes: usize,
}

#[wasmcp_tool(
    description = "Read a UTF-8 file inside the scoped workspace",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn read_file(input: ReadFileInput) -> Result<ReadFileOutput, SdkToolError> {
    let full_path = resolve_workspace_path(&input.path)?;
    let content = fs::read_to_string(&full_path).map_err(|e| {
        SdkToolError::permanent(
            "READ_FAILED",
            format!("failed to read `{}`: {e}", input.path),
        )
    })?;
    let bytes = content.len();
    Ok(ReadFileOutput {
        path: input.path,
        content,
        bytes,
    })
}

#[derive(Deserialize, JsonSchema)]
struct ListDirectoryInput {
    /// Optional relative directory path inside workspace (defaults to workspace root).
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct DirectoryEntry {
    name: String,
    kind: String,
    bytes: u64,
}

#[derive(Serialize, JsonSchema)]
struct ListDirectoryOutput {
    path: String,
    entries: Vec<DirectoryEntry>,
}

#[wasmcp_tool(
    description = "List entries in a workspace directory",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn list_directory(input: ListDirectoryInput) -> Result<ListDirectoryOutput, SdkToolError> {
    let display_path = input.path.unwrap_or_else(|| ".".to_owned());
    let full_path = resolve_workspace_path(&display_path)?;
    let read_dir = fs::read_dir(&full_path).map_err(|e| {
        SdkToolError::permanent(
            "LIST_FAILED",
            format!("failed to list `{display_path}`: {e}"),
        )
    })?;

    let mut entries = Vec::new();
    for item in read_dir {
        let entry = item.map_err(|e| {
            SdkToolError::permanent("LIST_FAILED", format!("directory entry error: {e}"))
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().ok();
        let (kind, bytes) = match meta {
            Some(m) if m.is_dir() => ("dir".to_owned(), 0),
            Some(m) => ("file".to_owned(), m.len()),
            None => ("unknown".to_owned(), 0),
        };
        entries.push(DirectoryEntry { name, kind, bytes });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(ListDirectoryOutput {
        path: display_path,
        entries,
    })
}

#[derive(Deserialize, JsonSchema)]
struct WriteFileInput {
    /// Relative destination file path inside workspace.
    path: String,
    /// UTF-8 file contents to write.
    content: String,
}

#[derive(Serialize, JsonSchema)]
struct WriteFileOutput {
    path: String,
    bytes: usize,
    dry_run: bool,
    written: bool,
    existed: bool,
}

#[wasmcp_tool(
    description = "Write a UTF-8 file inside the scoped workspace (supports dry-run preview)",
    access = "mutating",
    idempotent = true,
    open_world = false,
    supports_dry_run = true
)]
fn write_file(
    ctx: &SdkInvocationContext,
    input: WriteFileInput,
) -> Result<WriteFileOutput, SdkToolError> {
    let full_path = resolve_workspace_path(&input.path)?;
    let existed = full_path.exists();
    let bytes = input.content.len();

    if ctx.dry_run {
        return Ok(WriteFileOutput {
            path: input.path,
            bytes,
            dry_run: true,
            written: false,
            existed,
        });
    }

    if let Some(parent) = full_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            SdkToolError::permanent(
                "WRITE_FAILED",
                format!("failed to create parent directory: {e}"),
            )
        })?;
    }

    fs::write(&full_path, input.content.as_bytes()).map_err(|e| {
        SdkToolError::permanent(
            "WRITE_FAILED",
            format!("failed to write `{}`: {e}", input.path),
        )
    })?;

    Ok(WriteFileOutput {
        path: input.path,
        bytes,
        dry_run: false,
        written: true,
        existed,
    })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(read_file_registration())
        .register(list_directory_registration())
        .register(write_file_registration())
}

struct FilesystemComponent;

impl Guest for FilesystemComponent {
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

export!(FilesystemComponent);
