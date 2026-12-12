use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wasmcp_runtime::{ComponentManifest, Limits, SqliteDatabasePermission, SqliteMode};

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

/// Value prefixes that reference host secrets; a project may never use them (§7.5 rule 3).
const SECRET_REFERENCE_PREFIXES: &[&str] = &["secret:", "env:", "keychain:"];

impl WorkspaceConfig {
    /// Validates the project-local config against the installed component manifests
    /// (requirements §7.5 rules 1–4). The stored manifests already carry the effective host
    /// database modes (including `wasmcp install --db-mode`).
    ///
    /// # Errors
    /// Returns [`PolicyError::Manifest`] naming component, key or alias, and `.wasmcp.toml`
    /// for the first violation. Nothing is silently ignored.
    pub fn validate_against_manifests(
        &self,
        manifests: &BTreeMap<String, ComponentManifest>,
    ) -> Result<(), PolicyError> {
        for (component_id, ws) in &self.components {
            let fail = |msg: String| {
                Err(PolicyError::Manifest(format!(
                    "{WORKSPACE_CONFIG_FILE}: components.{component_id}: {msg}"
                )))
            };
            let Some(manifest) = manifests.get(component_id) else {
                return fail("component is not installed".to_owned());
            };
            let mut keys: Vec<&String> = ws.config.keys().collect();
            keys.sort();
            for key in keys {
                if !manifest.config.is_workspace_overridable(key) {
                    return fail(format!(
                        "config key `{key}` may not be set from a project (not in the manifest's `workspace_overridable_keys`; credentials, endpoints and modes are host-only)"
                    ));
                }
                let value = ws.config.get(key).map_or("", String::as_str);
                let lower = value.trim().to_ascii_lowercase();
                if SECRET_REFERENCE_PREFIXES
                    .iter()
                    .any(|p| lower.starts_with(p))
                {
                    return fail(format!(
                        "config key `{key}` must not reference a host secret"
                    ));
                }
            }
            let mut seen_aliases = std::collections::BTreeSet::new();
            for db in &ws.databases {
                if !seen_aliases.insert(db.alias.as_str()) {
                    return fail(format!("database alias `{}` is listed twice", db.alias));
                }
                let Some(declared) = manifest
                    .permissions
                    .sqlite
                    .databases
                    .iter()
                    .find(|d| d.alias == db.alias)
                else {
                    return fail(format!(
                        "database alias `{}` is not declared by the component manifest",
                        db.alias
                    ));
                };
                let Some(rel) = db.path.trim().strip_prefix("$WORKSPACE/") else {
                    return fail(format!(
                        "database `{}` path must start with `$WORKSPACE/`",
                        db.alias
                    ));
                };
                let rel_path = Path::new(rel);
                if rel.trim().is_empty()
                    || rel_path.is_absolute()
                    || rel_path.components().any(|c| {
                        matches!(
                            c,
                            std::path::Component::ParentDir
                                | std::path::Component::RootDir
                                | std::path::Component::Prefix(_)
                        )
                    })
                {
                    return fail(format!(
                        "database `{}` path must name a file inside `$WORKSPACE/` without `..` or root components",
                        db.alias
                    ));
                }
                if declared.mode == SqliteMode::ReadOnly && db.mode == SqliteMode::ReadWrite {
                    return fail(format!(
                        "database `{}` may not widen `read_only` to `read_write`",
                        db.alias
                    ));
                }
            }
        }
        Ok(())
    }

    /// Validated project-local SQLite overrides for `component_id` (empty if none).
    #[must_use]
    pub fn sqlite_overrides(&self, component_id: &str) -> Vec<SqliteDatabasePermission> {
        self.components
            .get(component_id)
            .map(|c| c.databases.clone())
            .unwrap_or_default()
    }

    /// Project-local config values for `component_id` that the manifest allows.
    #[must_use]
    pub fn overridable_config(
        &self,
        component_id: &str,
        manifest_config: &wasmcp_runtime::ConfigSpec,
    ) -> Vec<(String, String)> {
        self.components
            .get(component_id)
            .map(|c| {
                c.config
                    .iter()
                    .filter(|(k, _)| manifest_config.is_workspace_overridable(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default()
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
