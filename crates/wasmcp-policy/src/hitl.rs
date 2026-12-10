use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wasmcp_runtime::compute_sha256_hex;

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

#[derive(Debug, Clone)]
struct PendingApproval {
    challenge: ApprovalChallenge,
    confirmed: bool,
    expires_at: Instant,
}

/// Out-of-band tamper-resistant HITL approval store (`docs/requirements.md` §7.2 & §10.2).
///
/// Approval tokens are bound to `sha256(tool || canonical_input_json || agent_profile || nonce || expires_at)`,
/// must be confirmed strictly out-of-band by the host/user (never by the LLM), and are single-use.
#[derive(Debug, Default)]
pub struct ApprovalStore {
    entries: Mutex<HashMap<String, PendingApproval>>,
}

impl ApprovalStore {
    /// Creates an empty HITL approval store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues a new unconfirmed approval challenge bound to exact canonical parameters and TTL.
    pub fn issue(
        &self,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
        ttl: Duration,
        reason: impl Into<String>,
    ) -> ApprovalChallenge {
        let canonical_input_json = canonicalize_json(input);
        let profile_str = agent_profile.unwrap_or("default");

        let mut nonce_bytes = [0u8; 16];
        let _ = getrandom::fill(&mut nonce_bytes);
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

        if let Ok(mut guard) = self.entries.lock() {
            guard.insert(
                approval_id,
                PendingApproval {
                    challenge: challenge.clone(),
                    confirmed: false,
                    expires_at: Instant::now() + ttl,
                },
            );
        }

        challenge
    }

    /// Confirms an existing pending challenge out-of-band (host/user action only).
    pub fn confirm(&self, approval_id: &str) -> Result<(), PolicyError> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| PolicyError::Permission("approval store lock poisoned".to_owned()))?;
        let Some(entry) = guard.get_mut(approval_id) else {
            return Err(PolicyError::Permission(format!(
                "unknown approval_id `{approval_id}`"
            )));
        };
        if Instant::now() > entry.expires_at {
            guard.remove(approval_id);
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` has expired"
            )));
        }
        entry.confirmed = true;
        Ok(())
    }

    /// Verifies that `approval_id` exists, was confirmed out-of-band, has not expired,
    /// and matches exact `tool`, `agent_profile`, and canonicalized `input`. Consumes
    /// the approval token on success to prevent replay.
    pub fn verify_and_consume(
        &self,
        approval_id: &str,
        tool: &str,
        input: &Value,
        agent_profile: Option<&str>,
    ) -> Result<(), PolicyError> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| PolicyError::Permission("approval store lock poisoned".to_owned()))?;

        let Some(entry) = guard.get(approval_id) else {
            return Err(PolicyError::Permission(format!(
                "invalid or already consumed approval_id `{approval_id}`"
            )));
        };

        if Instant::now() > entry.expires_at {
            guard.remove(approval_id);
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` has expired"
            )));
        }

        if !entry.confirmed {
            return Err(PolicyError::Permission(format!(
                "approval_id `{approval_id}` has not been confirmed out-of-band"
            )));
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
