//! ADR 0011: bounded host stores refuse new entries when full, never evict live ones, and are
//! swept of expired entries.

use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use serde_json::json;
use wasmcp_policy::{
    ApprovalStore, HostLimits, PolicyError, RecordOutcome, SessionStore, ShadowRecord,
    ShadowRecorder, Sweep,
};
use wasmcp_runtime::AccessLevel;
use wasmcp_telemetry::{BufferSink, TelemetrySink};

fn issue(store: &ApprovalStore, n: usize, ttl: Duration) -> Result<String, PolicyError> {
    store
        .issue("wipe", &json!({ "n": n }), None, ttl, "destructive")
        .map(|c| c.approval_id)
}

// host-resource-bounds AC-1: a full approval store refuses with a retryable ResourceLimitError and every existing approval still confirms and redeems
#[test]
fn test_full_approval_store_refuses_without_evicting() {
    let sink = Arc::new(BufferSink::new());
    let store =
        ApprovalStore::with_telemetry(Arc::clone(&sink) as Arc<dyn TelemetrySink>).with_limits(3);
    let ids: Vec<String> = (0..3)
        .map(|n| issue(&store, n, Duration::from_secs(60)).expect("issue"))
        .collect();

    let err = issue(&store, 99, Duration::from_secs(60)).expect_err("store is full");
    assert!(
        matches!(
            err,
            PolicyError::ResourceLimit {
                store: "approvals",
                limit: 3
            }
        ),
        "{err:?}"
    );
    assert_eq!(err.category(), "ResourceLimitError");
    assert!(
        sink.lines()
            .iter()
            .any(|l| l.contains("resource.limit_reached") && l.contains("approvals")),
        "limit event expected"
    );

    // Nothing was evicted: every live approval still confirms and redeems.
    for (n, id) in ids.iter().enumerate() {
        store.confirm(id).expect("confirm");
        store
            .verify_and_consume(id, "wipe", &json!({ "n": n }), None)
            .expect("redeem");
    }
    // Redeemed approvals freed their slots.
    issue(&store, 100, Duration::from_secs(60)).expect("room again");
}

// host-resource-bounds AC-1: expired approvals do not count toward the limit, and a sweep removes them and emits approval.expired
#[test]
fn test_expired_approvals_do_not_block_and_are_swept() {
    let sink = Arc::new(BufferSink::new());
    let store =
        ApprovalStore::with_telemetry(Arc::clone(&sink) as Arc<dyn TelemetrySink>).with_limits(2);
    issue(&store, 0, Duration::from_millis(20)).expect("short-lived");
    issue(&store, 1, Duration::from_millis(20)).expect("short-lived");
    sleep(Duration::from_millis(40));

    // Full of expired entries: the new challenge is accepted after an inline sweep.
    let live = issue(&store, 2, Duration::from_secs(60)).expect("expired entries make room");
    let expired_events = |sink: &BufferSink| {
        sink.lines()
            .iter()
            .filter(|l| l.contains("approval.expired"))
            .count()
    };
    assert_eq!(expired_events(&sink), 2);

    // The periodic sweep removes expired entries too.
    issue(&store, 3, Duration::from_millis(20)).expect("short-lived");
    sleep(Duration::from_millis(40));
    assert_eq!(store.store_name(), "approvals");
    assert_eq!(store.sweep(), 1);
    assert_eq!(expired_events(&sink), 3);
    let listed = store.list().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].challenge.approval_id, live);
}

// host-resource-bounds AC-2: a full scoped session store refuses with ResourceLimitError, and a sweep removes expired and revoked sessions
#[test]
fn test_scoped_session_store_is_bounded_and_swept() {
    let store = SessionStore::new().with_limits(2);
    let a = store
        .issue(Duration::from_secs(60), None, None)
        .expect("first");
    let b = store
        .issue(Duration::from_millis(20), None, None)
        .expect("second");

    let err = store
        .issue(Duration::from_secs(60), None, None)
        .expect_err("full");
    assert!(
        matches!(
            err,
            PolicyError::ResourceLimit {
                store: "scoped_sessions",
                limit: 2
            }
        ),
        "{err:?}"
    );

    // Revoked and expired sessions are swept; the live one stays valid.
    assert!(store.revoke(&a.session_id));
    sleep(Duration::from_millis(40));
    assert_eq!(store.store_name(), "scoped_sessions");
    assert_eq!(store.sweep(), 2);
    assert!(store.validate(&a.session_token).is_err());
    assert!(store.validate(&b.session_token).is_err());
    let c = store
        .issue(Duration::from_secs(60), None, None)
        .expect("room after sweep");
    store.validate(&c.session_token).expect("live session");

    // A full store of expired sessions makes room inline.
    let small = SessionStore::new().with_limits(1);
    small
        .issue(Duration::from_millis(20), None, None)
        .expect("short-lived");
    sleep(Duration::from_millis(40));
    small
        .issue(Duration::from_secs(60), None, None)
        .expect("expired session makes room");
}

