//! End-to-end tests for `components/opencode-connect` against the OpenCode v2.5.1 HTTP API.
//!
//! The mock server validates every request against a trimmed copy of the OpenAPI document
//! served by OpenCode v2.5.1 (`tests/fixtures/opencode-openapi-v2.5.1.json`), so a drift
//! between the connector and the real API fails these tests.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::{ApprovalStore, PolicyError};
use wasmcp_runtime::{ComponentManifest, InstallOptions, Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

const PASSWORD: &str = "oc-v2-secret-pass-7781";
// Base64("opencode:oc-v2-secret-pass-7781")
const BASIC_AUTH: &str = "Basic b3BlbmNvZGU6b2MtdjItc2VjcmV0LXBhc3MtNzc4MQ==";

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn opencode_connect_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let target_dir = root.join("target/wasm-components");
        let output = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                root.join("components/opencode-connect/Cargo.toml")
                    .to_str()
                    .expect("utf8"),
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                target_dir.to_str().expect("utf8"),
            ])
            .output()
            .expect("build opencode-connect");
        assert!(
            output.status.success(),
            "failed to build components/opencode-connect:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_opencode_connect.wasm")
    })
    .as_path()
}

/// One request as received by the mock server.
#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    query: Option<String>,
    body: Option<Value>,
}

struct MockState {
    spec: Value,
    log: Mutex<Vec<Recorded>>,
}

/// Matches a concrete path against an OpenAPI path template (`/api/session/{sessionID}`).
fn template_matches(template: &str, path: &str) -> bool {
    let t: Vec<&str> = template.split('/').collect();
    let p: Vec<&str> = path.split('/').collect();
    t.len() == p.len()
        && t.iter()
            .zip(&p)
            .all(|(a, b)| (a.starts_with('{') && !b.is_empty()) || a == b)
}

fn find_operation<'a>(spec: &'a Value, method: &str, path: &str) -> Option<&'a Value> {
    let paths = spec["paths"].as_object()?;
    // Prefer exact (non-templated) matches, then templated ones.
    let mut candidates: Vec<(&String, &Value)> = paths
        .iter()
        .filter(|(tpl, _)| template_matches(tpl, path))
        .collect();
    candidates.sort_by_key(|(tpl, _)| tpl.matches('{').count());
    candidates
        .into_iter()
        .find_map(|(_, ops)| ops.get(method.to_ascii_lowercase()))
}

/// Validates `body` against the operation's JSON request schema; `$ref`s resolve against the
/// fixture's `components` section.
fn validate_body(spec: &Value, op: &Value, body: Option<&Value>) -> Result<(), String> {
    let schema = op
        .pointer("/requestBody/content/application~1json/schema")
        .cloned();
    match (schema, body) {
        (None, None) => Ok(()),
        (None, Some(b)) => Err(format!("operation declares no request body, got {b}")),
        (Some(_), None) => {
            if op.pointer("/requestBody/required") == Some(&Value::Bool(true)) {
                Err("request body is required".to_owned())
            } else {
                Ok(())
            }
        }
        (Some(mut schema), Some(b)) => {
            if let Some(obj) = schema.as_object_mut() {
                obj.insert("components".to_owned(), spec["components"].clone());
            }
            let validator = jsonschema::validator_for(&schema)
                .map_err(|e| format!("invalid fixture schema: {e}"))?;
            let errors: Vec<String> = validator.iter_errors(b).map(|e| e.to_string()).collect();
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join("; "))
            }
        }
    }
}

fn canned_response(method: &str, path: &str) -> Response {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let json_ok = |v: Value| (StatusCode::OK, axum::Json(v)).into_response();
    match (method, segs.as_slice()) {
        ("GET", ["api", "session"]) => {
            json_ok(json!({ "data": [{ "id": "ses_101", "title": "Refactor HTTP" }] }))
        }
        ("POST", ["api", "session"]) => {
            json_ok(json!({ "data": { "id": "ses_202", "title": "Fix clippy" } }))
        }
        ("GET", ["api", "session", "ses_huge"]) => {
            (StatusCode::BAD_REQUEST, "x".repeat(10_000)).into_response()
        }
        ("GET", ["api", "session", id]) => {
            json_ok(json!({ "data": { "id": id, "status": "idle" } }))
        }
        ("DELETE", ["api", "session", id]) => json_ok(json!({ "data": { "id": id } })),
        ("GET", ["api", "session", id, "message"]) => {
            json_ok(json!({ "data": [{ "sessionID": id, "role": "assistant", "text": "Done" }] }))
        }
        ("POST", ["api", "session", id, "prompt"]) => {
            json_ok(json!({ "data": { "sessionID": id, "type": "user" } }))
        }
        ("POST", ["api", "session", id, "model"]) => json_ok(json!({ "data": { "id": id } })),
        ("POST", ["api", "session", _, "interrupt"]) => StatusCode::NO_CONTENT.into_response(),
        ("GET", ["api", "session", id, "permission"]) => json_ok(json!({
            "data": [{ "id": "per_1", "sessionID": id, "action": "edit", "resources": ["src/lib.rs"] }]
        })),
        ("POST", ["api", "session", _, "permission", rid, "reply"]) => {
            json_ok(json!({ "data": { "id": rid } }))
        }
        _ => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "not found" })),
        )
            .into_response(),
    }
}

