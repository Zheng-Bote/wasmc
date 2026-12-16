//! Fail-closed listeners, MCP Bearer token, constant-time comparison and body limits
//! (`docs/archive/prd/fail-closed-listeners.md`, ADR 0003).

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use wasmcp_dispatcher::{Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile};
use wasmcp_mcp::{
    A2aGateway, A2aGatewayConfig, AdminConfig, AdminServer, Exposure, ListenerKind,
    MAX_REQUEST_BODY_BYTES, SESSION_TOKEN_HEADER, StreamableHttpConfig, StreamableHttpServer,
    check_exposure, is_loopback,
};
use wasmcp_policy::{ApprovalStore, SessionStore, constant_time_token_eq};
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn addr(s: &str) -> SocketAddr {
    s.parse().expect("socket addr")
}

fn empty_dispatcher() -> (Arc<Dispatcher>, TempDir) {
    let reg_dir = TempDir::new().expect("reg dir");
    let sink = Arc::new(BufferSink::new());
    let dispatcher = Dispatcher::new(DispatcherConfig {
        registry: Registry::open(reg_dir.path()).expect("registry"),
        engine: Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        ),
        profile: None,
        workspace_dir: None,
        workspace_config: None,
        host_config: HostConfigFile::default(),
        approval_store: Arc::new(ApprovalStore::new()),
        guardrails: GuardrailConfig::default(),
        telemetry: sink,
    })
    .expect("dispatcher");
    (Arc::new(dispatcher), reg_dir)
}

async fn serve_mcp(config: StreamableHttpConfig) -> (String, TempDir) {
    let (dispatcher, keep) = empty_dispatcher();
    let server = StreamableHttpServer::with_config(dispatcher, config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mcp");
    let local = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = server.serve_listener(listener).await;
    });
    (format!("http://{local}/mcp"), keep)
}

const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

// fail-closed-listeners AC-1: MCP HTTP on a non-loopback address needs a Bearer or session tokens; loopback includes 127/8, ::1 and IPv4-mapped loopback
#[test]
fn test_mcp_exposure_rule() {
    for loopback in [
        "127.0.0.1:8080",
        "127.1.2.3:8080",
        "[::1]:8080",
        "[::ffff:127.0.0.1]:8080",
    ] {
        let a = addr(loopback);
        assert!(is_loopback(a.ip()), "{loopback}");
        assert_eq!(
            check_exposure(ListenerKind::McpHttp, a, false, false),
            Ok(Exposure::Loopback)
        );
    }
    for exposed in [
        "0.0.0.0:8080",
        "[::]:8080",
        "[0:0:0:0:0:0:0:0]:8080",
        "[::ffff:0.0.0.0]:8080",
        "[fe80::1]:8080",
        "[fe80::1%2]:8080",
        "192.0.2.10:8080",
        "[::ffff:192.0.2.10]:8080",
    ] {
        let a = addr(exposed);
        assert!(!is_loopback(a.ip()), "{exposed}");
        let err = check_exposure(ListenerKind::McpHttp, a, false, false).expect_err(exposed);
        assert!(
            err.contains("--mcp-bearer-token") && err.contains("--require-session-token"),
            "{err}"
        );
        assert_eq!(
            check_exposure(ListenerKind::McpHttp, a, true, false),
            Ok(Exposure::Authenticated)
        );
    }
}

// fail-closed-listeners AC-2: A2A on a non-loopback address needs --a2a-bearer-token
#[test]
fn test_a2a_exposure_rule() {
    let err = check_exposure(ListenerKind::A2a, addr("0.0.0.0:9000"), false, false)
        .expect_err("unauthenticated A2A");
    assert!(
        err.contains("--a2a-bearer-token") && err.contains("0.0.0.0:9000"),
        "{err}"
    );
    assert_eq!(
        check_exposure(ListenerKind::A2a, addr("0.0.0.0:9000"), true, false),
        Ok(Exposure::Authenticated)
    );
    assert_eq!(
        check_exposure(ListenerKind::A2a, addr("127.0.0.1:9000"), false, false),
        Ok(Exposure::Loopback)
    );
}

// fail-closed-listeners AC-4: --insecure-bind allows an unauthenticated non-loopback listener as an explicit override
#[test]
fn test_insecure_bind_override() {
    for kind in [ListenerKind::McpHttp, ListenerKind::A2a] {
        assert_eq!(
            check_exposure(kind, addr("0.0.0.0:1"), false, true),
            Ok(Exposure::InsecureOverride)
        );
        // Authentication wins over the override: no warning needed.
        assert_eq!(
            check_exposure(kind, addr("0.0.0.0:1"), true, true),
            Ok(Exposure::Authenticated)
        );
    }
}

