//! Error codes of the Git tools. Messages never contain file contents.

use wasmcp_sdk::ToolError;

pub type Result<T> = std::result::Result<T, ToolError>;

pub fn io(what: &str, error: &std::io::Error) -> ToolError {
    ToolError::permanent("GIT_ERROR", format!("failed to read {what}: {error}"))
}

pub fn corrupt(what: impl std::fmt::Display) -> ToolError {
    ToolError::permanent("GIT_CORRUPT", format!("damaged repository data: {what}"))
}

pub fn unsupported(what: impl std::fmt::Display) -> ToolError {
    ToolError::permanent("GIT_UNSUPPORTED", format!("not supported: {what}"))
}
