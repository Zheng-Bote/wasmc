use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasmcp_runtime::compute_sha256_hex;
use wasmcp_telemetry::{EventType, LogLevel, TelemetryEvent, TelemetrySink};

use crate::error::PolicyError;

/// Default TTL for Human-in-the-Loop cryptographic approval challenges (5 minutes).
pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(300);

/// Structured HITL escalation payload returned in `ApprovalRequiredError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalChallenge {
    pub approval_id: String,
    pub tool: String,
    pub agent_profile: Option<String>,
    pub canonical_input_json: String,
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

    /// Issues a new pending approval challenge bound to exact canonical parameters and TTL.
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
        let canonical_input_json = canonicalize_json(input);
        let profile_str = agent_profile.unwrap_or("default");

        let mut nonce_bytes = [0u8; 32];
        (self.nonce_source)(&mut nonce_bytes).map_err(|e| {
            PolicyError::Permission(format!(
                "cannot issue an approval challenge for tool `{tool}`: OS CSPRNG unavailable ({e}); the call is refused"
            ))
        })?;
        let nonce_hex = hex::encode(nonce_bytes);

        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let expires_at_unix = now_unix.saturating_add(ttl.as_secs().max(1));

        let preimage =
            format!("{tool}|{canonical_input_json}|{profile_str}|{nonce_hex}|{expires_at_unix}");
        let approval_id = compute_sha256_hex(preimage.as_bytes());

        let challenge = ApprovalChallenge {
            approval_id: approval_id.clone(),
            tool: tool.to_owned(),
            agent_profile: agent_profile.map(ToOwned::to_owned),
            canonical_input_json,
            expires_at_unix,
            reason: reason.into(),
        };

        self.lock()?.insert(
            approval_id,
            PendingApproval {
                challenge: challenge.clone(),
                state: ApprovalState::Pending,
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(challenge)
    }

    /// Returns the entry for `approval_id`, removing it (and reporting `approval.expired`) if
    /// its TTL has passed.
    fn live_entry<'a>(
        &self,
        guard: &'a mut HashMap<String, PendingApproval>,
        approval_id: &str,
    ) -> Result<&'a mut PendingApproval, PolicyError> {
        let expired = match guard.get(approval_id) {
            None => {
                return Err(PolicyError::Permission(format!(
                    "unknown or already consumed approval_id `{approval_id}`"
                )));
            }
            Some(entry) => Instant::now() > entry.expires_at,
        };
        if expired {
            if let Some(entry) = guard.remove(approval_id) {
                self.emit(EventType::ApprovalExpired, LogLevel::Info, &entry.challenge);
            }
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` has expired"
            )));
        }
        guard
            .get_mut(approval_id)
            .ok_or_else(|| PolicyError::Permission(format!("unknown approval_id `{approval_id}`")))
    }

    /// Confirms a pending challenge out of band (host/user action only). Idempotent.
    ///
    /// # Errors
    /// Unknown, expired, or already rejected `approval_id`.
    pub fn confirm(&self, approval_id: &str) -> Result<(), PolicyError> {
        let mut guard = self.lock()?;
        let entry = self.live_entry(&mut guard, approval_id)?;
        match entry.state {
            ApprovalState::Rejected => Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` was rejected and cannot be confirmed"
            ))),
            ApprovalState::Confirmed => Ok(()),
            ApprovalState::Pending => {
                entry.state = ApprovalState::Confirmed;
                let challenge = entry.challenge.clone();
                drop(guard);
                self.emit(EventType::ApprovalConfirmed, LogLevel::Info, &challenge);
                Ok(())
            }
        }
    }

    /// Rejects a pending or confirmed (not yet consumed) challenge out of band. Idempotent.
    /// The agent's next call with this `approval_id` fails and consumes it.
    ///
    /// # Errors
    /// Unknown or expired `approval_id`.
    pub fn reject(&self, approval_id: &str) -> Result<(), PolicyError> {
        let mut guard = self.lock()?;
        let entry = self.live_entry(&mut guard, approval_id)?;
        if entry.state == ApprovalState::Rejected {
            return Ok(());
        }
        entry.state = ApprovalState::Rejected;
        let challenge = entry.challenge.clone();
        drop(guard);
        self.emit(EventType::ApprovalRejected, LogLevel::Warn, &challenge);
        Ok(())
    }

    /// Lists the non-expired challenges with their state, oldest expiry first; expired entries
    /// are removed and reported.
    #[must_use]
    pub fn list(&self) -> Vec<ApprovalEntry> {
        let Ok(mut guard) = self.lock() else {
            return Vec::new();
        };
        let now = Instant::now();
        let expired: Vec<String> = guard
            .iter()
            .filter(|(_, e)| now > e.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(entry) = guard.remove(&id) {
                self.emit(EventType::ApprovalExpired, LogLevel::Info, &entry.challenge);
            }
        }
        let mut entries: Vec<ApprovalEntry> = guard
            .values()
            .map(|e| ApprovalEntry {
                challenge: e.challenge.clone(),
                state: e.state,
            })
            .collect();
        entries.sort_by_key(|e| (e.challenge.expires_at_unix, e.challenge.approval_id.clone()));
        entries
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
        let mut guard = self.lock()?;
        let entry = self.live_entry(&mut guard, approval_id)?;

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

        guard.remove(approval_id);
        Ok(())
    }

    fn emit(&self, event_type: EventType, level: LogLevel, challenge: &ApprovalChallenge) {
        let Some(sink) = &self.telemetry else {
            return;
        };
        let id = &challenge.approval_id;
        let name = match event_type {
            EventType::ApprovalConfirmed => "approval_confirmed",
            EventType::ApprovalRejected => "approval_rejected",
            _ => "approval_expired",
        };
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
