//! Errors produced by the capability-gated WASM plugin host.

use thiserror::Error;

use crate::manifest::Capability;

/// Specialized result type for `genesis-plugins`.
pub type Result<T> = std::result::Result<T, PluginError>;

/// Errors returned while validating, loading, or executing WASM plugins.
#[derive(Debug, Error)]
pub enum PluginError {
    #[error("invalid plugin manifest: {0}")]
    InvalidManifest(String),

    #[error("plugin ABI mismatch: host expects v{expected}, plugin declares v{found}")]
    AbiMismatch { expected: u32, found: u32 },

    #[error("plugin capability denied: {capability:?}")]
    CapabilityDenied { capability: Capability },

    #[error("plugin imports forbidden host item '{module}::{name}'")]
    ForbiddenImport { module: String, name: String },

    #[error("plugin fuel exhausted")]
    FuelExhausted,

    #[error("plugin exceeded memory limit ({limit_bytes} bytes)")]
    MemoryLimitExceeded { limit_bytes: usize },

    #[error("exported function '{name}' not found")]
    MissingExport { name: String },

    #[error("plugin execution trapped: {0}")]
    ExecutionTrapped(String),

    #[error("failed to compile or instantiate WASM plugin: {0}")]
    Runtime(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("manifest JSON error: {0}")]
    Json(#[from] serde_json::Error),
}
