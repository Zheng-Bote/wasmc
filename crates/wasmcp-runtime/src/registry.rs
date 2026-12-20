use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::engine::RuntimeEngine;
use crate::error::RuntimeError;
use crate::manifest::{
    ComponentKind, ComponentManifest, PostgresMode, SqliteMode, ToolMetadata,
    canonical_manifest_sha256,
};
use crate::signing::{SignatureStatus, TrustedKeyStore};
use crate::wasi::parse_outbound_allowlist;

/// Current `registry.lock` schema version.
pub const REGISTRY_LOCK_VERSION: u32 = 1;

/// Optional install-time overrides applied while preserving deny-by-default manifest validation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOptions {
    /// Additional explicit `host:port` (or loopback `host:*`) entries appended to
    /// `permissions.network.outbound` after strict `parse_outbound_allowlist` validation.
    pub extra_outbound: Vec<String>,
    /// Explicit per-alias database access mode overrides (`alias -> read_only | read_write`)
    /// applied to declared `[permissions.sqlite]` and `[permissions.postgres]` aliases.
    pub db_modes: BTreeMap<String, SqliteMode>,
}

/// Computes the lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Persisted `registry.lock` index pinning SHA-256 digests and cached `get-tools()` metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryLock {
    pub version: u32,
    #[serde(default)]
    pub components: BTreeMap<String, LockedComponent>,
}

impl Default for RegistryLock {
    fn default() -> Self {
        Self {
            version: REGISTRY_LOCK_VERSION,
            components: BTreeMap::new(),
        }
    }
}

/// Artifacts of one installed component whose digests were verified against `registry.lock`.
#[derive(Debug)]
pub struct VerifiedComponent {
    pub locked: LockedComponent,
    pub manifest: ComponentManifest,
    /// The `.wasm` bytes whose SHA-256 was checked.
    pub wasm_bytes: Vec<u8>,
    /// The manifest text whose canonical digest was checked (if pinned).
    pub manifest_raw: String,
    /// Outcome of the signature policy check.
    pub signature: SignatureStatus,
}

