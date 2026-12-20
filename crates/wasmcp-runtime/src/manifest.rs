use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bindings::wasmcp::tool::types as wit_types;
use crate::error::RuntimeError;
use crate::program::{ProgramPermission, validate_permissions};
use crate::wasi::parse_outbound_allowlist;

/// Intrinsic tool access level ordered from least to most privileged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    ReadOnly,
    Mutating,
    Destructive,
}

impl AccessLevel {
    /// Returns the canonical snake_case representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Mutating => "mutating",
            Self::Destructive => "destructive",
        }
    }
}

impl From<wit_types::AccessLevel> for AccessLevel {
    fn from(value: wit_types::AccessLevel) -> Self {
        match value {
            wit_types::AccessLevel::ReadOnly => Self::ReadOnly,
            wit_types::AccessLevel::Mutating => Self::Mutating,
            wit_types::AccessLevel::Destructive => Self::Destructive,
        }
    }
}

/// Authoritative tool metadata extracted from component `get-tools()` and cached in `registry.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMetadata {
    pub name: String,
    pub description: String,
    pub input_schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<String>,
    pub access_level: AccessLevel,
    pub idempotent: bool,
    pub open_world: bool,
    pub supports_dry_run: bool,
    pub requires_approval: bool,
}

impl From<wit_types::ToolInfo> for ToolMetadata {
    fn from(info: wit_types::ToolInfo) -> Self {
        Self {
            name: info.name,
            description: info.description,
            input_schema: info.input_schema,
            output_schema: info.output_schema,
            access_level: info.access_level.into(),
            idempotent: info.idempotent,
            open_world: info.open_world,
            supports_dry_run: info.supports_dry_run,
            requires_approval: info.requires_approval,
        }
    }
}

/// Component ABI kind declared in `manifest.toml` (`tool` default for `wasmcp:tool`, `agent` for `wasmcp:agent`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    #[default]
    Tool,
    Agent,
}

impl ComponentKind {
    /// Returns the canonical snake_case representation.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Agent => "agent",
        }
    }
}

/// Component manifest declaring scoped capabilities, limits, config keys, and tightening-only overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentManifest {
    pub id: String,
    pub version: String,
    pub component: String,
    #[serde(default)]
    pub kind: ComponentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Optional 64-char hex Ed25519 verifying key of the manifest signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_public_key: Option<String>,
    /// Optional 128-char hex Ed25519 signature over
    /// `"wasmcp-v2:<id>:<version>:<sha256>:<manifest_sha256>"` (deprecated: `"wasmcp-v1:<id>:<version>:<sha256>"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub config: ConfigSpec,
    #[serde(default)]
    pub tool_overrides: BTreeMap<String, ToolOverride>,
}

/// Scoped deny-by-default capability declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub filesystem: FilesystemPermissions,
    #[serde(default)]
    pub network: NetworkPermissions,
    #[serde(default)]
    pub sqlite: SqlitePermissions,
    #[serde(default)]
    pub postgres: PostgresPermissions,
    #[serde(default)]
    pub state: StatePermissions,
    #[serde(default)]
    pub process: ProcessPermissions,
}

/// Workspace-scoped filesystem read/write directory allowlists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemPermissions {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

/// Outbound network `host:port` allowlist.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPermissions {
    #[serde(default)]
    pub outbound: Vec<String>,
}

/// Host-enforced SQLite database alias declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlitePermissions {
    #[serde(default)]
    pub databases: Vec<SqliteDatabasePermission>,
}

/// Single scoped SQLite database access entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqliteDatabasePermission {
    pub alias: String,
    pub path: String,
    pub mode: SqliteMode,
}

/// SQLite connection open mode enforced by the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteMode {
    #[default]
    ReadOnly,
    ReadWrite,
}

/// Host-enforced PostgreSQL database alias declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostgresPermissions {
    #[serde(default)]
    pub databases: Vec<PostgresDatabasePermission>,
}

/// Single scoped PostgreSQL database access entry (host resolves URI via `config_key`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostgresDatabasePermission {
    pub alias: String,
    pub config_key: String,
    #[serde(default)]
    pub mode: PostgresMode,
}

