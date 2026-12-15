//! `WCFG` container: 34-byte header, authenticated as AAD, followed by the AES-256-GCM
//! ciphertext and tag.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

use crate::{KeyMaterial, SecretsError};

const MAGIC: [u8; 4] = *b"WCFG";
const VERSION: u8 = 0x01;
const KDF_RAW: u8 = 0x00;
/// Argon2id profile 1. The byte names fixed parameters instead of carrying them, so a modified
/// file cannot demand arbitrary memory before its tag is checked. Stronger parameters get a
/// new number.
const KDF_ARGON2ID_1: u8 = 0x01;
const ARGON2ID_1_MEMORY_KIB: u32 = 19 * 1024;
const ARGON2ID_1_ITERATIONS: u32 = 2;
const ARGON2ID_1_LANES: u32 = 1;

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
/// Length of the authenticated header.
pub const HEADER_LEN: usize = MAGIC.len() + 2 + SALT_LEN + NONCE_LEN;
/// Length of the AES-GCM tag at the end of the container.
pub const TAG_LEN: usize = 16;

/// What unlocks a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// A 256-bit master key.
    Raw,
    /// A passphrase, derived with Argon2id.
    Passphrase,
}

impl KeyKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Raw => "master key",
            Self::Passphrase => "passphrase",
        }
    }
}

struct Header {
    kind: KeyKind,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
}

impl Header {
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(match self.kind {
            KeyKind::Raw => KDF_RAW,
            KeyKind::Passphrase => KDF_ARGON2ID_1,
        });
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out
    }

    /// Splits a container into its parsed header, the raw header bytes and the ciphertext.
    fn parse(container: &[u8]) -> Result<(Self, &[u8], &[u8]), SecretsError> {
        if container.len() < HEADER_LEN + TAG_LEN {
            return Err(SecretsError::Truncated);
        }
        let (header, ciphertext) = container.split_at(HEADER_LEN);
        let (magic, rest) = header
            .split_first_chunk::<4>()
            .ok_or(SecretsError::Truncated)?;
        let ([version, kdf], rest) = rest
            .split_first_chunk::<2>()
            .ok_or(SecretsError::Truncated)?;
        let (salt, rest) = rest
            .split_first_chunk::<SALT_LEN>()
            .ok_or(SecretsError::Truncated)?;
        let nonce = rest
            .first_chunk::<NONCE_LEN>()
            .ok_or(SecretsError::Truncated)?;
        if *magic != MAGIC {
            return Err(SecretsError::InvalidMagic);
        }
        if *version != VERSION {
            return Err(SecretsError::UnsupportedVersion(*version));
        }
        let kind = match *kdf {
            KDF_RAW => KeyKind::Raw,
            KDF_ARGON2ID_1 => KeyKind::Passphrase,
            other => return Err(SecretsError::UnsupportedKdf(other)),
        };
        let parsed = Self {
            kind,
            salt: *salt,
            nonce: *nonce,
        };
        Ok((parsed, header, ciphertext))
    }
}

fn cipher_for(key: &KeyMaterial, salt: &[u8; SALT_LEN]) -> Result<Aes256Gcm, SecretsError> {
    let key = match key {
        KeyMaterial::Raw(raw) => raw.clone(),
        KeyMaterial::Passphrase(passphrase) => {
            let params = Params::new(
                ARGON2ID_1_MEMORY_KIB,
                ARGON2ID_1_ITERATIONS,
                ARGON2ID_1_LANES,
                Some(32),
            )
            .map_err(|_| SecretsError::KeyDerivation)?;
            let mut derived = Zeroizing::new([0u8; 32]);
            Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                .hash_password_into(passphrase.as_bytes(), salt, derived.as_mut_slice())
                .map_err(|_| SecretsError::KeyDerivation)?;
            derived
        }
    };
    Aes256Gcm::new_from_slice(key.as_slice()).map_err(|_| SecretsError::KeyDerivation)
}

/// Encrypts `plaintext` with a fresh random nonce (and salt, for a passphrase).
///
/// # Errors
/// Returns [`SecretsError`] if random numbers, key derivation or encryption fail.
pub fn encrypt(plaintext: &[u8], key: &KeyMaterial) -> Result<Vec<u8>, SecretsError> {
    let mut header = Header {
        kind: key.kind(),
        salt: [0; SALT_LEN],
        nonce: [0; NONCE_LEN],
    };
    getrandom::fill(&mut header.nonce).map_err(|_| SecretsError::Random)?;
    if header.kind == KeyKind::Passphrase {
        getrandom::fill(&mut header.salt).map_err(|_| SecretsError::Random)?;
    }
    let mut out = header.to_bytes();
    let ciphertext = cipher_for(key, &header.salt)?
        .encrypt(
            &Nonce::from(header.nonce),
            Payload {
                msg: plaintext,
                aad: &out,
            },
        )
        .map_err(|_| SecretsError::Encryption)?;
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Authenticates and decrypts a container.
///
/// # Errors
/// Returns [`SecretsError`] for a truncated, unknown or modified container and a wrong key.
pub fn decrypt(container: &[u8], key: &KeyMaterial) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
    let (header, aad, ciphertext) = Header::parse(container)?;
    if header.kind != key.kind() {
        return Err(SecretsError::KeyKindMismatch {
            expected: header.kind.label(),
            given: key.kind().label(),
        });
    }
    cipher_for(key, &header.salt)?
        .decrypt(
            &Nonce::from(header.nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| SecretsError::Authentication)
}

/// Returns what a container needs to be unlocked, without decrypting it.
///
/// # Errors
/// Returns [`SecretsError`] if the header is truncated or unknown.
pub fn key_kind(container: &[u8]) -> Result<KeyKind, SecretsError> {
    Header::parse(container).map(|(header, _, _)| header.kind)
}
