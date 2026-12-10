use thiserror::Error;

use crate::hitl::ApprovalChallenge;

/// Policy and guardrail error categories aligned with `docs/requirements.md` §13.2.
#[derive(Debug, Error)]
pub enum PolicyError {
    /// Invalid profile or workspace manifest, mutually exclusive filters, or dangling tool ref.
    #[error("manifest error: {0}")]
    Manifest(String),

    /// Tool blocked by active Agent Profile or `max_access_level`.
    #[error("permission error: {0}")]
    Permission(String),

    /// Input JSON failed JSON Schema validation or contained unrecognized zombie parameters.
    #[error("validation error: {0}")]
    Validation(String),

    /// Destructive or restricted operation requires out-of-band human confirmation.
    #[error("approval required for tool `{}` (approval_id={})", .0.tool, .0.approval_id)]
    ApprovalRequired(Box<ApprovalChallenge>),
}

impl PolicyError {
    /// Returns the standardized error category name from `docs/requirements.md` §13.2.
    #[must_use]
    pub fn category(&self) -> &'static str {
        match self {
            Self::Manifest(_) => "ManifestError",
            Self::Permission(_) => "PermissionError",
            Self::Validation(_) => "ValidationError",
            Self::ApprovalRequired(_) => "ApprovalRequiredError",
        }
    }
}
