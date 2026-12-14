use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wasmcp_runtime::compute_sha256_hex;

use crate::error::PolicyError;
use crate::limits::Sweep;

/// Default scoped session TTL (5 minutes).
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(300);

/// Maximum permitted scoped session TTL (24 hours).
pub const MAX_SESSION_TTL: Duration = Duration::from_secs(86_400);

/// Public session metadata safe to return in `GET /sessions` and logs (never contains raw token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    pub created_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
}

/// Newly minted session returned once by `SessionStore::issue` (`POST /sessions`).
///
/// The raw `session_token` is redacted in `Debug` output to avoid accidental log leakage.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedSession {
    pub session_id: String,
    pub session_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    pub created_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
}

impl fmt::Debug for IssuedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedSession")
            .field("session_id", &self.session_id)
            .field("session_token", &"[REDACTED]")
            .field("label", &self.label)
            .field("agent_profile", &self.agent_profile)
            .field("created_at_epoch_secs", &self.created_at_epoch_secs)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

#[derive(Clone)]
struct StoredSession {
    summary: SessionSummary,
    token_hash: String,
    expires_at: Instant,
    revoked: bool,
}

/// Thread-safe store managing short-TTL opaque `session_token`s for two-layer authentication.
///
/// Raw tokens are hashed with SHA-256 at rest inside the store and never printed in `Debug`.
pub struct SessionStore {
    by_id: Mutex<BTreeMap<String, StoredSession>>,
    id_by_token_hash: Mutex<BTreeMap<String, String>>,
    max_entries: usize,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self {
            by_id: Mutex::new(BTreeMap::new()),
            id_by_token_hash: Mutex::new(BTreeMap::new()),
            max_entries: crate::limits::HostLimits::default().max_scoped_sessions,
        }
    }
}

impl fmt::Debug for SessionStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.by_id.lock().map(|g| g.len()).unwrap_or(0);
        f.debug_struct("SessionStore")
            .field("total_entries", &count)
            .finish_non_exhaustive()
    }
}

