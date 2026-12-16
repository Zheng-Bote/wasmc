mod changes;
mod error;
mod index;
mod odb;

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use changes::{Change, Status};
use error::{corrupt, io, unsupported};
use gix_hash::ObjectId;
use gix_ignore::glob::pattern::Case;
use gix_object::{CommitRef, Kind};
use odb::{MAX_OBJECT_BYTES, Odb};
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
const MAX_PATH_BYTES: usize = 4096;
const MAX_REFS_BYTES: u64 = 16 * 1024 * 1024;
/// Limit for each compared file and for the text of all diffs together.
const MAX_DIFF_BYTES: u64 = 1024 * 1024;

/// Bounds the memory for all file lists of one call together.
struct Budget {
    names: usize,
    bytes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            names: 150_000,
            bytes: 12 * 1024 * 1024,
        }
    }
}

impl Budget {
    fn take(&mut self, path_len: usize) -> Result<(), SdkToolError> {
        let left = (self.names.checked_sub(1)).zip(self.bytes.checked_sub(path_len));
        match left {
            Some((names, bytes)) if path_len <= MAX_PATH_BYTES => {
                *self = Self { names, bytes };
                Ok(())
            }
            _ => Err(unsupported("so many or such long file names")),
        }
    }
}

/// Reads a file that must not be larger than `max` bytes.
fn read_limited(path: &Path, max: u64, what: &str) -> Result<Vec<u8>, SdkToolError> {
    let file = fs::File::open(path).map_err(|e| io(what, &e))?;
    let mut data = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(|e| io(what, &e))?;
    if data.len() as u64 > max {
        return Err(unsupported(format!("{what} larger than {max} bytes")));
    }
    Ok(data)
}

/// Like `read_limited` for text, with `None` for a missing file.
fn read_text(path: &Path, what: &str) -> Result<Option<String>, SdkToolError> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(None),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(io(what, &e)),
    }
    let data = read_limited(path, MAX_REFS_BYTES, what)?;
    String::from_utf8(data).map(Some).map_err(|_| corrupt(what))
}

/// Names from repository files must stay inside the repository.
fn check_relative(path: &str) -> Result<(), SdkToolError> {
    let plain = |part: &str| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git");
    if path.split('/').all(plain) && !path.contains('\0') {
        Ok(())
    } else {
        Err(corrupt("invalid file name"))
    }
}

fn parse_oid(text: &str, what: &str) -> Result<ObjectId, SdkToolError> {
    let text = text.trim();
    if text.len() == 64 {
        return Err(unsupported("SHA-256 repositories"));
    }
    ObjectId::from_hex(text.as_bytes()).map_err(|_| corrupt(what))
}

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
    match fs::metadata(root.join(".git")) {
        Ok(meta) if meta.is_dir() => Ok(root),
        Ok(_) => Err(unsupported(
            "linked worktrees and submodules (`.git` is a file)",
        )),
        Err(_) => Err(SdkToolError::permanent(
            "NOT_A_GIT_REPO",
            format!("no `.git` directory found at `{}`", root.display()),
        )),
    }
}

/// Refuses repository formats that would lead to wrong results. Returns how names are compared
/// with ignore rules.
fn read_config(git_dir: &Path) -> Result<Case, SdkToolError> {
    let mut case = Case::Sensitive;
    let config = read_text(&git_dir.join("config"), "config")?.unwrap_or_default();
    for line in config.lines() {
        let line = line.trim().to_ascii_lowercase();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match (key.trim(), value.trim().trim_matches('"')) {
            ("objectformat", "sha256") => return Err(unsupported("SHA-256 repositories")),
            ("refstorage", "reftable") => return Err(unsupported("reftable repositories")),
            ("ignorecase", "true") => case = Case::Fold,
            ("ignorecase", _) => case = Case::Sensitive,
            _ => {}
        }
    }
    Ok(case)
}

struct Repository {
    case: Case,
    root: PathBuf,
    git_dir: PathBuf,
    branch: String,
    head: Option<ObjectId>,
    odb: Odb,
}

impl Repository {
    fn open(path: Option<&str>) -> Result<Self, SdkToolError> {
        let root = resolve_repo_root(path)?;
        let git_dir = root.join(".git");
        let case = read_config(&git_dir)?;
        let (branch, head) = read_head(&git_dir)?;
        let odb = Odb::open(&git_dir)?;
        Ok(Self {
            case,
            root,
            git_dir,
            branch,
            head,
            odb,
        })
    }

    fn changes(&self, only: Option<&str>) -> Result<Vec<Change>, SdkToolError> {
        let tree = match &self.head {
            Some(oid) => {
                let body = self.commit(oid)?;
                let commit = parse_commit(oid, &body)?;
                Some(parse_oid(&commit.tree.to_string(), "commit")?)
            }
            None => None,
        };
        changes::find(&self.root, &self.odb, tree, only, self.case)
    }

    fn commit(&self, oid: &ObjectId) -> Result<Vec<u8>, SdkToolError> {
        match self.odb.read(oid, MAX_OBJECT_BYTES)? {
            (Kind::Commit, body) => Ok(body),
            _ => Err(corrupt(format!("`{oid}` is not a commit"))),
        }
    }
}

fn parse_commit<'a>(oid: &ObjectId, body: &'a [u8]) -> Result<CommitRef<'a>, SdkToolError> {
    CommitRef::from_bytes(body, gix_hash::Kind::Sha1)
        .map_err(|_| corrupt(format!("commit `{oid}`")))
}

