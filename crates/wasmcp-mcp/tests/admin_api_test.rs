use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile};
use wasmcp_mcp::{
    A2aGateway, A2aGatewayConfig, AdminConfig, AdminServer, SESSION_TOKEN_HEADER,
    StreamableHttpConfig, StreamableHttpServer,
};
use wasmcp_policy::{ApprovalStore, SessionStore};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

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

fn memory_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let manifest_path = root.join("components/memory/Cargo.toml");
        let target_dir = root.join("target/wasm-components");
        let output = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                manifest_path.to_str().expect("utf8"),
                "--target",
                "wasm32-wasip2",
                "--target-dir",
                target_dir.to_str().expect("utf8"),
            ])
            .output()
            .expect("build memory");
        assert!(
            output.status.success(),
            "memory build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target_dir.join("wasm32-wasip2/debug/wasmcp_memory.wasm")
    })
    .as_path()
}

// v03-admin-api-and-signing AC-3: AdminServer enforces Bearer 401 & Origin 403 and serves session CRUD and out-of-band HITL confirmation
#[test]
fn test_admin_server_auth_origin_sessions_and_hitl_confirm() {
    block_on(async {
        let sessions = Arc::new(SessionStore::new());
        let approvals = Arc::new(ApprovalStore::new());
        let admin_secret = "admin-api-key-super-secret-777";

        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: admin_secret.to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::clone(&sessions),
            Arc::clone(&approvals),
        )
        .expect("admin server");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind admin");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = admin.serve_listener(listener).await;
        });

        let http = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Missing Bearer token -> 401 Unauthorized
        let unauth = http
            .get(format!("{base}/sessions"))
            .send()
            .await
            .expect("unauth");
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 2. Untrusted Origin -> 403 Forbidden
        let bad_origin = http
            .get(format!("{base}/sessions"))
            .header("Origin", "https://attacker.example")
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("bad origin");
        assert_eq!(bad_origin.status(), reqwest::StatusCode::FORBIDDEN);
        let second_origin = http
            .get(format!("{base}/sessions"))
            .header("Origin", "http://localhost")
            .header("Origin", "https://attacker.example")
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("second origin");
        assert_eq!(second_origin.status(), reqwest::StatusCode::FORBIDDEN);

        // 3. POST /sessions creates short-TTL session (201 Created)
        let created_resp = http
            .post(format!("{base}/sessions"))
            .bearer_auth(admin_secret)
            .json(&json!({ "ttl_secs": 120, "label": "agent-run-1", "agent_profile": "fixer" }))
            .send()
            .await
            .expect("create session");
        assert_eq!(created_resp.status(), reqwest::StatusCode::CREATED);
        let created: Value = created_resp.json().await.expect("json");
        let session_id = created["session_id"].as_str().expect("sid").to_owned();
        let session_token = created["session_token"].as_str().expect("token").to_owned();
        assert!(session_token.starts_with("wsess_"));

        // 4. GET /sessions lists active summary and never returns raw session_token
        let list_text = http
            .get(format!("{base}/sessions"))
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("list")
            .text()
            .await
            .expect("text");
        assert!(list_text.contains(&session_id));
        assert!(!list_text.contains(&session_token));

        // 5. POST /approvals/{approval_id}/confirm confirms HITL challenge out-of-band
        let challenge = approvals
            .issue(
                "delete_session",
                &json!({ "session_id": "old" }),
                None,
                std::time::Duration::from_secs(60),
                "confirm delete".to_owned(),
            )
            .expect("issue challenge");
        let confirm_resp = http
            .post(format!(
                "{base}/approvals/{}/confirm",
                challenge.approval_id
            ))
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("confirm");
        assert_eq!(confirm_resp.status(), reqwest::StatusCode::OK);
        approvals
            .verify_and_consume(
                &challenge.approval_id,
                "delete_session",
                &json!({ "session_id": "old" }),
                None,
            )
            .expect("approval confirmed via Admin API");

        // 6. DELETE /sessions/{id} revokes session immediately
        let del_resp = http
            .delete(format!("{base}/sessions/{session_id}"))
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("delete session");
        assert_eq!(del_resp.status(), reqwest::StatusCode::OK);
        assert!(sessions.validate(&session_token).is_err());
    });
}