/// PostgreSQL transaction/write access mode enforced by the host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostgresMode {
    #[default]
    ReadOnly,
    ReadWrite,
}

impl From<SqliteMode> for PostgresMode {
    fn from(mode: SqliteMode) -> Self {
        match mode {
            SqliteMode::ReadOnly => Self::ReadOnly,
            SqliteMode::ReadWrite => Self::ReadWrite,
        }
    }
}

/// Component-private persistent state directory access (`~/.wasmcp/state/<id>/`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatePermissions {
    #[serde(default)]
    pub enabled: bool,
}

/// Process execution capability (denied by default).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessPermissions {
    /// Free process execution. Always refused; see `programs`.
    #[serde(default)]
    pub execute: bool,
    /// Programs with fixed operations, run by the host (ADR 0014).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<ProgramPermission>,
}

/// Deterministic execution resource caps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_max_memory_mb")]
    pub max_memory_mb: usize,
    #[serde(default = "default_max_fuel")]
    pub max_fuel: u64,
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
}

const fn default_timeout_ms() -> u64 {
    30_000
}

const fn default_max_memory_mb() -> usize {
    64
}

const fn default_max_fuel() -> u64 {
    10_000_000
}

const fn default_max_output_bytes() -> usize {
    65_536
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_ms: default_timeout_ms(),
            max_memory_mb: default_max_memory_mb(),
            max_fuel: default_max_fuel(),
            max_output_bytes: default_max_output_bytes(),
        }
    }
}

/// Host-injected configuration and secret keys accessible via `wasmcp:config/get`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSpec {
    #[serde(default)]
    pub required_keys: Vec<String>,
    #[serde(default)]
    pub optional_keys: Vec<String>,
    /// Declared keys that a project-local `.wasmcp.toml` may set (requirements §7.5 rule 1).
    /// Host-only keys (see [`HOST_ONLY_CONFIG_KEY_SUFFIXES`]) are never allowed here.
    #[serde(default)]
    pub workspace_overridable_keys: Vec<String>,
    /// Declared keys whose value a component of `wasmcp:tool@0.4.0` cannot read. The host inserts
    /// it into outgoing requests instead (ADR 0007 decision 4, ADR 0013).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_keys: Vec<String>,
}

impl ConfigSpec {
    /// Returns true if `key` is explicitly declared as required or optional.
    #[must_use]
    pub fn is_declared(&self, key: &str) -> bool {
        self.required_keys.iter().any(|k| k == key) || self.optional_keys.iter().any(|k| k == key)
    }

    /// Declared keys that are named like a credential but missing in `secret_keys`.
    #[must_use]
    pub fn unprotected_credentials(&self) -> Vec<&str> {
        self.required_keys
            .iter()
            .chain(&self.optional_keys)
            .filter(|key| {
                ["_key", "_token", "_password", "_secret"]
                    .iter()
                    .any(|suffix| key.ends_with(suffix))
                    && !self.secret_keys.contains(key)
            })
            .map(String::as_str)
            .collect()
    }

    /// Returns true if a project-local `.wasmcp.toml` may set `key`.
    #[must_use]
    pub fn is_workspace_overridable(&self, key: &str) -> bool {
        self.workspace_overridable_keys.iter().any(|k| k == key)
    }
}

/// Name suffixes of security-relevant config keys: credentials, endpoint selection and mode
/// switches. Such keys are host-only and can never be set from a project (requirements §7.5
/// rule 2).
pub const HOST_ONLY_CONFIG_KEY_SUFFIXES: &[&str] = &[
    "_api_key",
    "_key",
    "_token",
    "_password",
    "_secret",
    "_dsn",
    "_url",
    "_address",
    "_host",
    "_port",
    "_mode",
    "_username",
    "_user",
];

/// Name suffixes of config keys that never hold a secret. Their values stay readable in logs and
/// errors: `local` or a `host:port` would otherwise be cut out of unrelated text. In return, a
/// secret reference is refused there. URLs are not listed, because they can contain tokens.
const PLAIN_CONFIG_KEY_SUFFIXES: &[&str] = &["_mode", "_address", "_host", "_port", "_model"];

