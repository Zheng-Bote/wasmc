//! ADR 0014: programs of the operator. `/bin/sh` with a fixed script stands in for a real
//! program, so every test runs without `agy`.
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use wasmcp_runtime::{
    CancellationHandle, ComponentManifest, ExecutionRequest, InvocationContext, ProgramConfig,
    ProgramError, ProgramHost, ProgramOutput, ProgramScope, Registry, RiskAssessment, RiskClass,
    RuntimeEngine, RuntimeError,
};
use wasmcp_telemetry::BufferSink;

const SECRET: &str = "probe-secret-value-4711";

const OPERATIONS: &str = r#"
[[permissions.process.programs]]
name = "sh"

[permissions.process.programs.operations.args]
args = ["-c", 'for a in "$@"; do echo "[$a]"; done', "sh", "--json={\"a\":1}", "--effort={effort}", "{id}", "--print={prompt}"]
[permissions.process.programs.operations.args.params.effort]
type = "choice"
values = ["low", "high"]
[permissions.process.programs.operations.args.params.id]
type = "pattern"
regex = "[a-z-]+|x"
[permissions.process.programs.operations.args.params.prompt]
type = "text"
max_bytes = 100

[permissions.process.programs.operations.env]
args = ["-c", "env; pwd"]

[permissions.process.programs.operations.stdin]
args = ["-c", "cat"]
stdin = "text"
[permissions.process.programs.operations.stdin.params.text]
type = "text"
max_bytes = 100000

[permissions.process.programs.operations.flood]
args = ["-c", "head -c 3000000 /dev/zero | tr '\\0' x; echo err >&2; exit 3"]

[permissions.process.programs.operations.flood_err]
args = ["-c", "head -c 100000 /dev/zero | tr '\\0' x >&2; echo ok"]

[permissions.process.programs.operations.touch]
args = ["-c", "echo ran > ran.txt"]

[permissions.process.programs.operations.hang]
args = ["-c", "sleep 300 & echo $! > child.tmp; mv child.tmp child.pid; wait"]

[permissions.process.programs.operations.leave]
args = ["-c", "sleep 300 & echo $! > child.pid; echo done"]
"#;

fn manifest(operations: &str, limits: &str) -> String {
    format!(
        "id = \"probe\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_program_probe.wasm\"\n{limits}\n{operations}\n[config]\noptional_keys = [\"token\"]\nsecret_keys = [\"token\"]\n"
    )
}

fn parse(operations: &str) -> Result<ComponentManifest, RuntimeError> {
    ComponentManifest::parse_toml(&manifest(operations, ""))
}

fn one_operation(body: &str) -> String {
    format!(
        "[[permissions.process.programs]]\nname = \"p\"\n[permissions.process.programs.operations.op]\n{body}\n"
    )
}

fn config(component: &str, inherit_env: &[&str]) -> ProgramConfig {
    ProgramConfig {
        path: PathBuf::from("/bin/sh"),
        components: vec![component.to_owned()],
        inherit_env: inherit_env.iter().map(|s| (*s).to_owned()).collect(),
        max_parallel: 1,
    }
}

fn host(config: ProgramConfig) -> ProgramHost {
    ProgramHost::new(&BTreeMap::from([("sh".to_owned(), config)])).expect("valid program")
}

fn scope(workspace: &Path, host: ProgramHost) -> ProgramScope {
    ProgramScope {
        host: Arc::new(host),
        declared: parse(OPERATIONS)
            .expect("valid manifest")
            .permissions
            .process
            .programs,
        component_id: "probe".to_owned(),
        workspace_dir: Some(workspace.to_path_buf()),
        dry_run: false,
    }
}

