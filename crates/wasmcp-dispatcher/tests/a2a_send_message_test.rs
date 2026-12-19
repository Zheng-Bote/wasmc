//! No way to an A2A agent is weaker than the tool of the skill (issue #123).

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Reached the agent.
    Sent,
    /// Answered locally.
    Preview,
    Approval,
    Denied,
}
use Outcome::{Approval, Denied, Preview, Sent};

struct Fixture {
    dispatcher: Dispatcher,
    approvals: Arc<ApprovalStore>,
    telemetry: Arc<BufferSink>,
    messages: Arc<AtomicUsize>,
    _registry: TempDir,
}

impl Fixture {
    /// An agent `ops` with these skills (id, tag); `None`: its Agent Card cannot be read.
    async fn new(skills: Option<&[(&str, &str)]>, settings: &str, profile: Option<&str>) -> Self {
        Self::with(skills, settings, profile, GuardrailConfig::default()).await
    }

    async fn with(
        skills: Option<&[(&str, &str)]>,
        settings: &str,
        profile: Option<&str>,
        guardrails: GuardrailConfig,
    ) -> Self {
        let messages = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&messages);
        let answer = move |Json(body): Json<Value>| async move {
            seen.fetch_add(1, Ordering::SeqCst);
            let task = json!({ "id": "t1", "status": { "state": "input-required" } });
            Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": task }))
        };
        let card = match skills {
            Some(skills) => {
                let skills: Vec<Value> = skills
                    .iter()
                    .map(|(id, tag)| json!({ "id": id, "name": id, "tags": [tag] }))
                    .collect();
                json!({ "name": "ops", "url": "http://127.0.0.1/", "skills": skills })
            }
            None => json!("no card"),
        };
        let app = Router::new()
            .route(
                "/.well-known/agent-card.json",
                get(move || async move { Json(card) }),
            )
            .route("/", post(answer));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let config = format!("[remote_a2a.ops]\nurl = \"http://{addr}\"\n{settings}");
        let registry = TempDir::new().expect("registry");
        let telemetry = Arc::new(BufferSink::new());
        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: Registry::open(registry.path()).expect("registry"),
            engine: Arc::new(RuntimeEngine::new(telemetry.clone()).expect("engine")),
            profile: profile.map(|text| {
                let text = format!("[profile.p]\ndescription = \"\"\n{text}");
                let bundle = ProfileBundle::parse_toml(&text).expect("profile");
                bundle.get("p").expect("profile p")
            }),
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::parse_toml(&config).expect("config"),
            approval_store: Arc::clone(&approvals),
            guardrails,
            telemetry: telemetry.clone(),
        })
        .await
        .expect("dispatcher");
        Self {
            dispatcher,
            approvals,
            telemetry,
            messages,
            _registry: registry,
        }
    }

    async fn invoke(
        &self,
        tool: &str,
        arguments: &Value,
        dry_run: bool,
        approval_id: Option<String>,
    ) -> Result<(), DispatcherError> {
        let request = DispatchRequest {
            request_id: None,
            tool_name: tool.to_owned(),
            arguments: arguments.clone(),
            dry_run,
            approval_id,
            trace_id: None,
            parent_span_id: None,
            session_id: None,
        };
        self.dispatcher.invoke(request).await.map(|_| ())
    }

    async fn call(&self, tool: &str, arguments: Value, dry_run: bool) -> Outcome {
        let before = self.messages.load(Ordering::SeqCst);
        let result = self.invoke(tool, &arguments, dry_run, None).await;
        let sent = self.messages.load(Ordering::SeqCst) - before;
        match result {
            Ok(()) if sent == 1 => Sent,
            Ok(()) => Preview,
            Err(err) => {
                assert_eq!(sent, 0, "{arguments}");
                match err {
                    DispatcherError::Policy(PolicyError::ApprovalRequired(_)) => Approval,
                    DispatcherError::Policy(PolicyError::Permission(_)) => Denied,
                    other => panic!("{arguments}: {other}"),
                }
            }
        }
    }

    /// `a2a_send_message` with optional `skill` and `task_id`.
    async fn send(&self, skill: Option<&str>, task: Option<&str>) -> Outcome {
        self.call("a2a_send_message", message(skill, task), false)
            .await
    }
}

fn message(skill: Option<&str>, task: Option<&str>) -> Value {
    let mut arguments = json!({ "server": "ops", "message": "go" });
    if let Some(skill) = skill {
        arguments["skill"] = json!(skill);
    }
    if let Some(task) = task {
        arguments["task_id"] = json!(task);
    }
    arguments
}

