//! `secret:<name>` references in the host `config.toml` (ADR 0007 decision 2).
//!
//! A reference is a whole value in one of the fields that hold secrets. Anything else that looks
//! like a reference is refused, so it can never be used as literal text.

use wasmcp_policy::PolicyError;
use wasmcp_runtime::is_plain_config_key;
use wasmcp_telemetry::SecretString;

use crate::{DispatcherError, HostConfigFile};

/// Environment variable with the master key of the secret store. Legacy bridges may not
/// inherit it.
pub const SECRETS_KEY_ENV: &str = "WASMCP_SECRETS_KEY";

const PREFIX: &str = "secret:";

/// True for `secret:…` in any letter case and with surrounding whitespace.
fn looks_like_reference(value: &str) -> bool {
    value
        .trim_start()
        .get(..PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
}

/// Returns the name in a well-formed reference.
fn reference_name(value: &str) -> Option<&str> {
    value.strip_prefix(PREFIX).filter(|name| {
        (1..=128).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}

fn may_hold_secret(path: &[&str]) -> bool {
    if let ["components", _, key] = path {
        return !is_plain_config_key(key);
    }
    matches!(
        path,
        ["remote_mcp" | "remote_a2a", _, "bearer_token"] | ["legacy_stdio", _, "secrets", _]
    )
}

fn config_error(message: String) -> DispatcherError {
    DispatcherError::Policy(PolicyError::Manifest(message))
}

/// Refuses malformed references and references in fields that do not hold secrets.
pub(crate) fn check_positions(doc: &toml::Value) -> Result<(), DispatcherError> {
    fn walk<'a>(value: &'a toml::Value, path: &mut Vec<&'a str>) -> Result<(), DispatcherError> {
        match value {
            toml::Value::Table(table) => {
                for (key, child) in table {
                    path.push(key);
                    walk(child, path)?;
                    path.pop();
                }
            }
            toml::Value::Array(items) => {
                for child in items {
                    path.push("[]");
                    walk(child, path)?;
                    path.pop();
                }
            }
            toml::Value::String(text) if looks_like_reference(text) => {
                let field = path.join(".");
                if !may_hold_secret(path) {
                    return Err(config_error(format!(
                        "invalid host config.toml: `{field}` must not be a secret reference; only component config (except `*_mode`, `*_address`, `*_host`, `*_port` and `*_model`), `bearer_token` and `[legacy_stdio.<name>.secrets]` may use `secret:<name>`"
                    )));
                }
                if reference_name(text).is_none() {
                    return Err(config_error(format!(
                        "invalid host config.toml: `{field}` is not a valid secret reference; expected `secret:<name>` with a name of 1 to 128 characters from A-Z, a-z, 0-9, `_`, `.` and `-`"
                    )));
                }
            }
            _ => {}
        }
        Ok(())
    }
    walk(doc, &mut Vec::new())
}

impl HostConfigFile {
    /// Every field that may hold a secret, with its path in `config.toml`.
    fn secret_fields(&mut self) -> Vec<(String, &mut SecretString)> {
        let mut fields = Vec::new();
        for (id, config) in &mut self.components {
            for (key, value) in config {
                if is_plain_config_key(key) {
                    continue;
                }
                fields.push((format!("components.{id}.{key}"), value));
            }
        }
        for (name, remote) in &mut self.remote_mcp {
            if let Some(token) = &mut remote.bearer_token {
                fields.push((format!("remote_mcp.{name}.bearer_token"), token));
            }
        }
        for (name, remote) in &mut self.remote_a2a {
            if let Some(token) = &mut remote.bearer_token {
                fields.push((format!("remote_a2a.{name}.bearer_token"), token));
            }
        }
        for (name, bridge) in &mut self.legacy_stdio {
            for (key, value) in &mut bridge.secrets {
                fields.push((format!("legacy_stdio.{name}.secrets.{key}"), value));
            }
        }
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        fields
    }

    /// Every other text field, with its path in `config.toml`. References are refused there.
    fn plain_fields(&self) -> Vec<(String, &str)> {
        let mut fields = Vec::new();
        if let Some(profile) = &self.default_profile {
            fields.push(("default_profile".to_owned(), profile.as_str()));
        }
        for (id, config) in &self.components {
            for (key, value) in config {
                if is_plain_config_key(key) {
                    fields.push((format!("components.{id}.{key}"), value));
                }
            }
        }
        for (name, remote) in &self.remote_mcp {
            fields.push((format!("remote_mcp.{name}.url"), remote.url.as_str()));
            if let Some(prefix) = &remote.tool_prefix {
                fields.push((format!("remote_mcp.{name}.tool_prefix"), prefix));
            }
        }
        for (name, remote) in &self.remote_a2a {
            fields.push((format!("remote_a2a.{name}.url"), remote.url.as_str()));
            if let Some(prefix) = &remote.tool_prefix {
                fields.push((format!("remote_a2a.{name}.tool_prefix"), prefix));
            }
        }
        for (name, bridge) in &self.legacy_stdio {
            let path = |field: &str| format!("legacy_stdio.{name}.{field}");
            fields.push((path("command"), bridge.command.as_str()));
            for arg in &bridge.args {
                fields.push((path("args"), arg));
            }
            for (key, value) in &bridge.env {
                fields.push((path(&format!("env.{key}")), value));
            }
            if let Some(dir) = bridge.working_dir.as_deref().and_then(|d| d.to_str()) {
                fields.push((path("working_dir"), dir));
            }
            if let Some(prefix) = &bridge.tool_prefix {
                fields.push((path("tool_prefix"), prefix));
            }
        }
        fields
    }

    /// Paths of all fields that still hold a secret reference.
    #[must_use]
    pub fn unresolved_secrets(&self) -> Vec<String> {
        self.clone()
            .secret_fields()
            .into_iter()
            .filter(|(_, value)| looks_like_reference(value))
            .map(|(field, _)| field)
            .collect()
    }

    /// Replaces every reference with the value `lookup` returns for its name, and returns these
    /// values so that the caller can register them for redaction.
    ///
    /// # Errors
    /// Returns [`DispatcherError`] naming every field whose secret is unknown.
    pub fn resolve_secrets(
        &mut self,
        mut lookup: impl FnMut(&str) -> Option<SecretString>,
    ) -> Result<Vec<SecretString>, DispatcherError> {
        let mut resolved = Vec::new();
        let mut missing = Vec::new();
        for (field, value) in self.secret_fields() {
            if !looks_like_reference(value) {
                continue;
            }
            match reference_name(value) {
                Some(name) => match lookup(name) {
                    Some(secret) => resolved.push((value, secret)),
                    None => missing.push(format!("`{field}` ({PREFIX}{name})")),
                },
                // Not quoted: it may be a plaintext secret that happens to look like this.
                None => missing.push(format!("`{field}` (malformed reference)")),
            }
        }
        if !missing.is_empty() {
            return Err(config_error(format!(
                "unknown secret in host config.toml: {}; add it with `wasmcp secrets set <name>`",
                missing.join(", ")
            )));
        }
        // Nothing is replaced unless every reference resolves.
        Ok(resolved
            .into_iter()
            .map(|(value, secret)| {
                *value = secret.clone();
                secret
            })
            .collect())
    }

    /// Fails if a reference is left, so it never reaches a component, server or process.
    pub(crate) fn ensure_resolved(&self) -> Result<(), DispatcherError> {
        let mut left = self.unresolved_secrets();
        left.extend(
            self.plain_fields()
                .into_iter()
                .filter(|(_, value)| looks_like_reference(value))
                .map(|(field, _)| field),
        );
        if left.is_empty() {
            Ok(())
        } else {
            Err(config_error(format!(
                "unresolved secret reference in host config: {}",
                left.join(", ")
            )))
        }
    }
}
