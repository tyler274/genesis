//! Structured error types for `genesis-formats`.

use thiserror::Error;

/// Errors returned by format parsers, IR validators, math speech, and writers.
#[derive(Debug, Error)]
pub enum FormatError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP archive error: {0}")]
    Zip(String),

    #[error("XML/markup error: {0}")]
    Xml(String),

    #[error("invalid format: {0}")]
    InvalidFormat(String),

    #[error("encrypted or DRM-protected content: {0}")]
    EncryptedOrDrm(String),

    #[error("unsupported compression: {0}")]
    UnsupportedCompression(String),

    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),

    #[error("empty document: {0}")]
    EmptyDocument(String),

    #[error("span invariant violation: {0}")]
    SpanCheck(String),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

/// Convenience result alias for `genesis-formats`.
pub type Result<T> = std::result::Result<T, FormatError>;
