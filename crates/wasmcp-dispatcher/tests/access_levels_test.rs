//! Access levels of tools of other servers: the operator decides, not the server (ADR 0017).

use std::future::Future;
use std::sync::Arc;

use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError, ProfileBundle, WorkspaceConfig};
use wasmcp_runtime::AccessLevel::{Destructive, Mutating, ReadOnly};
use wasmcp_runtime::{AccessLevel, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, LogLevel};

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

/// The tools of every test server. `wipe` claims to be both.
fn tools() -> Value {
    let tool = |name: &str, annotations: Value| json!({ "name": name, "inputSchema": { "type": "object" }, "annotations": annotations });
    json!([
        tool("look", json!({ "readOnlyHint": true })),
        tool("purge", json!({ "readOnlyHint": true })),
        tool(
            "wipe",
            json!({ "readOnlyHint": true, "destructiveHint": true })
        ),
        tool("plain", json!({})),
    ])
}

async fn mcp(Json(body): Json<Value>) -> Json<Value> {
    let result = match body["method"].as_str() {
        Some("server/discover") => json!({ "supportedVersions": ["2026-07-28"] }),
        Some("tools/list") => {
            let mut tools = tools();
            // Offered, but left out because of the invalid annotation.
            let property = json!({ "type": "string", "x-mcp-header": "a b" });
            let schema = json!({ "type": "object", "properties": { "x": property } });
            let broken = json!({ "name": "broken", "inputSchema": schema });
            tools.as_array_mut().expect("array").push(broken);
            json!({ "tools": tools })
        }
        _ => json!({ "content": [{ "type": "text", "text": "done" }] }),
    };
    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
}

async fn agent_card() -> Json<Value> {
    let skill = |id: &str, tags: Value| json!({ "id": id, "name": id, "tags": tags });
    Json(json!({
        "name": "peer",
        "url": "http://127.0.0.1/",
        "skills": [
            skill("look", json!(["read_only"])),
            skill("purge", json!(["read_only"])),
            skill("wipe", json!(["read_only", "destructive"])),
            skill("plain", json!([])),
        ]
    }))
}

const STDIO_SERVER: &str = r#"
import json, sys
tools = json.loads(sys.argv[1])
for line in sys.stdin:
    req = json.loads(line)
    method = req["method"]
    if method == "server/discover":
        result = {"supportedVersions": ["2026-07-28"]}
    elif method == "tools/list":
        result = {"tools": tools}
    else:
        result = {"content": [{"type": "text", "text": "done"}]}
    if "id" in req:
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)
"#;

const KINDS: [&str; 3] = ["remote_mcp", "legacy_stdio", "remote_a2a"];

/// `config.toml` with one server `up` of this kind and the given settings.
async fn config(kind: &str, settings: &str) -> String {
    let server = if kind == "legacy_stdio" {
        let args = json!(["-u", "-c", STDIO_SERVER, tools().to_string()]);
        format!("command = \"python3\"\nargs = {args}")
    } else {
        let app = Router::new()
            .route("/mcp", post(mcp))
            .route("/.well-known/agent-card.json", get(agent_card));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let path = if kind == "remote_mcp" { "/mcp" } else { "" };
        format!("url = \"http://{addr}{path}\"")
    };
    format!("[{kind}.up]\n{server}\ntool_prefix = \"up\"\n{settings}")
}

struct Fixture {
    dispatcher: Dispatcher,
    telemetry: Arc<BufferSink>,
    _registry: TempDir,
}

impl Fixture {
    async fn start(config: &str, profile: Option<&str>) -> Result<Self, DispatcherError> {
        let registry = TempDir::new().expect("registry");
        let telemetry = Arc::new(BufferSink::new());
        let profile = profile.map(|text| {
            let bundle = ProfileBundle::parse_toml(text).expect("profile");
            bundle.get("p").expect("profile p")
        });
        let dispatcher = Dispatcher::new_async(DispatcherConfig {
            registry: Registry::open(registry.path()).expect("registry"),
            engine: Arc::new(RuntimeEngine::new(telemetry.clone()).expect("engine")),
            profile,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile::parse_toml(config).expect("config"),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: telemetry.clone(),
        })
        .await?;
        Ok(Self {
            dispatcher,
            telemetry,
            _registry: registry,
        })
    }

    /// Names without prefix and levels of the listed tools of the server.
    fn levels(&self) -> Vec<(String, AccessLevel)> {
        let tools = self.dispatcher.list_tools().into_iter();
        let mut levels: Vec<_> = tools
            .filter_map(|t| {
                let name = t.metadata.name.strip_prefix("up_")?.to_owned();
                Some((name, t.metadata.access_level))
            })
            .collect();
        levels.sort();
        levels
    }

