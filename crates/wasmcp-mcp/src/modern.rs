//! MCP `2026-07-28`: every request carries its protocol version and the client capabilities in
//! `_meta`; there is no `initialize` and no session (ADR 0016).

use serde_json::{Value, json};

use crate::{ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, jsonrpc_error};

/// Versions served with per-request metadata; legacy versions are negotiated by `initialize`.
pub(crate) const MODERN_PROTOCOL_VERSIONS: &[&str] = &["2026-07-28"];

const ERR_UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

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

/// Validates a modern request completely; `Err` is the JSON-RPC error response.
pub(crate) fn check_request(id: &Value, method: &str, params: &Value) -> Result<(), Value> {
    let valid_id = match id {
        Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    };
    if !valid_id {
        return Err(jsonrpc_error(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Invalid Request: `id` must be a string or an integer",
        ));
    }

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

/// Like [`complete`], for results that clients may cache: never reuse it without asking, because
/// the tool list depends on profile and authorization (ADR 0016 decision 7).
pub(crate) fn cacheable(result: Value) -> Value {
    let mut result = complete(result);
    result["ttlMs"] = json!(0);
    result["cacheScope"] = json!("private");
    result
}
