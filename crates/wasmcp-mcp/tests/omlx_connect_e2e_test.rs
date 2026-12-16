//! `omlx-connect` through the real runtime against a mock oMLX server.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::ApprovalStore;
use wasmcp_runtime::{
    AccessLevel, ComponentManifest, InstallOptions, Registry, RiskAssessment, RiskClass,
    RuntimeEngine,
};
use wasmcp_telemetry::{BufferSink, TelemetrySink};

const KEY: &str = "omlx-test-key-51c7";

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn manifest_path() -> PathBuf {
    repo("components/omlx-connect/manifest.toml")
}

/// The release build, because the fuel limit is meant for it.
fn wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let target = repo("target/wasm-components");
        let out = Command::new("cargo")
            .args([
                "build",
                "--release",
                "--target",
                "wasm32-wasip2",
                "--manifest-path",
            ])
            .arg(repo("components/omlx-connect/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .output()
            .expect("cargo");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        target.join("wasm32-wasip2/release/wasmcp_omlx_connect.wasm")
    })
}

/// Method and path, `authorization` header and JSON body of a received request.
type Seen = Arc<Mutex<Vec<(String, Option<String>, Value)>>>;

async fn answer(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let auth = headers
        .get("authorization")
        .map(|v| v.to_str().expect("auth").to_owned());
    let request = format!("{method} {uri}");
    seen.lock()
        .expect("lock")
        .push((request.clone(), auth.clone(), body.clone()));
    let ok = |v: Value| (StatusCode::OK, v.to_string());
    match body["model"].as_str() {
        Some("missing") => {
            return (
                StatusCode::NOT_FOUND,
                format!("not found, sent {}", auth.unwrap_or_default()),
            );
        }
        Some("busy") => return (StatusCode::SERVICE_UNAVAILABLE, "busy".to_owned()),
        Some("limited") => return (StatusCode::TOO_MANY_REQUESTS, "ü".repeat(100_000)),
        Some("no-message") => return ok(json!({ "choices": [{}] })),
        Some("no-vector") => return ok(json!({ "data": [{ "index": 0 }] })),
        Some("text-vector") => {
            return ok(json!({ "data": [{ "index": 0, "embedding": "AAAA" }] }));
        }
        Some("same-index") => {
            let entry = json!({ "index": 0, "embedding": [0.5] });
            return ok(json!({ "data": [entry, entry] }));
        }
        Some("large") => {
            let vector: Vec<f64> = (1..=1024).map(|i| f64::from(i) / 92_821.0).collect();
            let count = body["input"].as_array().expect("input").len();
            let data: Vec<_> = (0..count)
                .map(|i| json!({ "index": i, "embedding": vector }))
                .collect();
            return ok(json!({ "data": data }));
        }
        Some("broken") => return (StatusCode::OK, "<html>".to_owned()),
        Some("empty") => return ok(json!({ "choices": [], "data": [] })),
        _ => {}
    }
    match request.as_str() {
        "GET /v1/models" => {
            ok(json!({ "object": "list", "data": [{ "id": "m1" }, { "id": "m2" }] }))
        }
        "GET /v1/models/status" => ok(json!({
            "final_ceiling": 48_000, "current_model_memory": 12,
            "models": [{
                "id": "m1", "model_path": "/Volumes/private/m1", "source_path": "/Users/x/m1",
                "loaded": true, "is_loading": false, "pinned": false, "model_type": "vlm",
                "estimated_size": 10, "actual_size": null, "max_context_window": 131_072,
                "max_tokens": 4096
            }]
        })),
        "POST /v1/chat/completions" => ok(json!({
            "model": body["model"],
            "choices": [{
                "message": { "role": "assistant", "content": "Hi", "reasoning_content": "thinking" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 3 }
        })),
        "POST /v1/embeddings" => ok(json!({
            "model": body["model"],
            "data": [
                { "index": 1, "embedding": [0.3, 0.4] },
                { "index": 0, "embedding": [0.1, 0.2] }
            ],
            "usage": { "prompt_tokens": 5 }
        })),
        "POST /v1/rerank" => ok(json!({
            "model": body["model"],
            "results": [
                { "index": 0, "relevance_score": 0.1 },
                { "index": 1, "relevance_score": 0.9 }
            ]
        })),
        _ => ok(json!({ "status": "ok" })),
    }
}

struct Host {
    dispatcher: Dispatcher,
    seen: Seen,
    sink: Arc<BufferSink>,
    _dir: TempDir,
}

impl Host {
    /// Installs the component for a new mock server. `{addr}` in a value is its address.
    async fn start(config: &[(&str, &str)]) -> Self {
        let seen = Seen::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let app = Router::new().fallback(answer).with_state(Arc::clone(&seen));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let dir = TempDir::new().expect("dir");
        let registry = Registry::open(dir.path()).expect("registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn TelemetrySink>).expect("engine"),
        );
        registry
            .install_with_options(
                &engine,
                wasm(),
                &manifest_path(),
                &InstallOptions {
                    extra_outbound: vec![addr.to_string()],
                    ..InstallOptions::default()
                },
            )
            .await
            .expect("install");
        let values: HashMap<_, _> = config
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    v.replace("{addr}", &addr.to_string()).into(),
                )
            })
            .collect();
        let dispatcher = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: None,
            workspace_config: None,
            host_config: HostConfigFile {
                programs: Default::default(),
                components: BTreeMap::from([("omlx-connect".to_owned(), values)]),
                remote_mcp: BTreeMap::new(),
                legacy_stdio: BTreeMap::new(),
                remote_a2a: BTreeMap::new(),
                limits: Default::default(),
                secrets: Default::default(),
                default_profile: None,
            },
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: Arc::clone(&sink) as Arc<dyn TelemetrySink>,
        })
        .expect("dispatcher");
        Self {
            dispatcher,
            seen,
            sink,
            _dir: dir,
        }
    }

    async fn invoke(&self, tool: &str, arguments: Value, dry_run: bool) -> Result<Value, Value> {
        self.dispatcher
            .invoke(DispatchRequest {
                request_id: Some("test".to_owned()),
                tool_name: tool.to_owned(),
                arguments,
                dry_run,
                approval_id: None,
                trace_id: None,
                parent_span_id: None,
                session_id: None,
            })
            .await
            .map(|out| out.structured_content.expect("structured"))
            .map_err(|e| e.to_structured_json())
    }

    async fn ok(&self, tool: &str, arguments: Value) -> Value {
        self.invoke(tool, arguments, false).await.expect(tool)
    }

    /// Returns the error text and `retryable`.
    async fn fails(&self, tool: &str, arguments: Value) -> (String, bool) {
        let err = self
            .invoke(tool, arguments, false)
            .await
            .expect_err("must fail");
        let retryable = err["retryable"].as_bool().expect("retryable");
        (err.to_string(), retryable)
    }

    fn take_requests(&self) -> Vec<(String, Option<String>, Value)> {
        std::mem::take(&mut *self.seen.lock().expect("lock"))
    }
}

