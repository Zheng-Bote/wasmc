use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::error::RuntimeError;

/// Filename for the host-managed trusted signing key policy under `<registry>/`.
pub const TRUSTED_KEYS_FILENAME: &str = "trusted_keys.toml";

/// Builds the canonical signing payload bound to component ID, version, and SHA-256 digest.
///
/// Binding `id`, `version`, and `sha256` together prevents binary tampering, version rollback,
/// and component-swap attacks.
#[must_use]
pub fn canonical_signing_payload(id: &str, version: &str, sha256: &str) -> Vec<u8> {
    format!("wasmcp-v1:{id}:{version}:{sha256}").into_bytes()
}

/// Ed25519 signing keypair used by `wasmcp keygen` and `wasmcp sign`.
pub struct SigningKeyPair {
    signing_key: SigningKey,
}

impl fmt::Debug for SigningKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKeyPair")
            .field("public_key", &self.public_key_hex())
            .field("secret_key", &"[REDACTED]")
            .finish()
    }
}

impl SigningKeyPair {
    /// Generates a fresh Ed25519 keypair from OS CSPRNG (`getrandom`).
    pub fn generate() -> Result<Self, RuntimeError> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed)
            .map_err(|e| RuntimeError::Integrity(format!("CSPRNG key generation failed: {e}")))?;
        Ok(Self {
            signing_key: SigningKey::from_bytes(&seed),
        })
    }

    /// Loads an Ed25519 signing key from a 64-char hex-encoded 32-byte seed.
    pub fn from_secret_hex(raw: &str) -> Result<Self, RuntimeError> {
        let bytes = hex::decode(raw.trim())
            .map_err(|e| RuntimeError::Integrity(format!("invalid Ed25519 secret key hex: {e}")))?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| {
            RuntimeError::Integrity(
                "invalid Ed25519 secret key length: expected 32 bytes (64 hex chars)".to_owned(),
            )
        })?;
        Ok(Self {
            signing_key: SigningKey::from_bytes(&arr),
        })
    }

    /// Returns the lowercase 64-char hex secret key seed (treat as secret material).
    #[must_use]
    pub fn secret_key_hex(&self) -> String {
        hex::encode(self.signing_key.to_bytes())
    }

    /// Returns the lowercase 64-char hex Ed25519 verifying (public) key.
    #[must_use]
    pub fn public_key_hex(&self) -> String {
        hex::encode(self.signing_key.verifying_key().to_bytes())
    }

    /// Signs the canonical `"wasmcp-v1:<id>:<version>:<sha256>"` payload and returns
    /// a lowercase 128-char hex Ed25519 signature.
    #[must_use]
    pub fn sign_component(&self, id: &str, version: &str, sha256: &str) -> String {
        let payload = canonical_signing_payload(id, version, sha256);
        let sig: Signature = self.signing_key.sign(&payload);
        hex::encode(sig.to_bytes())
    }
}

/// Verifies an Ed25519 component signature strictly (`verify_strict`) against `public_key_hex`.
pub fn verify_component_signature(
    public_key_hex: &str,
    id: &str,
    version: &str,
    sha256: &str,
    signature_hex: &str,
) -> Result<(), RuntimeError> {
    let pk_bytes = hex::decode(public_key_hex.trim()).map_err(|e| {
        RuntimeError::Integrity(format!("invalid signer_public_key hex for `{id}`: {e}"))
    })?;
    let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| {
        RuntimeError::Integrity(format!(
            "invalid signer_public_key length for `{id}`: expected 32 bytes"
        ))
    })?;
    let verifying_key = VerifyingKey::from_bytes(&pk_arr).map_err(|e| {
        RuntimeError::Integrity(format!("invalid Ed25519 public key for `{id}`: {e}"))
    })?;

    let sig_bytes = hex::decode(signature_hex.trim())
        .map_err(|e| RuntimeError::Integrity(format!("invalid signature hex for `{id}`: {e}")))?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        RuntimeError::Integrity(format!(
            "invalid signature length for `{id}`: expected 64 bytes"
        ))
    })?;
    let signature = Signature::from_bytes(&sig_arr);

    let payload = canonical_signing_payload(id, version, sha256);
    verifying_key
        .verify_strict(&payload, &signature)
        .map_err(|e| {
            RuntimeError::Integrity(format!(
                "Ed25519 signature verification failed for component `{id}` v{version}: {e}"
            ))
        })
}