fn read_head(git_dir: &Path) -> Result<(String, Option<ObjectId>), SdkToolError> {
    let head = read_text(&git_dir.join("HEAD"), "HEAD")?.ok_or_else(|| corrupt("no HEAD"))?;
    let Some(name) = head.trim().strip_prefix("ref:") else {
        return Ok(("HEAD".to_owned(), Some(parse_oid(&head, "HEAD")?)));
    };
    let name = name.trim();
    if !name.starts_with("refs/") {
        return Err(corrupt("HEAD"));
    }
    check_relative(name)?;
    let branch = name.strip_prefix("refs/heads/").unwrap_or(name).to_owned();
    Ok((branch, resolve_ref(git_dir, name)?))
}

fn resolve_ref(git_dir: &Path, name: &str) -> Result<Option<ObjectId>, SdkToolError> {
    if let Some(oid) = read_text(&git_dir.join(name), "branch")?
        && !oid.trim().is_empty()
    {
        return parse_oid(&oid, "branch").map(Some);
    }
    let packed = read_text(&git_dir.join("packed-refs"), "packed-refs")?.unwrap_or_default();
    for line in packed.lines() {
        if let Some((oid, found)) = line.split_once(' ')
            && found.trim() == name
        {
            return parse_oid(oid, "packed-refs").map(Some);
        }
    }
    Ok(None)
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
    let repo = Repository::open(input.path.as_deref())?;
    let changed_files: Vec<ChangedFile> = repo
        .changes(None)?
        .into_iter()
        .map(|change| ChangedFile {
            path: change.path,
            status: match change.status {
                Status::Added => "added",
                Status::Modified => "modified",
                Status::Deleted => "deleted",
                Status::Untracked => "untracked",
            }
            .to_owned(),
        })
        .collect();

    Ok(GitStatusOutput {
        branch: repo.branch,
        head: repo.head.map(|oid| oid.to_string()),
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
    let repo = Repository::open(input.path.as_deref())?;
    // The history of a shallow clone ends at the commits listed here.
    let shallow = read_text(&repo.git_dir.join("shallow"), "shallow")?.unwrap_or_default();

    let max = input.limit.clamp(1, 100) as usize;
    let mut commits = Vec::new();
    let mut cursor = repo.head;

    while let Some(oid) = cursor {
        if commits.len() >= max {
            break;
        }
        let body = repo.commit(&oid)?;
        let commit = parse_commit(&oid, &body)?;
        let oid = oid.to_string();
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

        let next_parent = match commit.parents.first() {
            Some(parent) if !shallow.lines().any(|line| line.trim() == oid) => {
                Some(parse_oid(&parent.to_string(), "commit")?)
            }
            _ => None,
        };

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
    let repo = Repository::open(input.path.as_deref())?;
    let mut files = Vec::new();
    let mut budget = MAX_DIFF_BYTES as usize;
    for change in repo.changes(input.file.as_deref())? {
        let (status, old, new) = match change.status {
            Status::Added | Status::Untracked => ("added", None, true),
            Status::Modified => ("modified", change.head, true),
            Status::Deleted => ("deleted", change.head, false),
        };
        let path = change.path;
        let diff = if path.ends_with('/') {
            "another repository".to_owned()
        } else if budget == 0 {
            "omitted: the diff is too large".to_owned()
        } else {
            let old = old.map_or(Ok(Some(String::new())), |oid| old_text(&repo.odb, &oid))?;
            let new = if new {
                new_text(&repo.root.join(&path), &path)?
            } else {
                Some(String::new())
            };
            match (old, new) {
                (Some(old), Some(new)) => render_simple_unified_diff(&path, &old, &new, budget),
                _ => "binary or too large".to_owned(),
            }
        };
        budget = budget.saturating_sub(diff.len());
        files.push(FileDiff {
            path,
            status: status.to_owned(),
            diff,
        });
    }
    Ok(GitDiffOutput { files })
}

/// Returns `None` for binary data, judged like Git by a NUL byte near the start.
fn as_text(data: &[u8]) -> Option<String> {
    let start = &data[..data.len().min(8000)];
    (!start.contains(&0)).then(|| String::from_utf8_lossy(data).into_owned())
}

fn old_text(odb: &Odb, oid: &ObjectId) -> Result<Option<String>, SdkToolError> {
    match odb.read(oid, MAX_DIFF_BYTES) {
        Ok((Kind::Blob, data)) => Ok(as_text(&data)),
        Ok(_) => Err(corrupt(format!("`{oid}` is not a file"))),
        Err(e) if e.code == "GIT_OBJECT_TOO_LARGE" => Ok(None),
        Err(e) => Err(e),
    }
}

fn new_text(full: &Path, path: &str) -> Result<Option<String>, SdkToolError> {
    let what = format!("`{path}`");
    let meta = fs::symlink_metadata(full).map_err(|e| io(&what, &e))?;
    if meta.file_type().is_symlink() {
        // The target is shown, never the file behind it.
        let target = fs::read_link(full).ok();
        return Ok(target.and_then(|t| t.to_str().map(str::to_owned)));
    }
    if meta.len() > MAX_DIFF_BYTES {
        return Ok(None);
    }
    Ok(as_text(&read_limited(full, MAX_DIFF_BYTES, &what)?))
}

/// Stops after about `max` bytes.
fn render_simple_unified_diff(path: &str, old: &str, new: &str, max: usize) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    let mut i = 0;
    let mut j = 0;
    while i < old_lines.len() || j < new_lines.len() {
        if out.len() > max {
            out.push_str("... truncated\n");
            break;
        }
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