const BASE: (&str, &str) = ("omlx_base_url", "http://{addr}/v1/");

// omlx-connect AC-1: the manifest permits only the local oMLX port, and the component exports exactly the specified tools
#[test]
fn test_omlx_manifest_and_tools() {
    let raw = fs::read_to_string(manifest_path()).expect("manifest");
    let manifest = ComponentManifest::parse_toml(&raw).expect("parse");
    let permissions = &manifest.permissions;
    assert_eq!(
        permissions.network.outbound,
        ["127.0.0.1:8000", "localhost:8000"]
    );
    assert_eq!(RiskAssessment::of(permissions).class, RiskClass::L2);
    assert_eq!(RiskAssessment::of(permissions).reasons.len(), 1);
    assert_eq!(manifest.config.secret_keys, ["omlx_api_key"]);
    assert!(manifest.config.required_keys.is_empty());
    block_on(async {
        let host = Host::start(&[BASE]).await;
        let mut tools: Vec<_> = host
            .dispatcher
            .list_tools()
            .into_iter()
            .map(|t| {
                assert!(!t.metadata.requires_approval);
                assert!(!t.metadata.input_schema.contains("api_key"));
                (
                    t.metadata.name,
                    t.metadata.access_level,
                    t.metadata.supports_dry_run,
                )
            })
            .collect();
        tools.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [
            ("omlx_chat", AccessLevel::Mutating, true),
            ("omlx_embed", AccessLevel::ReadOnly, false),
            ("omlx_list_models", AccessLevel::ReadOnly, false),
            ("omlx_load_model", AccessLevel::Mutating, true),
            ("omlx_model_status", AccessLevel::ReadOnly, false),
            ("omlx_rerank", AccessLevel::ReadOnly, false),
            ("omlx_unload_model", AccessLevel::Mutating, true),
        ]
        .map(|(name, level, dry_run)| (name.to_owned(), level, dry_run));
        assert_eq!(tools, expected);
    });
}