async fn handle(
    State(state): State<Arc<MockState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    if auth != Some(BASIC_AUTH) {
        // A reflecting server: echo the received credential so the redaction test has teeth.
        return (
            StatusCode::UNAUTHORIZED,
            format!(
                "unauthorized, received authorization: {}",
                auth.unwrap_or("none")
            ),
        )
            .into_response();
    }
    let method_s = method.as_str().to_owned();
    let path = uri.path().to_owned();
    let parsed_body: Option<Value> = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => Some(v),
            Err(e) => {
                return (StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")).into_response();
            }
        }
    };
    state.log.lock().expect("log").push(Recorded {
        method: method_s.clone(),
        path: path.clone(),
        query: uri.query().map(ToOwned::to_owned),
        body: parsed_body.clone(),
    });

    let Some(op) = find_operation(&state.spec, &method_s, &path) else {
        return (
            StatusCode::NOT_FOUND,
            format!("no operation {method_s} {path} in v2.5.1 spec"),
        )
            .into_response();
    };
    if let Err(e) = validate_body(&state.spec, op, parsed_body.as_ref()) {
        return (StatusCode::BAD_REQUEST, format!("contract violation: {e}")).into_response();
    }

    if path.starts_with("/api/experimental/session/") && path.ends_with("/wait") {
        if path.contains("ses_busy") {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        return StatusCode::NO_CONTENT.into_response();
    }
    canned_response(&method_s, &path)
}

async fn spawn_contract_mock() -> (SocketAddr, Arc<MockState>) {
    let raw = std::fs::read_to_string(
        workspace_root().join("crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json"),
    )
    .expect("read OpenAPI fixture");
    let state = Arc::new(MockState {
        spec: serde_json::from_str(&raw).expect("parse OpenAPI fixture"),
        log: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(handle)
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state)
}

async fn build_dispatcher(
    url: String,
    password: &str,
    approvals: Arc<ApprovalStore>,
    sink: Arc<BufferSink>,
) -> (Dispatcher, TempDir) {
    build_dispatcher_with(Some(url), password, approvals, sink).await
}

async fn build_dispatcher_with(
    url: Option<String>,
    password: &str,
    approvals: Arc<ApprovalStore>,
    sink: Arc<BufferSink>,
) -> (Dispatcher, TempDir) {
    let reg_dir = TempDir::new().expect("reg dir");
    let registry = Registry::open(reg_dir.path()).expect("open registry");
    let engine =
        Arc::new(RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn TelemetrySink>).expect("engine"));
    let extra_outbound = url
        .as_deref()
        .and_then(|raw| raw.split_once("://").map(|(_, rest)| rest))
        .and_then(|rest| rest.split('/').next())
        .filter(|authority| {
            authority
                .rsplit_once(':')
                .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
        })
        .map(str::to_owned)
        .into_iter()
        .collect();
    registry
        .install_with_options(
            &engine,
            opencode_connect_wasm(),
            &workspace_root().join("components/opencode-connect/manifest.toml"),
            &InstallOptions {
                extra_outbound,
                ..InstallOptions::default()
            },
        )
        .await
        .expect("install opencode-connect");

    let mut cfg = HashMap::new();
    if let Some(url) = url {
        cfg.insert("opencode_url".to_owned(), url.into());
    }
    if !password.is_empty() {
        cfg.insert("opencode_password".to_owned(), password.into());
    }
    let mut components = BTreeMap::new();
    components.insert("opencode-connect".to_owned(), cfg);

    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry,
        engine,
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config: HostConfigFile {
            components,
            remote_mcp: BTreeMap::new(),
            legacy_stdio: BTreeMap::new(),
            remote_a2a: BTreeMap::new(),
            limits: Default::default(),
            secrets: Default::default(),
            default_profile: None,
        },
        approval_store: approvals,
        guardrails: GuardrailConfig::default(),
        telemetry: sink as Arc<dyn TelemetrySink>,
    })
    .expect("dispatcher");
    (dispatcher, reg_dir)
}

