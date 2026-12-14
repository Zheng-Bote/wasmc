use std::collections::VecDeque;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use wasmcp_runtime::AccessLevel;

/// Captured invocation recorded when tool shadowing (`--shadow`) intercepts a side-effecting call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowRecord {
    pub tool: String,
    pub component_id: String,
    pub access_level: AccessLevel,
    pub canonical_input: String,
    pub agent_profile: Option<String>,
    pub session_id: Option<String>,
    pub trace_id: String,
}

/// Result of [`ShadowRecorder::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// The record was stored without dropping another.
    Stored,
    /// The buffer was full and its oldest record was dropped for the first time; the caller
    /// reports `resource.limit_reached` (ADR 0011 decision 1).
    FirstDrop,
    /// The buffer was full and its oldest record was dropped again.
    Dropped,
}

#[derive(Debug, Default)]
struct Ring {
    records: VecDeque<ShadowRecord>,
    dropped: u64,
}

/// Thread-safe in-memory recorder of shadowed mutating/destructive tool invocations.
///
/// Bounded ring buffer: it keeps the newest `max_records` records and counts the dropped ones
/// (ADR 0011). Shadow records are an observation log, not state a later call depends on.
#[derive(Debug)]
pub struct ShadowRecorder {
    ring: Mutex<Ring>,
    max_records: usize,
}

impl Default for ShadowRecorder {
    fn default() -> Self {
        Self {
            ring: Mutex::new(Ring::default()),
            max_records: crate::limits::HostLimits::default().max_shadow_records,
        }
    }
}

impl ShadowRecorder {
    /// Creates an empty `ShadowRecorder` with the default capacity.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty `ShadowRecorder` that keeps at most `max_records` (at least 1).
    #[must_use]
    pub fn with_capacity_limit(max_records: usize) -> Self {
        Self {
            ring: Mutex::new(Ring::default()),
            max_records: max_records.max(1),
        }
    }

    /// Maximum number of records kept.
    #[must_use]
    pub fn capacity_limit(&self) -> usize {
        self.max_records
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ring> {
        self.ring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Appends a captured shadowed invocation, dropping the oldest one when full.
    pub fn record(&self, record: ShadowRecord) -> RecordOutcome {
        let mut ring = self.lock();
        let mut outcome = RecordOutcome::Stored;
        while ring.records.len() >= self.max_records {
            ring.records.pop_front();
            ring.dropped = ring.dropped.saturating_add(1);
            outcome = if ring.dropped == 1 {
                RecordOutcome::FirstDrop
            } else {
                RecordOutcome::Dropped
            };
        }
        ring.records.push_back(record);
        outcome
    }

    /// Returns a snapshot of the kept shadowed invocations, oldest first.
    #[must_use]
    pub fn records(&self) -> Vec<ShadowRecord> {
        self.lock().records.iter().cloned().collect()
    }

    /// Returns the number of kept shadowed invocations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    /// Returns `true` if no shadowed invocations are kept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns how many records were dropped because the buffer was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Clears all kept shadowed invocations (the dropped count is kept).
    pub fn clear(&self) {
        self.lock().records.clear();
    }
}
