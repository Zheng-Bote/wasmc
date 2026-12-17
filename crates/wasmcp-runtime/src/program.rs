//! Programs that the operator has configured, run as a host capability (ADR 0014).
//!
//! The manifest fixes the argument list of every operation, the operator maps the program name
//! to a path, and a component passes only parameter values. The program itself runs outside the
//! WASM sandbox with the rights of the user.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::error::RuntimeError;

/// Upper limit of one `text` parameter. Linux allows 128 KiB for one whole argument.
pub const MAX_TEXT_PARAM_BYTES: usize = 120_000;
/// Upper limit of a `choice` or `pattern` value.
const MAX_SHORT_PARAM_BYTES: usize = 1024;
#[cfg(unix)]
const MAX_STDOUT_BYTES: usize = 1024 * 1024;
#[cfg(unix)]
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Set for every started program. A host that finds it in its own environment starts none.
pub const DEPTH_ENV: &str = "WASMCP_PROGRAM_DEPTH";
/// No manifest may contain this flag, in whatever form (ADR 0014 decision 4).
const FORBIDDEN_FLAG: &str = "dangerously-skip-permissions";

/// One entry of `[[permissions.process.programs]]` in a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramPermission {
    pub name: String,
    pub operations: BTreeMap<String, ProgramOperation>,
}

/// A fixed argument list with placeholders `{param}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramOperation {
    pub args: Vec<String>,
    /// A `text` parameter that is passed through standard input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamSpec>,
}

/// What a parameter value may be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamSpec {
    /// One of a fixed list.
    Choice { values: Vec<String> },
    /// The whole value matches the expression.
    Pattern { regex: String },
    /// Free text, only as `--flag=<value>` or through standard input.
    Text { max_bytes: usize },
}

/// `[programs.<name>]` in the host `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramConfig {
    /// Absolute path of the executable.
    pub path: PathBuf,
    /// Component ids that may use the program.
    pub components: Vec<String>,
    /// Names of environment variables that the program inherits next to `PATH` and `HOME`.
    #[serde(default)]
    pub inherit_env: Vec<String>,
    #[serde(default = "default_max_parallel")]
    pub max_parallel: usize,
}

const fn default_max_parallel() -> usize {
    1
}

/// Why a program was not run or did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramError {
    Denied(String),
    InvalidParam(String),
    Busy(String),
    Failed(String),
}

impl ProgramError {
    /// Short name for telemetry.
    #[must_use]
    pub fn status(&self) -> &'static str {
        match self {
            Self::Denied(_) => "denied",
            Self::InvalidParam(_) => "invalid_param",
            Self::Busy(_) => "busy",
            Self::Failed(_) => "failed",
        }
    }
}

impl fmt::Display for ProgramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied(m) | Self::InvalidParam(m) | Self::Busy(m) | Self::Failed(m) => {
                f.write_str(m)
            }
        }
    }
}

/// Result of a finished program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

/// The argument list and standard input of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

fn is_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

fn is_program_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Splits an argument at its placeholders: `(text before, name, text after)`. Braces around
/// anything that is not a parameter name, such as JSON, are plain text.
fn placeholders(arg: &str) -> Vec<(&str, &str, &str)> {
    arg.match_indices('{')
        .filter_map(|(start, _)| {
            let rest = arg.get(start + 1..)?;
            let name = rest.get(..rest.find('}')?)?;
            let after = rest.get(name.len() + 1..)?;
            is_name(name).then_some((arg.get(..start)?, name, after))
        })
        .collect()
}

fn anchored(regex: &str) -> Result<Regex, regex::Error> {
    // On its own first, so that an unbalanced expression cannot close the group around it.
    Regex::new(regex)?;
    Regex::new(&format!(r"\A(?:{regex})\z"))
}

/// `--name=`, the only text that may stand before a `text` placeholder.
fn is_long_flag(before: &str) -> bool {
    before
        .strip_prefix("--")
        .and_then(|rest| rest.strip_suffix('='))
        .is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}

