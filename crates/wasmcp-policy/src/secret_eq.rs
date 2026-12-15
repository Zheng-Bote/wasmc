//! Constant-time comparison of bearer tokens (ADR 0003 decision 4, ADR 0007 decision 3).

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Compares two secrets in time independent of their content.
///
/// Both values are hashed to fixed-length SHA-256 digests first, which removes the length side
/// channel; the digests are then compared with `subtle`.
#[must_use]
pub fn constant_time_token_eq(provided: &str, expected: &str) -> bool {
    let provided = Sha256::digest(provided.as_bytes());
    let expected = Sha256::digest(expected.as_bytes());
    provided.as_slice().ct_eq(expected.as_slice()).into()
}
