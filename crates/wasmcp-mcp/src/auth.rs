//! Shared Bearer-token checks for the HTTP listeners (ADR 0003 decision 4).

use axum::http::{HeaderMap, header};
use wasmcp_policy::constant_time_token_eq;

/// Returns the trimmed token of an `Authorization: Bearer <token>` header, if present.
pub(crate) fn bearer_from_headers(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
}

/// True if the request carries `expected` as its Bearer token; compared in constant time.
pub(crate) fn bearer_matches(headers: &HeaderMap, expected: &str) -> bool {
    // Compare against an empty string when the header is missing so both paths do the same work.
    let provided = bearer_from_headers(headers);
    let equal = constant_time_token_eq(provided.unwrap_or(""), expected);
    provided.is_some() && equal
}