/// Checks the program declarations of a manifest.
///
/// # Errors
/// Returns [`RuntimeError::Manifest`] for the first problem.
pub fn validate_permissions(programs: &[ProgramPermission]) -> Result<(), RuntimeError> {
    let mut seen = BTreeSet::new();
    for program in programs {
        let bad = |message: String| {
            Err(RuntimeError::Manifest(format!(
                "permissions.process.programs `{}`: {message}",
                program.name
            )))
        };
        if !is_program_name(&program.name) {
            return bad("the name must match ^[a-z0-9][a-z0-9_-]*$".to_owned());
        }
        if !seen.insert(&program.name) {
            return bad("declared twice".to_owned());
        }
        if program.operations.is_empty() {
            return bad("declares no operation".to_owned());
        }
        for (name, operation) in &program.operations {
            if !is_name(name) {
                return bad(format!(
                    "operation name `{name}` must match ^[a-z][a-z0-9_]*$"
                ));
            }
            if let Err(message) = operation.validate() {
                return bad(format!("operation `{name}`: {message}"));
            }
        }
    }
    Ok(())
}

impl ProgramOperation {
    fn validate(&self) -> Result<(), String> {
        let forbidden = |text: &str| text.to_ascii_lowercase().contains(FORBIDDEN_FLAG);
        for (name, spec) in &self.params {
            if !is_name(name) {
                return Err(format!(
                    "parameter name `{name}` must match ^[a-z][a-z0-9_]*$"
                ));
            }
            match spec {
                ParamSpec::Choice { values } => {
                    if values.is_empty() {
                        return Err(format!("parameter `{name}` has no values"));
                    }
                    if values.iter().any(|v| forbidden(v)) {
                        return Err(format!("`--{FORBIDDEN_FLAG}` is never allowed"));
                    }
                    if values
                        .iter()
                        .any(|v| v.starts_with('-') || v.contains('\0') || v.is_empty())
                    {
                        return Err(format!(
                            "values of parameter `{name}` must not be empty, start with `-` or contain NUL"
                        ));
                    }
                }
                ParamSpec::Pattern { regex } => {
                    if anchored(regex).is_err() {
                        return Err(format!(
                            "parameter `{name}` has an invalid regular expression"
                        ));
                    }
                }
                ParamSpec::Text { max_bytes } => {
                    if !(1..=MAX_TEXT_PARAM_BYTES).contains(max_bytes) {
                        return Err(format!(
                            "max_bytes of parameter `{name}` must be between 1 and {MAX_TEXT_PARAM_BYTES}"
                        ));
                    }
                }
            }
        }

        let mut used = BTreeSet::new();
        for arg in &self.args {
            if forbidden(arg) {
                return Err(format!("`--{FORBIDDEN_FLAG}` is never allowed"));
            }
            if arg.contains('\0') {
                return Err("an argument contains NUL".to_owned());
            }
            let found = placeholders(arg);
            if found.len() > 1 {
                return Err(format!("argument `{arg}` has more than one placeholder"));
            }
            let Some((before, name, after)) = found.first() else {
                continue;
            };
            let Some(spec) = self.params.get(*name) else {
                return Err(format!(
                    "argument `{arg}` uses the undeclared parameter `{name}`"
                ));
            };
            let after_flag = before.starts_with('-') && before.contains('=');
            if matches!(spec, ParamSpec::Text { .. }) && !(is_long_flag(before) && after.is_empty())
            {
                return Err(format!(
                    "text parameter `{name}` is only allowed as `--flag={{{name}}}` or as stdin"
                ));
            }
            if before.starts_with('-') && !after_flag {
                return Err(format!(
                    "argument `{arg}` would let a value change the option name"
                ));
            }
            used.insert(*name);
        }
        if let Some(name) = &self.stdin {
            if !matches!(self.params.get(name), Some(ParamSpec::Text { .. })) {
                return Err(format!(
                    "stdin names `{name}`, which is not a declared text parameter"
                ));
            }
            if !used.insert(name) {
                return Err(format!(
                    "parameter `{name}` is used as stdin and as an argument"
                ));
            }
        }
        if let Some(unused) = self.params.keys().find(|k| !used.contains(k.as_str())) {
            return Err(format!("parameter `{unused}` is never used"));
        }
        Ok(())
    }