fn run(
    scope: &ProgramScope,
    operation: &str,
    params: &[(&str, &str)],
) -> Result<ProgramOutput, ProgramError> {
    let params: Vec<_> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    runtime().block_on(scope.run("sh", operation, &params))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn wait_for_child(workspace: &Path) -> String {
    let file = workspace.join("child.pid");
    let start = Instant::now();
    while !file.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no child started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::read_to_string(file)
        .expect("child pid")
        .trim()
        .to_owned()
}

fn assert_ends(pid: &str) {
    let alive = || {
        Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .expect("run kill")
            .success()
    };
    let start = Instant::now();
    while alive() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "process {pid} outlived its run"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

// agy-cli-connect AC-1: only a declared operation of a program mapped for this component runs
#[test]
fn test_only_declared_and_mapped_operations_run() {
    let ws = TempDir::new().expect("workspace");
    let ok = scope(ws.path(), host(config("probe", &[])));
    assert_eq!(run(&ok, "env", &[]).expect("declared").exit_code, 0);

    let refused =
        |scope: &ProgramScope, operation: &str, text: &str| match run(scope, operation, &[]) {
            Err(ProgramError::Denied(m)) => assert!(m.contains(text), "unexpected refusal: {m}"),
            other => panic!("must be refused, got {other:?}"),
        };
    refused(&ok, "other", "does not declare");
    refused(
        &scope(ws.path(), ProgramHost::default()),
        "env",
        "not enabled",
    );
    refused(
        &scope(ws.path(), host(config("someone-else", &[]))),
        "env",
        "not enabled",
    );
    let mut undeclared = ok.clone();
    undeclared.declared.clear();
    refused(&undeclared, "env", "does not declare");
    let mut homeless = ok.clone();
    homeless.workspace_dir = None;
    refused(&homeless, "env", "workspace");
}

// agy-cli-connect AC-1: invalid program entries of the operator are refused
#[test]
fn test_invalid_program_config_is_refused() {
    let base = || config("probe", &[]);
    let cases = [
        ProgramConfig {
            path: PathBuf::from("sh"),
            ..base()
        },
        ProgramConfig {
            components: Vec::new(),
            ..base()
        },
        ProgramConfig {
            max_parallel: 0,
            ..base()
        },
        config("probe", &["WASMCP_SECRETS_KEY"]),
        config("probe", &["A=B"]),
    ];
    for case in cases {
        let programs = BTreeMap::from([("sh".to_owned(), case.clone())]);
        assert!(ProgramHost::new(&programs).is_err(), "{case:?}");
    }
}

// agy-cli-connect AC-2: every value fills exactly one argument and no shell interprets it
#[test]
fn test_values_never_add_or_change_options() {
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])));
    let call = |effort: &str, id: &str, prompt: &str| {
        run(
            &scope,
            "args",
            &[("effort", effort), ("id", id), ("prompt", prompt)],
        )
    };

    let nasty = "--yolo \"; touch pwned; $(touch pwned) {effort}";
    let out = call("low", "abc", nasty).expect("valid values");
    assert_eq!(
        out.stdout,
        format!("[--json={{\"a\":1}}]\n[--effort=low]\n[abc]\n[--print={nasty}]\n")
    );
    assert!(!ws.path().join("pwned").exists());

    let too_long = "x".repeat(101);
    for (effort, id, prompt) in [
        ("medium", "abc", "p"),
        ("low", "abc1", "p"),
        // The alternative `x` must not match only a part of the value.
        ("low", "x;1", "p"),
        ("low", "abc\n", "p"),
        // Allowed by the pattern, but would be an option.
        ("low", "--yolo", "p"),
        ("low", "abc", "nul\0"),
        ("low", "abc", too_long.as_str()),
    ] {
        match call(effort, id, prompt) {
            Err(ProgramError::InvalidParam(m)) => {
                assert!(!m.contains("yolo") && !m.contains("xxx"), "{m}");
            }
            other => panic!("{effort:?} {id:?} must be refused, got {other:?}"),
        }
    }
    for params in [
        vec![("effort", "low"), ("id", "abc")],
        vec![
            ("effort", "low"),
            ("id", "abc"),
            ("prompt", "p"),
            ("extra", "1"),
        ],
        vec![
            ("effort", "low"),
            ("effort", "high"),
            ("id", "abc"),
            ("prompt", "p"),
        ],
    ] {
        assert!(matches!(
            run(&scope, "args", &params),
            Err(ProgramError::InvalidParam(_))
        ));
    }

    let text = "line 1\n--not-an-option\n";
    let out = run(&scope, "stdin", &[("text", text)]).expect("stdin");
    assert_eq!(out.stdout, text);
}

