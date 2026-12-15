//! Named secrets and the encrypted file that holds them.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::key::{new_private_file, sync_parent};
use crate::{KeyKind, KeyMaterial, SecretsError, create_key_file, decrypt, encrypt, key_kind};

/// Shorter values could not be redacted from logs.
pub const MIN_VALUE_BYTES: usize = 4;
/// Maximum length of one secret.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;
/// Maximum size of the encrypted file.
pub const MAX_STORE_BYTES: usize = 1024 * 1024;

const PAYLOAD_VERSION: u32 = 1;

/// Checks a secret name.
///
/// # Errors
/// Returns [`SecretsError::InvalidName`] unless it matches `[A-Za-z0-9_.-]{1,128}`.
pub fn validate_name(name: &str) -> Result<(), SecretsError> {
    let valid = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(SecretsError::InvalidName)
    }
}

/// Checks a secret value.
///
/// # Errors
/// Returns [`SecretsError::InvalidValue`] if it is too short, too long or itself a reference.
pub fn validate_value(value: &str) -> Result<(), SecretsError> {
    if value.len() < MIN_VALUE_BYTES {
        return Err(SecretsError::InvalidValue(
            "it needs at least 4 bytes, shorter values cannot be redacted from logs",
        ));
    }
    if value.len() > MAX_VALUE_BYTES {
        return Err(SecretsError::InvalidValue("it exceeds 64 KiB"));
    }
    if value
        .trim_start()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("secret:"))
    {
        return Err(SecretsError::InvalidValue(
            "it starts with `secret:`, references are not resolved twice",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadIn {
    version: u32,
    #[serde(default)]
    secrets: BTreeMap<String, Zeroizing<String>>,
}

#[derive(Serialize)]
struct PayloadOut<'a> {
    version: u32,
    secrets: BTreeMap<&'a str, &'a str>,
}

/// Decrypted secrets by name. Values are wiped on drop; `Debug` shows only the names.
#[derive(Default)]
pub struct SecretStore {
    entries: BTreeMap<String, Zeroizing<String>>,
}

impl fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretStore")
            .field("names", &self.entries.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl SecretStore {
    /// Returns a secret.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Zeroizing<String>> {
        self.entries.get(name)
    }

    /// Returns all names in alphabetical order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Adds or replaces a secret; returns true if the name existed.
    ///
    /// # Errors
    /// Returns [`SecretsError`] if the name or the value is invalid.
    pub fn set(&mut self, name: &str, value: Zeroizing<String>) -> Result<bool, SecretsError> {
        validate_name(name)?;
        validate_value(&value)?;
        Ok(self.entries.insert(name.to_owned(), value).is_some())
    }

    /// Removes a secret.
    ///
    /// # Errors
    /// Returns [`SecretsError::UnknownSecret`] if there is none with this name.
    pub fn remove(&mut self, name: &str) -> Result<(), SecretsError> {
        validate_name(name)?;
        match self.entries.remove(name) {
            Some(_) => Ok(()),
            None => Err(SecretsError::UnknownSecret(name.to_owned())),
        }
    }

    fn from_payload(payload: &[u8]) -> Result<Self, SecretsError> {
        let text = std::str::from_utf8(payload).map_err(|_| SecretsError::InvalidPayload)?;
        // The parser's message quotes the source line, so it is dropped on purpose.
        let parsed: PayloadIn = toml::from_str(text).map_err(|_| SecretsError::InvalidPayload)?;
        if parsed.version != PAYLOAD_VERSION {
            return Err(SecretsError::UnsupportedPayloadVersion(parsed.version));
        }
        for (name, value) in &parsed.secrets {
            validate_name(name)?;
            validate_value(value)?;
        }
        Ok(Self {
            entries: parsed.secrets,
        })
    }

    fn to_payload(&self) -> Result<Zeroizing<String>, SecretsError> {
        toml::to_string(&PayloadOut {
            version: PAYLOAD_VERSION,
            secrets: self
                .entries
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
        })
        .map(Zeroizing::new)
        .map_err(|_| SecretsError::InvalidPayload)
    }
}

fn refuse_existing(path: &Path) -> Result<(), SecretsError> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(SecretsError::AlreadyExists(path.display().to_string()));
    }
    Ok(())
}

/// The encrypted store on disk. Writers are serialized by a lock file next to it.
#[derive(Debug, Clone)]
pub struct SecretStoreFile {
    path: PathBuf,
}

