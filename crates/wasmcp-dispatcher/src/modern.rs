//! MCP `2026-07-28` as a client: version detection, request metadata, `Mcp-Param-*` headers and
//! result types (ADR 0016 decision 9).

use std::sync::Arc;

use reqwest::header::HeaderName;
use serde_json::{Map, Value, json};
use wasmcp_runtime::RuntimeError;

pub(crate) const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";

/// The versions that start with `initialize`.
const LEGACY_PROTOCOL_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

const ERR_HEADER_MISMATCH: i64 = -32020;
const ERR_MISSING_CAPABILITY: i64 = -32021;
const ERR_UNSUPPORTED_VERSION: i64 = -32022;

const ANNOTATION: &str = "x-mcp-header";
/// More headers than this would not pass a usual HTTP server; it also bounds the work for a
/// schema from an untrusted server.
const MAX_PARAM_HEADERS: usize = 64;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// What the answer to `server/discover` says about a server.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Era {
    Modern,
    Legacy,
    /// The server is modern, but we cannot talk to it; asking with `initialize` is no option.
    Refused(String),
}

pub(crate) fn detect_era(response: &Value) -> Era {
    if let Some(result) = response.get("result")
        && let Err(err) = check_result_type(result, "PROTOCOL_ERROR")
    {
        return Era::Refused(format!("server/discover: {err}"));
    }
    if let Some(versions) = response.pointer("/result/supportedVersions") {
        return match common_era(versions) {
            Some(era) => era,
            None => Era::Refused(format!("no common MCP version; the server has {versions}")),
        };
    }
    let Some(error) = response.get("error") else {
        return Era::Legacy;
    };
    match error.get("code").and_then(Value::as_i64) {
        Some(ERR_UNSUPPORTED_VERSION) => {
            let versions = error.pointer("/data/supported").unwrap_or(&Value::Null);
            match common_era(versions) {
                Some(Era::Legacy) => Era::Legacy,
                _ => Era::Refused(format!("no common MCP version: {error}")),
            }
        }
        Some(ERR_HEADER_MISMATCH | ERR_MISSING_CAPABILITY) => {
            Era::Refused(format!("server/discover was refused: {error}"))
        }
        _ => Era::Legacy,
    }
}

fn common_era(versions: &Value) -> Option<Era> {
    let versions: Vec<&str> = versions
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if versions.contains(&MODERN_PROTOCOL_VERSION) {
        Some(Era::Modern)
    } else if versions
        .iter()
        .any(|v| LEGACY_PROTOCOL_VERSIONS.contains(v))
    {
        Some(Era::Legacy)
    } else {
        None
    }
}

/// The parameters of a modern request: `params` with version, client and capabilities.
pub(crate) fn with_meta(mut params: Value, client_name: &str) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_PROTOCOL_VERSION,
        "io.modelcontextprotocol/clientInfo": {
            "name": client_name,
            "version": env!("CARGO_PKG_VERSION")
        },
        // Nothing is announced, so a server must not ask for input (ADR 0016 decision 5).
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    params
}

/// Accepts only a final result. `protocol_error` is the code for an unknown type.
pub(crate) fn check_result_type(result: &Value, protocol_error: &str) -> Result<(), RuntimeError> {
    let (code, message) = match result.get("resultType") {
        None => return Ok(()),
        Some(kind) if kind == "complete" => return Ok(()),
        Some(kind) if kind == "input_required" => (
            "INPUT_REQUIRED_UNSUPPORTED",
            "the server asks for input, which wasmcp does not support".to_owned(),
        ),
        Some(_) => (
            protocol_error,
            "the server sent an unknown resultType".to_owned(),
        ),
    };
    Err(refused(code, message))
}

fn refused(code: &str, message: String) -> RuntimeError {
    RuntimeError::Invocation {
        code: code.to_owned(),
        message,
        retryable: false,
    }
}

/// An argument that a tool wants to have repeated in the header `Mcp-Param-*`.
#[derive(Debug, Clone)]
pub(crate) struct ParamHeader {
    header: HeaderName,
    path: Vec<Arc<str>>,
}

/// Reads the `x-mcp-header` annotations of an input schema; `Err` if one breaks the rules, and
/// the tool must not be used then.
pub(crate) fn param_headers(schema: &Value) -> Result<Vec<ParamHeader>, String> {
    let mut found = Vec::new();
    collect(schema, Some(&mut Vec::new()), &mut found)?;
    Ok(found)
}

