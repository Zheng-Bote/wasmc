use serde::{Deserialize, Serialize};

/// Result of enforcing `max_output_bytes` on raw tool output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TruncatedOutput {
    pub text: String,
    pub truncated: bool,
    pub original_bytes: usize,
    pub returned_bytes: usize,
}

/// Deterministically truncates `raw` when `raw.len() > max_output_bytes` on a valid UTF-8
/// character boundary and wraps the truncated preview with structured byte-count metadata.
#[must_use]
pub fn truncate_output(raw: &str, max_output_bytes: usize) -> TruncatedOutput {
    let original_bytes = raw.len();
    if original_bytes <= max_output_bytes {
        return TruncatedOutput {
            text: raw.to_owned(),
            truncated: false,
            original_bytes,
            returned_bytes: original_bytes,
        };
    }

    let cut = raw.floor_char_boundary(max_output_bytes);
    let prefix = &raw[..cut];
    let returned_bytes = prefix.len();

    let envelope = serde_json::json!({
        "truncated": true,
        "original_bytes": original_bytes,
        "returned_bytes": returned_bytes,
        "max_output_bytes": max_output_bytes,
        "guidance": "Output exceeded max_output_bytes and was deterministically truncated. Narrow your query or paginate to inspect remaining data.",
        "preview": prefix,
    });

    TruncatedOutput {
        text: envelope.to_string(),
        truncated: true,
        original_bytes,
        returned_bytes,
    }
}
