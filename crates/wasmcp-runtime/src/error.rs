use thiserror::Error;
use wasmcp_telemetry::Redactor;

/// Structured runtime error categories aligned with `docs/requirements.md` §13.2.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// Invalid component manifest, schema, override, or missing required config key.
    #[error("manifest error: {0}")]
    Manifest(String),

    /// Missing or invalid WebAssembly Component binary.
    #[error("load error: {0}")]
    Load(String),

    /// Component SHA-256 digest mismatch against `registry.lock` or manifest pin.
    #[error("integrity error: {0}")]
    Integrity(String),

    /// Denied WASI capability or workspace boundary violation.
    #[error("permission error: {0}")]
    Permission(String),

    /// Execution cancelled cooperatively (e.g. MCP `notifications/cancelled`).
    #[error("cancelled: {0}")]
    Cancelled(String),

    /// Execution exceeded configured wall-clock limit via Epoch Interruption.
    #[error("execution timed out after {timeout_ms}ms")]
    Timeout { timeout_ms: u64 },

    /// Exceeded Wasmtime fuel budget or linear memory cap.
    #[error("resource limit exceeded: {0}")]
    ResourceLimit(String),

    /// Wasmtime trap, OOM, or guest panic safely contained without crashing the host.
    #[error("guest runtime trap: {0}")]
    GuestTrap(String),

    /// Component-reported domain error preserving retry semantics.
    #[error("tool error [{code}] (retryable={retryable}): {message}")]
    Invocation {
        code: String,
        message: String,
        retryable: bool,
    },

    /// Malformed JSON/TOML payload or serialization failure.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Underlying filesystem I/O failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl RuntimeError {
    /// Replaces every secret known to `redactor` in the texts a guest can influence.
    #[must_use]
    pub fn redacted(self, redactor: &Redactor) -> Self {
        let clean = |text: String| redactor.redact_str(&text);
        match self {
            Self::Manifest(m) => Self::Manifest(clean(m)),
            Self::Load(m) => Self::Load(clean(m)),
            Self::Integrity(m) => Self::Integrity(clean(m)),
            Self::Permission(m) => Self::Permission(clean(m)),
            Self::Cancelled(m) => Self::Cancelled(clean(m)),
            Self::ResourceLimit(m) => Self::ResourceLimit(clean(m)),
            Self::GuestTrap(m) => Self::GuestTrap(clean(m)),
            Self::Invocation {
                code,
                message,
                retryable,
            } => Self::Invocation {
                code: clean(code),
                message: clean(message),
                retryable,
            },
            Self::Serialization(m) => Self::Serialization(clean(m)),
            other @ (Self::Timeout { .. } | Self::Io(_)) => other,
        }
    }

    /// Returns the standardized error category name from `docs/requirements.md` §13.2.
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self {
            Self::Manifest(_) => "ManifestError",
            Self::Load(_) => "LoadError",
            Self::Integrity(_) => "IntegrityError",
            Self::Permission(_) => "PermissionError",
            Self::Cancelled(_) => "CancelledError",
            Self::Timeout { .. } => "TimeoutError",
            Self::ResourceLimit(_) => "ResourceLimitError",
            Self::GuestTrap(_) => "RuntimeError",
            Self::Invocation { .. } => "InvocationError",
            Self::Serialization(_) => "SerializationError",
            Self::Io(_) => "LoadError",
        }
    }
}