/// Single trusted signer public key entry in `trusted_keys.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKeyEntry {
    pub public_key: String,
    #[serde(default)]
    pub description: String,
}

/// Host-managed trusted component signer policy (`~/.wasmcp/trusted_keys.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKeyStore {
    /// When `true`, unsigned components or components signed by unlisted keys are rejected.
    #[serde(default)]
    pub require_signed: bool,
    #[serde(default)]
    pub keys: BTreeMap<String, TrustedKeyEntry>,
}

impl TrustedKeyStore {
    /// Parses and validates a `trusted_keys.toml` document.
    pub fn parse_toml(raw: &str) -> Result<Self, RuntimeError> {
        let parsed: Self = toml::from_str(raw)
            .map_err(|e| RuntimeError::Manifest(format!("invalid {TRUSTED_KEYS_FILENAME}: {e}")))?;
        for (alias, entry) in &parsed.keys {
            let bytes = hex::decode(entry.public_key.trim()).map_err(|e| {
                RuntimeError::Manifest(format!(
                    "trusted key `{alias}` has invalid hex public_key: {e}"
                ))
            })?;
            let arr: [u8; 32] = bytes.try_into().map_err(|_| {
                RuntimeError::Manifest(format!(
                    "trusted key `{alias}` public_key must be 32 bytes (64 hex chars)"
                ))
            })?;
            let _ = VerifyingKey::from_bytes(&arr).map_err(|e| {
                RuntimeError::Manifest(format!(
                    "trusted key `{alias}` is not a valid Ed25519 public key: {e}"
                ))
            })?;
        }
        Ok(parsed)
    }

    /// Loads `<registry_root>/trusted_keys.toml` if present, returning a permissive default otherwise.
    pub fn load_optional(registry_root: &Path) -> Result<Self, RuntimeError> {
        let path = registry_root.join(TRUSTED_KEYS_FILENAME);
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&path).map_err(|e| {
            RuntimeError::Manifest(format!("failed to read `{}`: {e}", path.display()))
        })?;
        Self::parse_toml(&raw)
    }

    /// Returns `true` if `public_key_hex` matches any configured trusted key (case-insensitive hex).
    #[must_use]
    pub fn is_trusted(&self, public_key_hex: &str) -> bool {
        let needle = public_key_hex.trim();
        self.keys
            .values()
            .any(|entry| entry.public_key.trim().eq_ignore_ascii_case(needle))
    }

    /// Enforces signature and trust-store policy for a component binary.
    pub fn verify_policy(
        &self,
        id: &str,
        version: &str,
        sha256: &str,
        signer_public_key: Option<&str>,
        signature: Option<&str>,
    ) -> Result<(), RuntimeError> {
        match (signature, signer_public_key) {
            (Some(sig), Some(pk)) => {
                verify_component_signature(pk, id, version, sha256, sig)?;
                if (self.require_signed || !self.keys.is_empty()) && !self.is_trusted(pk) {
                    return Err(RuntimeError::Integrity(format!(
                        "component `{id}` is signed by untrusted key `{pk}` (not listed in {TRUSTED_KEYS_FILENAME})"
                    )));
                }
                Ok(())
            }
            (Some(_), None) => Err(RuntimeError::Integrity(format!(
                "component `{id}` declares `signature` without `signer_public_key`"
            ))),
            (None, Some(_)) => Err(RuntimeError::Integrity(format!(
                "component `{id}` declares `signer_public_key` without `signature`"
            ))),
            (None, None) => {
                if self.require_signed {
                    return Err(RuntimeError::Integrity(format!(
                        "unsigned component `{id}` rejected: {TRUSTED_KEYS_FILENAME} enforces `require_signed = true`"
                    )));
                }
                Ok(())
            }
        }
    }
}