// agy-cli-connect AC-2: a manifest cannot declare an argument that lets a value become an option
#[test]
fn test_unsafe_declarations_are_refused() {
    let text =
        "[permissions.process.programs.operations.op.params.t]\ntype = \"text\"\nmax_bytes = 10";
    let pattern =
        "[permissions.process.programs.operations.op.params.t]\ntype = \"pattern\"\nregex = \"a\"";
    parse(&one_operation(&format!("args = [\"--p={{t}}\"]\n{text}"))).expect("control");
    for body in [
        format!("args = [\"{{t}}\"]\n{text}"),
        format!("args = [\"-p\", \"{{t}}\"]\n{text}"),
        format!("args = [\"--{{t}}\"]\n{pattern}"),
        format!("args = [\"--p={{t}}{{t}}\"]\n{text}"),
        "args = [\"--p={t}\"]".to_owned(),
        // Text inside a structured value could end its quotes.
        format!("args = ['--settings={{\"a\":\"{{t}}\"}}']\n{text}"),
        format!("args = [\"-p={{t}}\"]\n{text}"),
        // Would close the group that anchors the expression.
        format!(
            "args = [\"{{t}}\"]\n{}",
            pattern.replace("\"a\"", "\"a)|(?:b\"")
        ),
        format!("args = [\"x\"]\n{text}"),
        format!("args = [\"--p={{t}}\"]\nstdin = \"t\"\n{text}"),
        format!("args = []\nstdin = \"t\"\n{pattern}"),
        format!("args = [\"--p={{t}}\"]\nshell = true\n{text}"),
    ] {
        assert!(parse(&one_operation(&body)).is_err(), "accepted: {body}");
    }
    let agent = format!("kind = \"agent\"\n{}", manifest(OPERATIONS, ""));
    let err = ComponentManifest::parse_toml(&agent).expect_err("agents run no programs");
    assert!(err.to_string().contains("agent components"), "{err}");
}

// agy-cli-connect AC-3: no manifest can contain the flag that turns off all permission checks
#[test]
fn test_permission_bypass_flag_is_refused() {
    let choice = "[permissions.process.programs.operations.op.params.t]\ntype = \"choice\"";
    for body in [
        "args = [\"--dangerously-skip-permissions\"]".to_owned(),
        "args = [\"-dangerously-skip-permissions\"]".to_owned(),
        "args = [\"--Dangerously-Skip-Permissions=true\"]".to_owned(),
        "args = [\"-c\", \"agy --dangerously-skip-permissions\"]".to_owned(),
        format!("args = [\"{{t}}\"]\n{choice}\nvalues = [\"--dangerously-skip-permissions\"]"),
    ] {
        let err = parse(&one_operation(&body)).expect_err("must be refused");
        assert!(err.to_string().contains("never allowed"), "{err}");
    }
    // As a value it stays text inside one argument.
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])));
    let refused = run(
        &scope,
        "args",
        &[
            ("effort", "low"),
            ("id", "--dangerously-skip-permissions"),
            ("prompt", "p"),
        ],
    );
    assert!(matches!(refused, Err(ProgramError::InvalidParam(_))));
}

// agy-cli-connect AC-4: output is bounded and the exit code is kept
#[test]
fn test_output_is_bounded() {
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])));
    let out = run(&scope, "flood", &[]).expect("run");
    assert_eq!(out.exit_code, 3);
    assert_eq!(out.stdout.len(), 1024 * 1024);
    assert_eq!(out.stderr, "err\n");
    assert!(out.truncated);

    let out = run(&scope, "flood_err", &[]).expect("run");
    assert_eq!((out.stdout.as_str(), out.stderr.len()), ("ok\n", 64 * 1024));
    assert!(out.truncated);
}