/// Returns true if the config key never holds a secret, judged by its name.
#[must_use]
pub fn is_plain_config_key(key: &str) -> bool {
    PLAIN_CONFIG_KEY_SUFFIXES.iter().any(|s| key.ends_with(s))
}

/// SHA-256 of the canonical form of a manifest (ADR 0005 decision 1/4): the TOML document is
/// parsed, the top-level `signature` field is removed, and the result is serialized as compact
/// JSON with sorted keys. Formatting, comments and key order therefore do not change the digest;
/// every capability does.
///
/// # Errors
/// Returns [`RuntimeError::Manifest`] if `raw` is not valid TOML or cannot be converted.
pub fn canonical_manifest_sha256(raw: &str) -> Result<String, RuntimeError> {
    let doc: toml::Value = toml::from_str(raw)
        .map_err(|e| RuntimeError::Manifest(format!("invalid manifest TOML: {e}")))?;
    canonical_manifest_sha256_of_value(&doc)
}

/// [`canonical_manifest_sha256`] of an already parsed manifest document (used by `wasmcp sign`
/// to digest a manifest with `sha256` / `signer_public_key` inserted).
///
/// # Errors
/// Returns [`RuntimeError::Manifest`] if the document contains a non-finite float (`nan`,
/// `inf`): those have no unambiguous canonical form.
pub fn canonical_manifest_sha256_of_value(doc: &toml::Value) -> Result<String, RuntimeError> {
    fn reject_non_finite(value: &toml::Value) -> Result<(), RuntimeError> {
        match value {
            toml::Value::Float(f) if !f.is_finite() => Err(RuntimeError::Manifest(
                "manifest contains a non-finite float (nan/inf), which has no canonical form"
                    .to_owned(),
            )),
            toml::Value::Array(items) => items.iter().try_for_each(reject_non_finite),
            toml::Value::Table(table) => table.values().try_for_each(reject_non_finite),
            _ => Ok(()),
        }
    }
    reject_non_finite(doc)?;
    let mut doc = doc.clone();
    if let Some(table) = doc.as_table_mut() {
        table.remove("signature");
    }
    let json = serde_json::to_value(&doc)
        .map_err(|e| RuntimeError::Manifest(format!("manifest is not JSON-representable: {e}")))?;
    let canonical =
        serde_json::to_string(&json).map_err(|e| RuntimeError::Serialization(e.to_string()))?;
    Ok(crate::registry::compute_sha256_hex(canonical.as_bytes()))
}

/// Returns true if `key` names a credential, endpoint or mode switch (host-only).
#[must_use]
pub fn is_host_only_config_key(key: &str) -> bool {
    // Normalize `-`/`.` to `_` and prefix `_`, so bare (`password`, `url`) and hyphenated
    // (`api-key`, `base-url`) names match the same suffixes.
    let normalized: String = std::iter::once('_')
        .chain(key.trim().chars().map(|c| match c {
            '-' | '.' => '_',
            other => other.to_ascii_lowercase(),
        }))
        .collect();
    HOST_ONLY_CONFIG_KEY_SUFFIXES
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

/// Optional host policy overrides for a specific tool (may only tighten safety hints).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_level: Option<AccessLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_approval: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fuel: Option<u64>,
}