/// `path` leads to `schema` through `properties` only; elsewhere no annotation is allowed.
fn collect(
    schema: &Value,
    mut path: Option<&mut Vec<Arc<str>>>,
    found: &mut Vec<ParamHeader>,
) -> Result<(), String> {
    let object = match schema {
        Value::Object(object) => object,
        Value::Array(items) => {
            return items.iter().try_for_each(|item| collect(item, None, found));
        }
        _ => return Ok(()),
    };
    if let Some(annotation) = object.get(ANNOTATION) {
        let path = path
            .as_deref()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| format!("`{ANNOTATION}` {annotation} is not on a plain property"))?;
        if found.len() == MAX_PARAM_HEADERS {
            return Err(format!("more than {MAX_PARAM_HEADERS} `{ANNOTATION}`"));
        }
        found.push(param_header(object, annotation, path, found)?);
    }
    for (keyword, value) in object {
        match keyword.as_str() {
            // Data, not schemas.
            ANNOTATION | "const" | "enum" | "default" | "examples" | "dependentRequired" => {}
            // The keys are names, not keywords.
            "$defs" | "definitions" | "patternProperties" | "dependentSchemas"
                if value.is_object() =>
            {
                for schema in value.as_object().into_iter().flatten().map(|(_, v)| v) {
                    collect(schema, None, found)?;
                }
            }
            "properties" if value.is_object() => {
                for (name, property) in value.as_object().into_iter().flatten() {
                    match path.as_deref_mut() {
                        Some(path) => {
                            path.push(Arc::from(name.as_str()));
                            collect(property, Some(path), found)?;
                            path.pop();
                        }
                        None => collect(property, None, found)?,
                    }
                }
            }
            _ => collect(value, None, found)?,
        }
    }
    Ok(())
}

fn param_header(
    property: &Map<String, Value>,
    annotation: &Value,
    path: &[Arc<str>],
    found: &[ParamHeader],
) -> Result<ParamHeader, String> {
    let header = annotation
        .as_str()
        .filter(|name| !name.is_empty())
        .and_then(|name| HeaderName::from_bytes(format!("mcp-param-{name}").as_bytes()).ok())
        .ok_or_else(|| format!("`{ANNOTATION}` {annotation} is not a header name"))?;
    if found.iter().any(|other| other.header == header) {
        return Err(format!("`{ANNOTATION}` {annotation} is used twice"));
    }
    let kinds: Vec<&Value> = match property.get("type") {
        Some(Value::Array(kinds)) => kinds.iter().filter(|kind| *kind != "null").collect(),
        Some(kind) => vec![kind],
        None => Vec::new(),
    };
    let primitive = |kind: &Value| kind == "string" || kind == "integer" || kind == "boolean";
    if !matches!(kinds[..], [kind] if primitive(kind)) {
        return Err(format!(
            "`{ANNOTATION}` {annotation} needs the type string, integer or boolean"
        ));
    }
    Ok(ParamHeader {
        header,
        path: path.to_vec(),
    })
}

impl ParamHeader {
    /// Name and value of the header; `None` if the argument is absent or `null`.
    pub(crate) fn of(
        &self,
        arguments: &Value,
    ) -> Result<Option<(HeaderName, String)>, RuntimeError> {
        let mut argument = arguments;
        for key in &self.path {
            argument = argument.get(&**key).unwrap_or(&Value::Null);
        }
        let text = match argument {
            Value::Null => return Ok(None),
            Value::String(text) => encode_header(text),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => safe_integer(number)
                .ok_or_else(|| self.unusable())?
                .to_string(),
            _ => return Err(self.unusable()),
        };
        Ok(Some((self.header.clone(), text)))
    }

    fn unusable(&self) -> RuntimeError {
        let path = self.path.join(".");
        refused(
            "INVALID_HEADER_ARGUMENT",
            format!(
                "the value of argument `{path}` cannot be sent as header `{}`",
                self.header
            ),
        )
    }
}

fn safe_integer(number: &serde_json::Number) -> Option<i64> {
    let value = match number.as_i64() {
        Some(value) => value,
        None => {
            let value = number.as_f64()?;
            if value.fract() != 0.0 || value.abs() > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            value as i64
        }
    };
    (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
        .contains(&value)
        .then_some(value)
}

/// `text` as header value: as it is if that is safe, otherwise as `=?base64?…?=`.
pub(crate) fn encode_header(text: &str) -> String {
    let plain = text.bytes().all(|b| matches!(b, b'\t' | b' '..=b'~'))
        && text.trim_matches([' ', '\t']) == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if plain {
        text.to_owned()
    } else {
        format!("=?base64?{}?=", encode_base64(text.as_bytes()))
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            if i <= chunk.len() {
                let index = (bits >> (18 - 6 * i)) & 63;
                out.push(char::from(ALPHABET[index as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