// agy-cli-connect AC-4: dropping a run ends the child processes; a second run is refused meanwhile
#[test]
fn test_dropped_run_ends_the_process_group() {
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])));
    let rt = runtime();
    let first = scope.clone();
    let task = rt.spawn(async move { first.run("sh", "hang", &[]).await });
    let pid = wait_for_child(ws.path());

    let second = rt.block_on(scope.run("sh", "env", &[]));
    assert!(matches!(second, Err(ProgramError::Busy(_))), "{second:?}");

    task.abort();
    assert!(rt.block_on(task).expect_err("aborted task").is_cancelled());
    assert_ends(&pid);
    rt.block_on(scope.run("sh", "env", &[]))
        .expect("the slot is free again");
}

// agy-cli-connect AC-4: a process left behind by a finished program ends too
#[test]
fn test_left_over_processes_end_with_the_program() {
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])));
    let start = Instant::now();
    let out = run(&scope, "leave", &[]).expect("run");
    assert_eq!(out.stdout, "done\n");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_ends(&wait_for_child(ws.path()));
}

// agy-cli-connect AC-5: the program sees only PATH, HOME, the listed names and the marker
#[test]
fn test_environment_is_cleared() {
    let ws = TempDir::new().expect("workspace");
    // Cargo sets both variables for tests.
    let scope = scope(ws.path(), host(config("probe", &["CARGO_PKG_NAME"])));
    let out = run(&scope, "env", &[]).expect("run").stdout;
    assert!(out.contains("CARGO_PKG_NAME=wasmcp-runtime\n"), "{out}");
    assert!(out.contains("WASMCP_PROGRAM_DEPTH=1\n"), "{out}");
    assert!(!out.contains("CARGO_MANIFEST_DIR"), "{out}");
    for line in out.lines().filter(|l| l.contains('=')) {
        let name = line.split('=').next().unwrap_or_default();
        assert!(
            [
                "PATH",
                "HOME",
                "CARGO_PKG_NAME",
                "WASMCP_PROGRAM_DEPTH",
                // Set by the shell itself.
                "PWD",
                "OLDPWD",
                "SHLVL",
                "_",
            ]
            .contains(&name),
            "unexpected variable `{name}`"
        );
    }
    let cwd = ws.path().canonicalize().expect("workspace path");
    assert!(
        out.lines().any(|l| Path::new(l) == cwd),
        "not started in the workspace: {out}"
    );
}

// agy-cli-connect AC-5: a host that was started by a program run starts no further program
#[test]
fn test_nested_host_starts_nothing() {
    let ws = TempDir::new().expect("workspace");
    let scope = scope(ws.path(), host(config("probe", &[])).nested());
    let refused = run(&scope, "touch", &[]);
    assert!(
        matches!(refused, Err(ProgramError::Denied(_))),
        "{refused:?}"
    );
    assert!(!ws.path().join("ran.txt").exists());
}

// agy-cli-connect AC-7: a component with a program has risk class L4
#[test]
fn test_programs_are_risk_class_l4() {
    let risk = RiskAssessment::of(&parse(OPERATIONS).expect("manifest").permissions);
    assert_eq!(risk.class, RiskClass::L4);
    assert!(risk.to_string().contains("starts program: sh"), "{risk}");
}

// --- Through a real component ---

fn probe_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let target_dir = root.join("target/wasm-fixtures-program");
        let output = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(root.join("crates/wasmcp-runtime/tests/fixtures/program-probe/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("run cargo build for the program probe");
        assert!(
            output.status.success(),
            "probe build failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_program_probe.wasm")
    })
    .as_path()
}

struct Fixture {
    _registry_dir: TempDir,
    workspace: TempDir,
    registry: Registry,
    engine: RuntimeEngine,
    telemetry: Arc<BufferSink>,
}

impl Fixture {
    fn new(limits: &str) -> Self {
        let registry_dir = TempDir::new().expect("registry dir");
        let registry = Registry::open(registry_dir.path()).expect("open registry");
        let telemetry = Arc::new(BufferSink::new());
        let engine = RuntimeEngine::new(Arc::clone(&telemetry) as _)
            .expect("engine")
            .with_programs(host(config("probe", &[])));
        let manifest_dir = TempDir::new().expect("manifest dir");
        let path = manifest_dir.path().join("manifest.toml");
        fs::write(&path, manifest(OPERATIONS, limits)).expect("write manifest");
        runtime()
            .block_on(registry.install(&engine, probe_wasm(), &path))
            .expect("install probe");
        Self {
            _registry_dir: registry_dir,
            workspace: TempDir::new().expect("workspace"),
            registry,
            engine,
            telemetry,
        }
    }

