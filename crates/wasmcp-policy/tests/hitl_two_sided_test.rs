//! Two-sided HITL decisions and fail-closed approval challenges
//! (`docs/archive/prd/hitl-two-sided-decisions.md`, requirements §10.2 layer 5).

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::json;
use wasmcp_policy::{ApprovalState, ApprovalStore, PolicyError};
use wasmcp_telemetry::{BufferSink, EventType, TelemetrySink};

fn failing_csprng(_: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

fn store() -> (ApprovalStore, Arc<BufferSink>) {
    let sink = Arc::new(BufferSink::new());
    let store = ApprovalStore::with_telemetry(Arc::clone(&sink) as Arc<dyn TelemetrySink>);
    (store, sink)
}

fn issue(store: &ApprovalStore, ttl: Duration) -> String {
    store
        .issue(
            "wipe",
            &json!({"target": "x"}),
            Some("fixer"),
            ttl,
            "destructive",
        )
        .expect("issue")
        .approval_id
}

fn events(sink: &BufferSink, event_type: EventType) -> usize {
    sink.events()
        .iter()
        .filter(|e| e.event_type == event_type)
        .count()
}

// hitl-two-sided-decisions AC-1: a failing CSPRNG makes issue fail closed and stores nothing
#[test]
fn test_issue_fails_closed_without_csprng() {
    let store = ApprovalStore::new().with_nonce_source(failing_csprng);
    let err = store
        .issue("wipe", &json!({}), None, Duration::from_secs(60), "x")
        .expect_err("no challenge without a CSPRNG nonce");
    assert!(matches!(err, PolicyError::Permission(_)));
    assert!(err.to_string().contains("CSPRNG"), "{err}");
    assert!(store.list().expect("list").is_empty());
}

// hitl-two-sided-decisions AC-1: identical requests get distinct 256-bit-nonce challenges
#[test]
fn test_challenges_for_identical_input_differ() {
    let (store, _) = store();
    let a = issue(&store, Duration::from_secs(60));
    let b = issue(&store, Duration::from_secs(60));
    assert_ne!(a, b);
    assert_eq!(store.list().expect("list").len(), 2);
}

// hitl-two-sided-decisions AC-2: a rejected challenge fails the agent's call once, is consumed, and cannot be confirmed
#[test]
fn test_reject_consumes_and_blocks_confirm() {
    let (store, sink) = store();
    let id = issue(&store, Duration::from_secs(60));
    store.confirm(&id).expect("confirm");
    store.reject(&id).expect("reject after confirm, before use");
    store.reject(&id).expect("reject is idempotent");
    assert!(store.confirm(&id).is_err(), "rejected cannot be confirmed");
    assert_eq!(
        store.list().expect("list")[0].state,
        ApprovalState::Rejected
    );

    let err = store
        .verify_and_consume(&id, "wipe", &json!({"target": "x"}), Some("fixer"))
        .expect_err("rejected");
    assert!(
        err.to_string().contains("rejected by the operator"),
        "{err}"
    );
    let again = store
        .verify_and_consume(&id, "wipe", &json!({"target": "x"}), Some("fixer"))
        .expect_err("consumed");
    assert!(
        again.to_string().contains("unknown or already consumed"),
        "{again}"
    );
    assert_eq!(events(&sink, EventType::ApprovalRejected), 1);
    assert_eq!(events(&sink, EventType::ApprovalConfirmed), 1);
}

// hitl-two-sided-decisions AC-3: expiry is its own outcome on confirm, reject, verify and list
#[test]
fn test_expiry_is_a_distinct_outcome() {
    let (store, sink) = store();
    let ids: Vec<String> = (0..4)
        .map(|_| issue(&store, Duration::from_millis(20)))
        .collect();
    thread::sleep(Duration::from_millis(40));
    for err in [
        store.confirm(&ids[0]).expect_err("expired"),
        store.reject(&ids[1]).expect_err("expired"),
        store
            .verify_and_consume(&ids[2], "wipe", &json!({"target": "x"}), Some("fixer"))
            .expect_err("expired"),
    ] {
        assert!(err.to_string().contains("expired"), "{err}");
    }
    assert!(
        store.list().expect("list").is_empty(),
        "list sweeps the last expired entry"
    );
    assert_eq!(events(&sink, EventType::ApprovalExpired), 4);
    assert_eq!(events(&sink, EventType::ApprovalRejected), 0);
    assert_eq!(events(&sink, EventType::ApprovalConfirmed), 0);
}

// hitl-two-sided-decisions AC-3: decision events carry the tool and the approval_id; repeats do not re-emit
#[test]
fn test_decision_events_carry_tool_and_id() {
    let (store, sink) = store();
    let id = issue(&store, Duration::from_secs(60));
    store.confirm(&id).expect("confirm");
    store.confirm(&id).expect("idempotent");
    let confirmed: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|e| e.event_type == EventType::ApprovalConfirmed)
        .collect();
    assert_eq!(confirmed.len(), 1);
    assert_eq!(confirmed[0].tool.as_deref(), Some("wipe"));
    assert_eq!(confirmed[0].agent_profile.as_deref(), Some("fixer"));
    assert_eq!(
        confirmed[0].message.as_deref(),
        Some(format!("approval_id={id}").as_str())
    );
    store.reject(&id).expect("reject");
    let short = issue(&store, Duration::from_millis(20));
    thread::sleep(Duration::from_millis(40));
    assert!(
        store
            .list()
            .expect("list")
            .iter()
            .all(|e| e.challenge.approval_id != short)
    );
    for (event_type, expected_id) in [
        (EventType::ApprovalRejected, &id),
        (EventType::ApprovalExpired, &short),
    ] {
        let found: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| e.event_type == event_type)
            .collect();
        assert_eq!(found.len(), 1, "{event_type:?}");
        assert_eq!(found[0].tool.as_deref(), Some("wipe"));
        assert_eq!(found[0].agent_profile.as_deref(), Some("fixer"));
        assert_eq!(
            found[0].message.as_deref(),
            Some(format!("approval_id={expected_id}").as_str())
        );
    }
}

