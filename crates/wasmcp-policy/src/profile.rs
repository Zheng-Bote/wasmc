use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wasmcp_runtime::{AccessLevel, ToolMetadata};

use crate::error::PolicyError;

/// Raw TOML table layout for `~/.wasmcp/profiles/*.toml` (`docs/requirements.md` §9.2).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileBundle {
    #[serde(default)]
    pub profile: BTreeMap<String, AgentProfileSpec>,
}

/// Profile definition as written under `[profile.<name>]` in a profile TOML file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProfileSpec {
    #[serde(default)]
    pub description: String,
    pub max_access_level: AccessLevel,
    #[serde(default)]
    pub enabled_tools: Option<Vec<String>>,
    #[serde(default)]
    pub disabled_tools: Option<Vec<String>>,
    #[serde(default)]
    pub require_approval_for: Vec<AccessLevel>,
    #[serde(default)]
    pub default_dry_run: bool,
}

/// Validated named Agent Profile enforcing tool visibility and access-level separation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub name: String,
    pub description: String,
    pub max_access_level: AccessLevel,
    pub enabled_tools: Option<Vec<String>>,
    pub disabled_tools: Option<Vec<String>>,
    pub require_approval_for: Vec<AccessLevel>,
    pub default_dry_run: bool,
}

impl ProfileBundle {
    /// Parses a TOML profile bundle and validates structural invariants on every profile.
    pub fn parse_toml(raw: &str) -> Result<Self, PolicyError> {
        let bundle: Self = toml::from_str(raw).map_err(|e| PolicyError::Manifest(e.to_string()))?;
        if bundle.profile.is_empty() {
            return Err(PolicyError::Manifest(
                "profile file must define at least one `[profile.<name>]` section".to_owned(),
            ));
        }
        for (name, spec) in &bundle.profile {
            let profile = AgentProfile::from_spec(name.clone(), spec.clone());
            profile.validate_structure()?;
        }
        Ok(bundle)
    }

    /// Loads and merges all `*.toml` profile files from `profiles_dir`.
    pub fn load_from_dir(
        profiles_dir: &Path,
    ) -> Result<BTreeMap<String, AgentProfile>, PolicyError> {
        let mut profiles = BTreeMap::new();
        if !profiles_dir.exists() {
            return Ok(profiles);
        }
        let entries = fs::read_dir(profiles_dir)
            .map_err(|e| PolicyError::Manifest(format!("failed to read profiles dir: {e}")))?;
        for entry in entries {
            let entry = entry
                .map_err(|e| PolicyError::Manifest(format!("failed to read profile entry: {e}")))?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("toml") {
                continue;
            }
            let raw = fs::read_to_string(&path).map_err(|e| {
                PolicyError::Manifest(format!("failed to read profile `{}`: {e}", path.display()))
            })?;
            let bundle = Self::parse_toml(&raw)?;
            for (name, spec) in bundle.profile {
                if profiles.contains_key(&name) {
                    return Err(PolicyError::Manifest(format!(
                        "duplicate agent profile `{name}` across profile files"
                    )));
                }
                profiles.insert(name.clone(), AgentProfile::from_spec(name, spec));
            }
        }
        Ok(profiles)
    }

    /// Returns a named `AgentProfile` from this bundle.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<AgentProfile> {
        self.profile
            .get(name)
            .cloned()
            .map(|spec| AgentProfile::from_spec(name.to_owned(), spec))
    }
}

impl AgentProfile {
    /// Builds an `AgentProfile` from its name and parsed spec.
    #[must_use]
    pub fn from_spec(name: String, spec: AgentProfileSpec) -> Self {
        Self {
            name,
            description: spec.description,
            max_access_level: spec.max_access_level,
            enabled_tools: spec.enabled_tools,
            disabled_tools: spec.disabled_tools,
            require_approval_for: spec.require_approval_for,
            default_dry_run: spec.default_dry_run,
        }
    }

    /// Validates profile structure independent of any installed tool catalog.
    pub fn validate_structure(&self) -> Result<(), PolicyError> {
        if self.name.trim().is_empty() {
            return Err(PolicyError::Manifest(
                "profile name must not be empty".to_owned(),
            ));
        }
        if self.enabled_tools.is_some() && self.disabled_tools.is_some() {
            return Err(PolicyError::Manifest(format!(
                "profile `{}` cannot define both `enabled_tools` and `disabled_tools`",
                self.name
            )));
        }
        Ok(())
    }

    /// Validates profile tool references and access-level bounds against the installed catalog.
    pub fn validate_against_catalog(&self, catalog: &[ToolMetadata]) -> Result<(), PolicyError> {
        self.validate_structure()?;

        if let Some(enabled) = &self.enabled_tools {
            for tool_name in enabled {
                let Some(tool) = catalog.iter().find(|t| &t.name == tool_name) else {
                    return Err(PolicyError::Manifest(format!(
                        "profile `{}` references unknown tool `{tool_name}` in `enabled_tools`",
                        self.name
                    )));
                };
                if tool.access_level > self.max_access_level {
                    return Err(PolicyError::Manifest(format!(
                        "profile `{}` enables tool `{tool_name}` with access_level `{}` exceeding max_access_level `{}`",
                        self.name,
                        tool.access_level.as_str(),
                        self.max_access_level.as_str()
                    )));
                }
            }
        }

        if let Some(disabled) = &self.disabled_tools {
            for tool_name in disabled {
                if !catalog.iter().any(|t| &t.name == tool_name) {
                    return Err(PolicyError::Manifest(format!(
                        "profile `{}` references unknown tool `{tool_name}` in `disabled_tools`",
                        self.name
                    )));
                }
            }
        }

        Ok(())
    }

    /// Returns `true` if `tool` is permitted for discovery (`tools/list`) and execution (`tools/call`).
    #[must_use]
    pub fn allows_tool(&self, tool: &ToolMetadata) -> bool {
        if tool.access_level > self.max_access_level {
            return false;
        }
        if let Some(enabled) = &self.enabled_tools {
            return enabled.iter().any(|t| t == &tool.name);
        }
        if let Some(disabled) = &self.disabled_tools {
            return !disabled.iter().any(|t| t == &tool.name);
        }
        true
    }

    /// Returns `true` if invoking `tool` under this profile requires HITL approval.
    #[must_use]
    pub fn requires_approval(&self, tool: &ToolMetadata) -> bool {
        tool.requires_approval
            || tool.access_level == AccessLevel::Destructive
            || self.require_approval_for.contains(&tool.access_level)
    }
}
