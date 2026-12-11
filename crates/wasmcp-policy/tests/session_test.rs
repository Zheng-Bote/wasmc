use std::time::Duration;

use wasmcp_policy::{PolicyError, SessionStore};

// v03-admin-api-and-signing AC-2: SessionStore issues CSPRNG short-TTL opaque tokens, enforces expiry and revocation with SessionError, and redacts raw tokens from Debug and listings
#[test]
fn test_session_store_lifecycle_expiry_revocation_and_redaction() {
    let store = SessionStore::new();

    // Invalid TTLs rejected
    assert!(matches!(
        store.issue(Duration::ZERO, None, None),
        Err(PolicyError::Session(_))
    ));

    // Issue active session
    let issued = store
        .issue(
            Duration::from_secs(60),
            Some("ci-runner".to_owned()),
            Some("analyzer".to_owned()),
        )
        .expect("issue session");
    assert!(issued.session_id.starts_with("sid_"));
    assert!(issued.session_token.starts_with("wsess_"));

    // Debug never exposes raw token
    let issued_dbg = format!("{issued:?}");
    assert!(!issued_dbg.contains(&issued.session_token));
    assert!(issued_dbg.contains("[REDACTED]"));
    let store_dbg = format!("{store:?}");
    assert!(!store_dbg.contains(&issued.session_token));

    // Validate active session
    let summary = store.validate(&issued.session_token).expect("valid");
    assert_eq!(summary.session_id, issued.session_id);
    assert_eq!(summary.label.as_deref(), Some("ci-runner"));
    assert_eq!(summary.agent_profile.as_deref(), Some("analyzer"));

    // Active listing contains summary and zero raw token data
    let active = store.list_active();
    assert_eq!(active.len(), 1);
    let active_json = serde_json::to_string(&active).expect("json");
    assert!(!active_json.contains(&issued.session_token));

    // Revoking by session_id immediately invalidates token with SessionError
    assert!(store.revoke(&issued.session_id));
    assert!(!store.revoke(&issued.session_id));
    let revoked_err = store
        .validate(&issued.session_token)
        .expect_err("revoked session must fail");
    assert_eq!(revoked_err.category(), "SessionError");
    assert!(store.list_active().is_empty());

    // Short TTL expiration rejects with SessionError
    let short = store
        .issue(Duration::from_millis(30), None, None)
        .expect("issue short session");
    std::thread::sleep(Duration::from_millis(50));
    let expired_err = store
        .validate(&short.session_token)
        .expect_err("expired session must fail");
    assert_eq!(expired_err.category(), "SessionError");
    assert!(store.list_active().is_empty());
}