#[derive(Debug)]
struct PanickingSink;

impl TelemetrySink for PanickingSink {
    fn emit(&self, _event: &wasmcp_telemetry::TelemetryEvent) {
        panic!("sink failure");
    }
}

// hitl-two-sided-decisions AC-1: a panicking telemetry sink cannot poison the store (events are emitted outside the lock)
#[test]
fn test_panicking_sink_does_not_poison_store() {
    let store = ApprovalStore::with_telemetry(Arc::new(PanickingSink));
    let id = issue(&store, Duration::from_secs(60));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = store.confirm(&id);
    }));
    assert!(panicked.is_err(), "the sink panics");
    assert!(store.list().is_ok(), "store still usable");
    let second = issue(&store, Duration::from_secs(60));
    assert!(
        store
            .list()
            .expect("list")
            .iter()
            .any(|e| e.challenge.approval_id == second)
    );
}

fn zero_csprng(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    buf.fill(0);
    Ok(())
}

// hitl-two-sided-decisions AC-1: an all-zero nonce is refused and an out-of-range TTL errors instead of panicking
#[test]
fn test_zero_nonce_and_huge_ttl_fail_closed() {
    let store = ApprovalStore::new().with_nonce_source(zero_csprng);
    let err = store
        .issue("wipe", &json!({}), None, Duration::from_secs(60), "d")
        .expect_err("zero nonce");
    assert!(err.to_string().contains("all-zero"), "{err}");
    let store = ApprovalStore::new();
    assert!(
        store
            .issue("wipe", &json!({}), None, Duration::MAX, "d")
            .is_err()
    );
    assert!(store.list().expect("list").is_empty());
}

