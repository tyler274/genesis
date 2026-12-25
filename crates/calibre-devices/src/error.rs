//! Errors for device detection, checksum-verified sync, and library migration.

use std::path::PathBuf;

use thiserror::Error;

/// Specialized result type for `calibre-devices`.
pub type Result<T> = std::result::Result<T, DeviceError>;

/// Errors produced by `calibre-devices`.
#[derive(Debug, Error)]
pub enum DeviceError {
    #[error("unsafe path rejected: {0}")]
    UnsafePath(String),

    #[error("symlink target rejected: {0}")]
    SymlinkRejected(PathBuf),

    #[error("source file not found: {0}")]
    SourceNotFound(PathBuf),

    #[error("SHA-256 verification failed for {path}: expected {expected}, actual {actual}")]
    ChecksumMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("library migration error: {0}")]
    Migration(String),

    #[error("rollback triggered after failure: {cause} (rollback_ok={rollback_ok})")]
    RollbackTriggered { cause: String, rollback_ok: bool },

    #[error("database error: {0}")]
    Database(#[from] calibre_db::Error),

    #[error("sea-orm error: {0}")]
    SeaOrm(#[from] sea_orm::DbErr),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