    /// Builds the argument list. Every value fills exactly one argument and never becomes an
    /// option of its own. Errors never repeat a value.
    ///
    /// # Errors
    /// Returns [`ProgramError::InvalidParam`] if the parameters do not fit the declaration.
    pub fn build(&self, params: &[(String, String)]) -> Result<Invocation, ProgramError> {
        let invalid = |message: String| Err(ProgramError::InvalidParam(message));
        let mut values = BTreeMap::new();
        for (name, value) in params {
            let Some(spec) = self.params.get(name) else {
                return invalid("unknown parameter".to_owned());
            };
            if value.contains('\0') {
                return invalid(format!("parameter `{name}` contains NUL"));
            }
            let fits = match spec {
                ParamSpec::Choice { values } => values.contains(value),
                ParamSpec::Pattern { regex } => {
                    value.len() <= MAX_SHORT_PARAM_BYTES
                        && anchored(regex).is_ok_and(|re| re.is_match(value))
                }
                ParamSpec::Text { max_bytes } => {
                    if value.len() > *max_bytes {
                        return invalid(format!(
                            "parameter `{name}` is longer than {max_bytes} bytes"
                        ));
                    }
                    true
                }
            };
            if !fits {
                return invalid(format!(
                    "parameter `{name}` has a value that is not allowed"
                ));
            }
            if values.insert(name.as_str(), value.as_str()).is_some() {
                return invalid(format!("parameter `{name}` is given twice"));
            }
        }
        if let Some(missing) = self
            .params
            .keys()
            .find(|k| !values.contains_key(k.as_str()))
        {
            return invalid(format!("parameter `{missing}` is missing"));
        }

        let mut args = Vec::with_capacity(self.args.len());
        for arg in &self.args {
            let found = placeholders(arg);
            let Some((before, name, after)) = found.first() else {
                args.push(arg.clone());
                continue;
            };
            let value = values.get(name).copied().unwrap_or_default();
            if before.is_empty() && (value.is_empty() || value.starts_with('-')) {
                return invalid(format!(
                    "parameter `{name}` must not be empty or start with `-`"
                ));
            }
            args.push(format!("{before}{value}{after}"));
        }
        let stdin = self
            .stdin
            .as_deref()
            .and_then(|name| values.get(name))
            .map(|v| (*v).to_owned());
        Ok(Invocation { args, stdin })
    }
}

impl ProgramConfig {
    /// Checks `[programs.<name>]` without touching the file system.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Manifest`] for the first problem.
    pub fn validate(&self, name: &str) -> Result<(), RuntimeError> {
        let problem = if !is_program_name(name) {
            "the name must match ^[a-z0-9][a-z0-9_-]*$".to_owned()
        } else if !self.path.is_absolute() {
            "`path` must be absolute".to_owned()
        } else if self.components.is_empty() {
            "`components` must name at least one component".to_owned()
        } else if !(1..=16).contains(&self.max_parallel) {
            "`max_parallel` must be between 1 and 16".to_owned()
        } else if let Some(bad) = self.inherit_env.iter().find(|n| {
            n.is_empty() || n.contains(['=', '\0']) || n.to_ascii_uppercase().starts_with("WASMCP_")
        }) {
            format!("`inherit_env` must not list `{bad}`")
        } else {
            return Ok(());
        };
        Err(RuntimeError::Manifest(format!(
            "invalid host config.toml: programs.{name}: {problem}"
        )))
    }