    fn call(
        &self,
        call: &str,
        dry_run: bool,
        cancel: CancellationHandle,
    ) -> Result<String, RuntimeError> {
        runtime()
            .block_on(self.engine.call_tool(ExecutionRequest {
                registry: &self.registry,
                component_id: "probe".to_owned(),
                tool_name: "probe_run".to_owned(),
                input_json: format!(r#"{{"call":"{call}"}}"#),
                context: InvocationContext {
                    trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
                    span_id: "00f067aa0ba902b7".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run,
                },
                workspace_dir: Some(self.workspace.path().to_path_buf()),
                host_config: HashMap::from([("token".to_owned(), SECRET.into())]),
                cancel,
                sqlite_overrides: Vec::new(),
            }))
            .map(|ok| ok.output_json)
    }
}

// agy-cli-connect AC-6: a component that ignores the dry-run flag cannot start a program
#[test]
fn test_dry_run_starts_nothing() {
    let f = Fixture::new("");
    let err = f
        .call(r"sh\ntouch", true, CancellationHandle::new())
        .expect_err("refused");
    assert!(err.to_string().contains("denied during a dry run"), "{err}");
    assert!(!f.workspace.path().join("ran.txt").exists());

    f.call(r"sh\ntouch", false, CancellationHandle::new())
        .expect("control");
    assert!(f.workspace.path().join("ran.txt").exists());
}

// agy-cli-connect AC-4: the component gets redacted output
// agy-cli-connect AC-7: each run is reported without parameter values
#[test]
fn test_output_is_redacted_and_runs_are_reported() {
    let f = Fixture::new("");
    let out = f
        .call(
            &format!(r"sh\nstdin\ntext=hello {SECRET}"),
            false,
            CancellationHandle::new(),
        )
        .expect("run");
    assert!(out.contains("hello") && !out.contains(SECRET), "{out}");
    f.call(r"sh\nunknown-op-name", false, CancellationHandle::new())
        .expect_err("undeclared");

    let lines: Vec<_> = f
        .telemetry
        .lines()
        .into_iter()
        .filter(|l| l.contains("\"program.run\""))
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("sh stdin: exit 0") && lines[0].contains("duration_ms"));
    assert!(!lines[0].contains("hello"), "{}", lines[0]);
    assert!(lines[1].contains("denied") && !lines[1].contains("unknown-op-name"));
}

// agy-cli-connect AC-4: the time limit of the tool ends the program and its children
#[test]
fn test_time_limit_ends_the_process_group() {
    let f = Fixture::new("[limits]\ntimeout_ms = 3000\n");
    let res = f.call(r"sh\nhang", false, CancellationHandle::new());
    assert!(matches!(res, Err(RuntimeError::Timeout { .. })), "{res:?}");
    let lines = f.telemetry.lines();
    assert!(
        lines.iter().any(|l| l.contains("\"program.run\"")
            && l.contains("\"aborted\"")
            && l.contains("sh hang")),
        "{lines:?}"
    );
    assert_ends(&wait_for_child(f.workspace.path()));
}

// agy-cli-connect AC-4: a cancellation ends the program and its children
#[test]
fn test_cancellation_ends_the_process_group() {
    let f = Fixture::new("[limits]\ntimeout_ms = 60000\n");
    let cancel = CancellationHandle::new();
    std::thread::scope(|s| {
        let handle = cancel.clone();
        let call = s.spawn(|| f.call(r"sh\nhang", false, handle));
        let pid = wait_for_child(f.workspace.path());
        cancel.cancel();
        let res = call.join().expect("call thread");
        assert!(matches!(res, Err(RuntimeError::Cancelled(_))), "{res:?}");
        assert_ends(&pid);
    });
}