impl SecretStoreFile {
    /// Refers to a store file, which need not exist.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the path of the store file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns what the existing store needs to be unlocked.
    ///
    /// # Errors
    /// Returns [`SecretsError`] if the file is missing or not a secret store.
    pub fn key_kind(&self) -> Result<KeyKind, SecretsError> {
        key_kind(&self.read()?)
    }

    /// Decrypts the store.
    ///
    /// # Errors
    /// Returns [`SecretsError`] if the file is missing, modified or locked by another key.
    pub fn load(&self, key: &KeyMaterial) -> Result<SecretStore, SecretsError> {
        SecretStore::from_payload(&decrypt(&self.read()?, key)?)
    }

    /// Creates an empty store that is unlocked by `key`. If `unless` exists, nothing is created:
    /// a key file would take precedence over a passphrase and lock the new store.
    ///
    /// # Errors
    /// Returns [`SecretsError::AlreadyExists`] if there is a store or `unless`, or another
    /// [`SecretsError`] if the file cannot be written.
    pub fn create(&self, key: &KeyMaterial, unless: Option<&Path>) -> Result<(), SecretsError> {
        let _lock = self.lock()?;
        for path in [Some(self.path.as_path()), unless].into_iter().flatten() {
            refuse_existing(path)?;
        }
        self.write(&SecretStore::default(), key)
    }

    /// Creates an empty store together with a new random key in `key_file`. If the store cannot
    /// be written, the key file is removed again before the writer lock is released.
    ///
    /// # Errors
    /// Returns [`SecretsError::AlreadyExists`] if one of the files exists, or another
    /// [`SecretsError`] if they cannot be written.
    pub fn create_with_key_file(&self, key_file: &Path) -> Result<(), SecretsError> {
        let _lock = self.lock()?;
        refuse_existing(&self.path)?;
        let key = KeyMaterial::generate()?;
        create_key_file(key_file, &key)?;
        self.write(&SecretStore::default(), &key).inspect_err(|_| {
            // Created by this call, and nothing is encrypted with it yet.
            let _ = fs::remove_file(key_file);
        })
    }

    /// Reads, changes and writes the store under an exclusive lock.
    ///
    /// # Errors
    /// Returns the error of `change`, or a [`SecretsError`] if the store cannot be read or
    /// written. The file is unchanged then.
    pub fn update<T>(
        &self,
        key: &KeyMaterial,
        change: impl FnOnce(&mut SecretStore) -> Result<T, SecretsError>,
    ) -> Result<T, SecretsError> {
        let _lock = self.lock()?;
        let mut store = self.load(key)?;
        let result = change(&mut store)?;
        self.write(&store, key)?;
        Ok(result)
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(suffix);
        PathBuf::from(name)
    }

    /// Takes the writer lock; it is released when the returned file is dropped.
    fn lock(&self) -> Result<fs::File, SecretsError> {
        let path = self.path.with_extension("lock");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|e| SecretsError::io(&path, e))?;
        file.lock().map_err(|e| SecretsError::io(&path, e))?;
        Ok(file)
    }

    fn read(&self) -> Result<Vec<u8>, SecretsError> {
        let file = fs::File::open(&self.path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SecretsError::StoreMissing(self.path.display().to_string())
            } else {
                SecretsError::io(&self.path, e)
            }
        })?;
        let mut raw = Vec::new();
        file.take(MAX_STORE_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| SecretsError::io(&self.path, e))?;
        if raw.len() > MAX_STORE_BYTES {
            return Err(SecretsError::TooLarge(MAX_STORE_BYTES));
        }
        Ok(raw)
    }

    /// Replaces the file atomically: private temporary file, sync, rename.
    fn write(&self, store: &SecretStore, key: &KeyMaterial) -> Result<(), SecretsError> {
        let container = encrypt(store.to_payload()?.as_bytes(), key)?;
        if container.len() > MAX_STORE_BYTES {
            return Err(SecretsError::TooLarge(MAX_STORE_BYTES));
        }
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).map_err(|_| SecretsError::Random)?;
        let tmp = self.sibling(&format!(".tmp-{}", hex::encode(suffix)));
        let mut file = new_private_file(&tmp)?;
        let replaced = file
            .write_all(&container)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&tmp, &self.path));
        if let Err(e) = replaced {
            let _ = fs::remove_file(&tmp);
            return Err(SecretsError::io(&self.path, e));
        }
        sync_parent(&self.path);
        Ok(())
    }
}