fn req(tool: &str, arguments: Value) -> DispatchRequest {
    DispatchRequest {
        request_id: Some(format!("req-{tool}")),
        tool_name: tool.to_owned(),
        arguments,
        dry_run: false,
        approval_id: None,
        trace_id: None,
        parent_span_id: None,
        session_id: None,
    }
}

// opencode-connect-v2 AC-1: create_session sends a v2.5.1-valid body (location, model ref, agent, parentID, id) and rejects bad model refs
#[test]
fn test_create_session_v2_contract() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;

        let created = disp
            .invoke(req(
                "opencode_create_session",
                json!({
                    "title": "Fix clippy",
                    "directory": "/Users/dev/project",
                    "model": "anthropic/claude-sonnet-5-5",
                    "agent": "build",
                    "parent_id": "ses_parent1",
                    "id": "ses_idem42"
                }),
            ))
            .await
            .expect("create session accepted by v2.5.1 contract");
        assert_eq!(
            created.structured_content.expect("sc")["result"]["data"]["id"],
            "ses_202"
        );

        let log = state.log.lock().expect("log").clone();
        let body = log.last().and_then(|r| r.body.clone()).expect("body");
        assert_eq!(body["location"]["directory"], "/Users/dev/project");
        assert_eq!(
            body["model"],
            json!({ "providerID": "anthropic", "id": "claude-sonnet-5-5" })
        );
        assert_eq!(body["parentID"], "ses_parent1");
        assert_eq!(body["id"], "ses_idem42");
        assert!(body.get("directory").is_none());

        let bad = disp
            .invoke(req(
                "opencode_create_session",
                json!({ "model": "no-provider" }),
            ))
            .await
            .expect_err("invalid model rejected");
        assert_eq!(bad.to_structured_json()["code"], "INVALID_MODEL");
        let bad_dir = disp
            .invoke(req(
                "opencode_create_session",
                json!({ "directory": "relative/dir" }),
            ))
            .await
            .expect_err("relative directory rejected");
        assert_eq!(bad_dir.to_structured_json()["code"], "INVALID_DIRECTORY");
        let bad_agent = disp
            .invoke(req("opencode_create_session", json!({ "agent": "  " })))
            .await
            .expect_err("empty agent rejected");
        assert_eq!(bad_agent.to_structured_json()["code"], "INVALID_AGENT");
        assert_eq!(
            state.log.lock().expect("log").len(),
            1,
            "invalid inputs must not reach the server"
        );
        // Custom agent names are free-form strings in the v2.5.1 spec (`Agent.ID`).
        disp.invoke(req(
            "opencode_create_session",
            json!({ "agent": "My Reviewer" }),
        ))
        .await
        .expect("custom agent name with a space is accepted");
        let log = state.log.lock().expect("log").clone();
        assert_eq!(log[1].body.as_ref().expect("body")["agent"], "My Reviewer");
    });
}

// opencode-connect-v2 AC-2: send_prompt sends a v2.5.1-valid body, switches the model first, and dry-run makes no request
#[test]
fn test_send_prompt_v2_contract_and_dry_run() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;

        let mut dry = req(
            "opencode_send_prompt",
            json!({ "session_id": "ses_202", "text": "Run tests", "model": "openai/gpt-5" }),
        );
        dry.dry_run = true;
        let preview = disp.invoke(dry).await.expect("dry-run prompt");
        let sc = preview.structured_content.expect("sc");
        assert_eq!(sc["dry_run"], true);
        assert_eq!(
            sc["result"]["preview_requests"].as_array().map(Vec::len),
            Some(2)
        );
        assert!(
            state.log.lock().expect("log").is_empty(),
            "dry-run must not call the server"
        );

        disp.invoke(req(
            "opencode_send_prompt",
            json!({
                "session_id": "ses_202",
                "text": "Run tests",
                "model": "openai/gpt-5",
                "delivery": "queue",
                "id": "msg_idem1"
            }),
        ))
        .await
        .expect("prompt accepted by v2.5.1 contract");

        let log = state.log.lock().expect("log").clone();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].path, "/api/session/ses_202/model");
        assert_eq!(
            log[0].body,
            Some(json!({ "model": { "providerID": "openai", "id": "gpt-5" } }))
        );
        assert_eq!(log[1].path, "/api/session/ses_202/prompt");
        assert_eq!(
            log[1].body,
            Some(json!({ "text": "Run tests", "delivery": "queue", "id": "msg_idem1" }))
        );
    });
}

