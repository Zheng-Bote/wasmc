//! Host resource bounds for in-memory stores and bridged frames (requirements §10.3, ADR 0011).

use serde::{Deserialize, Serialize};

use crate::error::PolicyError;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
const MAX_ENTRIES: usize = 1_000_000;
const MAX_RETENTION_SECS: u64 = 7 * 24 * 3600;

/// Host-only limits from `[limits]` in `~/.wasmcp/config.toml` (ADR 0011 decision 5).
///
/// A workspace `.wasmcp.toml` cannot change them. Missing keys take the defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostLimits {
    /// Live (not yet expired) HITL approvals held at once.
    pub max_pending_approvals: usize,
    /// Admin-issued scoped sessions held at once.
    pub max_scoped_sessions: usize,
    /// MCP Streamable HTTP sessions held at once.
    pub max_mcp_http_sessions: usize,
    /// Idle time after which an MCP HTTP session without an open SSE stream is removed.
    pub mcp_http_session_idle_secs: u64,
    /// A2A tasks held by the gateway, and separately by the client tracker.
    pub max_a2a_tasks: usize,
    /// Retention of A2A tasks in a terminal state, from their last update.
    pub a2a_terminal_task_retention_secs: u64,
    /// Retention of A2A tasks in any other state, from their last update.
    pub a2a_active_task_retention_secs: u64,
    /// Shadow-mode records kept (newest first out of a ring buffer).
    pub max_shadow_records: usize,
    /// Longest frame read from a bridged peer or the STDIO transport.
    pub max_frame_bytes: usize,
    /// Interval of the periodic sweeper.
    pub sweep_interval_secs: u64,
    /// Pages of `tools/list` read from one other server (ADR 0018).
    pub max_tool_list_pages: usize,
    /// Tool entries one other server may send in all pages together (ADR 0018).
    pub max_tools_per_server: usize,
}

impl Default for HostLimits {
    fn default() -> Self {
        Self {
            max_pending_approvals: 1024,
            max_scoped_sessions: 1024,
            max_mcp_http_sessions: 1024,
            mcp_http_session_idle_secs: 3600,
            max_a2a_tasks: 1024,
            a2a_terminal_task_retention_secs: 3600,
            a2a_active_task_retention_secs: 24 * 3600,
            max_shadow_records: 10_000,
            max_frame_bytes: 4 * MIB,
            sweep_interval_secs: 60,
            max_tool_list_pages: 100,
            max_tools_per_server: 1000,
        }
    }
}

impl HostLimits {
    /// Checks every value against its range (ADR 0011 decision 5, ADR 0018).
    ///
    /// # Errors
    /// [`PolicyError::Manifest`] naming the first key that is zero or out of range.
    pub fn validate(&self) -> Result<(), PolicyError> {
        let counts = [
            ("max_pending_approvals", self.max_pending_approvals),
            ("max_scoped_sessions", self.max_scoped_sessions),
            ("max_mcp_http_sessions", self.max_mcp_http_sessions),
            ("max_a2a_tasks", self.max_a2a_tasks),
            ("max_shadow_records", self.max_shadow_records),
        ];
        for (key, value) in counts {
            check_range(key, value as u128, 1, MAX_ENTRIES as u128)?;
        }
        let durations = [
            (
                "mcp_http_session_idle_secs",
                self.mcp_http_session_idle_secs,
            ),
            (
                "a2a_terminal_task_retention_secs",
                self.a2a_terminal_task_retention_secs,
            ),
            (
                "a2a_active_task_retention_secs",
                self.a2a_active_task_retention_secs,
            ),
        ];
        for (key, value) in durations {
            check_range(key, u128::from(value), 1, u128::from(MAX_RETENTION_SECS))?;
        }
        check_range(
            "sweep_interval_secs",
            u128::from(self.sweep_interval_secs),
            1,
            3600,
        )?;
        check_range(
            "max_tool_list_pages",
            self.max_tool_list_pages as u128,
            1,
            10_000,
        )?;
        check_range(
            "max_tools_per_server",
            self.max_tools_per_server as u128,
            1,
            100_000,
        )?;
        check_range(
            "max_frame_bytes",
            self.max_frame_bytes as u128,
            (64 * KIB) as u128,
            (64 * MIB) as u128,
        )
    }
}

fn check_range(key: &str, value: u128, min: u128, max: u128) -> Result<(), PolicyError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(PolicyError::Manifest(format!(
            "`limits.{key}` must be between {min} and {max}, got {value}"
        )))
    }
}

/// A store whose expired entries the periodic sweeper removes (ADR 0011 decision 3).
pub trait Sweep: Send + Sync {
    /// Short store name used in errors and telemetry (`approvals`, `scoped_sessions`, ...).
    fn store_name(&self) -> &'static str;

    /// Removes expired entries and returns how many were removed.
    fn sweep(&self) -> usize;
}
