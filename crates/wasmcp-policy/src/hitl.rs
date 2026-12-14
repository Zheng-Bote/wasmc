use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasmcp_runtime::compute_sha256_hex;
use wasmcp_telemetry::{EventType, LogLevel, TelemetryEvent, TelemetrySink, resource_limit_event};

use crate::error::PolicyError;
use crate::limits::Sweep;

/// Default TTL for Human-in-the-Loop cryptographic approval challenges (5 minutes).
pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(300);

/// Structured HITL escalation payload returned in `ApprovalRequiredError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalChallenge {
    pub approval_id: String,
    pub tool: String,
    pub agent_profile: Option<String>,
    pub canonical_input_json: String,
    /// Execution mode the challenge was raised for (ADR 0010 decision 3): an approval for a
    /// dry run never authorizes the real call, and the reverse.
    #[serde(default)]
    pub dry_run: bool,
    pub expires_at_unix: u64,
    pub reason: String,
}

/// Operator decision state of a pending approval challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Pending,
    Confirmed,
    Rejected,
}

/// A non-expired approval challenge together with its decision state (`list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalEntry {
    #[serde(flatten)]
    pub challenge: ApprovalChallenge,
    pub state: ApprovalState,
}

/// An operator decision on a pending approval challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Confirm,
    Reject,
}

/// Why an operator decision was not applied; lets a channel that fans out to several stores
/// tell "not mine" (`Unknown`) from a real refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalErrorKind {
    /// No such `approval_id` in this store (never issued here, or already consumed).
    Unknown,
    /// The challenge's TTL has passed; it was removed.
    Expired,
    /// The decision contradicts the current state (confirming a rejected challenge).
    Conflict,
    /// The store cannot be used (poisoned lock).
    Unavailable,
}

/// A typed, operator-facing decision error. Converts into `PolicyError::Permission`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDecisionError {
    pub kind: ApprovalErrorKind,
    pub message: String,
}

impl std::fmt::Display for ApprovalDecisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApprovalDecisionError {}

impl From<ApprovalDecisionError> for PolicyError {
    fn from(err: ApprovalDecisionError) -> Self {
        PolicyError::Permission(err.message)
    }
}

#[derive(Debug, Clone)]
struct PendingApproval {
    challenge: ApprovalChallenge,
    state: ApprovalState,
    expires_at: Instant,
}

/// Source of nonce bytes; the OS CSPRNG unless replaced in tests.
type NonceSource = fn(&mut [u8]) -> Result<(), getrandom::Error>;

/// Out-of-band tamper-resistant HITL approval store (`docs/requirements.md` §10.2 layer 5).
///
/// Approval tokens are bound to `sha256(tool || canonical_input_json || agent_profile || nonce || expires_at)`
/// with a 256-bit CSPRNG nonce, are decided strictly out of band by the host/user (confirm or
/// reject, never by the LLM), and are single-use. Confirmation, rejection and expiry are distinct
/// outcomes and are each reported as a telemetry event.
pub struct ApprovalStore {
    entries: Mutex<HashMap<String, PendingApproval>>,
    telemetry: Option<Arc<dyn TelemetrySink>>,
    nonce_source: NonceSource,
    max_entries: usize,
}

impl std::fmt::Debug for ApprovalStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalStore")
            .field("pending", &self.entries.lock().map(|g| g.len()).ok())
            .field("telemetry", &self.telemetry.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ApprovalStore {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            telemetry: None,
            nonce_source: getrandom::fill,
            max_entries: crate::limits::HostLimits::default().max_pending_approvals,
        }
    }
}

impl ApprovalStore {
    /// Creates an empty HITL approval store without telemetry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty store that reports `approval.confirmed`, `approval.rejected` and
    /// `approval.expired` to `sink`.
    #[must_use]
    pub fn with_telemetry(sink: Arc<dyn TelemetrySink>) -> Self {
        Self {
            telemetry: Some(sink),
            ..Self::default()
        }
    }