fn record(n: usize) -> ShadowRecord {
    ShadowRecord {
        tool: format!("tool-{n}"),
        component_id: "c".to_owned(),
        access_level: AccessLevel::Mutating,
        canonical_input: "{}".to_owned(),
        agent_profile: None,
        session_id: None,
        trace_id: format!("trace-{n}"),
    }
}

// host-resource-bounds AC-4: the shadow recorder keeps the newest max_shadow_records records, counts dropped ones and reports the first drop
#[test]
fn test_shadow_recorder_is_a_bounded_ring() {
    let recorder = ShadowRecorder::with_capacity_limit(3);
    for n in 0..3 {
        assert_eq!(recorder.record(record(n)), RecordOutcome::Stored);
    }
    assert_eq!(recorder.record(record(3)), RecordOutcome::FirstDrop);
    assert_eq!(recorder.record(record(4)), RecordOutcome::Dropped);
    assert_eq!(recorder.len(), 3);
    assert_eq!(recorder.dropped(), 2);
    let kept: Vec<String> = recorder.records().into_iter().map(|r| r.tool).collect();
    assert_eq!(kept, ["tool-2", "tool-3", "tool-4"]);
    assert_eq!(
        ShadowRecorder::new().capacity_limit(),
        HostLimits::default().max_shadow_records
    );
}

// host-resource-bounds AC-6: HostLimits defaults match ADR 0011, and zero or out-of-range values are rejected with the key named
#[test]
fn test_host_limits_defaults_and_validation() {
    let defaults = HostLimits::default();
    defaults.validate().expect("defaults are valid");
    assert_eq!(defaults.max_pending_approvals, 1024);
    assert_eq!(defaults.max_scoped_sessions, 1024);
    assert_eq!(defaults.max_mcp_http_sessions, 1024);
    assert_eq!(defaults.mcp_http_session_idle_secs, 3600);
    assert_eq!(defaults.max_a2a_tasks, 1024);
    assert_eq!(defaults.a2a_terminal_task_retention_secs, 3600);
    assert_eq!(defaults.a2a_active_task_retention_secs, 86_400);
    assert_eq!(defaults.max_shadow_records, 10_000);
    assert_eq!(defaults.max_frame_bytes, 4 * 1024 * 1024);
    assert_eq!(defaults.sweep_interval_secs, 60);

    let cases: [(HostLimits, &str); 4] = [
        (
            HostLimits {
                max_pending_approvals: 0,
                ..defaults
            },
            "limits.max_pending_approvals",
        ),
        (
            HostLimits {
                max_frame_bytes: 1024,
                ..defaults
            },
            "limits.max_frame_bytes",
        ),
        (
            HostLimits {
                sweep_interval_secs: 7200,
                ..defaults
            },
            "limits.sweep_interval_secs",
        ),
        (
            HostLimits {
                a2a_active_task_retention_secs: 8 * 24 * 3600,
                ..defaults
            },
            "limits.a2a_active_task_retention_secs",
        ),
    ];
    for (limits, key) in cases {
        let err = limits.validate().expect_err(key);
        assert!(err.to_string().contains(key), "{err}");
    }
}

// tools-list-pagination AC-3: the limits for the tool lists of other servers have defaults, and zero or values above the range are refused
#[test]
fn test_tool_list_limits() {
    let defaults = HostLimits::default();
    assert_eq!(defaults.max_tool_list_pages, 100);
    assert_eq!(defaults.max_tools_per_server, 1000);
    let edges = HostLimits {
        max_tool_list_pages: 10_000,
        max_tools_per_server: 100_000,
        ..defaults
    };
    edges.validate().expect("upper edges are valid");
    let cases = [
        (
            HostLimits {
                max_tool_list_pages: 0,
                ..defaults
            },
            "limits.max_tool_list_pages",
        ),
        (
            HostLimits {
                max_tool_list_pages: 10_001,
                ..defaults
            },
            "limits.max_tool_list_pages",
        ),
        (
            HostLimits {
                max_tools_per_server: 0,
                ..defaults
            },
            "limits.max_tools_per_server",
        ),
        (
            HostLimits {
                max_tools_per_server: 100_001,
                ..defaults
            },
            "limits.max_tools_per_server",
        ),
    ];
    for (limits, key) in cases {
        let err = limits.validate().expect_err(key).to_string();
        assert!(err.contains(key), "{err}");
    }
}
