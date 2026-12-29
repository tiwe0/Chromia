//! Error types for the profile store module.

use thiserror::Error;

/// Errors produced when validating or persisting browser profiles and state.
#[derive(Debug, Error)]
pub enum ProfileStoreError {
    /// Profile ID failed safety validation (empty, too long, or unsafe characters / path traversal).
    #[error(
        "invalid profile id '{0}': must be 1..=128 ASCII alphanumeric, '-', or '_' characters starting with alphanumeric"
    )]
    InvalidProfileId(String),

    /// Profile configuration metadata is invalid (e.g. empty name, invalid proxy URL).
    #[error("invalid profile config: {0}")]
    InvalidConfig(String),

    /// Underlying `StealthProfile::validate()` reported cross-layer inconsistencies.
    #[error("invalid stealth fingerprint: {}", .0.join("; "))]
    InvalidFingerprint(Vec<String>),

    /// Attempted to create or import a profile whose ID already exists.
    #[error("profile already exists: {0}")]
    AlreadyExists(String),

    /// Requested profile ID does not exist in the store.
    #[error("profile not found: {0}")]
    NotFound(String),

    /// Filesystem I/O failure.
    #[error("profile store I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization/deserialization failure.
    #[error("profile store serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}
