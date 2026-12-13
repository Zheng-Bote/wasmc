//! Constant-time comparison of Bearer tokens and other secrets (ADR 0003 decision 4).

use wasmcp_runtime::compute_sha256_hex;

/// Compares two secrets in time independent of their content.
///
/// Both values are hashed to fixed-length SHA-256 digests first, which removes the length side
/// channel; the digests are then compared with a branch-free XOR fold that always runs over
/// every byte.
#[must_use]
pub fn constant_time_token_eq(provided: &str, expected: &str) -> bool {
    let a = compute_sha256_hex(provided.as_bytes());
    let b = compute_sha256_hex(expected.as_bytes());
    let diff = a
        .bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y));
    // `black_box` keeps the optimizer from turning the fold into an early-exit comparison.
    std::hint::black_box(diff) == 0 && a.len() == b.len()
}