    /// Sets the maximum number of live approvals held at once (ADR 0011, at least 1).
    #[must_use]
    pub fn with_limits(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Replaces the nonce source (tests only: simulates a failing CSPRNG).
    #[doc(hidden)]
    #[must_use]
    pub fn with_nonce_source(mut self, source: NonceSource) -> Self {
        self.nonce_source = source;
        self
    }

    fn lock(&self) -> Result<MutexGuard<'_, HashMap<String, PendingApproval>>, PolicyError> {
        self.entries
            .lock()
            .map_err(|_| PolicyError::Permission("approval store lock poisoned".to_owned()))
    }

    /// Issues a new pending approval challenge for a real (non-dry-run) call, bound to exact
    /// canonical parameters and TTL. See [`Self::issue_for_mode`].
    ///
    /// # Errors
    /// Fails closed — nothing is stored and no challenge is returned — if the OS CSPRNG fails
    /// or the store is unusable.
    pub fn issue(
        &self,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
        ttl: Duration,
        reason: impl Into<String>,
    ) -> Result<ApprovalChallenge, PolicyError> {
        self.issue_for_mode(tool, input, agent_profile, false, ttl, reason)
    }

    /// Issues a new pending approval challenge bound to exact canonical parameters, the
    /// execution mode (`dry_run`, ADR 0010) and TTL.
    ///
    /// # Errors
    /// Fails closed — nothing is stored and no challenge is returned — if the OS CSPRNG fails
    /// or the store is unusable.
    pub fn issue_for_mode(
        &self,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
        dry_run: bool,
        ttl: Duration,
        reason: impl Into<String>,
    ) -> Result<ApprovalChallenge, PolicyError> {
        let canonical_input_json = canonicalize_json(input);
        let profile_str = agent_profile.unwrap_or("default");

        let mut nonce_bytes = [0u8; 32];
        (self.nonce_source)(&mut nonce_bytes).map_err(|e| {
            PolicyError::Permission(format!(
                "cannot issue an approval challenge for tool `{tool}`: OS CSPRNG unavailable ({e}); the call is refused"
            ))
        })?;
        if nonce_bytes == [0u8; 32] {
            return Err(PolicyError::Permission(format!(
                "cannot issue an approval challenge for tool `{tool}`: the nonce source returned an all-zero nonce; the call is refused"
            )));
        }
        let nonce_hex = hex::encode(nonce_bytes);

        // The enforced deadline is never later than the advertised one: whole seconds for
        // TTLs of at least one second (truncated), the exact TTL below that.
        let enforced_ttl = if ttl >= Duration::from_secs(1) {
            Duration::from_secs(ttl.as_secs())
        } else {
            ttl
        };
        let expires_at = Instant::now().checked_add(enforced_ttl).ok_or_else(|| {
            PolicyError::Permission(format!(
                "cannot issue an approval challenge for tool `{tool}`: TTL out of range"
            ))
        })?;
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let expires_at_unix = now_unix.saturating_add(ttl.as_secs().max(1));

        // JSON-array encoding keeps the preimage unambiguous: field contents cannot shift a
        // separator.
        let preimage = serde_json::to_vec(&serde_json::json!([
            tool,
            canonical_input_json,
            profile_str,
            dry_run,
            nonce_hex,
            expires_at_unix
        ]))
        .map_err(|e| {
            PolicyError::Permission(format!(
                "cannot issue an approval challenge for tool `{tool}`: {e}"
            ))
        })?;
        let approval_id = compute_sha256_hex(&preimage);

        let challenge = ApprovalChallenge {
            approval_id: approval_id.clone(),
            tool: tool.to_owned(),
            agent_profile: agent_profile.map(ToOwned::to_owned),
            canonical_input_json,
            dry_run,
            expires_at_unix,
            reason: reason.into(),
        };

        let (inserted, expired) = {
            let mut guard = self.lock()?;
            // Full: drop expired entries first; never evict a live one (ADR 0011 decision 1).
            let expired = if guard.len() >= self.max_entries {
                Self::drain_expired(&mut guard)
            } else {
                Vec::new()
            };
            let inserted = guard.len() < self.max_entries;
            if inserted {
                guard.insert(
                    approval_id,
                    PendingApproval {
                        challenge: challenge.clone(),
                        state: ApprovalState::Pending,
                        expires_at,
                    },
                );
            }
            (inserted, expired)
        };
        self.report_expired(&expired);
        if !inserted {
            if let Some(sink) = &self.telemetry {
                sink.emit(&resource_limit_event(
                    "approvals",
                    self.max_entries,
                    format!("approval store full; refused a challenge for tool `{tool}`"),
                ));
            }
            return Err(PolicyError::ResourceLimit {
                store: "approvals",
                limit: self.max_entries,
            });
        }
        Ok(challenge)
    }

