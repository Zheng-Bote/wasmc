//! Encrypted host secret store for wasmcp (ADR 0007).
//!
//! The `WCFG` container format, the Argon2id profile and [`KeyMaterial`] are adapted from
//! `wasm_config-mgr` (<https://github.com/Zheng-Bote/wasm_config-mgr>, Copyright 2026
//! Zheng-Bote, MIT OR Apache-2.0).
//!
//! Host-only leaf crate: it depends on no other `wasmcp-*` crate and is never used by guests.
//! No error of this crate contains a secret value, key material or an excerpt of the payload.

mod bounded;
mod container;
mod error;
mod key;
mod store;

pub use bounded::read_bounded;
pub use container::{HEADER_LEN, KeyKind, TAG_LEN, decrypt, encrypt, key_kind};
pub use error::SecretsError;
pub use key::{KeyMaterial, create_key_file, read_key_file};
pub use store::{
    MAX_STORE_BYTES, MAX_VALUE_BYTES, MIN_VALUE_BYTES, SecretStore, SecretStoreFile, validate_name,
    validate_value,
};