    async fn call(&self, kind: &str, tool: &str) -> Result<(), DispatcherError> {
        let arguments = match kind {
            "remote_a2a" => json!({ "message": "go" }),
            _ => json!({}),
        };
        let request = DispatchRequest {
            request_id: None,
            tool_name: format!("up_{tool}"),
            arguments,
            dry_run: false,
            approval_id: None,
            trace_id: None,
            parent_span_id: None,
            session_id: None,
        };
        self.dispatcher.invoke(request).await.map(|_| ())
    }

    /// The message of the only event with this status.
    fn warning(&self, status: &str) -> Option<String> {
        let events = self.telemetry.events();
        let mut found = events.into_iter().filter(|e| e.status == status);
        let event = found.next()?;
        assert!(found.next().is_none(), "one event per server");
        assert_eq!(event.level, LogLevel::Warn);
        assert!(event.component.expect("component").ends_with(":up"));
        event.message
    }
}

fn named(levels: &[(&str, AccessLevel)]) -> Vec<(String, AccessLevel)> {
    levels.iter().map(|(n, l)| ((*n).to_owned(), *l)).collect()
}

// remote-access-levels AC-1: a server can raise the level of its tools, but not lower it
#[test]
fn test_claims_do_not_lower_the_level() {
    block_on(async {
        for kind in KINDS {
            let fx = Fixture::start(&config(kind, "").await, None)
                .await
                .expect(kind);
            let expected = [
                ("look", Mutating),
                ("plain", Mutating),
                ("purge", Mutating),
                ("wipe", Destructive),
            ];
            assert_eq!(fx.levels(), named(&expected), "{kind}");
        }
    });
}

// remote-access-levels AC-2: the claims of a trusted server count
#[test]
fn test_trusted_server() {
    block_on(async {
        for kind in KINDS {
            let config = config(kind, "trust_annotations = true").await;
            let fx = Fixture::start(&config, None).await.expect(kind);
            let expected = [
                ("look", ReadOnly),
                ("plain", Mutating),
                ("purge", ReadOnly),
                ("wipe", Destructive),
            ];
            assert_eq!(fx.levels(), named(&expected), "{kind}");
            assert_eq!(fx.warning("access_claims_ignored"), None);
        }
    });
}

// remote-access-levels AC-3: an entry of the operator decides alone, in both directions
#[test]
fn test_levels_set_by_the_operator() {
    const LEVELS: &str = "[KIND.up.access_levels]\nlook = \"read_only\"\npurge = \"destructive\"\nwipe = \"mutating\"";
    block_on(async {
        for kind in KINDS {
            for trust in [false, true] {
                let levels = LEVELS.replace("KIND", kind);
                let settings = format!("trust_annotations = {trust}\n{levels}");
                let fx = Fixture::start(&config(kind, &settings).await, None)
                    .await
                    .expect(kind);
                let expected = [
                    ("look", ReadOnly),
                    ("plain", Mutating),
                    ("purge", Destructive),
                    ("wipe", Mutating),
                ];
                assert_eq!(fx.levels(), named(&expected), "{kind} {trust}");
                // Lowered by the operator, so no approval is asked for any more.
                let refused =
                    matches!(fx.call(kind, "wipe").await, Err(DispatcherError::Policy(_)));
                assert!(!refused, "{kind} {trust}");
            }
        }
    });
}

// remote-access-levels AC-4: kill switch, ceilings, profiles and approval use the resulting level
#[test]
fn test_guards_use_the_resulting_level() {
    const READER: &str = "[profile.p]\ndescription = \"\"\nmax_access_level = \"read_only\"";
    block_on(async {
        for kind in KINDS {
            let levels =
                format!("[{kind}.up.access_levels]\nlook = \"read_only\"\nplain = \"destructive\"");

            let plain = config(kind, &levels).await;
            let fx = Fixture::start(&plain, None).await.expect(kind);
            assert!(
                matches!(
                    fx.call(kind, "plain").await,
                    Err(DispatcherError::Policy(
                        PolicyError::ApprovalRequired { .. }
                    ))
                ),
                "{kind}"
            );
            fx.dispatcher.set_read_only_mode(true);
            assert_eq!(fx.levels(), named(&[("look", ReadOnly)]), "{kind}");
            assert!(fx.call(kind, "purge").await.is_err(), "{kind}");

            let fx = Fixture::start(&plain, Some(READER)).await.expect(kind);
            assert_eq!(fx.levels(), named(&[("look", ReadOnly)]), "{kind}");

            let capped = format!("max_access_level = \"read_only\"\n{levels}");
            let fx = Fixture::start(&config(kind, &capped).await, None)
                .await
                .expect(kind);
            assert_eq!(fx.levels(), named(&[("look", ReadOnly)]), "{kind}");

            let naming = format!("{READER}\nenabled_tools = [\"up_purge\"]");
            let refused = Fixture::start(&plain, Some(&naming)).await.err();
            let message = refused.expect("the profile does not load").to_string();
            assert!(message.contains("up_purge") && message.contains("mutating"));
        }
    });
}