// opencode-connect-v2 AC-3: wait_session returns idle, reports a long run as retryable OPENCODE_STILL_RUNNING, and set_model works
#[test]
fn test_wait_session_and_set_model() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;

        let idle = disp
            .invoke(req(
                "opencode_wait_session",
                json!({ "session_id": "ses_idle" }),
            ))
            .await
            .expect("wait idle");
        assert_eq!(idle.structured_content.expect("sc")["result"]["idle"], true);

        let busy = disp
            .invoke(req(
                "opencode_wait_session",
                json!({ "session_id": "ses_busy", "timeout_ms": 1000 }),
            ))
            .await
            .expect_err("busy session still running");
        let err = busy.to_structured_json();
        assert_eq!(err["code"], "OPENCODE_STILL_RUNNING");
        assert_eq!(err["retryable"], true);

        let switched = disp
            .invoke(req(
                "opencode_set_model",
                json!({ "session_id": "ses_202", "model": "anthropic/claude-opus-5-5" }),
            ))
            .await
            .expect("set model");
        assert_eq!(switched.structured_content.expect("sc")["applied"], true);

        let log = state.log.lock().expect("log").clone();
        assert!(log.iter().all(|r| r.method == "POST"));
        assert!(log[0].body.is_none(), "wait sends no body");
    });
}

// opencode-connect-v2 AC-4: list_permissions works and reply_permission requires out-of-band HITL approval before the request is sent
#[test]
fn test_permissions_require_hitl() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let approvals = Arc::new(ApprovalStore::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::clone(&approvals),
            Arc::clone(&sink),
        )
        .await;

        let listed = disp
            .invoke(req(
                "opencode_list_permissions",
                json!({ "session_id": "ses_202" }),
            ))
            .await
            .expect("list permissions");
        assert_eq!(
            listed.structured_content.expect("sc")["result"]["data"][0]["id"],
            "per_1"
        );

        let args = json!({
            "session_id": "ses_202",
            "request_id": "per_1",
            "decision": "reject",
            "message": "Not in scope"
        });
        let err = disp
            .invoke(req("opencode_reply_permission", args.clone()))
            .await
            .expect_err("reply requires approval");
        let approval_id = match err {
            DispatcherError::Policy(PolicyError::ApprovalRequired(challenge)) => {
                challenge.approval_id
            }
            other => panic!("expected ApprovalRequired, got {other:?}"),
        };
        assert!(
            !state
                .log
                .lock()
                .expect("log")
                .iter()
                .any(|r| r.path.ends_with("/reply")),
            "no reply may be sent before approval"
        );

        approvals
            .confirm(&approval_id)
            .expect("confirm out-of-band");
        let mut approved = req("opencode_reply_permission", args);
        approved.approval_id = Some(approval_id);
        disp.invoke(approved).await.expect("approved reply");

        let log = state.log.lock().expect("log").clone();
        let reply = log
            .iter()
            .find(|r| r.path.ends_with("/reply"))
            .expect("reply sent");
        assert_eq!(
            reply.body,
            Some(json!({ "decision": "reject", "message": "Not in scope" }))
        );

        let bad = disp
            .invoke(req(
                "opencode_reply_permission",
                json!({ "session_id": "ses_202", "request_id": "per_1", "decision": "maybe" }),
            ))
            .await
            .expect_err("unknown decision rejected by schema");
        assert!(matches!(bad, DispatcherError::Policy(_)));
    });
}

