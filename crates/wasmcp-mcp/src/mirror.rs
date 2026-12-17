//! HTTP headers of MCP `2026-07-28` that repeat parts of the body. A proxy may route by the
//! header while we act on the body, so both must agree (ADR 0016 decision 2).

use axum::http::{HeaderMap, HeaderName};
use serde_json::Value;

const PROTOCOL_VERSION: &str = "mcp-protocol-version";
const METHOD: &str = "mcp-method";
const NAME: &str = "mcp-name";
const PARAM_PREFIX: &str = "mcp-param-";

/// The value of a header that occurs at most once; `Err` if it is repeated or not plain ASCII.
fn single<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, String> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => value
            .to_str()
            .map(Some)
            .map_err(|_| format!("`{name}` contains invalid characters")),
        (Some(_), Some(_)) => Err(format!("`{name}` is repeated")),
    }
}

/// The protocol version that the headers name, if it is readable.
pub(crate) fn protocol_version(headers: &HeaderMap) -> Option<&str> {
    single(headers, PROTOCOL_VERSION).ok().flatten()
}

pub(crate) fn check_protocol_version(headers: &HeaderMap, version: &str) -> Result<(), String> {
    expect(
        PROTOCOL_VERSION,
        single(headers, PROTOCOL_VERSION)?,
        version,
    )
}

/// Compares `Mcp-Method` and, for `tools/call`, `Mcp-Name` with the body.
pub(crate) fn check_method(
    headers: &HeaderMap,
    method: &str,
    tool: Option<&str>,
) -> Result<(), String> {
    expect(METHOD, single(headers, METHOD)?, method)?;
    match tool {
        Some(tool) => expect(NAME, decoded(headers, NAME)?.as_deref(), tool),
        None => Ok(()),
    }
}

fn expect(name: &str, header: Option<&str>, body: &str) -> Result<(), String> {
    match header {
        Some(value) if value == body => Ok(()),
        Some(_) => Err(format!("`{name}` does not match the body")),
        None => Err(format!("`{name}` is missing")),
    }
}

/// Compares the `Mcp-Param-*` headers of the arguments that `schema` marks with `x-mcp-header`.
pub(crate) fn check_params(
    headers: &HeaderMap,
    schema: &Value,
    arguments: &Value,
) -> Result<(), String> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Ok(());
    };
    for (key, property) in properties {
        let argument = arguments.get(key).unwrap_or(&Value::Null);
        if let Some(name) = property.get("x-mcp-header").and_then(Value::as_str) {
            let name = format!("{PARAM_PREFIX}{}", name.to_ascii_lowercase());
            // Clients drop a tool with an invalid annotation, so nobody sends this header.
            if HeaderName::from_bytes(name.as_bytes()).is_ok() {
                check_param(&name, decoded(headers, &name)?.as_deref(), argument)?;
            }
        }
        // Only chains of `properties` count; annotations elsewhere are invalid.
        check_params(headers, property, argument)?;
    }
    Ok(())
}

fn check_param(name: &str, header: Option<&str>, argument: &Value) -> Result<(), String> {
    let Some(header) = header else {
        return match argument {
            Value::Null => Ok(()),
            _ => Err(format!("`{name}` is missing")),
        };
    };
    let equal = match argument {
        Value::String(text) => header == text,
        Value::Bool(flag) => header == if *flag { "true" } else { "false" },
        Value::Number(number) => {
            header == number.to_string()
                || header
                    .parse::<f64>()
                    .is_ok_and(|value| number.as_f64() == Some(value) && is_safe_integer(value))
        }
        _ => false,
    };
    if equal {
        Ok(())
    } else {
        Err(format!("`{name}` does not match the body"))
    }
}

/// Within this range `f64` represents every integer exactly.
fn is_safe_integer(value: f64) -> bool {
    value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// A header value, decoded if it has the form `=?base64?…?=`.
fn decoded(headers: &HeaderMap, name: &str) -> Result<Option<String>, String> {
    let Some(value) = single(headers, name)? else {
        return Ok(None);
    };
    let encoded = value
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="));
    match encoded {
        None => Ok(Some(value.to_owned())),
        Some(encoded) => decode_base64(encoded)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(Some)
            .ok_or_else(|| format!("`{name}` is not valid Base64 of UTF-8 text")),
    }
}

/// Strict standard Base64 with padding.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let data = text.trim_end_matches('=');
    if text.len() - data.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in data.bytes() {
        let sextet = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    // Left-over bits must be zero, so every value has exactly one encoding.
    (buffer == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // mcp-modern-http AC-2: Base64 values are decoded strictly
    #[test]
    fn test_decode_base64() {
        for (encoded, decoded) in [
            ("", Some("")),
            ("Zg==", Some("f")),
            ("Zm8=", Some("fo")),
            ("Zm9v", Some("foo")),
            ("SGVsbG8sIOS4lueVjA==", Some("Hello, 世界")),
            ("PT9iYXNlNjQ/bGl0ZXJhbD89", Some("=?base64?literal?=")),
            ("Zg", None),
            ("Zg=", None),
            ("Zh==", None),
            ("Z===", None),
            ("====", None),
            ("Zg==Zg==", None),
            ("Zm9-", None),
        ] {
            let expected = decoded.map(|text| text.as_bytes().to_vec());
            assert_eq!(decode_base64(encoded), expected, "{encoded}");
        }
    }
}
