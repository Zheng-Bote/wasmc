use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wasmcp_runtime::{Limits, SqliteDatabasePermission};

use crate::error::PolicyError;

/// Default filename for project-local configuration (`docs/requirements.md` §9.3).
pub const WORKSPACE_CONFIG_FILE: &str = ".wasmcp.toml";

/// Optional project-local configuration discovered under `--workspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub limits: Option<WorkspaceLimits>,
    #[serde(default)]
    pub components: BTreeMap<String, WorkspaceComponentConfig>,
}

/// Resource limit overrides in `.wasmcp.toml` (merged strictly via least-privilege `min`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLimits {
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_memory_mb: Option<usize>,
    #[serde(default)]
    pub max_fuel: Option<u64>,
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
}

/// Per-component project-local configuration overrides in `.wasmcp.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceComponentConfig {
    #[serde(default)]
    pub databases: Vec<SqliteDatabasePermission>,
    #[serde(default)]
    pub config: HashMap<String, String>,
}

impl WorkspaceConfig {
    /// Parses and validates a `.wasmcp.toml` document.
    pub fn parse_toml(raw: &str) -> Result<Self, PolicyError> {
        let cfg: Self = toml::from_str(raw).map_err(|e| PolicyError::Manifest(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Loads `<workspace_dir>/.wasmcp.toml` if present, returning `Ok(None)` when absent.
    pub fn discover(workspace_dir: &Path) -> Result<Option<Self>, PolicyError> {
        let path = workspace_dir.join(WORKSPACE_CONFIG_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path).map_err(|e| {
            PolicyError::Manifest(format!("failed to read `{}`: {e}", path.display()))
        })?;
        Self::parse_toml(&raw).map(Some)
    }

    /// Validates non-zero resource limit values in `.wasmcp.toml`.
    pub fn validate(&self) -> Result<(), PolicyError> {
        if let Some(limits) = &self.limits
            && (limits.timeout_ms == Some(0)
                || limits.max_memory_mb == Some(0)
                || limits.max_fuel == Some(0)
                || limits.max_output_bytes == Some(0))
        {
            return Err(PolicyError::Manifest(
                "workspace `.wasmcp.toml` limits must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Merges project-local `.wasmcp.toml` limits into base component/global limits using strict
/// least-privilege intersection (`min(base, project)`): project configs may tighten caps
/// but may never escalate beyond host-approved limits.
#[must_use]
pub fn merge_limits(base: &Limits, project: Option<&WorkspaceLimits>) -> Limits {
    let Some(project) = project else {
        return base.clone();
    };
    Limits {
        timeout_ms: project
            .timeout_ms
            .map_or(base.timeout_ms, |v| base.timeout_ms.min(v)),
        max_memory_mb: project
            .max_memory_mb
            .map_or(base.max_memory_mb, |v| base.max_memory_mb.min(v)),
        max_fuel: project
            .max_fuel
            .map_or(base.max_fuel, |v| base.max_fuel.min(v)),
        max_output_bytes: project
            .max_output_bytes
            .map_or(base.max_output_bytes, |v| base.max_output_bytes.min(v)),
    }
}