// omlx-connect AC-2: the read-only tools send the documented requests and return no host paths
#[test]
fn test_omlx_read_only_tools() {
    block_on(async {
        let host = Host::start(&[
            BASE,
            ("omlx_default_model", "default"),
            ("omlx_embed_model", "embedder"),
        ])
        .await;
        let out = host.ok("omlx_list_models", json!({})).await;
        assert_eq!(out["models"], json!(["m1", "m2"]));
        let out = host.ok("omlx_model_status", json!({})).await;
        assert_eq!(out["memory_limit"], 48_000);
        assert_eq!(out["memory_used"], 12);
        assert_eq!(out["models"][0]["id"], "m1");
        assert_eq!(out["models"][0]["loaded"], true);
        assert_eq!(out["models"][0]["max_context_window"], 131_072);
        assert!(!out.to_string().contains("/m1"), "{out}");
        let out = host
            .ok(
                "omlx_embed",
                json!({ "texts": ["a", "b"], "dimensions": 2 }),
            )
            .await;
        // In the order of the input, although the server answered in another order.
        assert_eq!(out["embeddings"], json!([[0.1, 0.2], [0.3, 0.4]]));
        assert_eq!(out["prompt_tokens"], 5);
        let out = host
            .ok(
                "omlx_rerank",
                json!({ "query": "q", "documents": ["a", "b"], "top_n": 2 }),
            )
            .await;
        assert_eq!(
            out["results"],
            json!([
                { "index": 1, "relevance_score": 0.9 },
                { "index": 0, "relevance_score": 0.1 }
            ])
        );
        let none = Value::Null;
        assert_eq!(
            host.take_requests(),
            [
                ("GET /v1/models", none.clone()),
                ("GET /v1/models/status", none),
                (
                    "POST /v1/embeddings",
                    json!({ "model": "embedder", "input": ["a", "b"], "encoding_format": "float", "dimensions": 2 })
                ),
                (
                    "POST /v1/rerank",
                    json!({ "model": "default", "query": "q", "documents": ["a", "b"], "return_documents": false, "top_n": 2 })
                ),
            ]
            .map(|(request, body)| (request.to_owned(), None, body))
        );
    });
}

// omlx-connect AC-3: load, unload and chat send nothing in a dry run, and a model name stays one path segment
#[test]
fn test_omlx_mutating_tools() {
    block_on(async {
        let host = Host::start(&[BASE]).await;
        let chat = json!({
            "prompt": "Hello", "system": "Be brief", "model": "m1", "temperature": 0.5,
            "max_tokens": 50, "enable_thinking": false, "json": true
        });
        let body = json!({
            "model": "m1", "stream": false, "temperature": 0.5, "max_tokens": 50,
            "enable_thinking": false, "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": "Be brief" },
                { "role": "user", "content": "Hello" }
            ]
        });
        let model = "org/m 1?x=../../admin";
        let path = "org%2Fm%201%3Fx%3D..%2F..%2Fadmin";
        for tool in ["load", "unload"] {
            let name = format!("omlx_{tool}_model");
            let out = host
                .invoke(&name, json!({ "model": model }), true)
                .await
                .expect("dry run");
            assert_eq!(out["dry_run"], true);
            assert_eq!(out["request"], format!("POST /v1/models/{path}/{tool}"));
        }
        let out = host
            .invoke("omlx_chat", chat.clone(), true)
            .await
            .expect("dry run");
        let planned: Value =
            serde_json::from_str(out["text"].as_str().expect("text")).expect("json");
        assert_eq!(planned, body);
        assert!(host.take_requests().is_empty());

        let out = host.ok("omlx_load_model", json!({ "model": model })).await;
        assert_eq!(out["dry_run"], false);
        host.ok("omlx_unload_model", json!({ "model": model }))
            .await;
        let out = host.ok("omlx_chat", chat).await;
        assert_eq!(out["text"], "Hi");
        assert_eq!(out["reasoning"], "thinking");
        assert_eq!(out["finish_reason"], "stop");
        assert_eq!(out["completion_tokens"], 3);
        let requests = host.take_requests();
        assert_eq!(requests[0].0, format!("POST /v1/models/{path}/load"));
        assert_eq!(requests[1].0, format!("POST /v1/models/{path}/unload"));
        assert_eq!(requests[2].2, body);
        for name in [".", "..", " "] {
            let (err, retryable) = host
                .fails("omlx_unload_model", json!({ "model": name }))
                .await;
            assert!(err.contains("INVALID_INPUT") && !retryable, "{err}");
        }
        assert!(host.take_requests().is_empty());
    });
}