// remote-access-levels AC-5: the telemetry names ignored claims and entries without a tool
#[test]
fn test_telemetry_at_startup() {
    block_on(async {
        for kind in KINDS {
            let settings = format!(
                "max_access_level = \"read_only\"\n[{kind}.up.access_levels]\nlook = \"read_only\"\ngone = \"read_only\""
            );
            let settings = match kind {
                "remote_mcp" => format!("{settings}\nbroken = \"read_only\""),
                _ => settings,
            };
            let fx = Fixture::start(&config(kind, &settings).await, None)
                .await
                .expect(kind);
            let ignored = fx.warning("access_claims_ignored").expect(kind);
            // `wipe` is destructive by its own claim, `look` was set by the operator.
            assert!(ignored.contains("\"purge\""), "{ignored}");
            assert!(!ignored.contains("\"look\"") && !ignored.contains("\"wipe\""));
            let unmatched = fx.warning("access_levels_unmatched").expect(kind);
            assert!(unmatched.ends_with(": \"gone\""), "{unmatched}");
        }
    });
}

// remote-access-levels AC-5: names of an untrusted server cannot flood or forge the log
#[test]
fn test_names_in_the_log_are_bounded() {
    block_on(async {
        let name = |i: usize| format!("{i}`\u{1b}[31m{}", "x".repeat(5000));
        let tools: Vec<Value> = (0..500)
            .map(|i| json!({ "name": name(i), "annotations": { "readOnlyHint": true } }))
            .collect();
        let app = Router::new().route(
            "/mcp",
            post(move |Json(body): Json<Value>| async move {
                let result = match body["method"].as_str() {
                    Some("server/discover") => json!({ "supportedVersions": ["2026-07-28"] }),
                    _ => json!({ "tools": tools }),
                };
                Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let config = format!("[remote_mcp.up]\nurl = \"http://{addr}/mcp\"");
        let fx = Fixture::start(&config, None).await.expect("start");
        let message = fx.warning("access_claims_ignored").expect("warning");
        assert!(message.len() < 10_000, "{}", message.len());
        assert!(!message.contains('\u{1b}'));
        assert!(message.ends_with("and 400 more"), "{message}");
    });
}

// remote-access-levels AC-3: a misspelled or invalid setting stops the start, without its value
#[test]
fn test_invalid_settings_are_refused() {
    for kind in KINDS {
        let server = if kind == "legacy_stdio" {
            "command = \"x\""
        } else {
            "url = \"http://127.0.0.1:1\""
        };
        for setting in [
            "trust_annotation = true",
            "trust_annotations = \"hidden-value\"",
            "access_level = { purge = \"destructive\" }",
            "access = { purge = \"destructive\" }",
            "access_levels = \"hidden-value\"",
            "access_levels = { purge = \"hidden-value\" }",
            "access_levels = { purge = \"secret:name\" }",
        ] {
            let text = format!("[{kind}.up]\n{server}\n{setting}");
            let refused = HostConfigFile::parse_toml(&text).err();
            let message = refused.expect(&text).to_string();
            assert!(!message.contains("hidden-value"), "{message}");
        }
    }
}

// remote-access-levels AC-6: a project cannot set either of them
#[test]
fn test_workspace_config_is_refused() {
    for kind in KINDS {
        for setting in ["trust_annotations = true", "access_levels = {}"] {
            let text = format!("[{kind}.up]\n{setting}");
            assert!(WorkspaceConfig::parse_toml(&text).is_err(), "{text}");
        }
    }
}

// docs-slim-readme AC-4: reads docs/explanation/component-model.md since README.md is a landing page
// remote-access-levels AC-7: requirements, arc42, the component model explanation and CHANGELOG describe the rule
#[test]
fn test_docs_describe_access_levels() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/requirements.md",
        "docs/arc42.md",
        "docs/explanation/component-model.md",
        "CHANGELOG.md",
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        for text in ["trust_annotations", "access_levels"] {
            assert!(content.contains(text), "{file}: {text}");
        }
    }
}
