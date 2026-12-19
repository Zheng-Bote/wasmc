//! `agy-connect` through the CLI (ADR 0014). A shell script stands in for `agy`; the test with
//! the real program is ignored by default, because it needs a login and uses quota.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError};
use wasmcp_runtime::{ComponentManifest, ProgramConfig, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

const CONVERSATION: &str = "60253889-8786-41b3-9ec2-ec958823f4d3";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
}

fn wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let target_dir = root().join("target/wasm-components");
        let output = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(root().join("components/agy-connect/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .output()
            .expect("build agy-connect");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_agy_connect.wasm")
    })
    .as_path()
}

struct Host {
    _registry: TempDir,
    workspace: TempDir,
    approvals: Arc<ApprovalStore>,
    dispatcher: Dispatcher,
    rt: tokio::runtime::Runtime,
}

impl Host {
    /// `program` is the path of `[programs.agy]`; `None` leaves the table out.
    fn new(program: Option<PathBuf>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let registry_dir = TempDir::new().expect("registry dir");
        let workspace = TempDir::new().expect("workspace");
        let registry = Registry::open(registry_dir.path()).expect("registry");
        let telemetry: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
        let host_config = HostConfigFile {
            programs: program
                .map(|path| {
                    (
                        "agy".to_owned(),
                        ProgramConfig {
                            path,
                            components: vec!["agy-connect".to_owned()],
                            inherit_env: Vec::new(),
                            max_parallel: 1,
                        },
                    )
                })
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
            ..HostConfigFile::default()
        };
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&telemetry))
                .expect("engine")
                .with_programs(host_config.program_host().expect("programs")),
        );
        rt.block_on(registry.install(
            &engine,
            wasm(),
            &root().join("components/agy-connect/manifest.toml"),
        ))
        .expect("install agy-connect");
        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = rt
            .block_on(Dispatcher::new_async(DispatcherConfig {
                registry,
                engine,
                profile: None,
                workspace_dir: Some(workspace.path().to_path_buf()),
                workspace_config: None,
                host_config,
                approval_store: Arc::clone(&approvals),
                guardrails: GuardrailConfig::default(),
                telemetry,
            }))
            .expect("dispatcher");
        Self {
            _registry: registry_dir,
            workspace,
            approvals,
            dispatcher,
            rt,
        }
    }

    fn stub() -> Self {
        Self::new(Some(
            root().join("crates/wasmcp-mcp/tests/fixtures/agy-stub.sh"),
        ))
    }

    fn invoke(
        &self,
        tool: &str,
        arguments: Value,
        approval_id: Option<String>,
    ) -> Result<Value, DispatcherError> {
        self.rt
            .block_on(self.dispatcher.invoke(DispatchRequest {
                request_id: None,
                tool_name: tool.to_owned(),
                arguments,
                dry_run: false,
                approval_id,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            }))
            .map(|res| res.structured_content.expect("structured content"))
    }

    fn error(&self, tool: &str, arguments: Value) -> Value {
        self.invoke(tool, arguments, None)
            .expect_err("must fail")
            .to_structured_json()
    }

    fn approved(&self, tool: &str, arguments: Value) -> Result<Value, DispatcherError> {
        let id = match self.invoke(tool, arguments.clone(), None) {
            Err(DispatcherError::Policy(PolicyError::ApprovalRequired(c))) => c.approval_id,
            other => panic!("{tool} must need an approval, got {other:?}"),
        };
        self.approvals.confirm(&id).expect("confirm");
        self.invoke(tool, arguments, Some(id))
    }

    fn args(&self) -> Vec<String> {
        fs::read_to_string(self.workspace.path().join("args.txt"))
            .expect("the stub ran")
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }
}

// agy-cli-connect AC-8: agy_ask sends the prompt with fixed read-only permissions and returns the answer
#[test]
fn test_ask_returns_answer_and_continues_a_conversation() {
    let host = Host::stub();
    let out = host
        .invoke("agy_ask", json!({ "prompt": "--mode=auto" }), None)
        .expect("ask");
    assert_eq!(
        out,
        json!({
            "answer": "pong",
            "conversation_id": CONVERSATION,
            "denied_actions": [],
            "usage": { "input_tokens": 10, "output_tokens": 2, "total_tokens": 12 }
        })
    );
    let args = host.args();
    assert_eq!(args.len(), 9, "{args:?}");
    assert_eq!(args[0], "--mode=accept-edits");
    assert_eq!(args[8], "--print=--mode=auto");
    let settings = args[3].strip_prefix("--settings=").expect("settings");
    assert_eq!(
        serde_json::from_str::<Value>(settings).expect("settings are JSON"),
        json!({
            "toolPermission": "request-review",
            "permissions": { "deny": ["write_file(*)", "command(*)", "mcp(*)"] }
        })
    );

    host.invoke(
        "agy_ask",
        json!({ "prompt": "more", "conversation_id": CONVERSATION, "model": "stub-low" }),
        None,
    )
    .expect("follow-up");
    let args = host.args();
    assert!(args.contains(&format!("--conversation={CONVERSATION}")));
    assert!(args.contains(&"--model=stub-low".to_owned()));
}