    /// Removes every entry past its deadline and returns the removed challenges.
    fn drain_expired(guard: &mut HashMap<String, PendingApproval>) -> Vec<ApprovalChallenge> {
        let now = Instant::now();
        let ids: Vec<String> = guard
            .iter()
            .filter(|(_, entry)| now > entry.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter()
            .filter_map(|id| guard.remove(id).map(|entry| entry.challenge))
            .collect()
    }

    /// Emits `approval.expired` for each challenge (call only after the lock is released).
    fn report_expired(&self, expired: &[ApprovalChallenge]) {
        for challenge in expired {
            self.emit(
                EventType::ApprovalExpired,
                LogLevel::Info,
                "approval_expired",
                challenge,
            );
        }
    }

    /// Removes and returns the challenge for `approval_id` if its TTL has passed.
    fn take_expired(
        guard: &mut HashMap<String, PendingApproval>,
        approval_id: &str,
    ) -> Option<ApprovalChallenge> {
        let expired = guard
            .get(approval_id)
            .is_some_and(|entry| Instant::now() > entry.expires_at);
        if expired {
            guard.remove(approval_id).map(|entry| entry.challenge)
        } else {
            None
        }
    }

    /// Reports an expired challenge (call only after the store lock is released) and returns
    /// the error for the caller.
    fn expired(&self, challenge: &ApprovalChallenge) -> String {
        self.emit(
            EventType::ApprovalExpired,
            LogLevel::Info,
            "approval_expired",
            challenge,
        );
        format!("approval_id `{}` has expired", challenge.approval_id)
    }

    fn unknown(approval_id: &str) -> String {
        format!("unknown or already consumed approval_id `{approval_id}`")
    }

    /// Confirms a pending challenge out of band (host/user action only). Idempotent.
    ///
    /// # Errors
    /// Unknown, expired, or already rejected `approval_id`.
    pub fn confirm(&self, approval_id: &str) -> Result<(), PolicyError> {
        self.decide(approval_id, ApprovalDecision::Confirm)
            .map_err(Into::into)
    }

    /// Rejects a pending or confirmed (not yet consumed) challenge out of band. Idempotent.
    /// The agent's next call with this `approval_id` fails and consumes it.
    ///
    /// # Errors
    /// Unknown or expired `approval_id`.
    pub fn reject(&self, approval_id: &str) -> Result<(), PolicyError> {
        self.decide(approval_id, ApprovalDecision::Reject)
            .map_err(Into::into)
    }

    /// Applies an operator decision out of band (Admin API, local approval channel). Both
    /// decisions are idempotent; a state change emits `approval.confirmed` or
    /// `approval.rejected`.
    ///
    /// # Errors
    /// A typed [`ApprovalDecisionError`]: `Unknown` (not in this store), `Expired`, `Conflict`
    /// (confirming a rejected challenge) or `Unavailable` (poisoned store).
    pub fn decide(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), ApprovalDecisionError> {
        let mut guard = self.entries.lock().map_err(|_| ApprovalDecisionError {
            kind: ApprovalErrorKind::Unavailable,
            message: "approval store lock poisoned".to_owned(),
        })?;
        if let Some(challenge) = Self::take_expired(&mut guard, approval_id) {
            drop(guard);
            return Err(ApprovalDecisionError {
                kind: ApprovalErrorKind::Expired,
                message: self.expired(&challenge),
            });
        }
        let entry = guard
            .get_mut(approval_id)
            .ok_or_else(|| ApprovalDecisionError {
                kind: ApprovalErrorKind::Unknown,
                message: Self::unknown(approval_id),
            })?;
        let event = match (decision, entry.state) {
            (ApprovalDecision::Confirm, ApprovalState::Rejected) => {
                return Err(ApprovalDecisionError {
                    kind: ApprovalErrorKind::Conflict,
                    message: format!(
                        "approval_id `{approval_id}` was rejected and cannot be confirmed"
                    ),
                });
            }
            (ApprovalDecision::Confirm, ApprovalState::Confirmed)
            | (ApprovalDecision::Reject, ApprovalState::Rejected) => return Ok(()),
            (ApprovalDecision::Confirm, ApprovalState::Pending) => {
                entry.state = ApprovalState::Confirmed;
                (
                    EventType::ApprovalConfirmed,
                    LogLevel::Info,
                    "approval_confirmed",
                )
            }
            (ApprovalDecision::Reject, ApprovalState::Pending | ApprovalState::Confirmed) => {
                entry.state = ApprovalState::Rejected;
                (
                    EventType::ApprovalRejected,
                    LogLevel::Warn,
                    "approval_rejected",
                )
            }
        };
        let challenge = entry.challenge.clone();
        drop(guard);
        self.emit(event.0, event.1, event.2, &challenge);
        Ok(())
    }

    /// Lists the non-expired challenges with their state, oldest expiry first; expired entries
    /// are removed and reported.
    ///
    /// # Errors
    /// The store is unusable (poisoned lock). The caller must not present this as "nothing
    /// pending".
    pub fn list(&self) -> Result<Vec<ApprovalEntry>, PolicyError> {
        let mut guard = self.lock()?;
        let now = Instant::now();
        let expired_ids: Vec<String> = guard
            .iter()
            .filter(|(_, e)| now > e.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        let expired: Vec<ApprovalChallenge> = expired_ids
            .iter()
            .filter_map(|id| guard.remove(id).map(|e| e.challenge))
            .collect();
        let mut entries: Vec<ApprovalEntry> = guard
            .values()
            .map(|e| ApprovalEntry {
                challenge: e.challenge.clone(),
                state: e.state,
            })
            .collect();
        drop(guard);
        for challenge in &expired {
            self.emit(
                EventType::ApprovalExpired,
                LogLevel::Info,
                "approval_expired",
                challenge,
            );
        }
        entries.sort_by_key(|e| (e.challenge.expires_at_unix, e.challenge.approval_id.clone()));
        Ok(entries)
    }

    /// Verifies that `approval_id` exists, was confirmed out-of-band, has not expired,
    /// and matches exact `tool`, `agent_profile`, and canonicalized `input`. Consumes
    /// the approval token on success to prevent replay. A rejected token is consumed and
    /// reported as rejected.
    ///
    /// # Errors
    /// `PermissionError` (never retryable) for unknown, expired, rejected, unconfirmed or
    /// mismatching approvals.
    pub fn verify_and_consume(
        &self,
        approval_id: &str,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
    ) -> Result<(), PolicyError> {
        self.verify_and_consume_for_mode(approval_id, tool, input, agent_profile, false)
    }

    /// Like [`Self::verify_and_consume`], and the call's execution mode must equal the
    /// challenge's (ADR 0010 decision 3). A mismatch leaves the approval unconsumed.
    ///
    /// # Errors
    /// `PermissionError` (never retryable) for unknown, expired, rejected, unconfirmed or
    /// mismatching approvals.
    pub fn verify_and_consume_for_mode(
        &self,
        approval_id: &str,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
        dry_run: bool,
    ) -> Result<(), PolicyError> {
        let mut guard = self.lock()?;
        if let Some(challenge) = Self::take_expired(&mut guard, approval_id) {
            drop(guard);
            return Err(PolicyError::Permission(self.expired(&challenge)));
        }
        let entry = guard
            .get_mut(approval_id)
            .ok_or_else(|| PolicyError::Permission(Self::unknown(approval_id)))?;

        match entry.state {
            ApprovalState::Rejected => {
                guard.remove(approval_id);
                return Err(PolicyError::Permission(format!(
                    "approval_id `{approval_id}` was rejected by the operator; the call is not executed"
                )));
            }
            ApprovalState::Pending => {
                return Err(PolicyError::Permission(format!(
                    "approval_id `{approval_id}` has not been confirmed out-of-band"
                )));
            }
            ApprovalState::Confirmed => {}
        }

        let canonical_now = canonicalize_json(input);
        if entry.challenge.tool != tool
            || entry.challenge.agent_profile.as_deref() != agent_profile
            || entry.challenge.canonical_input_json != canonical_now
        {
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` does not match tool, profile, or canonical parameters"
            )));
        }
        if entry.challenge.dry_run != dry_run {
            let (approved, requested) = if entry.challenge.dry_run {
                ("a dry run", "a real call")
            } else {
                ("a real call", "a dry run")
            };
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` was issued for {approved} and cannot authorize {requested}"
            )));
        }