/// Replaces `path` atomically: writes a uniquely named temporary file in the same directory
/// (`create_new`, so an existing file or symlink there is never followed), syncs it, renames it
/// over `path` and syncs the directory. A symlink planted at `path` is replaced, not followed;
/// readers see either the old or the new content, never a torn file. Mode `0600` on Unix.
pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);

    let dir = path
        .parent()
        .ok_or_else(|| RuntimeError::Load(format!("`{}` has no parent", path.display())))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| RuntimeError::Load(format!("`{}` has no file name", path.display())))?;
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = (|| -> Result<(), RuntimeError> {
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Pinned registry entry for a single installed WASM component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedComponent {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub kind: ComponentKind,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub wasm_file: String,
    pub manifest_file: String,
    pub cwasm_file: String,
    pub engine_fingerprint: String,
    /// SHA-256 of the AOT artifact (`.cwasm`) pinned when this host compiled it (ADR 0005).
    /// `None` for entries written by v0.3; pinned on first load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwasm_sha256: Option<String>,
    /// SHA-256 of the canonical stored manifest ([`canonical_manifest_sha256`], ADR 0005).
    /// `None` for entries written by v0.3; pinned on first load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    /// Canonical digest of the manifest the publisher signed with a `wasmcp-v2` signature
    /// (before host install overrides). `None` for unsigned components and v1 signatures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_manifest_sha256: Option<String>,
    #[serde(default)]
    pub tools: Vec<ToolMetadata>,
}

/// Local component registry managing `~/.wasmcp/` (or a custom test root).
#[derive(Debug, Clone)]
pub struct Registry {
    root: PathBuf,
}

impl Registry {
    /// Opens (or initializes) a component registry at `root`.
    /// A newly created root gets mode `0700` on Unix (ADR 0005 decision 3); an existing root
    /// is left as is and reported by [`Self::permission_problems`].
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, RuntimeError> {
        let root = root.into();
        let created = !root.exists();
        fs::create_dir_all(&root)?;
        #[cfg(unix)]
        if created {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        let _ = created;
        for sub in ["manifests", "tools", "cache", "state"] {
            fs::create_dir_all(root.join(sub))?;
        }
        Ok(Self { root })
    }

    /// Permission problems of the registry root (must not be group/other accessible) and of
    /// `config.toml`, `secrets.wcfg` and `secrets.key` (at most `0600`). Always empty on non-Unix platforms.
    #[must_use]
    pub fn permission_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode_of = |p: &Path| fs::metadata(p).ok().map(|m| m.permissions().mode() & 0o777);
            if let Some(mode) = mode_of(&self.root)
                && mode & 0o077 != 0
            {
                problems.push(format!(
                    "registry root `{}` has mode {mode:o}; expected 700 (chmod 700 {})",
                    self.root.display(),
                    self.root.display()
                ));
            }
            for name in ["config.toml", "secrets.wcfg", "secrets.key"] {
                let file = self.root.join(name);
                if let Some(mode) = mode_of(&file)
                    && mode & 0o177 != 0
                {
                    problems.push(format!(
                        "`{}` has mode {mode:o}; expected 600 (chmod 600 {})",
                        file.display(),
                        file.display()
                    ));
                }
            }
        }
        problems
    }

    /// Returns the registry root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the path to `registry.lock`.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.root.join("registry.lock")
    }

    /// Returns the isolated persistent state directory for `component_id`.
    #[must_use]
    pub fn component_state_dir(&self, component_id: &str) -> PathBuf {
        self.root.join("state").join(component_id)
    }

    /// Loads `registry.lock` (or returns an empty lock if not created yet).
    pub fn load_lock(&self) -> Result<RegistryLock, RuntimeError> {
        let path = self.lock_path();
        if !path.exists() {
            return Ok(RegistryLock::default());
        }
        let raw = fs::read_to_string(&path)?;
        let lock: RegistryLock = toml::from_str(&raw)
            .map_err(|e| RuntimeError::Serialization(format!("invalid registry.lock: {e}")))?;
        if lock.version != REGISTRY_LOCK_VERSION {
            return Err(RuntimeError::Serialization(format!(
                "unsupported registry.lock version {}",
                lock.version
            )));
        }
        Ok(lock)
    }

    /// Atomically writes `registry.lock` to disk.
    fn save_lock(&self, lock: &RegistryLock) -> Result<(), RuntimeError> {
        let serialized =
            toml::to_string_pretty(lock).map_err(|e| RuntimeError::Serialization(e.to_string()))?;
        write_file_atomic(&self.lock_path(), serialized.as_bytes())
    }

    /// Read-modify-write of `registry.lock` under an exclusive advisory lock on
    /// `registry.lock.guard`, so concurrent tool calls, `install` and `remove` (in this or another
    /// process) never lose an update or interleave their writes.
    fn update_lock<T>(
        &self,
        f: impl FnOnce(&mut RegistryLock) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        let guard = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("registry.lock.guard"))?;
        guard.lock()?;
        let mut lock = self.load_lock()?;
        let result = f(&mut lock)?;
        self.save_lock(&lock)?;
        // The advisory lock is released when `guard` is closed.
        drop(guard);
        Ok(result)
    }

    /// Replaces the AOT artifact of `locked` atomically (see [`write_file_atomic`]).
    pub fn write_cache_artifact(
        &self,
        locked: &LockedComponent,
        bytes: &[u8],
    ) -> Result<(), RuntimeError> {
        write_file_atomic(&self.root.join(&locked.cwasm_file), bytes)
    }

    /// Installs a WASM component following the 4-stage pipeline (`docs/requirements.md` §11.1):
    /// 1. Parse & validate `manifest.toml`
    /// 2. Compute & verify SHA-256 digest
    /// 3. Compile component, run `get-tools()` in a zero-capability sandbox, validate JSON Schemas & tightening-only overrides
    /// 4. Pre-compile AOT `.cwasm`, copy `.wasm`/manifest, and pin metadata in `registry.lock`
    pub async fn install(
        &self,
        engine: &RuntimeEngine,
        wasm_path: &Path,
        manifest_path: &Path,
    ) -> Result<LockedComponent, RuntimeError> {
        self.install_with_options(engine, wasm_path, manifest_path, &InstallOptions::default())
            .await
    }

    /// Installs a WASM component with optional validated install-time [`InstallOptions`]
    /// (such as explicit `--allow-outbound <host:port>` entries for self-hosted/cloud connectors).
    pub async fn install_with_options(
        &self,
        engine: &RuntimeEngine,
        wasm_path: &Path,
        manifest_path: &Path,
        options: &InstallOptions,
    ) -> Result<LockedComponent, RuntimeError> {
        let manifest_raw = fs::read_to_string(manifest_path).map_err(|e| {
            RuntimeError::Manifest(format!(
                "failed to read manifest `{}`: {e}",
                manifest_path.display()
            ))
        })?;
        let mut manifest = ComponentManifest::parse_toml(&manifest_raw).map_err(|e| {
            RuntimeError::Manifest(format!(
                "invalid manifest file `{}`: {e}",
                manifest_path.display()
            ))
        })?;
        manifest.validate_outbound()?;
        // Digest of the manifest exactly as the publisher shipped (and possibly signed) it,
        // before any host-side install override (ADR 0005 decision 4).
        let publisher_manifest_sha256 = canonical_manifest_sha256(&manifest_raw)?;

        let trimmed_extras: Vec<String> = options
            .extra_outbound
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let has_manifest_overrides = !trimmed_extras.is_empty() || !options.db_modes.is_empty();
        let effective_manifest_raw = if !has_manifest_overrides {
            manifest_raw
        } else {
            if !trimmed_extras.is_empty() {
                parse_outbound_allowlist(&trimmed_extras)?;
                for entry in trimmed_extras {
                    if !manifest.permissions.network.outbound.contains(&entry) {
                        manifest.permissions.network.outbound.push(entry);
                    }
                }
                parse_outbound_allowlist(&manifest.permissions.network.outbound)?;
            }
            for (alias, mode) in &options.db_modes {
                let mut matched = false;
                for db in &mut manifest.permissions.sqlite.databases {
                    if db.alias == *alias {
                        db.mode = *mode;
                        matched = true;
                    }
                }
                for db in &mut manifest.permissions.postgres.databases {
                    if db.alias == *alias {
                        db.mode = PostgresMode::from(*mode);
                        matched = true;
                    }
                }
                if !matched {
                    return Err(RuntimeError::Manifest(format!(
                        "cannot override db_mode for unknown database alias `{alias}` in component `{}`",
                        manifest.id
                    )));
                }
            }
            manifest.validate()?;
            toml::to_string_pretty(&manifest).map_err(|e| {
                RuntimeError::Serialization(format!("failed to serialize effective manifest: {e}"))
            })?
        };

        let wasm_bytes = fs::read(wasm_path).map_err(|e| {
            RuntimeError::Load(format!(
                "failed to read component `{}`: {e}",
                wasm_path.display()
            ))
        })?;
        let sha256 = compute_sha256_hex(&wasm_bytes);

        if let Some(expected) = &manifest.sha256
            && expected != &sha256
        {
            return Err(RuntimeError::Integrity(format!(
                "component `{}` sha256 mismatch: manifest expects `{expected}`, actual `{sha256}`",
                manifest.id
            )));
        }

        let trusted_keys = TrustedKeyStore::load_optional(&self.root)?;
        let signature_status = trusted_keys.verify_policy(
            &manifest.id,
            &manifest.version,
            &sha256,
            Some(&publisher_manifest_sha256),
            manifest.signer_public_key.as_deref(),
            manifest.signature.as_deref(),
        )?;
        // No silent downgrade: a component installed with a wasmcp-v2 signature cannot be
        // replaced by an unsigned or v1-signed manifest of the same id (ADR 0005 decision 4).
        if signature_status != SignatureStatus::V2
            && self
                .get(&manifest.id)?
                .is_some_and(|existing| existing.signed_manifest_sha256.is_some())
        {
            return Err(RuntimeError::Integrity(format!(
                "component `{}` is installed with a wasmcp-v2 signature; refusing to replace it with an {} manifest (run `wasmcp remove {}` first if this is intended)",
                manifest.id,
                if signature_status == SignatureStatus::Unsigned {
                    "unsigned"
                } else {
                    "only wasmcp-v1 signed"
                },
                manifest.id
            )));
        }

        // Compile component & extract tool/agent metadata inside zero-capability sandbox.
        let component = engine.compile_component(&wasm_bytes)?;
        let raw_tools = match manifest.kind {
            ComponentKind::Tool => {
                engine
                    .inspect_tools_zero_cap(&component, &manifest.id)
                    .await?
            }
            ComponentKind::Agent => {
                vec![
                    engine
                        .inspect_agent_zero_cap(&component, &manifest.id)
                        .await?,
                ]
            }
        };
        validate_extracted_tools(&raw_tools)?;
        let effective_tools = manifest.apply_tool_overrides(&raw_tools)?;

        // Pre-compile AOT artifact.
        let cwasm_bytes = component.serialize().map_err(|e| {
            RuntimeError::Load(format!(
                "failed to serialize AOT artifact for `{}`: {e}",
                manifest.id
            ))
        })?;

        let cwasm_sha256 = compute_sha256_hex(&cwasm_bytes);
        let manifest_sha256 = canonical_manifest_sha256(&effective_manifest_raw)?;

        let wasm_rel = format!("tools/{}.wasm", manifest.id);
        let manifest_rel = format!("manifests/{}.toml", manifest.id);
        let cwasm_rel = format!("cache/{}-{}.cwasm", manifest.id, &sha256[..16]);

        write_file_atomic(&self.root.join(&wasm_rel), &wasm_bytes)?;
        write_file_atomic(
            &self.root.join(&manifest_rel),
            effective_manifest_raw.as_bytes(),
        )?;
        write_file_atomic(&self.root.join(&cwasm_rel), &cwasm_bytes)?;

        let entry = LockedComponent {
            id: manifest.id.clone(),
            version: manifest.version.clone(),
            kind: manifest.kind,
            sha256,
            signer_public_key: manifest.signer_public_key.clone(),
            signature: manifest.signature.clone(),
            wasm_file: wasm_rel,
            manifest_file: manifest_rel,
            cwasm_file: cwasm_rel,
            engine_fingerprint: engine.engine_fingerprint(),
            cwasm_sha256: Some(cwasm_sha256),
            manifest_sha256: Some(manifest_sha256),
            signed_manifest_sha256: (signature_status == SignatureStatus::V2)
                .then_some(publisher_manifest_sha256),
            tools: effective_tools,
        };

        self.update_lock(|lock| {
            lock.components.insert(manifest.id.clone(), entry.clone());
            Ok(())
        })?;

        Ok(entry)
    }

    /// Lists all installed components from `registry.lock`.
    pub fn list(&self) -> Result<Vec<LockedComponent>, RuntimeError> {
        let lock = self.load_lock()?;
        Ok(lock.components.into_values().collect())
    }

    /// Returns a single installed component entry by ID.
    pub fn get(&self, component_id: &str) -> Result<Option<LockedComponent>, RuntimeError> {
        let lock = self.load_lock()?;
        Ok(lock.components.get(component_id).cloned())
    }

    /// Removes an installed component, its manifest, its AOT cache artifact, and its lock entry.
    pub fn remove(&self, component_id: &str) -> Result<bool, RuntimeError> {
        let Some(entry) = self.update_lock(|lock| Ok(lock.components.remove(component_id)))? else {
            return Ok(false);
        };
        for rel in [&entry.wasm_file, &entry.manifest_file, &entry.cwasm_file] {
            let path = self.root.join(rel);
            if path.exists() {
                let _ = fs::remove_file(path);
            }
        }
        Ok(true)
    }

    /// Verifies that the installed `.wasm` binary matches its pinned SHA-256 digest in `registry.lock`
    /// and reloads its validated `ComponentManifest`.
    pub fn verify_component(
        &self,
        component_id: &str,
    ) -> Result<(LockedComponent, ComponentManifest), RuntimeError> {
        self.verify_component_artifacts(component_id)
            .map(|v| (v.locked, v.manifest))
    }

    /// Like [`Self::verify_component`], and also returns the verified `.wasm` bytes and manifest
    /// text, so that a recompile or a digest pin uses exactly the bytes that were checked
    /// (never a second read of a file that may have changed in between).
    pub fn verify_component_artifacts(
        &self,
        component_id: &str,
    ) -> Result<VerifiedComponent, RuntimeError> {
        let lock = self.load_lock()?;
        let locked = lock.components.get(component_id).cloned().ok_or_else(|| {
            RuntimeError::Load(format!("component `{component_id}` is not installed"))
        })?;

        let wasm_path = self.root.join(&locked.wasm_file);
        let wasm_bytes = fs::read(&wasm_path).map_err(|e| {
            RuntimeError::Integrity(format!(
                "component binary `{}` missing or unreadable: {e}",
                wasm_path.display()
            ))
        })?;
        let actual_sha = compute_sha256_hex(&wasm_bytes);
        if actual_sha != locked.sha256 {
            return Err(RuntimeError::Integrity(format!(
                "SHA-256 mismatch for component `{component_id}`: expected `{}`, actual `{actual_sha}`",
                locked.sha256
            )));
        }

        let (manifest_raw, manifest) = self.read_verified_manifest(&locked)?;
        let _ = manifest.apply_tool_overrides(&locked.tools)?;

        let trusted_keys = TrustedKeyStore::load_optional(&self.root)?;
        let signature = trusted_keys.verify_policy(
            &locked.id,
            &locked.version,
            &actual_sha,
            locked.signed_manifest_sha256.as_deref(),
            locked
                .signer_public_key
                .as_deref()
                .or(manifest.signer_public_key.as_deref()),
            locked
                .signature
                .as_deref()
                .or(manifest.signature.as_deref()),
        )?;

        Ok(VerifiedComponent {
            locked,
            manifest,
            wasm_bytes,
            manifest_raw,
            signature,
        })
    }

    /// Reads and parses the installed manifest of `locked`, refusing it if it does not match the
    /// pinned `manifest_sha256` (ADR 0005). Cheap: does not re-hash the `.wasm`. Used wherever the
    /// host reads an installed manifest outside the call path (catalog, workspace validation).
    pub fn load_verified_manifest(
        &self,
        locked: &LockedComponent,
    ) -> Result<ComponentManifest, RuntimeError> {
        self.read_verified_manifest(locked)
            .map(|(_, manifest)| manifest)
    }

    fn read_verified_manifest(
        &self,
        locked: &LockedComponent,
    ) -> Result<(String, ComponentManifest), RuntimeError> {
        let manifest_path = self.root.join(&locked.manifest_file);
        let manifest_raw = fs::read_to_string(&manifest_path).map_err(|e| {
            RuntimeError::Manifest(format!(
                "manifest `{}` missing or unreadable: {e}",
                manifest_path.display()
            ))
        })?;
        if let Some(pinned) = &locked.manifest_sha256 {
            let actual = canonical_manifest_sha256(&manifest_raw)?;
            if &actual != pinned {
                return Err(RuntimeError::Integrity(format!(
                    "manifest digest mismatch for component `{}`: expected `{pinned}`, actual `{actual}` (the installed manifest was modified; reinstall the component)",
                    locked.id
                )));
            }
        }
        let manifest = match ComponentManifest::parse_toml(&manifest_raw) {
            Ok(manifest) => manifest,
            Err(RuntimeError::Manifest(message)) => {
                return Err(RuntimeError::Manifest(format!(
                    "invalid stored manifest of component `{}` (`{}`): {message}; reinstall the component with a corrected manifest or run `wasmcp remove {}`",
                    locked.id,
                    manifest_path.display(),
                    locked.id
                )));
            }
            Err(other) => return Err(other),
        };
        Ok((manifest_raw, manifest))
    }

    /// Returns the `.cwasm` bytes only if `cwasm_sha256` is pinned and the file matches it
    /// (ADR 0005 decision 1). `None` for a missing file, a mismatch or an unpinned entry.
    pub fn verify_cwasm(&self, locked: &LockedComponent) -> Result<Option<Vec<u8>>, RuntimeError> {
        let Some(pinned) = &locked.cwasm_sha256 else {
            return Ok(None);
        };
        let Ok(bytes) = fs::read(self.root.join(&locked.cwasm_file)) else {
            return Ok(None);
        };
        Ok((&compute_sha256_hex(&bytes) == pinned).then_some(bytes))
    }

    /// Pins new artifact digests for `component_id` (atomic lock rewrite). `manifest_sha256`
    /// is only written if the entry has none yet (migration of v0.3 entries).
    pub fn pin_artifact_digests(
        &self,
        component_id: &str,
        cwasm_sha256: String,
        manifest_sha256: Option<String>,
        engine_fingerprint: String,
    ) -> Result<LockedComponent, RuntimeError> {
        self.update_lock(|lock| {
            let entry = lock.components.get_mut(component_id).ok_or_else(|| {
                RuntimeError::Load(format!("component `{component_id}` is not installed"))
            })?;
            entry.cwasm_sha256 = Some(cwasm_sha256);
            if entry.manifest_sha256.is_none() {
                entry.manifest_sha256 = manifest_sha256;
            }
            entry.engine_fingerprint = engine_fingerprint;
            Ok(entry.clone())
        })
    }

    /// Resolves a registry-relative path (`.wasm`, `.cwasm`, `.toml`) to an absolute path.
    #[must_use]
    pub fn resolve_path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
}

