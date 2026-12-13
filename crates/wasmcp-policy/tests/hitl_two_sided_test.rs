//! Two-sided HITL decisions and fail-closed approval challenges
//! (`docs/prd/hitl-two-sided-decisions.md`, requirements §10.2 layer 5).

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
    assert!(store.list().is_empty());
}

// hitl-two-sided-decisions AC-1: identical requests get distinct 256-bit-nonce challenges
#[test]
fn test_challenges_for_identical_input_differ() {
    let (store, _) = store();
    let a = issue(&store, Duration::from_secs(60));
    let b = issue(&store, Duration::from_secs(60));
    assert_ne!(a, b);
    assert_eq!(store.list().len(), 2);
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
    assert_eq!(store.list()[0].state, ApprovalState::Rejected);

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
        store.list().is_empty(),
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
}

// hitl-two-sided-decisions AC-4: list shows pending challenges with their state
#[test]
fn test_list_reports_states() {
    let (store, _) = store();
    let pending = issue(&store, Duration::from_secs(60));
    let confirmed = issue(&store, Duration::from_secs(61));
    store.confirm(&confirmed).expect("confirm");
    let list = store.list();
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

// hitl-two-sided-decisions AC-6: ADR 0008 is proposed and requirements/arc42 describe the implemented decisions
#[test]
fn test_docs_describe_two_sided_decisions() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let read = |p: &str| std::fs::read_to_string(root.join(p)).expect("read doc");
    let adr = read("docs/adr/0008-local-approval-channel.md");
    assert!(adr.contains("status: proposed"));
    let requirements = read("docs/requirements.md");
    assert!(requirements.contains("`POST /approvals/{id}/reject`)"));
    assert!(requirements.contains("- `approval.rejected`"));
    let arc42 = read("docs/arc42.md");
    assert!(!arc42.contains("No HITL Reject Decision"));
    assert!(arc42.contains("adr/0008-local-approval-channel.md"));
}