        guard.remove(approval_id);
        Ok(())
    }

    /// Emits one approval outcome event. Never call while holding the store lock: a slow or
    /// panicking sink must not stall or poison the store.
    fn emit(
        &self,
        event_type: EventType,
        level: LogLevel,
        name: &str,
        challenge: &ApprovalChallenge,
    ) {
        let Some(sink) = &self.telemetry else {
            return;
        };
        let id = &challenge.approval_id;
        let mut event = TelemetryEvent::new(
            level,
            event_type,
            id.get(..32).unwrap_or(id),
            id.get(32..48).unwrap_or(id),
            name,
        );
        event.tool = Some(challenge.tool.clone());
        event.agent_profile = challenge.agent_profile.clone();
        event.message = Some(format!("approval_id={id}"));
        sink.emit(&event);
    }
}

impl Sweep for ApprovalStore {
    fn store_name(&self) -> &'static str {
        "approvals"
    }

    /// Removes every expired approval, in any state, and emits `approval.expired` for each.
    fn sweep(&self) -> usize {
        let expired = match self.lock() {
            Ok(mut guard) => Self::drain_expired(&mut guard),
            Err(_) => return 0,
        };
        self.report_expired(&expired);
        expired.len()
    }
}

/// Produces a deterministic compact JSON string with object keys sorted recursively.
#[must_use]
pub fn canonicalize_json(value: &Value) -> String {
    let normalized = sort_value(value);
    serde_json::to_string(&normalized).unwrap_or_else(|_| "null".to_owned())
}

