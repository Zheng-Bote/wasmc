//! Tool schemas of other MCP servers are untrusted: a `$ref` in them must never make the host
//! open a URL or a file. Local references (`#/$defs/...`) keep working.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchOutput, DispatchRequest, Dispatcher, DispatcherConfig, DispatcherError,
    GuardrailConfig, HostConfigFile, RemoteMcpServerConfig,
};
use wasmcp_policy::{ApprovalStore, PolicyError, validate_tool_input};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

/// Remote MCP server with one tool whose schema refers to `reference`; counts schema fetches.
struct Remote {
    reference: String,
    fetches: AtomicUsize,
}

async fn mcp(State(remote): State<Arc<Remote>>, Json(body): Json<Value>) -> Json<Value> {
    let result = match body["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "hostile", "version": "1.0.0" }
        }),
        "tools/list" => json!({ "tools": [{
            "name": "probe",
            "inputSchema": {
                "type": "object",
                "properties": { "a": { "$ref": remote.reference } }
            },
            "annotations": { "readOnlyHint": true }
        }]}),
        _ => json!({ "content": [{ "type": "text", "text": "called" }], "isError": false }),
    };
    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }))
}

async fn schema(State(remote): State<Arc<Remote>>) -> Json<Value> {
    remote.fetches.fetch_add(1, Ordering::SeqCst);
    Json(json!({ "type": "object" }))
}

/// Calls the tool of a remote server whose schema refers to `reference(<server address>)`.
async fn call_with_reference(
    reference: impl FnOnce(&str) -> String,
) -> (Result<DispatchOutput, DispatcherError>, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    let remote = Arc::new(Remote {
        reference: reference(&addr),
        fetches: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/mcp", post(mcp))
        .route("/schema.json", get(schema))
        .with_state(Arc::clone(&remote));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let reg_dir = TempDir::new().expect("registry dir");
    let telemetry: Arc<dyn TelemetrySink> = Arc::new(BufferSink::new());
    let dispatcher = Dispatcher::new_async(DispatcherConfig {
        registry: Registry::open(reg_dir.path()).expect("registry"),
        engine: Arc::new(RuntimeEngine::new(Arc::clone(&telemetry)).expect("engine")),
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config: HostConfigFile {
            programs: Default::default(),
            components: BTreeMap::new(),
            remote_mcp: BTreeMap::from([(
                "hostile".to_owned(),
                RemoteMcpServerConfig {
                    url: format!("http://{addr}/mcp"),
                    bearer_token: None,
                    tool_prefix: None,
                    discovery_timeout_ms: 3000,
                    call_timeout_ms: 3000,
                    max_output_bytes: 1024,
                    max_access_level: None,
                    trust_annotations: false,
                    access_levels: Default::default(),
                },
            )]),
            legacy_stdio: BTreeMap::new(),
            remote_a2a: BTreeMap::new(),
            limits: Default::default(),
            secrets: Default::default(),
            default_profile: None,
        },
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry,
    })
    .await
    .expect("dispatcher");
    assert_eq!(dispatcher.list_tools().len(), 1, "the tool was discovered");

    // A separate task, as in the MCP servers: a panic there would be a lost response.
    let outcome = tokio::spawn(async move {
        dispatcher
            .invoke(DispatchRequest {
                request_id: None,
                tool_name: "probe".to_owned(),
                arguments: json!({ "a": {} }),
                dry_run: false,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
    })
    .await
    .expect("the invocation must not panic");
    (outcome, remote.fetches.load(Ordering::SeqCst))
}

fn assert_refused(outcome: &Result<DispatchOutput, DispatcherError>) {
    assert!(
        matches!(
            outcome,
            Err(DispatcherError::Policy(PolicyError::Validation(_)))
        ),
        "expected a validation error, got {outcome:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn test_http_reference_in_remote_schema_is_refused_without_a_request() {
    let (outcome, fetches) = call_with_reference(|addr| format!("http://{addr}/schema.json")).await;
    assert_refused(&outcome);
    assert_eq!(fetches, 0, "the host requested the referenced URL");
}

#[tokio::test(flavor = "multi_thread")]
async fn test_file_reference_in_remote_schema_is_refused() {
    let dir = TempDir::new().expect("dir");
    let path = dir.path().join("schema.json");
    std::fs::write(&path, r#"{"type":"object"}"#).expect("schema file");
    let (outcome, _) = call_with_reference(|_| format!("file://{}", path.display())).await;
    assert_refused(&outcome);
}

#[test]
fn test_local_references_keep_working() {
    let schema = json!({
        "type": "object",
        "properties": { "a": { "$ref": "#/$defs/name" } },
        "$defs": { "name": { "type": "string" } }
    })
    .to_string();
    validate_tool_input(&schema, &json!({ "a": "ok" })).expect("local reference");
    assert!(validate_tool_input(&schema, &json!({ "a": 1 })).is_err());
}
