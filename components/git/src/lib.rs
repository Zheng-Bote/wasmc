use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use flate2::read::ZlibDecoder;
use gix_object::{CommitRef, Kind, TreeRef};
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

fn resolve_repo_root(raw: Option<&str>) -> Result<PathBuf, SdkToolError> {
    let trimmed = raw.unwrap_or(".").trim();
    let rel = if trimmed.is_empty() || trimmed == "." || trimmed == "/" || trimmed == WORKSPACE_ROOT
    {
        ""
    } else if let Some(stripped) = trimmed.strip_prefix("/workspace/") {
        stripped
    } else if trimmed.starts_with('/') {
        return Err(SdkToolError::permanent(
            "PATH_OUTSIDE_WORKSPACE",
            format!("path `{trimmed}` must be inside `/workspace`"),
        ));
    } else {
        trimmed
    };

    let mut root = PathBuf::from(WORKSPACE_ROOT);
    for comp in Path::new(rel).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => root.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SdkToolError::permanent(
                    "PATH_TRAVERSAL",
                    format!("path `{trimmed}` must not contain traversal segments"),
                ));
            }
        }
    }
    if !root.join(".git").exists() {
        return Err(SdkToolError::permanent(
            "NOT_A_GIT_REPO",
            format!("no `.git` directory found at `{}`", root.display()),
        ));
    }
    Ok(root)
}

fn read_head(git_dir: &Path) -> Result<(String, Option<String>), SdkToolError> {
    let head_raw = fs::read_to_string(git_dir.join("HEAD"))
        .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("failed to read HEAD: {e}")))?;
    let trimmed = head_raw.trim();
    if let Some(ref_name) = trimmed.strip_prefix("ref:") {
        let ref_name = ref_name.trim();
        let branch = ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(ref_name)
            .to_owned();
        let oid = resolve_ref(git_dir, ref_name)?;
        Ok((branch, oid))
    } else {
        Ok(("HEAD".to_owned(), Some(trimmed.to_owned())))
    }
}

fn resolve_ref(git_dir: &Path, ref_name: &str) -> Result<Option<String>, SdkToolError> {
    let loose = git_dir.join(ref_name);
    if loose.exists() {
        let raw = fs::read_to_string(&loose).map_err(|e| {
            SdkToolError::permanent("GIT_ERROR", format!("failed to read ref: {e}"))
        })?;
        let oid = raw.trim();
        if !oid.is_empty() {
            return Ok(Some(oid.to_owned()));
        }
    }
    let packed = git_dir.join("packed-refs");
    if packed.exists() {
        let raw = fs::read_to_string(&packed).map_err(|e| {
            SdkToolError::permanent("GIT_ERROR", format!("failed to read packed-refs: {e}"))
        })?;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((oid, name)) = line.split_once(' ')
                && name.trim() == ref_name
            {
                return Ok(Some(oid.trim().to_owned()));
            }
        }
    }
    Ok(None)
}

fn read_loose_object(git_dir: &Path, oid_hex: &str) -> Result<(Kind, Vec<u8>), SdkToolError> {
    if oid_hex.len() < 4 {
        return Err(SdkToolError::permanent(
            "GIT_ERROR",
            format!("invalid object id `{oid_hex}`"),
        ));
    }
    let path = git_dir
        .join("objects")
        .join(&oid_hex[..2])
        .join(&oid_hex[2..]);
    let compressed = fs::read(&path).map_err(|e| {
        SdkToolError::permanent(
            "GIT_OBJECT_NOT_FOUND",
            format!("failed to read git object `{oid_hex}`: {e}"),
        )
    })?;

    let mut decoder = ZlibDecoder::new(compressed.as_slice());
    let mut decompressed = Vec::new();
    decoder.read_to_end(&mut decompressed).map_err(|e| {
        SdkToolError::permanent(
            "GIT_DECOMPRESS_ERROR",
            format!("failed to decompress git object `{oid_hex}`: {e}"),
        )
    })?;

    let nul = decompressed
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| SdkToolError::permanent("GIT_ERROR", "corrupt git object header"))?;
    let header = std::str::from_utf8(&decompressed[..nul])
        .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("invalid object header: {e}")))?;
    let kind_str = header.split_once(' ').map_or(header, |(k, _)| k);
    let kind = Kind::from_bytes(kind_str.as_bytes()).map_err(|e| {
        SdkToolError::permanent("GIT_ERROR", format!("unknown git object kind: {e}"))
    })?;
    Ok((kind, decompressed[nul + 1..].to_vec()))
}

