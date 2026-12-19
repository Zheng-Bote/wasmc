//! Secret handles and the two tool ABIs (feature `secret-handles`).

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::get;
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_runtime::http::{HostSecretHeader, SecretFormat};
use wasmcp_runtime::wasi::parse_outbound_allowlist;
use wasmcp_runtime::{
    CancellationHandle, ComponentManifest, ExecutionRequest, ExecutionResult, HostHttpClient,
    HostHttpRequest, HostHttpResponse, InvocationContext, Registry, RuntimeEngine, RuntimeError,
};
use wasmcp_telemetry::{BufferSink, Redactor};

const SECRET: &str = "handle-secret-4711";
/// Python: base64.b64encode(b"opencode:handle-secret-4711")
const BASIC: &str = "b3BlbmNvZGU6aGFuZGxlLXNlY3JldC00NzEx";

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(fut)
}

fn build(fixture: &str, file: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("root");
    let target_dir = root.join("target/wasm-fixtures");
    let output = Command::new("cargo")
        .args(["build", "--target", "wasm32-wasip2", "--manifest-path"])
        .arg(root.join(format!(
            "crates/wasmcp-runtime/tests/fixtures/{fixture}/Cargo.toml"
        )))
        .arg("--target-dir")
        .arg(&target_dir)
        .output()
        .expect("run cargo");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    target_dir.join("wasm32-wasip2/debug").join(file)
}

/// A component of the current ABI `0.4.0`.
fn current_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build("test-tool", "wasmcp_test_tool.wasm"))
}

/// A component of the frozen ABI `0.3.0`.
fn v03_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| build("dry-run-probe", "wasmcp_dry_run_probe.wasm"))
}

struct Host {
    _dir: TempDir,
    registry: Registry,
    engine: RuntimeEngine,
    sink: Arc<BufferSink>,
}

impl Host {
    fn new(wasm: &Path, outbound: &str) -> Self {
        let dir = TempDir::new().expect("dir");
        let registry = Registry::open(dir.path()).expect("registry");
        let sink = Arc::new(BufferSink::new());
        let engine = RuntimeEngine::new(sink.clone()).expect("engine");
        let manifest = dir.path().join("input.toml");
        fs::write(
            &manifest,
            format!(
                r#"
id = "probe"
version = "0.1.0"
component = "probe.wasm"

[permissions.network]
outbound = [{outbound}]

[config]
optional_keys = ["demo_token", "demo_url", "unset_token", "blank_token"]
secret_keys = ["demo_token", "unset_token", "blank_token"]
"#
            ),
        )
        .expect("manifest");
        block_on(registry.install(&engine, wasm, &manifest)).expect("install");
        Self {
            _dir: dir,
            registry,
            engine,
            sink,
        }
    }

    fn call(&self, tool: &str, input: &str) -> Result<ExecutionResult, RuntimeError> {
        block_on(self.call_async(tool, input, false))
    }

    async fn call_async(
        &self,
        tool: &str,
        input: &str,
        dry_run: bool,
    ) -> Result<ExecutionResult, RuntimeError> {
        self.engine
            .call_tool(ExecutionRequest {
                registry: &self.registry,
                component_id: "probe".to_owned(),
                tool_name: tool.to_owned(),
                input_json: input.to_owned(),
                context: InvocationContext {
                    trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_owned(),
                    span_id: "00f067aa0ba902b7".to_owned(),
                    parent_span_id: None,
                    correlation_id: None,
                    session_id: None,
                    agent_profile: None,
                    dry_run,
                },
                workspace_dir: None,
                host_config: HashMap::from([
                    ("demo_token".to_owned(), SECRET.into()),
                    ("demo_url".to_owned(), "http://readable".into()),
                    ("blank_token".to_owned(), "  ".into()),
                    ("foreign_token".to_owned(), "undeclared-value".into()),
                ]),
                cancel: CancellationHandle::new(),
                sqlite_overrides: Vec::new(),
            })
            .await
    }

    fn output(&self, tool: &str, input: &str) -> String {
        self.call(tool, input).expect("call").output_json
    }
}