impl SessionStore {
    /// Creates a new empty `SessionStore`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the maximum number of sessions held at once (ADR 0011, at least 1).
    #[must_use]
    pub fn with_limits(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Removes expired and revoked sessions from `by_id` and returns their token hashes.
    fn purge(by_id: &mut BTreeMap<String, StoredSession>) -> Vec<String> {
        let now = Instant::now();
        let ids: Vec<String> = by_id
            .iter()
            .filter(|(_, e)| e.revoked || now >= e.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter()
            .filter_map(|id| by_id.remove(id).map(|e| e.token_hash))
            .collect()
    }

    fn drop_token_hashes(&self, hashes: &[String]) {
        if hashes.is_empty() {
            return;
        }
        if let Ok(mut idx) = self.id_by_token_hash.lock() {
            for hash in hashes {
                idx.remove(hash);
            }
        }
    }

    /// Issues a new CSPRNG opaque `session_token` valid for `ttl` (clamped to `1s..=MAX_SESSION_TTL`).
    pub fn issue(
        &self,
        ttl: Duration,
        label: Option<String>,
        agent_profile: Option<String>,
    ) -> Result<IssuedSession, PolicyError> {
        if ttl.is_zero() || ttl > MAX_SESSION_TTL {
            return Err(PolicyError::Session(format!(
                "session TTL must be between 1ms and {}s",
                MAX_SESSION_TTL.as_secs()
            )));
        }

        let session_id = format!("sid_{}", random_hex(8)?);
        let session_token = format!("wsess_{}", random_hex(32)?);
        let token_hash = sha256_hex(&session_token);

        let now_instant = Instant::now();
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let ttl_secs_rounded = ttl.as_secs().max(1);
        let expires_at_epoch_secs = now_epoch.saturating_add(ttl_secs_rounded);

        let summary = SessionSummary {
            session_id: session_id.clone(),
            label: label.clone(),
            agent_profile: agent_profile.clone(),
            created_at_epoch_secs: now_epoch,
            expires_at_epoch_secs,
        };

        let stored = StoredSession {
            summary,
            token_hash: token_hash.clone(),
            expires_at: now_instant + ttl,
            revoked: false,
        };

        // Lock order: `by_id`, then `id_by_token_hash`.
        {
            let mut by_id = self
                .by_id
                .lock()
                .map_err(|_| PolicyError::Session("session store lock poisoned".to_owned()))?;
            // Full: drop expired and revoked sessions first; never evict a live one (ADR 0011).
            let purged = if by_id.len() >= self.max_entries {
                Self::purge(&mut by_id)
            } else {
                Vec::new()
            };
            if by_id.len() >= self.max_entries {
                drop(by_id);
                self.drop_token_hashes(&purged);
                return Err(PolicyError::ResourceLimit {
                    store: "scoped_sessions",
                    limit: self.max_entries,
                });
            }
            // Both maps change under the `by_id` lock, so a concurrent sweep cannot purge the
            // session before its token hash is indexed (which would leave a stale hash).
            let mut idx = self
                .id_by_token_hash
                .lock()
                .map_err(|_| PolicyError::Session("session store lock poisoned".to_owned()))?;
            for hash in &purged {
                idx.remove(hash);
            }
            by_id.insert(session_id.clone(), stored);
            idx.insert(token_hash, session_id.clone());
        }

        Ok(IssuedSession {
            session_id,
            session_token,
            label,
            agent_profile,
            created_at_epoch_secs: now_epoch,
            expires_at_epoch_secs,
        })
    }

    /// Validates an opaque `session_token`, returning its `SessionSummary` if active.
    pub fn validate(&self, session_token: &str) -> Result<SessionSummary, PolicyError> {
        let trimmed = session_token.trim();
        if trimmed.is_empty() {
            return Err(PolicyError::Session("missing session token".to_owned()));
        }
        let token_hash = sha256_hex(trimmed);
        let session_id = self
            .id_by_token_hash
            .lock()
            .ok()
            .and_then(|idx| idx.get(&token_hash).cloned())
            .ok_or_else(|| PolicyError::Session("invalid or unknown session token".to_owned()))?;

        let by_id = self
            .by_id
            .lock()
            .map_err(|_| PolicyError::Session("session store lock poisoned".to_owned()))?;
        let Some(entry) = by_id.get(&session_id) else {
            return Err(PolicyError::Session(
                "invalid or unknown session token".to_owned(),
            ));
        };
        if entry.revoked {
            return Err(PolicyError::Session(format!(
                "session `{}` has been revoked",
                entry.summary.session_id
            )));
        }
        if Instant::now() >= entry.expires_at {
            return Err(PolicyError::Session(format!(
                "session `{}` has expired",
                entry.summary.session_id
            )));
        }
        Ok(entry.summary.clone())
    }

    /// Lists all active (non-revoked, non-expired) sessions without exposing raw tokens.
    #[must_use]
    pub fn list_active(&self) -> Vec<SessionSummary> {
        let now = Instant::now();
        let Ok(by_id) = self.by_id.lock() else {
            return Vec::new();
        };
        by_id
            .values()
            .filter(|e| !e.revoked && now < e.expires_at)
            .map(|e| e.summary.clone())
            .collect()
    }

    /// Immediately revokes a session identified by either its `session_id` or its raw `session_token`.
    /// Returns `true` if an existing session was revoked.
    pub fn revoke(&self, id_or_token: &str) -> bool {
        let trimmed = id_or_token.trim();
        if trimmed.is_empty() {
            return false;
        }
        let target_id = if let Ok(by_id) = self.by_id.lock()
            && by_id.contains_key(trimmed)
        {
            Some(trimmed.to_owned())
        } else {
            let hash = sha256_hex(trimmed);
            self.id_by_token_hash
                .lock()
                .ok()
                .and_then(|idx| idx.get(&hash).cloned())
        };

        let Some(sid) = target_id else {
            return false;
        };

        let mut token_hash_to_drop = None;
        let revoked = if let Ok(mut by_id) = self.by_id.lock()
            && let Some(entry) = by_id.get_mut(&sid)
        {
            if entry.revoked {
                false
            } else {
                entry.revoked = true;
                token_hash_to_drop = Some(entry.token_hash.clone());
                true
            }
        } else {
            false
        };

        let _ = token_hash_to_drop;
        revoked
    }
}

impl Sweep for SessionStore {
    fn store_name(&self) -> &'static str {
        "scoped_sessions"
    }

    /// Removes expired and revoked sessions and their token index entries.
    fn sweep(&self) -> usize {
        let purged = match self.by_id.lock() {
            Ok(mut by_id) => Self::purge(&mut by_id),
            Err(_) => return 0,
        };
        self.drop_token_hashes(&purged);
        purged.len()
    }
}

fn sha256_hex(input: &str) -> String {
    compute_sha256_hex(input.as_bytes())
}

fn random_hex(num_bytes: usize) -> Result<String, PolicyError> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|e| PolicyError::Session(format!("CSPRNG failed: {e}")))?;
    Ok(hex::encode(buf))
}
