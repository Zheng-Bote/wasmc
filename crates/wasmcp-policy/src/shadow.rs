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

/// Thread-safe in-memory recorder of shadowed mutating/destructive tool invocations.
#[derive(Debug, Default)]
pub struct ShadowRecorder {
    records: Mutex<Vec<ShadowRecord>>,
}

impl ShadowRecorder {
    /// Creates an empty `ShadowRecorder`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a captured shadowed invocation.
    pub fn record(&self, record: ShadowRecord) {
        let mut guard = self
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(record);
    }

    /// Returns a snapshot of all recorded shadowed invocations.
    #[must_use]
    pub fn records(&self) -> Vec<ShadowRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns the number of recorded shadowed invocations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns `true` if no shadowed invocations have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Clears all recorded shadowed invocations.
    pub fn clear(&self) {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}