fn validate_extracted_tools(tools: &[ToolMetadata]) -> Result<(), RuntimeError> {
    if tools.is_empty() {
        return Err(RuntimeError::Manifest(
            "component `get-tools()` must export at least one tool".to_owned(),
        ));
    }

    let mut seen_names = HashSet::with_capacity(tools.len());
    for tool in tools {
        if tool.name.trim().is_empty() {
            return Err(RuntimeError::Manifest(
                "tool name returned by `get-tools()` must not be empty".to_owned(),
            ));
        }
        if !seen_names.insert(tool.name.as_str()) {
            return Err(RuntimeError::Manifest(format!(
                "duplicate tool name `{}` returned by `get-tools()`",
                tool.name
            )));
        }
        validate_json_schema(&tool.name, "input-schema", &tool.input_schema)?;
        if let Some(output_schema) = &tool.output_schema {
            validate_json_schema(&tool.name, "output-schema", output_schema)?;
        }
    }
    Ok(())
}

fn validate_json_schema(tool_name: &str, field: &str, raw: &str) -> Result<(), RuntimeError> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        RuntimeError::Manifest(format!(
            "tool `{tool_name}` has invalid JSON in `{field}`: {e}"
        ))
    })?;
    if !value.is_object() {
        return Err(RuntimeError::Manifest(format!(
            "tool `{tool_name}` `{field}` must be a JSON Schema object"
        )));
    }
    jsonschema::validator_for(&value).map_err(|e| {
        RuntimeError::Manifest(format!(
            "tool `{tool_name}` has invalid JSON Schema in `{field}`: {e}"
        ))
    })?;
    Ok(())
}