// hitl-two-sided-decisions AC-4: list shows pending challenges with their state
#[test]
fn test_list_reports_states() {
    let (store, _) = store();
    let pending = issue(&store, Duration::from_secs(60));
    let confirmed = issue(&store, Duration::from_secs(61));
    store.confirm(&confirmed).expect("confirm");
    let list = store.list().expect("list");
    assert_eq!(list.len(), 2);
    let state_of = |id: &str| {
        list.iter()
            .find(|e| e.challenge.approval_id == id)
            .map(|e| e.state)
    };
    assert_eq!(state_of(&pending), Some(ApprovalState::Pending));
    assert_eq!(state_of(&confirmed), Some(ApprovalState::Confirmed));
    let json = serde_json::to_value(&list[0]).expect("serialize");
    assert!(json["approval_id"].is_string() && json["state"].is_string());
}

// hitl-two-sided-decisions AC-6: ADR 0008 is accepted and requirements/arc42 describe the implemented decisions
#[test]
fn test_docs_describe_two_sided_decisions() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let read = |p: &str| std::fs::read_to_string(root.join(p)).expect("read doc");
    let adr = read("docs/adr/0008-local-approval-channel.md");
    assert!(adr.contains("status: accepted"));
    let requirements = read("docs/requirements.md");
    assert!(requirements.contains("`POST /approvals/{id}/reject`)"));
    assert!(requirements.contains("- `approval.rejected`"));
    let arc42 = read("docs/arc42.md");
    assert!(!arc42.contains("No HITL Reject Decision"));
    assert!(arc42.contains("adr/0008-local-approval-channel.md"));
}

// dry-run-hitl-waiver AC-5: a challenge records its execution mode, a mismatching mode is refused without consuming it, and older payloads default to a real call
#[test]
fn test_approval_is_bound_to_execution_mode() {
    let (store, _sink) = store();
    let input = json!({"target": "x"});
    let ch = store
        .issue_for_mode(
            "wipe",
            &input,
            None,
            true,
            Duration::from_secs(60),
            "dry run",
        )
        .expect("issue");
    assert!(ch.dry_run);
    store.confirm(&ch.approval_id).expect("confirm");

    let err = store
        .verify_and_consume_for_mode(&ch.approval_id, "wipe", &input, None, false)
        .expect_err("a dry-run approval cannot authorize a real call");
    assert!(matches!(&err, PolicyError::Permission(m) if m.contains("issued for a dry run")));
    // The plain API is the real-call mode.
    assert!(
        store
            .verify_and_consume(&ch.approval_id, "wipe", &input, None)
            .is_err()
    );
    // Still unconsumed: the matching mode succeeds exactly once.
    store
        .verify_and_consume_for_mode(&ch.approval_id, "wipe", &input, None, true)
        .expect("matching mode");
    assert!(
        store
            .verify_and_consume_for_mode(&ch.approval_id, "wipe", &input, None, true)
            .is_err()
    );

    // The reverse direction: a real-call approval cannot authorize a dry run.
    let real = store
        .issue("wipe", &input, None, Duration::from_secs(60), "real")
        .expect("issue real");
    store.confirm(&real.approval_id).expect("confirm real");
    let err = store
        .verify_and_consume_for_mode(&real.approval_id, "wipe", &input, None, true)
        .expect_err("a real-call approval cannot authorize a dry run");
    assert!(matches!(&err, PolicyError::Permission(m) if m.contains("issued for a real call")));
    assert_eq!(err.category(), "PermissionError");
    store
        .verify_and_consume(&real.approval_id, "wipe", &input, None)
        .expect("still unconsumed for the real call");

    // The mode is part of the serialized challenge; a payload without it is a real call.
    let value = serde_json::to_value(&ch).expect("serialize");
    assert_eq!(value["dry_run"], true);
    let mut legacy = value;
    legacy.as_object_mut().expect("object").remove("dry_run");
    let parsed: wasmcp_policy::ApprovalChallenge =
        serde_json::from_value(legacy).expect("deserialize without dry_run");
    assert!(!parsed.dry_run);
}