const MIXED: &[(&str, &str)] = &[
    ("look", "read_only"),
    ("fix", "mutating"),
    ("nuke", "destructive"),
];
const HARMLESS: &[(&str, &str)] = &[("look", "read_only"), ("fix", "mutating")];

// a2a-send-message-level AC-1: a named skill needs its own level, also one set by the operator
#[test]
fn test_named_skill() {
    block_on(async {
        let fx = Fixture::new(Some(MIXED), "", None).await;
        assert_eq!(fx.send(Some("look"), None).await, Sent);
        assert_eq!(fx.send(Some("fix"), None).await, Sent);
        assert_eq!(fx.send(Some("nuke"), None).await, Approval);

        // The approval belongs to this call, and the call is sent once with it.
        let arguments = message(Some("nuke"), None);
        let challenge = match fx.invoke("a2a_send_message", &arguments, false, None).await {
            Err(DispatcherError::Policy(PolicyError::ApprovalRequired(challenge))) => challenge,
            other => panic!("{other:?}"),
        };
        let id = challenge.approval_id.clone();
        fx.approvals.confirm(&id).expect("confirm");
        let before = fx.messages.load(Ordering::SeqCst);
        let other = message(Some("nuke"), Some("t1"));
        fx.invoke("a2a_send_message", &other, false, Some(id.clone()))
            .await
            .expect_err("approved for another call");
        assert_eq!(fx.messages.load(Ordering::SeqCst), before);
        fx.invoke("a2a_send_message", &arguments, false, Some(id))
            .await
            .expect("approved");
        assert_eq!(fx.messages.load(Ordering::SeqCst), before + 1);

        let levels = "[remote_a2a.ops.access_levels]\nfix = \"destructive\"";
        let fx = Fixture::new(Some(HARMLESS), levels, None).await;
        assert_eq!(fx.send(Some("fix"), None).await, Approval);

        let mutating = Some("max_access_level = \"mutating\"");
        let fx = Fixture::new(Some(MIXED), "", mutating).await;
        assert_eq!(fx.send(Some("fix"), None).await, Sent);
        assert_eq!(fx.send(Some("nuke"), None).await, Denied);
    });
}

// a2a-send-message-level AC-2: hidden and unknown skills are refused, also in a dry run
#[test]
fn test_hidden_and_unknown_skills() {
    block_on(async {
        let capped = Fixture::new(Some(MIXED), "max_access_level = \"mutating\"", None).await;
        let profile = "max_access_level = \"destructive\"\ndisabled_tools = [\"ops_nuke\"]";
        let disabled = Fixture::new(Some(MIXED), "", Some(profile)).await;
        for fx in [capped, disabled] {
            for skill in ["nuke", "unknown", "nuke ", "NUKE"] {
                assert_eq!(fx.send(Some(skill), None).await, Denied, "{skill}");
                let dry_run = fx.call("a2a_send_message", message(Some(skill), None), true);
                assert_eq!(dry_run.await, Denied, "{skill}");
            }
            assert_eq!(fx.send(Some("fix"), None).await, Sent);
            let events = fx.telemetry.events();
            let denied = events.iter().filter(|e| e.status == "denied").count();
            assert_eq!(denied, 8);
        }
    });
}

// a2a-send-message-level AC-3: without a skill, the highest level of the agent counts
#[test]
fn test_message_without_skill() {
    block_on(async {
        let capped = "max_access_level = \"mutating\"";
        for (skills, settings, expected) in [
            (Some(MIXED), "", Approval),
            // Free text reaches hidden skills as well.
            (Some(MIXED), capped, Approval),
            (Some(HARMLESS), "", Sent),
            (Some(&[][..]), "", Sent),
            // Nothing is known about the agent.
            (None, "", Approval),
        ] {
            let fx = Fixture::new(skills, settings, None).await;
            assert_eq!(fx.send(None, None).await, expected, "{skills:?} {settings}");
            // Sent like a message without a skill, so it needs the same.
            assert_eq!(fx.send(Some(" "), None).await, expected, "{skills:?}");
        }
        let fx = Fixture::new(Some(MIXED), "", Some(capped)).await;
        assert_eq!(fx.send(None, None).await, Denied);
    });
}