// v03-admin-api-and-signing AC-4: Two-layer auth enforces AdminServer-issued session_tokens across both StreamableHttpServer and A2aGateway (401 + -32002 on missing/revoked, session_id propagated when valid)
#[test]
fn test_two_layer_session_auth_across_mcp_http_and_a2a_gateway() {
    block_on(async {
        let reg_dir = TempDir::new().expect("reg dir");
        let registry = Registry::open(reg_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        registry
            .install(
                &engine,
                memory_wasm(),
                &workspace_root().join("components/memory/manifest.toml"),
            )
            .await
            .expect("install memory");

        let sessions = Arc::new(SessionStore::new());
        let approvals = Arc::new(ApprovalStore::new());
        let dispatcher = Arc::new(
            Dispatcher::new(DispatcherConfig {
                registry,
                engine,
                profile: None,
                workspace_dir: None,
                workspace_config: None,
                host_config: HostConfigFile::default(),
                approval_store: Arc::clone(&approvals),
                guardrails: GuardrailConfig::default(),
                telemetry: sink,
            })
            .expect("dispatcher"),
        );

        let admin_secret = "admin-two-layer-secret";
        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: admin_secret.to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::clone(&sessions),
            Arc::clone(&approvals),
        )
        .expect("admin");
        let admin_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind admin");
        let admin_addr = admin_listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = admin.serve_listener(admin_listener).await;
        });

        let mcp = StreamableHttpServer::with_config(
            Arc::clone(&dispatcher),
            StreamableHttpConfig {
                allowed_origins: Vec::new(),
                session_store: Some(Arc::clone(&sessions)),
                bearer_token: None,
            },
        );
        let mcp_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mcp");
        let mcp_addr = mcp_listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = mcp.serve_listener(mcp_listener).await;
        });

        let a2a_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a2a");
        let a2a_addr = a2a_listener.local_addr().expect("addr");
        let a2a = A2aGateway::with_config(
            Arc::clone(&dispatcher),
            A2aGatewayConfig {
                public_url: format!("http://{a2a_addr}/"),
                session_store: Some(Arc::clone(&sessions)),
                ..A2aGatewayConfig::default()
            },
        );
        tokio::spawn(async move {
            let _ = a2a.serve_listener(a2a_listener).await;
        });

        let http = reqwest::Client::new();
        let mcp_url = format!("http://{mcp_addr}/mcp");
        let a2a_url = format!("http://{a2a_addr}/");

        // 1. Both MCP HTTP and A2A reject missing session token with 401 + JSON-RPC -32002
        let mcp_unauth = http
            .post(&mcp_url)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await
            .expect("mcp unauth");
        assert_eq!(mcp_unauth.status(), reqwest::StatusCode::UNAUTHORIZED);
        let mcp_err: Value = mcp_unauth.json().await.expect("json");
        assert_eq!(mcp_err["error"]["code"], -32002);

        let a2a_unauth = http
            .post(&a2a_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "get_session_id" },
                    "message": { "role": "user", "parts": [{ "kind": "text", "text": "{}" }] }
                }
            }))
            .send()
            .await
            .expect("a2a unauth");
        assert_eq!(a2a_unauth.status(), reqwest::StatusCode::UNAUTHORIZED);
        let a2a_err: Value = a2a_unauth.json().await.expect("json");
        assert_eq!(a2a_err["error"]["code"], -32002);

        // 2. Mint scoped session via Admin API
        let issued: Value = http
            .post(format!("http://{admin_addr}/sessions"))
            .bearer_auth(admin_secret)
            .json(&json!({ "ttl_secs": 120, "label": "scoped-client" }))
            .send()
            .await
            .expect("mint")
            .json()
            .await
            .expect("json");
        let sid = issued["session_id"].as_str().expect("sid").to_owned();
        let token = issued["session_token"].as_str().expect("tok").to_owned();

        // 3. Valid session_token succeeds on MCP HTTP and propagates `session_id` into `get_session_id`
        let mcp_ok: Value = http
            .post(&mcp_url)
            .header(SESSION_TOKEN_HEADER, &token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "get_session_id", "arguments": {} }
            }))
            .send()
            .await
            .expect("mcp ok")
            .json()
            .await
            .expect("json");
        assert_eq!(mcp_ok["result"]["isError"], false);
        assert_eq!(mcp_ok["result"]["structuredContent"]["session_id"], sid);

        // 4. Valid session_token succeeds on A2A Gateway and propagates `session_id`
        let a2a_ok: Value = http
            .post(&a2a_url)
            .header(SESSION_TOKEN_HEADER, &token)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "message/send",
                "params": {
                    "metadata": { "skill": "get_session_id" },
                    "message": { "role": "user", "parts": [{ "kind": "text", "text": "{}" }] }
                }
            }))
            .send()
            .await
            .expect("a2a ok")
            .json()
            .await
            .expect("json");
        assert_eq!(a2a_ok["result"]["status"]["state"], "completed");
        assert_eq!(
            a2a_ok["result"]["artifacts"][0]["parts"][1]["data"]["session_id"],
            sid
        );

        // 5. Revoke session via Admin API -> both MCP and A2A immediately reject with 401
        let del = http
            .delete(format!("http://{admin_addr}/sessions/{sid}"))
            .bearer_auth(admin_secret)
            .send()
            .await
            .expect("revoke");
        assert_eq!(del.status(), reqwest::StatusCode::OK);

        let mcp_revoked = http
            .post(&mcp_url)
            .header(SESSION_TOKEN_HEADER, &token)
            .json(&json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}))
            .send()
            .await
            .expect("mcp revoked");
        assert_eq!(mcp_revoked.status(), reqwest::StatusCode::UNAUTHORIZED);

        let a2a_revoked = http
            .post(&a2a_url)
            .header(SESSION_TOKEN_HEADER, &token)
            .json(&json!({"jsonrpc":"2.0","id":5,"method":"tasks/list","params":{}}))
            .send()
            .await
            .expect("a2a revoked");
        assert_eq!(a2a_revoked.status(), reqwest::StatusCode::UNAUTHORIZED);
    });
}