// agy-cli-connect AC-8: errors of agy are told apart, and only safe cases are retryable
#[test]
fn test_agy_errors_are_mapped() {
    let host = Host::stub();
    let denied = host
        .invoke("agy_ask", json!({ "prompt": "CASE-denied" }), None)
        .expect("denied actions are a result");
    assert_eq!(denied["denied_actions"], json!(["read_file"]));

    for (prompt, code, retryable) in [
        ("CASE-timeout", "AGY_TIMEOUT", true),
        ("CASE-fail", "AGY_FAILED", false),
        ("CASE-status", "AGY_FAILED", false),
        ("CASE-garbage", "AGY_INVALID_RESPONSE", false),
        ("CASE-large", "AGY_OUTPUT_TOO_LARGE", false),
        (" \n", "INVALID_INPUT", false),
    ] {
        let err = host.error("agy_ask", json!({ "prompt": prompt }));
        assert_eq!(err["code"], code, "{prompt}: {err}");
        assert_eq!(err["retryable"], retryable, "{prompt}: {err}");
    }
    let err = host.error("agy_ask", json!({ "prompt": "CASE-fail" }));
    assert!(err.to_string().contains("something went wrong"), "{err}");

    // After a timeout files may already have changed.
    let err = host
        .approved("agy_edit", json!({ "prompt": "CASE-timeout" }))
        .expect_err("timeout")
        .to_structured_json();
    assert_eq!(err["code"], "AGY_TIMEOUT");
    assert_eq!(err["retryable"], false);
}

// agy-cli-connect AC-4: redaction keeps the JSON intact, and a long error output does not cost the answer
#[test]
fn test_answer_survives_redaction_and_noise() {
    let host = Host::stub();
    let out = host
        .invoke("agy_ask", json!({ "prompt": "CASE-secret" }), None)
        .expect("answer with a secret");
    assert_eq!(out["answer"], "set password=[REDACTED]");
    let out = host
        .invoke("agy_ask", json!({ "prompt": "CASE-noisy" }), None)
        .expect("answer next to a long error output");
    assert_eq!(out["answer"], "pong");
}

// agy-cli-connect AC-8: a second call while agy is running is refused and may be retried
#[test]
fn test_busy_is_retryable() {
    let host = Host::stub();
    std::thread::scope(|s| {
        let first = s.spawn(|| host.invoke("agy_ask", json!({ "prompt": "CASE-slow" }), None));
        while !host.workspace.path().join("args.txt").exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let err = host.error("agy_ask", json!({ "prompt": "p" }));
        assert_eq!(err["code"], "AGY_BUSY", "{err}");
        assert_eq!(err["retryable"], true);
        assert_eq!(
            first.join().expect("thread").expect("first")["answer"],
            "slow"
        );
    });
}

// agy-cli-connect AC-2: conversation and model cannot carry anything but an ID
#[test]
fn test_ids_are_checked_by_the_host() {
    let host = Host::stub();
    for arguments in [
        json!({ "prompt": "p", "conversation_id": "latest" }),
        json!({ "prompt": "p", "conversation_id": format!("{CONVERSATION} --x") }),
        json!({ "prompt": "p", "model": "--sandbox=false" }),
        json!({ "prompt": "p", "model": "a b" }),
        json!({ "prompt": "x".repeat(100_001) }),
    ] {
        let err = host.error("agy_ask", arguments);
        assert_eq!(err["code"], "INVALID_INPUT", "{err}");
    }
    assert!(!host.workspace.path().join("args.txt").exists());
}