// opencode-connect-v2 AC-5: get_messages passes limit/order, interrupt sends no body with resume, default URL targets the v2.5 service port
#[test]
fn test_messages_interrupt_and_default_url() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;

        disp.invoke(req(
            "opencode_get_messages",
            json!({ "session_id": "ses_202", "limit": 1, "order": "desc" }),
        ))
        .await
        .expect("messages");
        disp.invoke(req(
            "opencode_interrupt_session",
            json!({ "session_id": "ses_202", "resume": true }),
        ))
        .await
        .expect("interrupt");

        let log = state.log.lock().expect("log").clone();
        assert_eq!(log[0].query.as_deref(), Some("limit=1&order=desc"));
        assert_eq!(log[1].path, "/api/session/ses_202/interrupt");
        assert_eq!(log[1].query.as_deref(), Some("resume=true"));
        assert!(log[1].body.is_none());

        // Default URL, behaviorally: without `opencode_url` the connector targets the
        // `opencode service` default. The outcome (connection refused in CI, 401 from a local
        // service) does not matter; the guest's request log names the target origin.
        let sink = Arc::new(BufferSink::new());
        let (default_disp, _reg_default) =
            build_dispatcher_with(None, "", Arc::new(ApprovalStore::new()), Arc::clone(&sink))
                .await;
        let _ = default_disp
            .invoke(req("opencode_list_sessions", json!({ "limit": 1 })))
            .await;
        assert!(
            sink.events().iter().any(|ev| serde_json::to_string(ev)
                .expect("json")
                .contains("GET http://127.0.0.1:49374/api/session")),
            "default request must target http://127.0.0.1:49374"
        );

        let manifest = ComponentManifest::parse_toml(
            &std::fs::read_to_string(
                workspace_root().join("components/opencode-connect/manifest.toml"),
            )
            .expect("read manifest"),
        )
        .expect("parse manifest");
        assert_eq!(manifest.version, "0.3.0");
        assert_eq!(
            manifest
                .effective_limits("opencode_wait_session")
                .timeout_ms,
            120_000
        );
    });
}

// opencode-connect-v2 AC-6: all emitted requests satisfy the v2.5.1 contract and credentials never leak into telemetry or errors
#[test]
fn test_contract_and_secret_redaction() {
    block_on(async {
        let (addr, state) = spawn_contract_mock().await;
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            format!("http://{addr}"),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;

        for (tool, args) in [
            (
                "opencode_list_sessions",
                json!({ "limit": 5, "search": "fix bug" }),
            ),
            ("opencode_get_session", json!({ "session_id": "ses_202" })),
            ("opencode_create_session", json!({ "title": "t" })),
            (
                "opencode_send_prompt",
                json!({ "session_id": "ses_202", "text": "go" }),
            ),
        ] {
            disp.invoke(req(tool, args))
                .await
                .unwrap_or_else(|e| panic!("{tool} violated the v2.5.1 contract: {e:?}"));
        }
        assert_eq!(state.log.lock().expect("log").len(), 4);

        // Wrong password: the server answers 401; neither the password nor its Base64 form may leak.
        let (bad_disp, _reg2) = build_dispatcher(
            format!("http://{addr}"),
            "wrong-pass-should-not-leak",
            Arc::new(ApprovalStore::new()),
            Arc::clone(&sink),
        )
        .await;
        let err = bad_disp
            .invoke(req("opencode_list_sessions", json!({})))
            .await
            .expect_err("unauthorized");
        let err_text = serde_json::to_string(&err.to_structured_json()).expect("json");
        assert!(!err_text.contains("wrong-pass-should-not-leak"));
        // The mock reflects the Authorization header; the guest must scrub the Base64 form.
        let wrong_b64 = "b3BlbmNvZGU6d3JvbmctcGFzcy1zaG91bGQtbm90LWxlYWs=";
        assert!(
            err_text.contains("[REDACTED]"),
            "reflected credential must be redacted: {err_text}"
        );
        assert!(!err_text.contains(wrong_b64));

        // Large upstream error bodies are truncated before they reach the tool error.
        let big = disp
            .invoke(req(
                "opencode_get_session",
                json!({ "session_id": "ses_huge" }),
            ))
            .await
            .expect_err("400");
        let big_text = serde_json::to_string(&big.to_structured_json()).expect("json");
        assert!(big_text.contains("truncated, 10000 bytes total"));
        assert!(
            big_text.len() < 4_000,
            "error must be truncated, got {} bytes",
            big_text.len()
        );

        for ev in sink.events() {
            let line = serde_json::to_string(&ev).expect("json");
            assert!(!line.contains(PASSWORD));
            assert!(!line.contains("wrong-pass-should-not-leak"));
            assert!(!line.contains(BASIC_AUTH.trim_start_matches("Basic ")));
            assert!(!line.contains(wrong_b64));
        }
    });
}

