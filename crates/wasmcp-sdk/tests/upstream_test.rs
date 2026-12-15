use wasmcp_sdk::{BaseUrl, shorten_error_body};

// strict-connector-urls AC-1: only plain http(s) addresses are accepted
#[test]
fn test_base_url_refuses_ambiguous_addresses() {
    for raw in [
        "",
        "/v1",
        "127.0.0.1:8000",
        "ftp://127.0.0.1",
        "http://",
        "http://:8000",
        "http://remote.example\\@127.0.0.1",
        "http://user:hunter2@127.0.0.1",
        "http://127.0.0.1?x=1",
        "http://127.0.0.1/admin#",
        "http://127.0.0.1/a b",
        "http://127.0.0.1/a\tb",
        "http://[::1",
        "http://[]",
        "http://[127.0.0.1]:8000",
        "http://[localhost]:8000",
        "http://[remote.example]:8000",
        "http://[::1%25lo0]:8000",
        "http://::1",
        "http://[::1]x:8000",
        "http://127.0.0.1:port",
        "http://127.0.0.1:+80",
        "http://127.0.0.1:",
        "http://127.0.0.1:65536",
        "http://127.0.0.1:80:80",
    ] {
        let err = BaseUrl::parse("some_url", raw).expect_err(raw);
        assert_eq!(err.code, "INVALID_CONFIG", "{raw}");
        assert!(
            !err.retryable && err.message.contains("`some_url`"),
            "{raw}"
        );
        assert!(!err.message.contains("hunter2"), "the value stays secret");
    }
}

// strict-connector-urls AC-1: loopback is recognised from the parsed host only
#[test]
fn test_base_url_loopback_and_origin() {
    for (raw, loopback, url, origin) in [
        (
            " http://127.0.0.1:8000/ ",
            true,
            "http://127.0.0.1:8000",
            "http://127.0.0.1:8000",
        ),
        (
            "HTTPS://LocalHost/v1//",
            true,
            "HTTPS://LocalHost/v1",
            "HTTPS://LocalHost",
        ),
        (
            "http://[::1]:80/x/y",
            true,
            "http://[::1]:80/x/y",
            "http://[::1]:80",
        ),
        (
            "http://[0:0:0:0:0:0:0:1]",
            true,
            "http://[0:0:0:0:0:0:0:1]",
            "http://[0:0:0:0:0:0:0:1]",
        ),
        (
            "https://openrouter.ai/api/v1",
            false,
            "https://openrouter.ai/api/v1",
            "https://openrouter.ai",
        ),
        (
            "http://127.0.0.1.example.com",
            false,
            "http://127.0.0.1.example.com",
            "http://127.0.0.1.example.com",
        ),
        (
            "http://localhost.:8000",
            false,
            "http://localhost.:8000",
            "http://localhost.:8000",
        ),
        (
            "http://0.0.0.0:8000",
            false,
            "http://0.0.0.0:8000",
            "http://0.0.0.0:8000",
        ),
    ] {
        let base = BaseUrl::parse("k", raw).expect(raw);
        assert_eq!(base.is_loopback(), loopback, "{raw}");
        assert_eq!(base.as_str(), url);
        assert_eq!(base.origin(), origin);
    }
    // Other spellings of loopback count as remote, so that a credential is required.
    for raw in [
        "http://127.1",
        "http://2130706433",
        "http://0x7f.0.0.1",
        "http://[::ffff:127.0.0.1]",
        "http://%6cocalhost",
        "http://localhost\u{200b}",
    ] {
        assert!(!BaseUrl::parse("k", raw).expect(raw).is_loopback(), "{raw}");
    }
}

// strict-connector-urls AC-3: long error answers are cut at a character boundary
#[test]
fn test_error_bodies_are_shortened() {
    assert_eq!(shorten_error_body("short"), "short");
    let cut = shorten_error_body(&format!("a{}", "ü".repeat(5000)));
    assert!(cut.len() < 2100, "{}", cut.len());
    assert!(cut.contains("truncated, 10001 bytes total"), "{cut}");
}

// strict-connector-urls AC-1: removing a path suffix never changes the host
#[test]
fn test_base_url_without_path_suffix() {
    for (raw, expected) in [
        ("http://127.0.0.1:8000/v1/", "http://127.0.0.1:8000"),
        ("http://127.0.0.1:8000//v1", "http://127.0.0.1:8000"),
        ("http://host/api/v1", "http://host/api"),
        ("http://host/v2", "http://host/v2"),
        ("http://v1", "http://v1"),
        ("http://v1/v1", "http://v1"),
    ] {
        let base = BaseUrl::parse("k", raw).expect(raw);
        assert_eq!(base.without_path_suffix("/v1"), expected, "{raw}");
    }
}