impl ComponentManifest {
    /// Parses and validates a `manifest.toml` document.
    pub fn parse_toml(raw: &str) -> Result<Self, RuntimeError> {
        // The parser quotes the source line, and serde quotes the offending value. Both may be
        // a plaintext secret, so only the line and texts without values are reported.
        let manifest: Self = toml::from_str(raw).map_err(|e| {
            let line = e
                .span()
                .and_then(|span| raw.get(..span.start))
                .map_or(1, |before| before.matches('\n').count() + 1);
            let message = e.message();
            let names_only =
                message.starts_with("unknown field") || message.starts_with("missing field");
            let text = if names_only {
                message
            } else {
                "a value has the wrong type or is not allowed here"
            };
            RuntimeError::Manifest(format!("invalid manifest (line {line}): {text}"))
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validates `permissions.network.outbound` entries strictly.
    ///
    /// Deliberately separate from [`Self::validate`]: `parse_toml` also loads installed
    /// components, and an installed component with an invalid allowlist must not stop other
    /// components from loading. Invocation still refuses the invalid allowlist.
    pub fn validate_outbound(&self) -> Result<(), RuntimeError> {
        parse_outbound_allowlist(&self.permissions.network.outbound).map(|_| ())
    }

    /// Validates structural invariants of the manifest.
    pub fn validate(&self) -> Result<(), RuntimeError> {
        if !is_valid_component_id(&self.id) {
            return Err(RuntimeError::Manifest(format!(
                "invalid component id `{}`: must match ^[a-z0-9][a-z0-9_-]*$",
                self.id
            )));
        }
        if self.version.trim().is_empty() {
            return Err(RuntimeError::Manifest(
                "manifest `version` must not be empty".to_owned(),
            ));
        }
        if self.component.trim().is_empty() {
            return Err(RuntimeError::Manifest(
                "manifest `component` filename must not be empty".to_owned(),
            ));
        }
        if let Some(sha) = &self.sha256
            && (sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
            return Err(RuntimeError::Manifest(format!(
                "manifest `sha256` must be 64 lowercase hex characters, got `{sha}`"
            )));
        }
        if self.limits.timeout_ms == 0
            || self.limits.max_memory_mb == 0
            || self.limits.max_fuel == 0
            || self.limits.max_output_bytes == 0
        {
            return Err(RuntimeError::Manifest(
                "all resource limits must be greater than zero".to_owned(),
            ));
        }
        let programs = &self.permissions.process.programs;
        if self.kind == ComponentKind::Agent && !programs.is_empty() {
            return Err(RuntimeError::Manifest(
                "agent components must not declare permissions.process.programs".to_owned(),
            ));
        }
        validate_permissions(programs)?;
        for db in &self.permissions.postgres.databases {
            if db.alias.trim().is_empty() {
                return Err(RuntimeError::Manifest(
                    "postgres database alias must not be empty".to_owned(),
                ));
            }
            if db.config_key.trim().is_empty() {
                return Err(RuntimeError::Manifest(format!(
                    "postgres database `{}` config_key must not be empty",
                    db.alias
                )));
            }
        }
        for key in self
            .config
            .required_keys
            .iter()
            .chain(self.config.optional_keys.iter())
        {
            if key.trim().is_empty() {
                return Err(RuntimeError::Manifest(
                    "config keys must not be empty".to_owned(),
                ));
            }
        }
        for key in &self.config.workspace_overridable_keys {
            if !self.config.is_declared(key) {
                return Err(RuntimeError::Manifest(format!(
                    "workspace_overridable_keys lists `{key}`, which is not declared in required_keys or optional_keys"
                )));
            }
            if is_host_only_config_key(key) {
                return Err(RuntimeError::Manifest(format!(
                    "workspace_overridable_keys must not list host-only key `{key}` (credentials, endpoints and modes are host-only)"
                )));
            }
            if self
                .permissions
                .postgres
                .databases
                .iter()
                .any(|db| db.config_key == *key)
            {
                return Err(RuntimeError::Manifest(format!(
                    "workspace_overridable_keys must not list `{key}`, the config_key of a PostgreSQL database (DSNs are host-only)"
                )));
            }
        }
        for key in &self.config.secret_keys {
            let problem = if !self.config.is_declared(key) {
                "which is not declared in required_keys or optional_keys"
            } else if self.config.is_workspace_overridable(key) {
                "which is also listed in workspace_overridable_keys"
            } else if is_plain_config_key(key) {
                "whose name marks it as a value that is never secret"
            } else {
                continue;
            };
            return Err(RuntimeError::Manifest(format!(
                "secret_keys lists `{key}`, {problem}"
            )));
        }
        for (tool_name, ov) in &self.tool_overrides {
            if ov.timeout_ms == Some(0) || ov.max_fuel == Some(0) || ov.max_output_bytes == Some(0)
            {
                return Err(RuntimeError::Manifest(format!(
                    "tool_overrides.{tool_name} limits must be greater than zero"
                )));
            }
        }
        Ok(())
    }

    /// Returns effective execution limits for `tool_name` taking `tool_overrides` into account.
    #[must_use]
    pub fn effective_limits(&self, tool_name: &str) -> Limits {
        let mut limits = self.limits.clone();
        if let Some(ov) = self.tool_overrides.get(tool_name) {
            if let Some(timeout_ms) = ov.timeout_ms {
                limits.timeout_ms = timeout_ms;
            }
            if let Some(max_fuel) = ov.max_fuel {
                limits.max_fuel = max_fuel;
            }
            if let Some(max_output_bytes) = ov.max_output_bytes {
                limits.max_output_bytes = max_output_bytes;
            }
        }
        limits
    }

    /// Validates `tool_overrides` against component `get-tools()` metadata and returns
    /// effective tool metadata. Rejects any override that weakens intrinsic safety hints.
    pub fn apply_tool_overrides(
        &self,
        tools: &[ToolMetadata],
    ) -> Result<Vec<ToolMetadata>, RuntimeError> {
        for override_tool in self.tool_overrides.keys() {
            if !tools.iter().any(|t| &t.name == override_tool) {
                return Err(RuntimeError::Manifest(format!(
                    "tool_overrides references unknown tool `{override_tool}`"
                )));
            }
        }

        let mut effective = Vec::with_capacity(tools.len());
        for tool in tools {
            let mut merged = tool.clone();
            if let Some(ov) = self.tool_overrides.get(&tool.name) {
                if let Some(override_level) = ov.access_level {
                    if override_level < tool.access_level {
                        return Err(RuntimeError::Manifest(format!(
                            "tool_overrides.{} cannot weaken access_level from `{}` to `{}`",
                            tool.name,
                            tool.access_level.as_str(),
                            override_level.as_str()
                        )));
                    }
                    merged.access_level = override_level;
                }
                if let Some(override_approval) = ov.requires_approval {
                    if tool.requires_approval && !override_approval {
                        return Err(RuntimeError::Manifest(format!(
                            "tool_overrides.{} cannot weaken requires_approval from true to false",
                            tool.name
                        )));
                    }
                    merged.requires_approval = override_approval;
                }
                if let Some(override_open_world) = ov.open_world {
                    if tool.open_world && !override_open_world {
                        return Err(RuntimeError::Manifest(format!(
                            "tool_overrides.{} cannot weaken open_world from true to false",
                            tool.name
                        )));
                    }
                    merged.open_world = override_open_world;
                }
            }
            effective.push(merged);
        }
        Ok(effective)
    }
}

fn is_valid_component_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !matches!(first, b'a'..=b'z' | b'0'..=b'9') {
        return false;
    }
    bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "id = \"demo\"\nversion = \"0.1.0\"\ncomponent = \"demo.wasm\"\n";

    fn parse_error(extra: &str) -> String {
        let raw = format!("{BASE}{extra}");
        let err = ComponentManifest::parse_toml(&raw).expect_err("unknown key must be refused");
        assert!(
            matches!(&err, RuntimeError::Manifest(_)),
            "wrong error type: {err:?}"
        );
        err.to_string()
    }

    // manifest-strictness AC-1: an unknown key at the top level is refused and named
    #[test]
    fn test_component_manifest_refuses_unknown_top_level_key() {
        let msg = parse_error("bogus_top = true\n");
        assert!(msg.contains("bogus_top"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions] is refused and named
    #[test]
    fn test_permissions_refuses_unknown_key() {
        let msg = parse_error("[permissions]\nbogus_permission = true\n");
        assert!(msg.contains("bogus_permission"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.filesystem] is refused and named
    #[test]
    fn test_filesystem_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.filesystem]\nread = []\nbogus_filesystem = true\n");
        assert!(msg.contains("bogus_filesystem"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.network] is refused and named
    #[test]
    fn test_network_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.network]\noutbound = []\nbogus_network = true\n");
        assert!(msg.contains("bogus_network"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.sqlite] is refused and named
    #[test]
    fn test_sqlite_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.sqlite]\ndatabases = []\nbogus_sqlite = true\n");
        assert!(msg.contains("bogus_sqlite"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.postgres] is refused and named
    #[test]
    fn test_postgres_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.postgres]\ndatabases = []\nbogus_postgres = true\n");
        assert!(msg.contains("bogus_postgres"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key in a [[permissions.postgres.databases]] entry is refused and named
    #[test]
    fn test_postgres_database_permission_refuses_unknown_key() {
        let msg = parse_error(
            "[permissions.postgres]\ndatabases = [{ alias = \"main\", config_key = \"db_url\", mode = \"read_only\", bogus_postgres_db = true }]\n",
        );
        assert!(msg.contains("bogus_postgres_db"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.state] is refused and named
    #[test]
    fn test_state_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.state]\nenabled = false\nbogus_state = true\n");
        assert!(msg.contains("bogus_state"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [permissions.process] is refused and named
    #[test]
    fn test_process_permissions_refuse_unknown_key() {
        let msg = parse_error("[permissions.process]\nexecute = false\nbogus_process = true\n");
        assert!(msg.contains("bogus_process"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [limits] is refused and named
    #[test]
    fn test_limits_refuse_unknown_key() {
        let msg = parse_error("[limits]\nmax_fuel = 1000\nbogus_limit = true\n");
        assert!(msg.contains("bogus_limit"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [config] is refused and named
    #[test]
    fn test_config_spec_refuses_unknown_key() {
        let msg = parse_error("[config]\nrequired_keys = []\nbogus_config = true\n");
        assert!(msg.contains("bogus_config"), "{msg}");
    }

    // manifest-strictness AC-1: an unknown key under [tool_overrides.<tool>] is refused and named
    #[test]
    fn test_tool_override_refuses_unknown_key() {
        let msg = parse_error("[tool_overrides.echo]\ntimeout_ms = 1000\nbogus_override = true\n");
        assert!(msg.contains("bogus_override"), "{msg}");
    }

    // manifest-strictness AC-1: the issue example `outboud` under [permissions.network] is refused and named
    #[test]
    fn test_unknown_outboud_under_network_is_refused() {
        let msg = parse_error("[permissions.network]\noutboud = [\"example.com:443\"]\n");
        assert!(msg.contains("outboud"), "{msg}");
    }

    // manifest-strictness AC-1: the issue example `secret_key` under [config] is refused and named
    #[test]
    fn test_unknown_secret_key_under_config_is_refused() {
        let msg =
            parse_error("[config]\nrequired_keys = [\"api_key\"]\nsecret_key = [\"api_key\"]\n");
        assert!(msg.contains("secret_key"), "{msg}");
    }

    // manifest-strictness AC-1: a parse error names the unknown key and line but does not echo the literal value
    #[test]
    fn test_parse_error_does_not_echo_literal_value() {
        let raw = format!("{BASE}[config]\napi_key = \"sk-live-secret-value\"\n");
        let err = ComponentManifest::parse_toml(&raw).expect_err("unknown key must be refused");
        assert!(
            matches!(&err, RuntimeError::Manifest(_)),
            "wrong error type: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("invalid manifest (line "), "{msg}");
        assert!(msg.contains("api_key"), "{msg}");
        assert!(msg.contains("unknown field"), "{msg}");
        assert!(!msg.contains("sk-live-secret-value"), "{msg}");
    }

    // manifest-strictness AC-1: a wrong-typed value is refused without echoing the value
    #[test]
    fn test_parse_error_does_not_echo_wrong_typed_value() {
        let raw = format!("{BASE}[limits]\ntimeout_ms = \"secret-ish\"\n");
        let err =
            ComponentManifest::parse_toml(&raw).expect_err("wrong-typed value must be refused");
        assert!(
            matches!(&err, RuntimeError::Manifest(_)),
            "wrong error type: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("invalid manifest (line "), "{msg}");
        assert!(
            msg.contains("a value has the wrong type or is not allowed here"),
            "{msg}"
        );
        assert!(!msg.contains("secret-ish"), "{msg}");
    }
}