// opencode-connect-v2 AC-6: optional live check against a running OpenCode v2.5 service (skipped unless WASMCP_OPENCODE_LIVE_URL and WASMCP_OPENCODE_LIVE_PASSWORD are set)
#[test]
fn test_live_opencode_service_optional() {
    let (Ok(url), Ok(password)) = (
        std::env::var("WASMCP_OPENCODE_LIVE_URL"),
        std::env::var("WASMCP_OPENCODE_LIVE_PASSWORD"),
    ) else {
        eprintln!(
            "skipping live OpenCode test: WASMCP_OPENCODE_LIVE_URL / WASMCP_OPENCODE_LIVE_PASSWORD not set"
        );
        return;
    };
    block_on(async {
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) =
            build_dispatcher(url, &password, Arc::new(ApprovalStore::new()), sink).await;
        let listed = disp
            .invoke(req("opencode_list_sessions", json!({ "limit": 1 })))
            .await
            .expect("live list sessions");
        assert!(listed.structured_content.expect("sc")["result"]["data"].is_array());
    });
}

// opencode-connect-v2 AC-6: the contract mock rejects the pre-v2.5 request bodies that caused the original HTTP 400 failures
#[test]
fn test_contract_rejects_legacy_v02_bodies() {
    let raw = std::fs::read_to_string(
        workspace_root().join("crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json"),
    )
    .expect("read OpenAPI fixture");
    let spec: Value = serde_json::from_str(&raw).expect("parse fixture");

    let create = find_operation(&spec, "POST", "/api/session").expect("session.create");
    assert!(
        validate_body(
            &spec,
            create,
            Some(&json!({ "title": "t", "directory": "/tmp" }))
        )
        .is_err()
    );
    assert!(
        validate_body(
            &spec,
            create,
            Some(&json!({ "title": "t", "location": { "directory": "/tmp" } }))
        )
        .is_ok()
    );

    let prompt =
        find_operation(&spec, "POST", "/api/session/ses_1/prompt").expect("session.prompt");
    assert!(
        validate_body(
            &spec,
            prompt,
            Some(&json!({ "text": "x", "model": "openai/gpt-5" }))
        )
        .is_err()
    );
    assert!(validate_body(&spec, prompt, Some(&json!({ "text": "x" }))).is_ok());

    let interrupt =
        find_operation(&spec, "POST", "/api/session/ses_1/interrupt").expect("session.interrupt");
    assert!(validate_body(&spec, interrupt, Some(&json!({}))).is_err());
    assert!(validate_body(&spec, interrupt, None).is_ok());
}

// opencode-connect-v2 AC-7: the built wasm32-wasip2 component exports exactly the 11 documented tools with closed input schemas
#[test]
fn test_component_exports_documented_tool_surface() {
    block_on(async {
        let sink = Arc::new(BufferSink::new());
        let (disp, _reg) = build_dispatcher(
            "http://127.0.0.1:1".to_owned(),
            PASSWORD,
            Arc::new(ApprovalStore::new()),
            sink,
        )
        .await;
        let mut names: Vec<String> = disp
            .list_tools()
            .iter()
            .map(|t| t.metadata.name.clone())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "opencode_create_session",
                "opencode_delete_session",
                "opencode_get_messages",
                "opencode_get_session",
                "opencode_interrupt_session",
                "opencode_list_permissions",
                "opencode_list_sessions",
                "opencode_reply_permission",
                "opencode_send_prompt",
                "opencode_set_model",
                "opencode_wait_session",
            ]
        );
        for tool in disp.list_tools() {
            let schema: Value =
                serde_json::from_str(&tool.metadata.input_schema).expect("input schema JSON");
            assert_eq!(
                schema["additionalProperties"],
                Value::Bool(false),
                "{} must reject unknown parameters",
                tool.metadata.name
            );
        }
    });
}

// workspace-config-review-followups AC-6: the OpenAPI fixture digest equals the provenance recorded in the opencode-connect-v2 tech spec
#[test]
fn test_openapi_fixture_digest_matches_design() {
    let fixture = std::fs::read(
        workspace_root().join("crates/wasmcp-mcp/tests/fixtures/opencode-openapi-v2.5.1.json"),
    )
    .expect("fixture");
    let design =
        std::fs::read_to_string(workspace_root().join("docs/design/opencode-connect-v2.md"))
            .expect("tech spec");
    let digest = wasmcp_runtime::compute_sha256_hex(&fixture);
    assert!(
        design.contains(&format!("the fixture has SHA-256 `{digest}`")),
        "fixture digest {digest} is not recorded in docs/design/opencode-connect-v2.md"
    );
    let lib =
        std::fs::read_to_string(workspace_root().join("components/opencode-connect/src/lib.rs"))
            .expect("component source");
    assert!(
        lib.contains("Only this guest scrubs the Base64 form"),
        "Basic header note missing"
    );
}