// a2a-send-message-level AC-4: continuing a task is no way around the level
#[test]
fn test_continued_tasks() {
    block_on(async {
        let skill_call = |task: &str| json!({ "message": "go", "task_id": task });

        let fx = Fixture::new(Some(MIXED), "", None).await;
        // The agent answers with the task `t1`; the tracker then knows it as a task of `fix`.
        assert_eq!(fx.send(Some("fix"), None).await, Sent);
        assert_eq!(fx.send(Some("fix"), Some("t1")).await, Approval);
        assert_eq!(fx.send(None, Some("t1")).await, Approval);
        assert_eq!(fx.call("ops_fix", skill_call("t1"), false).await, Approval);
        assert_eq!(fx.call("ops_fix", skill_call(" "), false).await, Sent);

        let fx = Fixture::new(Some(HARMLESS), "", None).await;
        assert_eq!(fx.send(Some("fix"), Some("t1")).await, Sent);
        assert_eq!(fx.call("ops_fix", skill_call("t1"), false).await, Sent);

        // A hidden skill counts as well.
        let capped = "max_access_level = \"mutating\"";
        let fx = Fixture::new(Some(MIXED), capped, None).await;
        assert_eq!(fx.call("ops_fix", skill_call("t1"), false).await, Approval);

        // In read-only mode, a read-only skill cannot continue a task of another one.
        let fx = Fixture::new(Some(HARMLESS), "trust_annotations = true", None).await;
        fx.dispatcher.set_read_only_mode(true);
        let new_task = json!({ "message": "go" });
        assert_eq!(fx.call("ops_look", new_task, false).await, Sent);
        assert_eq!(fx.call("ops_look", skill_call("t1"), false).await, Denied);
    });
}

// a2a-send-message-level AC-5: never below the level of the tool; dry runs stay local previews
#[test]
fn test_floor_and_dry_runs() {
    block_on(async {
        let read_only: &[(&str, &str)] = &[("look", "read_only")];
        let fx = Fixture::new(Some(read_only), "trust_annotations = true", None).await;
        fx.dispatcher.set_read_only_mode(true);
        assert_eq!(fx.send(Some("look"), None).await, Denied);
        assert_eq!(fx.send(None, None).await, Denied);

        let fx = Fixture::new(Some(MIXED), "", None).await;
        for arguments in [message(Some("nuke"), None), message(None, Some("t1"))] {
            let outcome = fx.call("a2a_send_message", arguments, true).await;
            assert_eq!(outcome, Preview);
        }
        let mutating = Some("max_access_level = \"mutating\"");
        let fx = Fixture::new(Some(MIXED), "", mutating).await;
        let dry_run = fx.call("a2a_send_message", message(Some("nuke"), None), true);
        assert_eq!(dry_run.await, Denied);
    });
}

// a2a-send-message-level AC-2: of several skills with the same id, the highest level counts for all
#[test]
fn test_repeated_skill_id() {
    block_on(async {
        let repeated: &[(&str, &str)] = &[("x", "read_only"), ("x", "destructive")];
        let reversed: &[(&str, &str)] = &[("x", "destructive"), ("x", "read_only")];
        for skills in [repeated, reversed] {
            let settings = "max_access_level = \"mutating\"\ntrust_annotations = true";
            let fx = Fixture::new(Some(skills), settings, None).await;
            assert_eq!(fx.send(Some("x"), None).await, Denied);
            assert!(fx.dispatcher.find_tool("ops_x").is_none());
        }
    });
}

// a2a-send-message-level AC-1: the skill is looked up at the addressed agent, by its id
#[test]
fn test_skill_of_another_agent() {
    block_on(async {
        // The second agent cannot be read, so it offers nothing.
        let other = "tool_prefix = \"pre\"\n[remote_a2a.other]\nurl = \"http://127.0.0.1:9\"";
        let fx = Fixture::new(Some(MIXED), other, None).await;
        assert_eq!(fx.send(Some("fix"), None).await, Sent);
        assert_eq!(fx.send(Some("nuke"), None).await, Approval);
        assert_eq!(fx.send(Some("pre_fix"), None).await, Denied);
        let mut arguments = message(Some("fix"), None);
        arguments["server"] = json!("other");
        let outcome = fx.call("a2a_send_message", arguments, false).await;
        assert_eq!(outcome, Denied);
    });
}