fn sort_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> =
                map.iter().map(|(k, v)| (k, sort_value(v))).collect();
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_value).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // hitl-two-sided-decisions AC-1: a poisoned store issues nothing and list reports an error instead of "nothing pending"
    #[test]
    fn test_poisoned_store_fails_closed() {
        let store = ApprovalStore::new();
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                let _guard = store.entries.lock();
                panic!("poison the store");
            })
            .join()
        });
        assert!(
            store
                .issue("wipe", &Value::Null, None, Duration::from_secs(60), "d")
                .is_err()
        );
        assert!(store.list().is_err());
        assert!(store.confirm("x").is_err());
        assert!(store.reject("x").is_err());
    }

    // local-approval-ipc AC-3: decide reports unknown, expired, conflict and unavailable as distinct kinds
    #[test]
    fn test_decide_error_kinds() {
        let store = ApprovalStore::new();
        let id = store
            .issue("wipe", &Value::Null, None, Duration::from_secs(60), "d")
            .expect("issue")
            .approval_id;
        let kind = |r: Result<(), ApprovalDecisionError>| r.err().map(|e| e.kind);
        assert_eq!(
            kind(store.decide("nope", ApprovalDecision::Confirm)),
            Some(ApprovalErrorKind::Unknown)
        );
        assert_eq!(kind(store.decide(&id, ApprovalDecision::Reject)), None);
        assert_eq!(kind(store.decide(&id, ApprovalDecision::Reject)), None);
        assert_eq!(
            kind(store.decide(&id, ApprovalDecision::Confirm)),
            Some(ApprovalErrorKind::Conflict)
        );
        let short = store
            .issue("wipe", &Value::Null, None, Duration::from_millis(1), "d")
            .expect("issue")
            .approval_id;
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            kind(store.decide(&short, ApprovalDecision::Confirm)),
            Some(ApprovalErrorKind::Expired)
        );
        // The PolicyError wrappers keep the #67 messages.
        let err = store.confirm(&id).expect_err("conflict");
        assert!(
            err.to_string()
                .contains("was rejected and cannot be confirmed")
        );

        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                let _guard = store.entries.lock();
                panic!("poison the store");
            })
            .join()
        });
        assert_eq!(
            kind(store.decide(&id, ApprovalDecision::Confirm)),
            Some(ApprovalErrorKind::Unavailable)
        );
    }
}