// omlx-connect AC-4: the key is optional on loopback, required elsewhere, and never returned
#[test]
fn test_omlx_key_is_inserted_by_the_host() {
    block_on(async {
        let host = Host::start(&[BASE, ("omlx_api_key", KEY)]).await;
        host.ok("omlx_list_models", json!({})).await;
        let (err, _) = host
            .fails("omlx_chat", json!({ "prompt": "x", "model": "missing" }))
            .await;
        assert!(err.contains("[REDACTED]") && !err.contains(KEY), "{err}");
        for (_, auth, _) in host.take_requests() {
            assert_eq!(auth, Some(format!("Bearer {KEY}")));
        }
        assert!(!host.sink.lines().join("\n").contains(KEY));

        for url in [
            "https://omlx.example.com",
            "http://localhost.:8000",
            "http://127.0.0.1.example.com:8000",
        ] {
            let host = Host::start(&[("omlx_base_url", url)]).await;
            let (err, retryable) = host.fails("omlx_list_models", json!({})).await;
            assert!(err.contains("MISSING_CONFIG") && !retryable, "{url}: {err}");
            assert!(err.contains("omlx_api_key"), "{err}");
        }
    });
}

// omlx-connect AC-4: connector and host see the same target for every accepted base URL
#[test]
fn test_omlx_base_url_is_strict() {
    block_on(async {
        for url in ["HTTP://{addr}", "http://{addr}//v1/", " http://{addr}/ "] {
            let host = Host::start(&[("omlx_base_url", url)]).await;
            host.ok("omlx_list_models", json!({})).await;
            assert_eq!(host.take_requests()[0].0, "GET /v1/models", "{url}");
        }
        for url in [
            "http://remote.example:8000\\@127.0.0.1",
            "http://127.0.0.1@remote.example:8000",
            "http://{addr}/admin#",
            "http://{addr}?x=1",
            "http://{addr}/a b",
            "http://[::1",
            "http://[::1]x:8000",
            "http://127.0.0.1:port",
            "http://:8000",
            "ftp://{addr}",
            "{addr}",
            "/v1",
        ] {
            let host = Host::start(&[("omlx_base_url", url)]).await;
            let (err, retryable) = host.fails("omlx_list_models", json!({})).await;
            assert!(err.contains("INVALID_CONFIG") && !retryable, "{url}: {err}");
            assert!(host.take_requests().is_empty(), "{url}");
        }
        // Loopback without a key: only the allowlist of the host stops these.
        for url in ["http://[::1]:9", "http://[0:0:0:0:0:0:0:1]:9"] {
            let host = Host::start(&[("omlx_base_url", url)]).await;
            let (err, _) = host.fails("omlx_list_models", json!({})).await;
            assert!(err.contains("--allow-outbound"), "{url}: {err}");
        }
    });
}

// omlx-connect AC-2: embeddings close to the output limit fit into the fuel limit
#[test]
fn test_omlx_large_embeddings_fit_into_limits() {
    block_on(async {
        let host = Host::start(&[BASE]).await;
        let texts = vec!["text"; 11];
        let out = host
            .ok("omlx_embed", json!({ "texts": texts, "model": "large" }))
            .await;
        assert_eq!(
            out["embeddings"][10].as_array().expect("vector").len(),
            1024
        );
        let size = out.to_string().len();
        assert!((200_000..262_144).contains(&size), "{size}");
        // At least a third of the fuel stays in reserve.
        let fuel = host
            .sink
            .lines()
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok()?["fuel_consumed"].as_u64())
            .max()
            .expect("fuel");
        assert!(fuel < 40_000_000, "{fuel} for {size} bytes");
    });
}