// hitl-two-sided-decisions AC-4: the Admin API lists pending approvals and rejects them behind Bearer and Origin checks
#[test]
fn test_admin_lists_and_rejects_approvals() {
    block_on(async {
        let approvals = Arc::new(ApprovalStore::new());
        let secret = "admin-approvals-secret-123";
        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: secret.to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::new(SessionStore::new()),
            Arc::clone(&approvals),
        )
        .expect("admin server");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = admin.serve_listener(listener).await;
        });
        let http = reqwest::Client::new();
        let base = format!("http://{addr}");

        let challenge = approvals
            .issue(
                "wipe",
                &json!({ "target": "prod" }),
                Some("fixer"),
                std::time::Duration::from_secs(60),
                "destructive".to_owned(),
            )
            .expect("issue");
        let id = challenge.approval_id.clone();

        // Unauthenticated and foreign-origin requests are refused on the new routes too.
        let unauth = http
            .get(format!("{base}/approvals"))
            .send()
            .await
            .expect("get");
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);
        let unauth_reject = http
            .post(format!("{base}/approvals/{id}/reject"))
            .send()
            .await
            .expect("post");
        assert_eq!(unauth_reject.status(), reqwest::StatusCode::UNAUTHORIZED);
        let foreign = http
            .post(format!("{base}/approvals/{id}/reject"))
            .header("Origin", "https://attacker.example")
            .bearer_auth(secret)
            .send()
            .await
            .expect("post");
        assert_eq!(foreign.status(), reqwest::StatusCode::FORBIDDEN);

        let list: Value = http
            .get(format!("{base}/approvals"))
            .bearer_auth(secret)
            .send()
            .await
            .expect("list")
            .json()
            .await
            .expect("json");
        assert_eq!(list["approvals"][0]["approval_id"], id.as_str());
        assert_eq!(list["approvals"][0]["state"], "pending");
        assert_eq!(list["approvals"][0]["tool"], "wipe");

        let reject = http
            .post(format!("{base}/approvals/{id}/reject"))
            .bearer_auth(secret)
            .send()
            .await
            .expect("reject");
        assert_eq!(reject.status(), reqwest::StatusCode::OK);
        let confirm = http
            .post(format!("{base}/approvals/{id}/confirm"))
            .bearer_auth(secret)
            .send()
            .await
            .expect("confirm");
        assert_eq!(confirm.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(
            approvals
                .verify_and_consume(&id, "wipe", &json!({ "target": "prod" }), Some("fixer"))
                .expect_err("rejected")
                .to_string()
                .contains("rejected by the operator")
        );
        let unknown = http
            .post(format!("{base}/approvals/does-not-exist/reject"))
            .bearer_auth(secret)
            .send()
            .await
            .expect("reject unknown");
        assert_eq!(unknown.status(), reqwest::StatusCode::BAD_REQUEST);
    });
}

// dry-run-hitl-waiver AC-5: GET /approvals shows whether each challenge is for a dry run
#[test]
fn test_admin_lists_approval_mode() {
    block_on(async {
        let approvals = Arc::new(ApprovalStore::new());
        let secret = "admin-mode-secret-456";
        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: secret.to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::new(SessionStore::new()),
            Arc::clone(&approvals),
        )
        .expect("admin server");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = admin.serve_listener(listener).await;
        });
        let ttl = std::time::Duration::from_secs(60);
        let dry = approvals
            .issue_for_mode("wipe", &json!({}), None, true, ttl, "dry run")
            .expect("issue dry")
            .approval_id;
        let real = approvals
            .issue_for_mode("wipe", &json!({}), None, false, ttl, "real")
            .expect("issue real")
            .approval_id;

        let list: Value = reqwest::Client::new()
            .get(format!("http://{addr}/approvals"))
            .bearer_auth(secret)
            .send()
            .await
            .expect("list")
            .json()
            .await
            .expect("json");
        let mode_of = |id: &str| {
            list["approvals"]
                .as_array()
                .expect("array")
                .iter()
                .find(|e| e["approval_id"] == id)
                .map(|e| e["dry_run"].clone())
        };
        assert_eq!(mode_of(&dry), Some(Value::Bool(true)));
        assert_eq!(mode_of(&real), Some(Value::Bool(false)));
    });
}
