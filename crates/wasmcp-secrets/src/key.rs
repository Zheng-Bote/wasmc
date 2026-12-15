//! Master key material and the key file.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::Path;

use zeroize::Zeroizing;

use crate::{KeyKind, SecretsError, read_bounded};

/// A key file holds 64 hex characters and at most some surrounding whitespace.
const MAX_KEY_FILE_BYTES: usize = 256;

/// Unlocks a secret store. Wiped on drop; `Debug` shows only the kind.
#[derive(Clone)]
pub enum KeyMaterial {
    /// 256-bit master key.
    Raw(Zeroizing<[u8; 32]>),
    /// Passphrase, derived with Argon2id.
    Passphrase(Zeroizing<String>),
}

impl fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyMaterial({}, [REDACTED])", self.kind().label())
    }
}

impl KeyMaterial {
    /// Generates a random 256-bit master key.
    ///
    /// # Errors
    /// Returns [`SecretsError::Random`] if the system random source fails.
    pub fn generate() -> Result<Self, SecretsError> {
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(key.as_mut_slice()).map_err(|_| SecretsError::Random)?;
        Ok(Self::Raw(key))
    }

    /// Parses a master key of 64 hex characters; surrounding whitespace is ignored.
    ///
    /// # Errors
    /// Returns [`SecretsError::InvalidKey`] for any other input.
    pub fn from_hex(raw: &str) -> Result<Self, SecretsError> {
        let mut key = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(raw.trim(), key.as_mut_slice())
            .map_err(|_| SecretsError::InvalidKey("expected 64 hex characters"))?;
        Ok(Self::Raw(key))
    }

    /// Uses a passphrase as key.
    ///
    /// # Errors
    /// Returns [`SecretsError::InvalidKey`] if it is empty.
    pub fn from_passphrase(passphrase: Zeroizing<String>) -> Result<Self, SecretsError> {
        if passphrase.is_empty() {
            return Err(SecretsError::InvalidKey("the passphrase is empty"));
        }
        Ok(Self::Passphrase(passphrase))
    }

    /// Returns which kind of store this key unlocks.
    #[must_use]
    pub fn kind(&self) -> KeyKind {
        match self {
            Self::Raw(_) => KeyKind::Raw,
            Self::Passphrase(_) => KeyKind::Passphrase,
        }
    }
}

fn key_file_error(path: &Path, problem: impl Into<String>) -> SecretsError {
    SecretsError::KeyFile {
        path: path.display().to_string(),
        problem: problem.into(),
    }
}

/// Reads a master key file. It must be a regular file, not a symlink, and on Unix not
/// accessible to group or others.
///
/// # Errors
/// Returns [`SecretsError`] if the file cannot be read, is refused or holds no valid key.
pub fn read_key_file(path: &Path) -> Result<KeyMaterial, SecretsError> {
    let link = fs::symlink_metadata(path).map_err(|e| SecretsError::io(path, e))?;
    if !link.is_file() {
        return Err(key_file_error(path, "is not a regular file"));
    }
    let file = fs::File::open(path).map_err(|e| SecretsError::io(path, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Checked on the open handle, and compared with the path that was checked above, so the
        // file cannot be exchanged in between.
        let opened = file.metadata().map_err(|e| SecretsError::io(path, e))?;
        if (opened.dev(), opened.ino()) != (link.dev(), link.ino()) {
            return Err(key_file_error(path, "changed while it was opened"));
        }
        let mode = opened.mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(key_file_error(
                path,
                format!(
                    "has mode {mode:o}; expected 600 (chmod 600 {})",
                    path.display()
                ),
            ));
        }
    }
    let raw = read_bounded(file, MAX_KEY_FILE_BYTES).map_err(|e| SecretsError::io(path, e))?;
    raw.as_ref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| KeyMaterial::from_hex(text).ok())
        .ok_or_else(|| key_file_error(path, "does not contain exactly 64 hex characters"))
}

/// Writes a new key file with mode `0600`. An existing file is never replaced.
///
/// # Errors
/// Returns [`SecretsError::AlreadyExists`] if `path` exists, or another [`SecretsError`] if
/// `key` is a passphrase or the file cannot be written.
pub fn create_key_file(path: &Path, key: &KeyMaterial) -> Result<(), SecretsError> {
    let KeyMaterial::Raw(raw) = key else {
        return Err(SecretsError::InvalidKey("a passphrase has no key file"));
    };
    let mut line = Zeroizing::new([0u8; 65]);
    line[64] = b'\n';
    hex::encode_to_slice(raw.as_slice(), &mut line[..64])
        .map_err(|_| SecretsError::InvalidKey("cannot encode the key"))?;
    let mut file = new_private_file(path)?;
    let written = file
        .write_all(line.as_slice())
        .and_then(|()| file.sync_all());
    if let Err(e) = written {
        let _ = fs::remove_file(path);
        return Err(SecretsError::io(path, e));
    }
    sync_parent(path);
    Ok(())
}

/// Makes a new or renamed directory entry durable. The content is already in place, so a file
/// system that cannot sync directories is not an error.
pub(crate) fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent()
        && let Ok(dir) = fs::File::open(dir)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Creates a file that did not exist before, with mode `0600` on Unix.
pub(crate) fn new_private_file(path: &Path) -> Result<fs::File, SecretsError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            SecretsError::AlreadyExists(path.display().to_string())
        } else {
            SecretsError::io(path, e)
        }
    })
}