// omlx-connect AC-5: stable error codes with the correct retry information
#[test]
fn test_omlx_error_codes() {
    block_on(async {
        let host = Host::start(&[BASE]).await;
        let chat = |model: &str| json!({ "prompt": "x", "model": model });
        for (tool, input, code, retryable) in [
            (
                "omlx_chat",
                json!({ "prompt": "x" }),
                "MISSING_MODEL",
                false,
            ),
            (
                "omlx_chat",
                json!({ "prompt": " ", "model": "m" }),
                "INVALID_INPUT",
                false,
            ),
            (
                "omlx_embed",
                json!({ "texts": [], "model": "m" }),
                "INVALID_INPUT",
                false,
            ),
            (
                "omlx_embed",
                json!({ "texts": ["a", " "], "model": "m" }),
                "INVALID_INPUT",
                false,
            ),
            (
                "omlx_rerank",
                json!({ "query": "q", "documents": [], "model": "m" }),
                "INVALID_INPUT",
                false,
            ),
            ("omlx_chat", chat("missing"), "OMLX_UPSTREAM_ERROR", false),
            ("omlx_chat", chat("busy"), "OMLX_UPSTREAM_TRANSIENT", true),
            (
                "omlx_chat",
                chat("limited"),
                "OMLX_UPSTREAM_TRANSIENT",
                true,
            ),
            (
                "omlx_chat",
                chat("no-message"),
                "OMLX_INVALID_RESPONSE",
                false,
            ),
            (
                "omlx_embed",
                json!({ "texts": ["a"], "model": "no-vector" }),
                "OMLX_INVALID_RESPONSE",
                false,
            ),
            (
                "omlx_embed",
                json!({ "texts": ["a"], "model": "text-vector" }),
                "OMLX_INVALID_RESPONSE",
                false,
            ),
            (
                "omlx_embed",
                json!({ "texts": ["a", "b"], "model": "same-index" }),
                "OMLX_INVALID_RESPONSE",
                false,
            ),
            (
                "omlx_rerank",
                json!({ "query": " ", "documents": ["a"], "model": "m" }),
                "INVALID_INPUT",
                false,
            ),
            ("omlx_chat", chat("broken"), "OMLX_INVALID_RESPONSE", false),
            ("omlx_chat", chat("empty"), "OMLX_INVALID_RESPONSE", false),
            (
                "omlx_embed",
                json!({ "texts": ["a"], "model": "empty" }),
                "OMLX_INVALID_RESPONSE",
                false,
            ),
        ] {
            let (err, got) = host.fails(tool, input).await;
            assert!(err.contains(code), "{code}: {err}");
            assert_eq!(got, retryable, "{code}");
            assert!(err.len() < 5000, "{code}: {} bytes", err.len());
        }
        // Nothing listens on the discard port; the allowlist refuses it before that.
        let host = Host::start(&[("omlx_base_url", "http://127.0.0.1:9")]).await;
        let (err, retryable) = host.fails("omlx_list_models", json!({})).await;
        assert!(err.contains("OMLX_HTTP_ERROR") && retryable, "{err}");
        assert!(err.contains("--allow-outbound"), "{err}");
        host.take_requests();
        for (tool, input) in [
            (
                "omlx_chat",
                json!({ "prompt": "x", "model": "m", "max_tokens": 0 }),
            ),
            (
                "omlx_embed",
                json!({ "texts": ["a"], "model": "m", "dimensions": 0 }),
            ),
            (
                "omlx_rerank",
                json!({ "query": "q", "documents": ["a"], "model": "m", "top_n": 0 }),
            ),
        ] {
            let (_, retryable) = host.fails(tool, input).await;
            assert!(!retryable, "{tool}");
        }
        assert!(host.take_requests().is_empty());
    });
}

// omlx-connect AC-6: the component README names every tool, port and configuration key
#[test]
fn test_omlx_readme_is_complete() {
    let readme = fs::read_to_string(repo("components/omlx-connect/README.md")).expect("readme");
    for needle in [
        "omlx_list_models",
        "omlx_model_status",
        "omlx_load_model",
        "omlx_unload_model",
        "omlx_chat",
        "omlx_embed",
        "omlx_rerank",
        "127.0.0.1:8000",
        "localhost:8000",
        "omlx_base_url",
        "omlx_api_key",
        "omlx_default_model",
        "omlx_embed_model",
        "omlx_rerank_model",
    ] {
        assert!(readme.contains(needle), "{needle}");
    }
}
