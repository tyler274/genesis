//! Error types for `genesis-db`.

use std::path::PathBuf;

/// Convenient result alias for `genesis-db`.
pub type Result<T> = std::result::Result<T, Error>;

/// Structured errors returned by [`crate::Library`] and helpers.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Library directory or `metadata.db` does not exist.
    #[error("library not found at {0}")]
    LibraryNotFound(PathBuf),

    /// Requested book ID does not exist.
    #[error("book {0} not found")]
    BookNotFound(i64),

    /// Requested format is not attached to the book.
    #[error("book {book_id} has no format {format}")]
    FormatNotFound { book_id: i64, format: String },

    /// Attempted to overwrite an existing format file without `replace = true`.
    #[error("format {format} already exists for book {book_id} at {path}")]
    FormatAlreadyExists {
        book_id: i64,
        format: String,
        path: PathBuf,
    },

    /// Invalid or malformed search expression.
    #[error("invalid search query: {0}")]
    InvalidQuery(String),

    /// Invalid format extension or metadata value.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Underlying SeaORM database error.
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),

    /// Underlying SQLx error.
    #[error("sqlite error: {0}")]
    Sqlx(#[from] sea_orm::sqlx::Error),

    /// Filesystem I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Serialization error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}
