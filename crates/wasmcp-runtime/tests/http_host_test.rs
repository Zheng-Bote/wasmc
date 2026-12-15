use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::get;
use tokio::net::TcpListener;
use wasmcp_runtime::wasi::parse_outbound_allowlist;
use wasmcp_runtime::{HostHttpClient, HostHttpRequest};
use wasmcp_telemetry::Redactor;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

async fn spawn_test_server() -> SocketAddr {
    let app = Router::new()
        .route("/ok", get(|| async { (StatusCode::OK, "hello-host-http") }))
        .route(
            "/redirect",
            get(|| async {
                let mut h = HeaderMap::new();
                h.insert(
                    "location",
                    HeaderValue::from_static("http://169.254.169.254/latest/meta-data"),
                );
                (StatusCode::FOUND, h, "")
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                (StatusCode::OK, "late")
            }),
        )
        .route("/big", get(|| async { (StatusCode::OK, "X".repeat(2048)) }));

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

// agent-connectors AC-1: Host wasmcp:http/send enforces permissions.network.outbound, loopback wildcards only, blocks redirects and unallowlisted hosts, and redacts secrets
#[test]
fn test_host_http_enforces_egress_allowlist_redirects_and_redaction() {
    block_on(async {
        let addr = spawn_test_server().await;
        let client = HostHttpClient::new().expect("http client");
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let secret = "sk-super-secret-http-key";
        let redactor = Redactor::with_secrets([secret]);

        // 1. Wildcard port is rejected for non-loopback hosts.
        assert!(parse_outbound_allowlist(&["api.anthropic.com:*".to_owned()]).is_err());
        assert!(parse_outbound_allowlist(&["*:443".to_owned()]).is_err());

        // 2. Empty allowlist denies all outbound HTTP.
        let denied_empty = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/ok"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &[],
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect_err("empty allowlist denies request");
        assert!(denied_empty.contains("outbound HTTP denied"));
        assert!(denied_empty.contains(&format!("127.0.0.1:{}", addr.port())));
        assert!(denied_empty.contains("wasmcp install --allow-outbound <host:port>"));

        // 3. Unallowlisted host/port is denied.
        let exact_other = parse_outbound_allowlist(&["api.anthropic.com:443".to_owned()])
            .expect("valid exact entry");
        let denied_host = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/ok"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &exact_other,
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect_err("unallowlisted loopback port denied");
        assert!(denied_host.contains("outbound HTTP denied"));
        assert!(denied_host.contains(&format!("127.0.0.1:{}", addr.port())));
        assert!(denied_host.contains("wasmcp install --allow-outbound <host:port>"));

        // 4. Loopback wildcard (`127.0.0.1:*`) permits ephemeral localhost port.
        let loopback_allow =
            parse_outbound_allowlist(&["127.0.0.1:*".to_owned()]).expect("valid loopback wildcard");
        let ok_resp = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/ok"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &loopback_allow,
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect("allowlisted loopback succeeds");
        assert_eq!(ok_resp.status, 200);
        assert_eq!(ok_resp.body, "hello-host-http");

        // 5. Redirect responses (302 -> metadata IP) are strictly blocked (SSRF defense).
        let redirect_err = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/redirect"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &loopback_allow,
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect_err("redirect must be blocked");
        assert!(redirect_err.contains("redirect response (302) is blocked"));

        // 6. Non-HTTP schemes are denied and secrets in invalid URLs are scrubbed.
        let bad_scheme = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: "file:///etc/passwd".to_owned(),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &loopback_allow,
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect_err("file:// scheme denied");
        assert!(bad_scheme.contains("unsupported URL scheme"));

        let bad_url = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("not a url {secret}"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &loopback_allow,
                deadline,
                &cancel,
                &redactor,
            )
            .await
            .expect_err("malformed url rejected");
        assert!(!bad_url.contains(secret));
    });
}

// connector-loopback-ports AC-2: both egress refusals name host:port and `wasmcp install --allow-outbound <host:port>` without path, query, userinfo or credentials
#[test]
fn test_egress_refusal_names_address_and_allow_outbound_without_url_details() {
    block_on(async {
        let addr = spawn_test_server().await;
        let port = addr.port();
        let client = HostHttpClient::new().expect("http client");
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(5);
        let redactor = Redactor::new();
        let url =
            format!("http://user:path-secret@127.0.0.1:{port}/private/path?token=query-secret");
        let exact_other = parse_outbound_allowlist(&["api.anthropic.com:443".to_owned()])
            .expect("valid exact entry");

        for (label, allowlist) in [
            ("empty allowlist", Vec::new()),
            ("unlisted address", exact_other),
        ] {
            let err = client
                .send(
                    HostHttpRequest {
                        method: "GET".to_owned(),
                        url: url.clone(),
                        headers: Vec::new(),
                        secret_headers: Vec::new(),
                        body: None,
                        timeout_ms: None,
                    },
                    &allowlist,
                    deadline,
                    &cancel,
                    &redactor,
                )
                .await
                .expect_err(label);
            assert!(err.contains("outbound HTTP denied"), "{label}: {err}");
            assert!(
                err.contains(&format!("127.0.0.1:{port}")),
                "{label} refusal must name host:port: {err}"
            );
            assert!(
                err.contains("wasmcp install --allow-outbound <host:port>"),
                "{label} refusal must name the remedy: {err}"
            );
            for forbidden in [
                "user",
                "path-secret",
                "/private/path",
                "query-secret",
                "token=",
            ] {
                assert!(
                    !err.contains(forbidden),
                    "{label} refusal leaked `{forbidden}`: {err}"
                );
            }
        }
    });
}

// agent-connectors AC-2: Host wasmcp:http/send enforces timeouts, cooperative cancellation, and response size caps
#[test]
fn test_host_http_enforces_timeout_cancellation_and_size_cap() {
    block_on(async {
        let addr = spawn_test_server().await;
        let allowlist = parse_outbound_allowlist(&["127.0.0.1:*".to_owned()]).expect("allowlist");
        let redactor = Redactor::new();

        // 1. Timeout enforcement on slow endpoint.
        let client = HostHttpClient::new().expect("http client");
        let cancel = Arc::new(AtomicBool::new(false));
        let timeout_err = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/slow"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: Some(100),
                },
                &allowlist,
                Instant::now() + Duration::from_secs(5),
                &cancel,
                &redactor,
            )
            .await
            .expect_err("slow request times out");
        assert!(timeout_err.contains("timed out"));

        // 2. Cooperative cancellation aborts in-flight HTTP request promptly.
        let cancel_live = Arc::new(AtomicBool::new(false));
        let trigger = Arc::clone(&cancel_live);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            trigger.store(true, Ordering::SeqCst);
        });
        let cancel_err = client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/slow"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: Some(4000),
                },
                &allowlist,
                Instant::now() + Duration::from_secs(5),
                &cancel_live,
                &redactor,
            )
            .await
            .expect_err("cancelled request aborts");
        assert!(cancel_err.contains("cancelled"));

        // 3. Response size cap rejects oversized body cleanly.
        let small_client = HostHttpClient::with_max_response_bytes(512).expect("small client");
        let size_err = small_client
            .send(
                HostHttpRequest {
                    method: "GET".to_owned(),
                    url: format!("http://{addr}/big"),
                    headers: Vec::new(),
                    secret_headers: Vec::new(),
                    body: None,
                    timeout_ms: None,
                },
                &allowlist,
                Instant::now() + Duration::from_secs(5),
                &Arc::new(AtomicBool::new(false)),
                &redactor,
            )
            .await
            .expect_err("oversized body rejected");
        assert!(size_err.contains("maximum allowed size"));
    });
}