// a2a-send-message-level AC-4: shadow mode and require_approval_for use the raised level
#[test]
fn test_raised_level_in_shadow_mode_and_profile() {
    block_on(async {
        let trust = "trust_annotations = true";
        let new_task = json!({ "message": "go" });
        let continued = json!({ "message": "go", "task_id": "t1" });

        let profile = "max_access_level = \"mutating\"\nrequire_approval_for = [\"mutating\"]";
        let fx = Fixture::new(Some(HARMLESS), trust, Some(profile)).await;
        assert_eq!(fx.call("ops_look", new_task.clone(), false).await, Sent);
        let outcome = fx.call("ops_look", continued.clone(), false).await;
        assert_eq!(outcome, Approval);

        let guardrails = GuardrailConfig {
            shadow_mode: true,
            ..GuardrailConfig::default()
        };
        let fx = Fixture::with(Some(HARMLESS), trust, None, guardrails).await;
        assert_eq!(fx.call("ops_look", new_task, false).await, Sent);
        // Answered locally, as a recorded no-op.
        assert_eq!(fx.call("ops_look", continued, false).await, Preview);
        let events = fx.telemetry.events();
        let shadowed = events.iter().find(|e| e.status == "tool_shadowed");
        let level = shadowed.and_then(|e| e.access_level.as_deref());
        assert_eq!(level, Some("mutating"));
    });
}

// a2a-send-message-level AC-3: a skill without a usable id would send free text, so the agent is not read
#[test]
fn test_blank_or_padded_skill_id() {
    block_on(async {
        for id in ["", " ", "\t", "nuke "] {
            let skills: &[(&str, &str)] = &[("fix", "mutating"), (id, "read_only")];
            let fx = Fixture::new(Some(skills), "trust_annotations = true", None).await;
            assert!(
                fx.dispatcher.find_tool(&format!("ops_{id}")).is_none(),
                "{id:?}"
            );
            // Like any other agent that could not be read.
            assert_eq!(fx.send(None, None).await, Approval, "{id:?}");
            assert_eq!(fx.send(Some("fix"), None).await, Denied, "{id:?}");
        }
    });
}

// a2a-send-message-level AC-2: a refusal tells nothing about agents and hidden skills
#[test]
fn test_refusals_do_not_tell_more() {
    block_on(async {
        let refusal = async |fx: &Fixture, server: &str, skill: Option<&str>| {
            let mut arguments = message(skill, None);
            arguments["server"] = json!(server);
            let result = fx.invoke("a2a_send_message", &arguments, false, None).await;
            result.expect_err("refused").to_string()
        };
        let capped = "max_access_level = \"mutating\"";

        // Who may not use the tool at all learns neither agents nor levels.
        let disabled =
            Some("disabled_tools = [\"a2a_send_message\"]\nmax_access_level = \"destructive\"");
        let no_tool = Fixture::new(Some(MIXED), capped, disabled).await;
        let read_only = Fixture::new(Some(MIXED), capped, None).await;
        read_only.dispatcher.set_read_only_mode(true);
        for fx in [no_tool, read_only] {
            let expected = refusal(&fx, "unknown", None).await;
            for skill in [None, Some("fix"), Some("nuke"), Some("unknown")] {
                assert_eq!(refusal(&fx, "ops", skill).await, expected, "{skill:?}");
            }
        }

        // Hidden and unknown skills get the same answer, and the event has a level.
        let fx = Fixture::new(Some(MIXED), capped, None).await;
        let hidden = refusal(&fx, "ops", Some("nuke")).await;
        let unknown = refusal(&fx, "ops", Some("none")).await;
        assert_eq!(hidden.replace("nuke", "none"), unknown);
        let events = fx.telemetry.events();
        let denied: Vec<_> = events.iter().filter(|e| e.status == "denied").collect();
        assert_eq!(denied.len(), 2);
        for event in denied {
            assert_eq!(event.access_level.as_deref(), Some("mutating"));
        }

        // A profile that lists only the tool itself hides every skill.
        let only =
            Some("enabled_tools = [\"a2a_send_message\"]\nmax_access_level = \"destructive\"");
        let fx = Fixture::new(Some(MIXED), "", only).await;
        assert_eq!(fx.send(Some("fix"), None).await, Denied);
        assert_eq!(fx.send(None, None).await, Approval);
    });
}

// docs-slim-readme AC-4: reads docs/explanation/component-model.md since README.md is a landing page
// a2a-send-message-level AC-6: requirements, arc42, the component model explanation and CHANGELOG describe the rule
#[test]
fn test_docs_describe_the_rule() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/explanation/component-model.md",
        "CHANGELOG.md",
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(content.contains("highest level among the skills"), "{file}");
    }
}
