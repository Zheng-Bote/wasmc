use std::io;

use thiserror::Error;

/// Failures of the secret store. Messages never contain secret values or key material.
#[derive(Debug, Error)]
pub enum SecretsError {
    #[error("invalid master key: {0}")]
    InvalidKey(&'static str),
    #[error("secret store is truncated")]
    Truncated,
    #[error("not a secret store (missing WCFG header)")]
    InvalidMagic,
    #[error("unsupported secret store version {0}")]
    UnsupportedVersion(u8),
    #[error("unsupported key derivation {0} in secret store")]
    UnsupportedKdf(u8),
    #[error("the secret store is protected by a {expected}, but a {given} was given")]
    KeyKindMismatch {
        expected: &'static str,
        given: &'static str,
    },
    #[error("key derivation failed")]
    KeyDerivation,
    #[error("random number generation failed")]
    Random,
    #[error("encryption failed")]
    Encryption,
    #[error("cannot decrypt the secret store: wrong key or modified file")]
    Authentication,
    #[error("the decrypted secret store has an invalid format")]
    InvalidPayload,
    #[error("unsupported payload version {0} in secret store")]
    UnsupportedPayloadVersion(u32),
    #[error("the secret store exceeds {0} bytes")]
    TooLarge(usize),
    #[error("invalid secret name: use 1 to 128 characters from A-Z, a-z, 0-9, `_`, `.` and `-`")]
    InvalidName,
    #[error("invalid secret value: {0}")]
    InvalidValue(&'static str),
    #[error("unknown secret `{0}`")]
    UnknownSecret(String),
    #[error("`{0}` already exists and is not overwritten")]
    AlreadyExists(String),
    #[error("secret store `{0}` does not exist (create it with `wasmcp secrets init`)")]
    StoreMissing(String),
    #[error("key file `{path}` {problem}")]
    KeyFile { path: String, problem: String },
    #[error("cannot access `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
}

impl SecretsError {
    pub(crate) fn io(path: &std::path::Path, source: io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
