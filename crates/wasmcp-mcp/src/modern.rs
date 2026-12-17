//! MCP `2026-07-28`: every request carries its protocol version and the client capabilities in
//! `_meta`; there is no `initialize` and no session (ADR 0016).

use axum::http::HeaderMap;
use serde_json::{Value, json};

use crate::{
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, SUPPORTED_PROTOCOL_VERSIONS,
    jsonrpc_error, mirror,
};

/// Versions served with per-request metadata; legacy versions are negotiated by `initialize`.
pub(crate) const MODERN_PROTOCOL_VERSIONS: &[&str] = &["2026-07-28"];

const ERR_HEADER_MISMATCH: i64 = -32020;
const ERR_UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
/// Our session error for modern clients: `-32002` is reserved there (ADR 0016 decision 7).
pub(crate) const ERR_MODERN_SESSION_INVALID: i64 = -31002;

const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// Whether a message belongs to the modern era (ADR 0016 decision 2). The content of `_meta` is
/// checked by [`check_request`]; a broken modern request never becomes a legacy one.
pub(crate) fn is_modern(method: &str, params: &Value) -> bool {
    method == "server/discover"
        || params
            .get("_meta")
            .is_some_and(|meta| meta.get(META_PROTOCOL_VERSION).is_some())
}

/// Whether the HTTP headers alone make a request modern: they name a version that `initialize`
/// does not negotiate.
pub(crate) fn has_modern_header(headers: &HeaderMap) -> bool {
    mirror::names_other_version(headers, SUPPORTED_PROTOCOL_VERSIONS)
}

/// An error for a message whose id is unknown; modern responses then have no `id`.
pub(crate) fn error_without_id(code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message } })
}

pub(crate) fn is_valid_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

fn check_id(id: &Value) -> Result<(), Value> {
    if is_valid_id(id) {
        return Ok(());
    }
    Err(error_without_id(
        ERR_INVALID_REQUEST,
        "Invalid Request: `id` must be a string or an integer",
    ))
}

/// Validates a modern HTTP request. The version and `_meta` come first, because another version
/// may define other headers; then the other headers, then the method.
/// `tool_schema` returns the input schema of a tool.
pub(crate) fn check_http_request(
    id: &Value,
    headers: &HeaderMap,
    method: &str,
    params: &Value,
    tool_schema: impl Fn(&str) -> Option<Value>,
) -> Result<(), Value> {
    check_id(id)?;
    let mismatch = |reason: String| {
        jsonrpc_error(
            id.clone(),
            ERR_HEADER_MISMATCH,
            &format!("Header mismatch: {reason}"),
        )
    };
    let version = params
        .get("_meta")
        .and_then(|meta| meta.get(META_PROTOCOL_VERSION))
        .and_then(Value::as_str);
    mirror::check_protocol_version(headers, version).map_err(mismatch)?;
    check_meta(id, params)?;
    mirror::check_method(headers, method).map_err(mismatch)?;
    check_method(id, method)?;
    if method != "tools/call" {
        return Ok(());
    }
    let tool = params.get("name").and_then(Value::as_str);
    mirror::check_name(headers, tool).map_err(mismatch)?;
    if let Some(schema) = tool.and_then(tool_schema) {
        let arguments = params.get("arguments").unwrap_or(&Value::Null);
        mirror::check_params(headers, &schema, arguments).map_err(mismatch)?;
    }
    Ok(())
}

/// Validates a modern request completely; `Err` is the JSON-RPC error response.
pub(crate) fn check_request(id: &Value, method: &str, params: &Value) -> Result<(), Value> {
    check_id(id)?;
    check_meta(id, params)?;
    check_method(id, method)
}

fn check_meta(id: &Value, params: &Value) -> Result<(), Value> {
    let meta = |key: &str| params.get("_meta").and_then(|meta| meta.get(key));
    let invalid = |key: &str, expected: &str| {
        jsonrpc_error(
            id.clone(),
            ERR_INVALID_PARAMS,
            &format!("Invalid params: `_meta` needs `{key}` ({expected})"),
        )
    };
    let Some(version) = meta(META_PROTOCOL_VERSION).and_then(Value::as_str) else {
        return Err(invalid(META_PROTOCOL_VERSION, "string"));
    };
    if !MODERN_PROTOCOL_VERSIONS.contains(&version) {
        let mut error = jsonrpc_error(
            id.clone(),
            ERR_UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version",
        );
        error["error"]["data"] =
            json!({ "supported": MODERN_PROTOCOL_VERSIONS, "requested": version });
        return Err(error);
    }
    if !meta(META_CLIENT_CAPABILITIES).is_some_and(Value::is_object) {
        return Err(invalid(META_CLIENT_CAPABILITIES, "object"));
    }
    Ok(())
}

fn check_method(id: &Value, method: &str) -> Result<(), Value> {
    if !matches!(method, "server/discover" | "tools/list" | "tools/call") {
        return Err(jsonrpc_error(
            id.clone(),
            ERR_METHOD_NOT_FOUND,
            &format!("Method not found: {method}"),
        ));
    }
    Ok(())
}

pub(crate) fn build_discover_result() -> Value {
    cacheable(json!({
        "supportedVersions": MODERN_PROTOCOL_VERSIONS,
        "capabilities": { "tools": { "listChanged": false } },
    }))
}

/// Adds the fields that every modern result carries.
pub(crate) fn complete(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    result["_meta"][META_SERVER_INFO] = crate::server_info();
    result
}

/// [`complete`] for a whole response; an error stays as it is.
pub(crate) fn complete_response(mut response: Value) -> Value {
    if let Some(result) = response.get_mut("result") {
        *result = complete(result.take());
    }
    response
}

/// Like [`complete`], for results that clients may cache: never reuse it without asking, because
/// the tool list depends on profile and authorization (ADR 0016 decision 7).
pub(crate) fn cacheable(result: Value) -> Value {
    let mut result = complete(result);
    result["ttlMs"] = json!(0);
    result["cacheScope"] = json!("private");
    result
}