fn collect_tree_blobs(
    git_dir: &Path,
    tree_oid: &str,
    prefix: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SdkToolError> {
    let (kind, body) = read_loose_object(git_dir, tree_oid)?;
    if kind != Kind::Tree {
        return Err(SdkToolError::permanent(
            "GIT_ERROR",
            format!("expected tree object `{tree_oid}`"),
        ));
    }
    let tree = TreeRef::from_bytes(&body, gix_hash::Kind::Sha1)
        .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("invalid tree object: {e}")))?;
    for entry in tree.entries {
        let name = String::from_utf8_lossy(entry.filename).into_owned();
        let rel_path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let oid_hex = entry.oid.to_hex().to_string();
        if entry.mode.is_tree() {
            collect_tree_blobs(git_dir, &oid_hex, &rel_path, out)?;
        } else if entry.mode.is_blob() {
            let (blob_kind, blob_bytes) = read_loose_object(git_dir, &oid_hex)?;
            if blob_kind == Kind::Blob {
                out.insert(rel_path, blob_bytes);
            }
        }
    }
    Ok(())
}

fn collect_worktree_files(
    repo_root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), SdkToolError> {
    let entries = fs::read_dir(dir)
        .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("read_dir failed: {e}")))?;
    for item in entries {
        let entry = item
            .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("dir entry error: {e}")))?;
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let meta = entry
            .metadata()
            .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("metadata error: {e}")))?;
        if meta.is_dir() {
            collect_worktree_files(repo_root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(repo_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path).map_err(|e| {
                SdkToolError::permanent("GIT_ERROR", format!("failed to read `{rel}`: {e}"))
            })?;
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

fn load_head_blobs(
    git_dir: &Path,
    head_oid: Option<&str>,
) -> Result<BTreeMap<String, Vec<u8>>, SdkToolError> {
    let mut head_blobs = BTreeMap::new();
    let Some(oid) = head_oid else {
        return Ok(head_blobs);
    };
    let (kind, body) = read_loose_object(git_dir, oid)?;
    if kind != Kind::Commit {
        return Err(SdkToolError::permanent(
            "GIT_ERROR",
            format!("HEAD `{oid}` is not a commit"),
        ));
    }
    let commit = CommitRef::from_bytes(&body, gix_hash::Kind::Sha1)
        .map_err(|e| SdkToolError::permanent("GIT_ERROR", format!("invalid commit object: {e}")))?;
    let tree_oid = String::from_utf8_lossy(commit.tree).into_owned();
    collect_tree_blobs(git_dir, &tree_oid, "", &mut head_blobs)?;
    Ok(head_blobs)
}

#[derive(Deserialize, JsonSchema)]
struct GitStatusInput {
    /// Optional repository path relative to workspace (defaults to workspace root).
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct ChangedFile {
    path: String,
    status: String,
}

#[derive(Serialize, JsonSchema)]
struct GitStatusOutput {
    branch: String,
    head: Option<String>,
    dirty: bool,
    changed_files: Vec<ChangedFile>,
}

#[wasmcp_tool(
    description = "Get read-only Git repository status (branch, head, changed/untracked files)",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn git_status(input: GitStatusInput) -> Result<GitStatusOutput, SdkToolError> {
    let repo_root = resolve_repo_root(input.path.as_deref())?;
    let git_dir = repo_root.join(".git");
    let (branch, head) = read_head(&git_dir)?;

    let head_blobs = load_head_blobs(&git_dir, head.as_deref())?;
    let mut worktree = BTreeMap::new();
    collect_worktree_files(&repo_root, &repo_root, &mut worktree)?;

    let mut changed_files = Vec::new();
    for (path, wt_bytes) in &worktree {
        match head_blobs.get(path) {
            None => changed_files.push(ChangedFile {
                path: path.clone(),
                status: "untracked".to_owned(),
            }),
            Some(head_bytes) if head_bytes != wt_bytes => changed_files.push(ChangedFile {
                path: path.clone(),
                status: "modified".to_owned(),
            }),
            Some(_) => {}
        }
    }
    for path in head_blobs.keys() {
        if !worktree.contains_key(path) {
            changed_files.push(ChangedFile {
                path: path.clone(),
                status: "deleted".to_owned(),
            });
        }
    }
    changed_files.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(GitStatusOutput {
        branch,
        head,
        dirty: !changed_files.is_empty(),
        changed_files,
    })
}

fn default_log_limit() -> u32 {
    10
}

#[derive(Deserialize, JsonSchema)]
struct GitLogInput {
    /// Optional repository path relative to workspace.
    #[serde(default)]
    path: Option<String>,
    /// Maximum number of commits to return (defaults to 10).
    #[serde(default = "default_log_limit")]
    limit: u32,
}

#[derive(Serialize, JsonSchema)]
struct CommitEntry {
    oid: String,
    summary: String,
    author: String,
    timestamp: String,
}

#[derive(Serialize, JsonSchema)]
struct GitLogOutput {
    commits: Vec<CommitEntry>,
}

#[wasmcp_tool(
    description = "Inspect recent Git commits walking first-parent history from HEAD",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn git_log(input: GitLogInput) -> Result<GitLogOutput, SdkToolError> {
    let repo_root = resolve_repo_root(input.path.as_deref())?;
    let git_dir = repo_root.join(".git");
    let (_branch, mut cursor) = read_head(&git_dir)?;

    let max = input.limit.clamp(1, 100) as usize;
    let mut commits = Vec::new();

    while let Some(oid) = cursor {
        if commits.len() >= max {
            break;
        }
        let (kind, body) = read_loose_object(&git_dir, &oid)?;
        if kind != Kind::Commit {
            break;
        }
        let commit = CommitRef::from_bytes(&body, gix_hash::Kind::Sha1).map_err(|e| {
            SdkToolError::permanent("GIT_ERROR", format!("invalid commit `{oid}`: {e}"))
        })?;
        let summary = String::from_utf8_lossy(commit.message)
            .lines()
            .next()
            .unwrap_or("")
            .to_owned();
        let author_sig = commit.author().map_err(|e| {
            SdkToolError::permanent("GIT_ERROR", format!("invalid commit author: {e}"))
        })?;
        let author = format!(
            "{} <{}>",
            String::from_utf8_lossy(author_sig.name),
            String::from_utf8_lossy(author_sig.email)
        );
        let timestamp = author_sig.time.to_owned();

        let next_parent = commit
            .parents
            .first()
            .map(|p| String::from_utf8_lossy(p).into_owned());

        commits.push(CommitEntry {
            oid,
            summary,
            author,
            timestamp,
        });
        cursor = next_parent;
    }

    Ok(GitLogOutput { commits })
}

#[derive(Deserialize, JsonSchema)]
struct GitDiffInput {
    /// Optional repository path relative to workspace.
    #[serde(default)]
    path: Option<String>,
    /// Optional file path filter inside the repository.
    #[serde(default)]
    file: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct FileDiff {
    path: String,
    status: String,
    diff: String,
}

#[derive(Serialize, JsonSchema)]
struct GitDiffOutput {
    files: Vec<FileDiff>,
}

#[wasmcp_tool(
    description = "Compute read-only line diff of working tree changes against HEAD",
    access = "read_only",
    idempotent = true,
    open_world = false
)]
fn git_diff(input: GitDiffInput) -> Result<GitDiffOutput, SdkToolError> {
    let repo_root = resolve_repo_root(input.path.as_deref())?;
    let git_dir = repo_root.join(".git");
    let (_branch, head) = read_head(&git_dir)?;

    let head_blobs = load_head_blobs(&git_dir, head.as_deref())?;
    let mut worktree = BTreeMap::new();
    collect_worktree_files(&repo_root, &repo_root, &mut worktree)?;

    let mut files = Vec::new();
    let mut all_paths: BTreeMap<&str, ()> = BTreeMap::new();
    for k in head_blobs.keys() {
        all_paths.insert(k.as_str(), ());
    }
    for k in worktree.keys() {
        all_paths.insert(k.as_str(), ());
    }

    for path in all_paths.keys() {
        if let Some(filter) = input.file.as_deref()
            && *path != filter
        {
            continue;
        }
        let old = head_blobs.get(*path);
        let new = worktree.get(*path);
        match (old, new) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let diff = render_simple_unified_diff(
                    path,
                    &String::from_utf8_lossy(a),
                    &String::from_utf8_lossy(b),
                );
                files.push(FileDiff {
                    path: (*path).to_owned(),
                    status: "modified".to_owned(),
                    diff,
                });
            }
            (None, Some(b)) => {
                let diff = render_simple_unified_diff(path, "", &String::from_utf8_lossy(b));
                files.push(FileDiff {
                    path: (*path).to_owned(),
                    status: "added".to_owned(),
                    diff,
                });
            }
            (Some(a), None) => {
                let diff = render_simple_unified_diff(path, &String::from_utf8_lossy(a), "");
                files.push(FileDiff {
                    path: (*path).to_owned(),
                    status: "deleted".to_owned(),
                    diff,
                });
            }
            (None, None) => {}
        }
    }

    Ok(GitDiffOutput { files })
}

fn render_simple_unified_diff(path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    let mut i = 0;
    let mut j = 0;
    while i < old_lines.len() || j < new_lines.len() {
        match (old_lines.get(i), new_lines.get(j)) {
            (Some(a), Some(b)) if a == b => {
                out.push(' ');
                out.push_str(a);
                out.push('\n');
                i += 1;
                j += 1;
            }
            (Some(a), Some(b)) => {
                out.push('-');
                out.push_str(a);
                out.push('\n');
                out.push('+');
                out.push_str(b);
                out.push('\n');
                i += 1;
                j += 1;
            }
            (Some(a), None) => {
                out.push('-');
                out.push_str(a);
                out.push('\n');
                i += 1;
            }
            (None, Some(b)) => {
                out.push('+');
                out.push_str(b);
                out.push('\n');
                j += 1;
            }
            (None, None) => break,
        }
    }
    out
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(git_status_registration())
        .register(git_log_registration())
        .register(git_diff_registration())
}

struct GitComponent;

impl Guest for GitComponent {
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

export!(GitComponent);