/// Answers with the received `authorization` header in a response header and in the body.
async fn echo_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let app = Router::new().route(
        "/",
        get(move |headers: HeaderMap| {
            counter.fetch_add(1, Ordering::SeqCst);
            async move {
                let sent = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("nothing")
                    .to_owned();
                let expected = [format!("Bearer {SECRET}"), format!("Basic {BASIC}")];
                let mut out = HeaderMap::new();
                out.insert("x-echo", sent.parse().expect("header"));
                let exact = expected.contains(&sent);
                (
                    out,
                    format!("exact={exact} sent={sent} raw={SECRET} other=password=visible1"),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, hits)
}

// secret-handles AC-1: components of both ABIs install and run with the same limits and rules
#[test]
fn test_both_tool_abis_run() {
    let current = Host::new(current_wasm(), "");
    assert!(current.output("bump_counter", "{}").contains("count"));
    assert!(current.call("spin_forever", "{}").is_err());

    let old = Host::new(v03_wasm(), "");
    let err = old
        .call("probe_http", r#"{"url":"http://127.0.0.1:9/"}"#)
        .expect_err("no allowlist");
    let RuntimeError::Invocation { code, message, .. } = err else {
        panic!("unexpected error");
    };
    assert_eq!(code, "DENIED");
    assert!(message.contains("--allow-outbound"), "{message}");
    let dry = block_on(old.call_async("probe_http", r#"{"url":"http://127.0.0.1:9/"}"#, true))
        .expect_err("dry run")
        .to_string();
    assert!(dry.contains("denied during a dry run"), "{dry}");
}

// secret-handles AC-1: a component without a known tool interface is refused with both versions
#[test]
fn test_unknown_abi_is_refused_at_install() {
    let dir = TempDir::new().expect("dir");
    let registry = Registry::open(dir.path()).expect("registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");
    let wasm = dir.path().join("empty.wasm");
    // The smallest valid component: magic number, component version and layer, no sections.
    fs::write(&wasm, b"\0asm\x0d\0\x01\0").expect("wasm");
    let manifest = dir.path().join("input.toml");
    fs::write(
        &manifest,
        "id = \"empty\"\nversion = \"0.1.0\"\ncomponent = \"empty.wasm\"\n",
    )
    .expect("manifest");
    let err = block_on(registry.install(&engine, &wasm, &manifest))
        .expect_err("no tool interface")
        .to_string();
    assert!(err.contains("@0.4.0") && err.contains("@0.3.0"), "{err}");
}

// secret-handles AC-2: `secret_keys` accepts only declared keys that may hold a secret
#[test]
fn test_secret_keys_are_validated() {
    let parse = |config: &str| {
        ComponentManifest::parse_toml(&format!(
            "id = \"x\"\nversion = \"1\"\ncomponent = \"x.wasm\"\n[config]\n{config}"
        ))
    };
    let ok = parse("required_keys = [\"a_key\"]\noptional_keys = [\"b_token\", \"c_url\"]\nsecret_keys = [\"a_key\"]\n")
        .expect("valid");
    assert_eq!(ok.config.unprotected_credentials(), ["b_token"]);
    for (config, reason) in [
        ("secret_keys = [\"a_key\"]\n", "not declared"),
        (
            "optional_keys = [\"note\"]\nworkspace_overridable_keys = [\"note\"]\nsecret_keys = [\"note\"]\n",
            "workspace_overridable_keys",
        ),
        (
            "optional_keys = [\"x_mode\"]\nsecret_keys = [\"x_mode\"]\n",
            "never secret",
        ),
    ] {
        let err = parse(config).expect_err(config).to_string();
        assert!(err.contains(reason), "{err}");
    }
}

// secret-handles AC-3: a current component cannot read a secret, but learns whether it is set
#[test]
fn test_current_abi_cannot_read_secrets() {
    let host = Host::new(current_wasm(), "");
    let read = |key: &str| host.output("read_config", &format!(r#"{{"key":"{key}"}}"#));
    assert_eq!(read("demo_token"), r#"{"value":null}"#);
    assert_eq!(read("demo_url"), r#"{"value":"http://readable"}"#);
    // Importing the old interface does not help: the exported ABI decides.
    for (key, readable) in [("demo_token", false), ("demo_url", true)] {
        let out = host.output("read_old_config", &format!(r#"{{"key":"{key}"}}"#));
        assert_eq!(out, format!(r#"{{"readable":{readable}}}"#), "{key}");
    }
    let set = |key: &str| host.output("config_is_set", &format!(r#"{{"key":"{key}"}}"#));
    for (key, expected) in [
        ("demo_token", true),
        ("demo_url", true),
        ("unset_token", false),
        ("blank_token", false),
        ("foreign_token", false),
    ] {
        assert_eq!(set(key), format!(r#"{{"set":{expected}}}"#), "{key}");
    }
    assert!(
        !host
            .sink
            .lines()
            .join("\n")
            .contains("secret_read_deprecated")
    );
}

// secret-handles AC-4: an old component still reads the secret and causes exactly one warning
#[test]
fn test_old_abi_reads_secrets_with_warning() {
    let host = Host::new(v03_wasm(), "");
    let out = host.output("probe_config", r#"{"key":"demo_token"}"#);
    assert_eq!(out, format!(r#"{{"value":"{SECRET}"}}"#));
    host.output("probe_config", r#"{"key":"demo_url"}"#);
    let lines = host.sink.lines();
    let warnings: Vec<_> = lines
        .iter()
        .filter(|line| line.contains("secret_read_deprecated"))
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("demo_token"), "{warnings:?}");
    assert!(!lines.join("\n").contains(SECRET));
}

// secret-handles AC-5: the host inserts the exact header, and only for declared and set keys
// secret-handles AC-6: the component does not get the secret back from an echoing server
#[test]
fn test_component_uses_secret_without_seeing_it() {
    block_on(async {
        let (addr, hits) = echo_server().await;
        let wasm = tokio::task::spawn_blocking(current_wasm)
            .await
            .expect("build");
        let host = tokio::task::spawn_blocking(move || Host::new(wasm, &format!("\"{addr}\"")))
            .await
            .expect("host");
        for extra in ["", r#","username":"opencode""#] {
            let input = format!(r#"{{"url":"http://{addr}/","key":"demo_token"{extra}}}"#);
            let body = host
                .call_async("send_secret", &input, false)
                .await
                .expect("send")
                .output_json;
            assert!(body.contains("exact=true"), "{body}");
            assert!(body.contains("[REDACTED]"), "{body}");
            assert!(!body.contains(SECRET) && !body.contains(BASIC), "{body}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let other = "http://127.0.0.1:9/".to_owned();
        let this = format!("http://{addr}/");
        for (url, key, dry_run, reason) in [
            (&this, "demo_url", false, "not listed in"),
            (&this, "foreign_token", false, "not listed in"),
            (&this, "unset_token", false, "is not set"),
            (&this, "blank_token", false, "is not set"),
            (&other, "demo_token", false, "--allow-outbound"),
            (&this, "demo_token", true, "dry run"),
        ] {
            let input = format!(r#"{{"url":"{url}","key":"{key}"}}"#);
            let err = host
                .call_async("send_secret", &input, dry_run)
                .await
                .expect_err(reason)
                .to_string();
            assert!(err.contains(reason), "{err}");
            assert!(!err.contains(SECRET), "{err}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2, "a refused request was sent");
    });
}

async fn send(
    addr: SocketAddr,
    headers: &[(&str, &str)],
    secrets: &[(&str, &str, SecretFormat)],
) -> Result<HostHttpResponse, String> {
    HostHttpClient::new()
        .expect("client")
        .send(
            HostHttpRequest {
                method: "GET".to_owned(),
                url: format!("http://{addr}/"),
                headers: headers
                    .iter()
                    .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                    .collect(),
                secret_headers: secrets
                    .iter()
                    .map(|(name, secret, format)| HostSecretHeader {
                        name: (*name).to_owned(),
                        secret: (*secret).into(),
                        format: format.clone(),
                    })
                    .collect(),
                body: None,
                timeout_ms: None,
            },
            &parse_outbound_allowlist(&[addr.to_string()]).expect("allowlist"),
            Instant::now() + Duration::from_secs(5),
            &Arc::new(AtomicBool::new(false)),
            &Redactor::new(),
        )
        .await
}

// secret-handles AC-5: invalid, duplicate and connection headers are refused before sending
#[test]
fn test_bad_secret_headers_are_refused() {
    block_on(async {
        let (addr, hits) = echo_server().await;
        let bearer = || SecretFormat::Prefixed("Bearer ".to_owned());
        let basic = |user: &str| SecretFormat::Basic(user.to_owned());
        let auth = "authorization";
        for (headers, secrets) in [
            (vec![("Authorization", "x")], vec![(auth, SECRET, bearer())]),
            (
                vec![],
                vec![
                    (auth, SECRET, bearer()),
                    ("AUTHORIZATION", SECRET, bearer()),
                ],
            ),
            (vec![], vec![("host", SECRET, bearer())]),
            (vec![("Host", "other.example")], vec![]),
            (vec![("X-Forwarded-Host", "other.example")], vec![]),
            (vec![("Transfer-Encoding", "chunked")], vec![]),
            (
                vec![("Accept-Encoding", "gzip")],
                vec![(auth, SECRET, bearer())],
            ),
            (vec![("Range", "bytes=0-9")], vec![(auth, SECRET, bearer())]),
            (vec![], vec![(auth, "abc", bearer())]),
            (
                vec![],
                vec![(auth, SECRET, SecretFormat::Prefixed("x".repeat(65)))],
            ),
            (vec![], vec![(auth, SECRET, basic(&"x".repeat(257)))]),
            (vec![], vec![("Content-Length", SECRET, bearer())]),
            (vec![], vec![("bad name", SECRET, bearer())]),
            (vec![], vec![(auth, "handle-secret\n4711", bearer())]),
            (vec![], vec![(auth, SECRET, basic("a:b"))]),
        ] {
            let err = send(addr, &headers, &secrets).await.expect_err("refused");
            assert!(!err.contains("handle-secret"), "{err}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    });
}

// secret-handles AC-6: response headers and body lose the inserted secret and nothing else
#[test]
fn test_response_loses_only_inserted_secrets() {
    block_on(async {
        let (addr, _) = echo_server().await;
        let basic = SecretFormat::Basic("opencode".to_owned());
        let resp = send(addr, &[], &[("authorization", SECRET, basic)])
            .await
            .expect("send");
        let text = format!("{:?} {}", resp.headers, resp.body);
        assert!(text.contains("exact=true"), "{text}");
        assert!(text.contains("Basic [REDACTED]"), "{text}");
        assert!(text.contains("password=visible1"), "{text}");
        assert!(!text.contains(SECRET) && !text.contains(BASIC), "{text}");

        // Without a secret header the response is passed on unchanged.
        let resp = send(addr, &[], &[]).await.expect("send");
        assert!(resp.body.contains(SECRET), "{}", resp.body);
    });
}

// secret-handles AC-5: a secret does not leave unencrypted through a port permitted for HTTPS
#[test]
fn test_secret_is_not_sent_in_cleartext_to_port_443() {
    let addr: SocketAddr = "127.0.0.1:443".parse().expect("addr");
    let bearer = SecretFormat::Prefixed("Bearer ".to_owned());
    let err = block_on(async {
        HostHttpClient::new()
            .expect("client")
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: "http://127.0.0.1:443/".to_owned(),
                    headers: Vec::new(),
                    secret_headers: vec![HostSecretHeader {
                        name: "authorization".to_owned(),
                        secret: SECRET.into(),
                        format: bearer,
                    }],
                    body: None,
                    timeout_ms: None,
                },
                &parse_outbound_allowlist(&[addr.to_string()]).expect("allowlist"),
                Instant::now() + Duration::from_secs(5),
                &Arc::new(AtomicBool::new(false)),
                &Redactor::new(),
            )
            .await
    })
    .expect_err("refused");
    assert!(err.contains("https://"), "{err}");
}

// secret-handles AC-6: escaped secrets and header names with a secret do not reach the component
#[test]
fn test_escaped_secret_and_header_name_are_removed() {
    block_on(async {
        let quoted = r#"Pa"ss\word-9""#;
        let token = "MiXeD-token-9";
        let app = Router::new().route(
            "/",
            get(|headers: HeaderMap| async move {
                let key = headers["x-key"].to_str().expect("key").to_owned();
                let name = format!("x-{}", headers["x-token"].to_str().expect("token"));
                let mut out = HeaderMap::new();
                out.insert(
                    axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                    "1".parse().expect("value"),
                );
                (
                    out,
                    serde_json::json!({ "echo": key, "end": "\"" }).to_string(),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let plain = || SecretFormat::Prefixed(String::new());
        // Surrounding whitespace of the stored value is not sent.
        let padded = format!(" {quoted}\n");
        let resp = send(
            addr,
            &[],
            &[("x-key", &padded, plain()), ("x-token", token, plain())],
        )
        .await
        .expect("send");
        assert_eq!(resp.body, r#"{"echo":"[REDACTED]","end":"\""}"#);
        let names = format!("{:?}", resp.headers);
        assert!(!names.contains("mixed-token"), "{names}");
    });
}

// secret-handles AC-1: an agent gets neither host HTTP nor databases, whatever it imports
#[test]
fn test_agent_cannot_import_tool_capabilities() {
    let dir = TempDir::new().expect("dir");
    let registry = Registry::open(dir.path()).expect("registry");
    let engine = RuntimeEngine::new(Arc::new(BufferSink::new())).expect("engine");
    let manifest = dir.path().join("input.toml");
    fs::write(
        &manifest,
        "id = \"a\"\nversion = \"1\"\ncomponent = \"a.wasm\"\nkind = \"agent\"\n",
    )
    .expect("manifest");
    let err = block_on(registry.install(&engine, v03_wasm(), &manifest))
        .expect_err("refused")
        .to_string();
    assert!(err.contains("wasmcp:tool/"), "{err}");
}

fn repo_file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// secret-handles AC-7: the connectors declare their credentials and never read them
#[test]
fn test_connectors_never_read_their_credentials() {
    for (connector, keys) in [
        ("claude-connect", &["anthropic_api_key"][..]),
        ("ollama-connect", &["ollama_api_key"]),
        ("omlx-connect", &["omlx_api_key"]),
        (
            "opencode-connect",
            &["opencode_api_key", "opencode_password"],
        ),
        ("openrouter-connect", &["openrouter_api_key"]),
    ] {
        let manifest = repo_file(&format!("components/{connector}/manifest.toml"));
        let manifest = ComponentManifest::parse_toml(&manifest).expect(connector);
        assert_eq!(manifest.config.secret_keys, keys, "{connector}");
        assert!(manifest.config.unprotected_credentials().is_empty());
        let source = repo_file(&format!("components/{connector}/src/lib.rs"));
        for key in keys {
            assert!(
                !source.contains(&format!("config::get(\"{key}\")")),
                "{key}"
            );
            assert!(
                source.contains(&format!("config::is_set(\"{key}\")")),
                "{key}"
            );
        }
    }
}

// docs-slim-readme AC-4: reads docs/explanation/security-model.md since README.md is a landing page
// secret-handles AC-8: the documentation describes both ABI versions and the manifest field
#[test]
fn test_docs_describe_secret_handles() {
    for doc in [
        "docs/explanation/security-model.md",
        "CHANGELOG.md",
        "docs/arc42.md",
        "docs/requirements.md",
    ] {
        let text = repo_file(doc);
        for needle in [
            "wasmcp:tool@0.4.0",
            "wasmcp:tool@0.3.0",
            "secret_keys",
            "secret-headers",
        ] {
            assert!(text.contains(needle), "{doc} does not mention `{needle}`");
        }
    }
}