// fail-closed-listeners AC-3: with --mcp-bearer-token, missing or wrong Bearer gets 401 on POST, GET and DELETE /mcp without echoing the token
#[test]
fn test_mcp_bearer_token_enforced() {
    block_on(async {
        let secret = "mcp-bearer-secret-4711";
        let (url, _keep) = serve_mcp(StreamableHttpConfig {
            bearer_token: Some(secret.to_owned()),
            ..StreamableHttpConfig::default()
        })
        .await;
        let http = reqwest::Client::new();

        for auth in [
            None,
            Some("Bearer wrong-token"),
            Some("Bearer mcp-bearer-secret-471"),
        ] {
            let mut req = http
                .post(&url)
                .header("content-type", "application/json")
                .body(LIST);
            if let Some(a) = auth {
                req = req.header("authorization", a);
            }
            let resp = req.send().await.expect("post");
            assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED, "{auth:?}");
            let body = resp.text().await.expect("body");
            assert!(!body.contains(secret), "token leaked: {body}");
        }
        for method in [reqwest::Method::GET, reqwest::Method::DELETE] {
            let resp = http
                .request(method.clone(), &url)
                .header("mcp-session-id", "x")
                .send()
                .await
                .expect("request");
            assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED, "{method}");
        }

        // The auth scheme is case-insensitive.
        for scheme in ["Bearer", "bearer", "BEARER"] {
            let ok = http
                .post(&url)
                .header("content-type", "application/json")
                .header("authorization", format!("{scheme} {secret}"))
                .body(LIST)
                .send()
                .await
                .expect("post");
            assert_eq!(ok.status(), reqwest::StatusCode::OK, "{scheme}");
            assert!(!ok.text().await.expect("body").contains(secret));
        }
    });
}

// fail-closed-listeners AC-3: with Bearer and session tokens, the session token must come via X-Wasmcp-Session-Token (two-layer model)
#[test]
fn test_mcp_bearer_with_session_token_header() {
    block_on(async {
        let secret = "mcp-bearer-two-layer";
        let sessions = Arc::new(SessionStore::new());
        let issued = sessions
            .issue(Duration::from_secs(60), None, None)
            .expect("issue session");
        let (url, _keep) = serve_mcp(StreamableHttpConfig {
            bearer_token: Some(secret.to_owned()),
            session_store: Some(Arc::clone(&sessions)),
            ..StreamableHttpConfig::default()
        })
        .await;
        let http = reqwest::Client::new();
        let post = |auth: String, session: Option<&str>| {
            let mut req = http
                .post(&url)
                .header("content-type", "application/json")
                .header("authorization", auth)
                .body(LIST);
            if let Some(s) = session {
                req = req.header(SESSION_TOKEN_HEADER, s);
            }
            req.send()
        };
        // Bearer alone is not enough while session tokens are enforced.
        let no_session = post(format!("Bearer {secret}"), None).await.expect("post");
        assert_eq!(no_session.status(), reqwest::StatusCode::UNAUTHORIZED);
        // A session token in the Authorization header does not replace the static Bearer.
        let session_as_bearer = post(format!("Bearer {}", issued.session_token), None)
            .await
            .expect("post");
        assert_eq!(
            session_as_bearer.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
        let both = post(format!("Bearer {secret}"), Some(&issued.session_token))
            .await
            .expect("post");
        assert_eq!(both.status(), reqwest::StatusCode::OK);
    });
}

// fail-closed-listeners AC-5: token comparison is equality on SHA-256 digests (constant time, no length short-cut)
// encrypted-secret-store AC-7: the comparison behind every bearer check uses `subtle`
#[test]
fn test_constant_time_token_eq() {
    assert!(constant_time_token_eq("s3cret-token", "s3cret-token"));
    assert!(!constant_time_token_eq("s3cret-token", "s3cret-tokeN"));
    assert!(!constant_time_token_eq("s3cret", "s3cret-token"));
    assert!(!constant_time_token_eq("", "s3cret-token"));
    assert!(!constant_time_token_eq("s3cret-token", ""));
    assert!(constant_time_token_eq("", ""));
}

// fail-closed-listeners AC-5: Admin and A2A Bearer checks keep their behavior for correct, wrong, empty and missing tokens
#[test]
fn test_admin_and_a2a_bearer_behavior_unchanged() {
    block_on(async {
        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: "admin-secret".to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::new(SessionStore::new()),
            Arc::new(ApprovalStore::new()),
        )
        .expect("admin");
        let admin_l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let admin_url = format!("http://{}/sessions", admin_l.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = admin.serve_listener(admin_l).await;
        });

        let (dispatcher, _keep) = empty_dispatcher();
        let a2a_l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a2a_addr = a2a_l.local_addr().expect("addr");
        let a2a = A2aGateway::with_config(
            dispatcher,
            A2aGatewayConfig {
                public_url: format!("http://{a2a_addr}/"),
                bearer_token: Some("a2a-secret".to_owned()),
                ..A2aGatewayConfig::default()
            },
        );
        tokio::spawn(async move {
            let _ = a2a.serve_listener(a2a_l).await;
        });
        let a2a_url = format!("http://{a2a_addr}/");
        let http = reqwest::Client::new();

        for (url, secret) in [(&admin_url, "admin-secret"), (&a2a_url, "a2a-secret")] {
            for auth in [
                None,
                Some("Bearer ".to_owned()),
                Some("Bearer wrong".to_owned()),
            ] {
                let mut req = http.get(url.as_str());
                if url == &a2a_url {
                    req = http.post(url.as_str()).json(
                        &json!({"jsonrpc":"2.0","id":1,"method":"tasks/get","params":{"id":"x"}}),
                    );
                }
                if let Some(a) = &auth {
                    req = req.header("authorization", a);
                }
                let resp = req.send().await.expect("request");
                assert_eq!(
                    resp.status(),
                    reqwest::StatusCode::UNAUTHORIZED,
                    "{url} {auth:?}"
                );
            }
            let mut ok = http.get(url.as_str());
            if url == &a2a_url {
                ok = http.post(url.as_str()).json(
                    &json!({"jsonrpc":"2.0","id":1,"method":"tasks/get","params":{"id":"x"}}),
                );
            }
            let resp = ok
                .header("authorization", format!("Bearer {secret}"))
                .send()
                .await
                .expect("request");
            assert_ne!(resp.status(), reqwest::StatusCode::UNAUTHORIZED, "{url}");
        }
    });
}