    /// Returns the resolved path if it is a file that can be executed.
    ///
    /// # Errors
    /// Returns a message that names the problem.
    pub fn check_executable(&self) -> Result<PathBuf, String> {
        let shown = self.path.display();
        let target = self
            .path
            .canonicalize()
            .map_err(|e| format!("`{shown}` cannot be resolved: {e}"))?;
        let meta = target
            .metadata()
            .map_err(|e| format!("`{shown}` cannot be read: {e}"))?;
        #[cfg(unix)]
        let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
        #[cfg(not(unix))]
        let executable = true;
        if !meta.is_file() || !executable {
            return Err(format!("`{shown}` is not an executable file"));
        }
        Ok(target)
    }
}

#[derive(Debug)]
struct Entry {
    config: ProgramConfig,
    slots: Arc<Semaphore>,
}

/// The programs of the host configuration, with their free slots. Lives as long as the engine.
#[derive(Debug, Default)]
pub struct ProgramHost {
    programs: BTreeMap<String, Entry>,
    /// This host was itself started by a program run.
    nested: bool,
}

impl ProgramHost {
    /// Validates the configured programs.
    ///
    /// # Errors
    /// Returns [`RuntimeError::Manifest`] for an invalid entry.
    pub fn new(programs: &BTreeMap<String, ProgramConfig>) -> Result<Self, RuntimeError> {
        let mut entries = BTreeMap::new();
        for (name, config) in programs {
            config.validate(name)?;
            entries.insert(
                name.clone(),
                Entry {
                    config: config.clone(),
                    slots: Arc::new(Semaphore::new(config.max_parallel)),
                },
            );
        }
        Ok(Self {
            programs: entries,
            nested: env::var_os(DEPTH_ENV).is_some(),
        })
    }

    /// Behaves as if this host had been started by a program run.
    #[must_use]
    pub fn nested(mut self) -> Self {
        self.nested = true;
        self
    }
}

/// What one tool call may run.
#[derive(Debug, Clone, Default)]
pub struct ProgramScope {
    pub host: Arc<ProgramHost>,
    /// The declarations of the component's manifest.
    pub declared: Vec<ProgramPermission>,
    pub component_id: String,
    pub workspace_dir: Option<PathBuf>,
    pub dry_run: bool,
}

impl ProgramScope {
    /// Whether the manifest declares this operation.
    #[must_use]
    pub fn declares(&self, program: &str, operation: &str) -> bool {
        self.declared
            .iter()
            .any(|p| p.name == program && p.operations.contains_key(operation))
    }

    /// Runs one operation. Dropping the returned future ends the program and its process group.
    ///
    /// # Errors
    /// Returns a [`ProgramError`] if the run is refused or the program does not finish normally.
    pub async fn run(
        &self,
        program: &str,
        operation: &str,
        params: &[(String, String)],
    ) -> Result<ProgramOutput, ProgramError> {
        let denied = |message: String| Err(ProgramError::Denied(message));
        if self.dry_run {
            return denied(
                "starting a program is denied during a dry run: the host enforces dry runs (ADR 0010)"
                    .to_owned(),
            );
        }
        let Some(declared) = self
            .declared
            .iter()
            .find(|p| p.name == program)
            .and_then(|p| p.operations.get(operation))
        else {
            return denied("the manifest does not declare this program and operation".to_owned());
        };
        let entry = match self.host.programs.get(program) {
            Some(entry) if entry.config.components.contains(&self.component_id) => entry,
            _ => {
                return denied(format!(
                    "program `{program}` is not enabled for component `{}`; the operator must add it to [programs.{program}] in config.toml",
                    self.component_id
                ));
            }
        };
        let invocation = declared.build(params)?;
        if self.host.nested {
            return denied(
                "this wasmcp was started by a program run and starts no further programs"
                    .to_owned(),
            );
        }
        let Some(workspace) = self.workspace_dir.as_deref() else {
            return denied("starting a program needs a workspace (--workspace)".to_owned());
        };
        let Ok(_slot) = Arc::clone(&entry.slots).try_acquire_owned() else {
            return Err(ProgramError::Busy(format!(
                "program `{program}` is already running {} time(s), the configured maximum",
                entry.config.max_parallel
            )));
        };
        let path = entry
            .config
            .check_executable()
            .map_err(ProgramError::Failed)?;
        execute(&path, &entry.config, invocation, workspace).await
    }
}