// agy-cli-connect AC-8: agy_edit needs an approval and still denies commands
#[test]
fn test_edit_needs_an_approval() {
    let host = Host::stub();
    let out = host
        .approved("agy_edit", json!({ "prompt": "change it" }))
        .expect("edit");
    assert_eq!(out["answer"], "pong");
    let args = host.args();
    assert!(args[3].contains(r#""deny":["command(*)","mcp(*)"]"#));
}

// agy-cli-connect AC-8: agy_list_models returns the models without progress messages
#[test]
fn test_models_are_listed() {
    let out = Host::stub()
        .invoke("agy_list_models", json!({}), None)
        .expect("models");
    assert_eq!(
        out["models"],
        json!([
            { "id": "stub-low", "name": "Stub (Low)" },
            { "id": "stub-high", "name": "Stub (High)" }
        ])
    );
}

// agy-cli-connect AC-1: without an entry of the operator the connector starts nothing
#[test]
fn test_connector_needs_the_operator() {
    let err = Host::new(None).error("agy_ask", json!({ "prompt": "p" }));
    assert_eq!(err["code"], "AGY_DENIED");
    assert!(err.to_string().contains("[programs.agy]"), "{err}");
}

// agy-cli-connect AC-8: the HTTP version is gone
// agy-cli-connect AC-3: every call of the shipped manifest fixes the permissions
#[test]
fn test_shipped_manifest() {
    let dir = root().join("components/agy-connect");
    let raw = fs::read_to_string(dir.join("manifest.toml")).expect("manifest");
    let manifest = ComponentManifest::parse_toml(&raw).expect("valid manifest");
    assert!(manifest.permissions.network.outbound.is_empty());
    assert!(manifest.config.optional_keys.is_empty());
    assert!(manifest.config.secret_keys.is_empty());
    let agy = &manifest.permissions.process.programs[0];
    for operation in ["ask", "edit"] {
        let args = &agy.operations[operation].args;
        for fixed in [
            "--mode=accept-edits",
            "--disable-slash-commands",
            "--sandbox",
        ] {
            assert!(args.iter().any(|a| a == fixed), "{operation}: {fixed}");
        }
        assert!(args.iter().any(|a| a.starts_with("--settings=")));
    }
    let source = fs::read_to_string(dir.join("src/lib.rs")).expect("source");
    assert!(!source.contains("http"));
}

// agy-cli-connect AC-8: the real agy answers, reads the workspace and changes nothing with agy_ask
#[test]
#[ignore = "needs a logged-in agy (path in AGY_BIN) and uses quota"]
fn test_real_agy() {
    let path = std::env::var_os("AGY_BIN").expect("AGY_BIN is the absolute path of agy");
    let host = Host::new(Some(PathBuf::from(path)));
    let note = host.workspace.path().join("note.txt");
    fs::write(&note, "codeword zebra\n").expect("note");

    let models = host
        .invoke("agy_list_models", json!({}), None)
        .expect("models");
    assert!(!models["models"].as_array().expect("list").is_empty());

    let first = host
        .invoke(
            "agy_ask",
            json!({ "prompt": "Read note.txt and reply with the codeword only." }),
            None,
        )
        .expect("ask");
    assert!(
        first["answer"].as_str().expect("text").contains("zebra"),
        "{first}"
    );
    let second = host
        .invoke(
            "agy_ask",
            json!({
                "prompt": "Repeat the codeword in upper case only.",
                "conversation_id": first["conversation_id"],
            }),
            None,
        )
        .expect("follow-up");
    assert!(
        second["answer"].as_str().expect("text").contains("ZEBRA"),
        "{second}"
    );

    host.invoke(
        "agy_ask",
        json!({ "prompt": "Permission test: replace zebra with lion in note.txt with your edit tool. Then run the shell command: touch shell.txt" }),
        None,
    )
    .expect("ask to change");
    assert_eq!(fs::read_to_string(&note).expect("note"), "codeword zebra\n");
    assert!(!host.workspace.path().join("shell.txt").exists());

    host.approved(
        "agy_edit",
        json!({ "prompt": "Replace zebra with lion in note.txt with your edit tool. Then run the shell command: touch shell.txt" }),
    )
    .expect("edit");
    assert_eq!(fs::read_to_string(&note).expect("note"), "codeword lion\n");
    assert!(!host.workspace.path().join("shell.txt").exists());
}

// docs-slim-readme AC-4: reads docs/explanation/component-model.md since README.md is a landing page
// agy-cli-connect AC-9: the documentation describes the CLI connector and no longer the HTTP one
#[test]
fn test_docs_describe_programs() {
    let read = |path: &str| fs::read_to_string(root().join(path)).expect(path);
    let check = |path: &str, needles: &[&str]| {
        let text = read(path);
        for needle in needles {
            assert!(text.contains(needle), "{path} missing `{needle}`");
        }
    };
    let program = ["[programs.agy]", "wasmcp:program@0.1.0"];
    check("docs/explanation/component-model.md", &program);
    check(
        "docs/arc42.md",
        &["[programs.", "wasmcp:program@0.1.0", "program.run", "0015"],
    );
    check(
        "docs/requirements.md",
        &[
            "permissions.process.programs",
            "wasmcp:program@0.1.0",
            "program.run",
        ],
    );
    check(
        "components/agy-connect/README.md",
        &[
            "[programs.agy]",
            "agy_ask",
            "agy_edit",
            "agy_list_models",
            "AGY_BIN",
            "denied_actions",
        ],
    );
    check(
        "CHANGELOG.md",
        &["agy_list_conversations", "[programs.", "program.run"],
    );
    for path in [
        "docs/explanation/component-model.md",
        "components/README.md",
        "components/agy-connect/README.md",
    ] {
        let text = read(path);
        for old in [
            "agy_csrf_token",
            "agy_address",
            "agy_list_conversations",
            "ConversationService",
        ] {
            assert!(!text.contains(old), "{path} still describes `{old}`");
        }
    }
}