// fail-closed-listeners AC-6: MCP HTTP, A2A and Admin reject bodies above MAX_REQUEST_BODY_BYTES with 413; smaller bodies are parsed
// host-resource-bounds AC-6: request bodies over 1 MiB are refused with 413 by the MCP, A2A and Admin frontends
#[test]
fn test_request_body_limit_on_all_listeners() {
    block_on(async {
        assert_eq!(MAX_REQUEST_BODY_BYTES, 1024 * 1024);
        let (mcp_url, _keep) = serve_mcp(StreamableHttpConfig::default()).await;

        let (dispatcher, _keep2) = empty_dispatcher();
        let a2a_l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a2a_addr = a2a_l.local_addr().expect("addr");
        let a2a = A2aGateway::with_config(
            dispatcher,
            A2aGatewayConfig {
                public_url: format!("http://{a2a_addr}/"),
                ..A2aGatewayConfig::default()
            },
        );
        tokio::spawn(async move {
            let _ = a2a.serve_listener(a2a_l).await;
        });

        let admin = AdminServer::new(
            AdminConfig {
                bearer_token: "admin-secret".to_owned(),
                allowed_origins: Vec::new(),
            },
            Arc::new(SessionStore::new()),
            Arc::new(ApprovalStore::new()),
        )
        .expect("admin");
        let admin_l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let admin_url = format!("http://{}/sessions", admin_l.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = admin.serve_listener(admin_l).await;
        });

        let http = reqwest::Client::new();
        let too_big = vec![b' '; MAX_REQUEST_BODY_BYTES + 1];
        let fits = vec![b' '; MAX_REQUEST_BODY_BYTES - 1024];
        for url in [&mcp_url, &format!("http://{a2a_addr}/"), &admin_url] {
            let resp = http
                .post(url.as_str())
                .header("content-type", "application/json")
                .header("authorization", "Bearer admin-secret")
                .body(too_big.clone())
                .send()
                .await
                .expect("post too big");
            assert_eq!(
                resp.status(),
                reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                "{url}"
            );
            let resp = http
                .post(url.as_str())
                .header("content-type", "application/json")
                .header("authorization", "Bearer admin-secret")
                .body(fits.clone())
                .send()
                .await
                .expect("post fits");
            assert_ne!(
                resp.status(),
                reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                "{url}"
            );
        }
    });
}
