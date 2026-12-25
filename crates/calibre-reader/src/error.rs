use std::path::PathBuf;

use thiserror::Error;

use crate::edition::Edition;

/// General error type for `calibre-reader` operations.
#[derive(Debug, Error)]
pub enum ReaderError {
    #[error("invalid edition `{0}`; expected `faithful` or `study`")]
    InvalidEdition(String),

    #[error("invalid read-along timeline: {0}")]
    InvalidTimeline(String),

    #[error("anchor store error: {0}")]
    Store(String),

    #[error("anchor store integrity check failed: expected checksum {expected}, got {actual}")]
    StoreChecksumMismatch { expected: String, actual: String },

    #[error("unsupported store schema version {0}")]
    UnsupportedSchemaVersion(u32),

    #[error("repair failed: {0}")]
    Repair(#[from] RepairError),

    #[error("format error: {0}")]
    Format(#[from] calibre_formats::FormatError),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Structured error reported by offline timing verification and index repair.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RepairError {
    #[error("missing retained timing evidence for {edition} recording {recording_sha256} at {path}")]
    MissingEvidence {
        edition: Edition,
        recording_sha256: String,
        path: PathBuf,
    },

    #[error("corrupted read-along bundle: {detail}")]
    CorruptedBundle { detail: String },

    #[error("bundle checksum mismatch: expected {expected}, computed {actual}")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("unsupported read-along bundle version {version}")]
    UnsupportedVersion { version: u32 },

    #[error("recording SHA-256 mismatch: expected {expected}, bundle has {actual}")]
    RecordingDigestMismatch { expected: String, actual: String },

    #[error("edition mismatch: expected {expected}, bundle has {actual}")]
    EditionMismatch { expected: String, actual: String },

    #[error(
        "recording duration mismatch: expected {expected_ms} ms (±{tolerance_ms} ms), bundle sums to {actual_ms} ms"
    )]
    DurationMismatch {
        expected_ms: u64,
        actual_ms: u64,
        tolerance_ms: u64,
    },

    #[error("chapter count mismatch: expected {expected}, bundle has {actual}")]
    ChapterCountMismatch { expected: usize, actual: usize },

    #[error(
        "chapter `{chapter}` duration mismatch: expected {expected_ms} ms (±{tolerance_ms} ms), bundle sums to {actual_ms} ms"
    )]
    ChapterDurationMismatch {
        chapter: String,
        expected_ms: u64,
        actual_ms: u64,
        tolerance_ms: u64,
    },

    #[error("conflicting timing evidence: {detail}")]
    ConflictingEvidence { detail: String },

    #[error("invalid timeline invariants: {detail}")]
    InvalidTimeline { detail: String },

    #[error("i/o error during offline repair: {0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, ReaderError>;