#[cfg(not(unix))]
async fn execute(
    _path: &Path,
    _config: &ProgramConfig,
    _invocation: Invocation,
    _workspace: &Path,
) -> Result<ProgramOutput, ProgramError> {
    Err(ProgramError::Denied(
        "programs are supported only on macOS and Linux".to_owned(),
    ))
}

#[cfg(unix)]
use unix::execute;

#[cfg(unix)]
mod unix {
    use std::process::Stdio;
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process_group};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    use tokio::process::Command;

    use super::*;

    /// How long the output may stay open after the process group has ended.
    const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

    /// Kills the process group once, at the latest when it is dropped.
    struct GroupGuard(Option<Pid>);

    impl GroupGuard {
        fn kill(&mut self) {
            if let Some(group) = self.0.take() {
                // Fails only if no process of the group is left.
                let _ = kill_process_group(group, Signal::KILL);
            }
        }
    }

    impl Drop for GroupGuard {
        fn drop(&mut self) {
            self.kill();
        }
    }

    /// Reads to the end and keeps at most `limit` bytes.
    async fn read_bounded(stream: Option<impl AsyncRead + Unpin>, limit: usize) -> (String, bool) {
        let Some(mut stream) = stream else {
            return (String::new(), false);
        };
        let mut kept = Vec::new();
        let mut truncated = false;
        let mut chunk = [0_u8; 8192];
        while let Ok(n) = stream.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            let free = limit.saturating_sub(kept.len()).min(n);
            kept.extend_from_slice(chunk.get(..free).unwrap_or_default());
            truncated |= free < n;
        }
        (String::from_utf8_lossy(&kept).into_owned(), truncated)
    }

    pub(super) async fn execute(
        path: &Path,
        config: &ProgramConfig,
        invocation: Invocation,
        workspace: &Path,
    ) -> Result<ProgramOutput, ProgramError> {
        let mut command = Command::new(path);
        command
            .args(&invocation.args)
            .current_dir(workspace)
            .env_clear()
            .env(DEPTH_ENV, "1")
            .stdin(if invocation.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        for name in ["PATH", "HOME"]
            .into_iter()
            .chain(config.inherit_env.iter().map(String::as_str))
        {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = crate::process::spawn(&mut command)
            .await
            .map_err(|e| ProgramError::Failed(format!("the program could not be started: {e}")))?;
        // The process is the leader of its group, so both have the same number.
        let mut group = GroupGuard(
            child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .and_then(Pid::from_raw),
        );

        let stdin = child.stdin.take();
        let input = async move {
            if let (Some(mut pipe), Some(text)) = (stdin, invocation.stdin) {
                // A program may stop reading early.
                let _ = pipe.write_all(text.as_bytes()).await;
                let _ = pipe.shutdown().await;
            }
        };
        let stdout = read_bounded(child.stdout.take(), MAX_STDOUT_BYTES);
        let stderr = read_bounded(child.stderr.take(), MAX_STDERR_BYTES);
        let streams = async move { tokio::join!(input, stdout, stderr) };
        tokio::pin!(streams);

        let mut read = None;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                done = &mut streams, if read.is_none() => read = Some(done),
            }
        };
        // Processes that are left behind would keep the output open and outlive the call.
        group.kill();
        let status =
            status.map_err(|e| ProgramError::Failed(format!("waiting for the program: {e}")))?;
        let ((), (stdout, cut_out), (stderr, cut_err)) = match read {
            Some(done) => done,
            None => tokio::time::timeout(DRAIN_TIMEOUT, streams)
                .await
                .map_err(|_| {
                    ProgramError::Failed(
                        "the program ended, but another process keeps its output open".to_owned(),
                    )
                })?,
        };
        let Some(exit_code) = status.code() else {
            return Err(ProgramError::Failed(
                "the program was ended by a signal".to_owned(),
            ));
        };
        Ok(ProgramOutput {
            exit_code,
            stdout,
            stderr,
            truncated: cut_out || cut_err,
        })
    }
}
