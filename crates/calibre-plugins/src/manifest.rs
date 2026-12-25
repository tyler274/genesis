//! Versioned plugin manifests and capability declarations.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::{PluginError, Result};

/// Current plugin ABI version supported by this host.
pub const PLUGIN_ABI_VERSION: u32 = 1;

/// Explicit capability markers for Calibre WASM plugins.
///
/// The host grants zero WASI filesystem or network authority by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read-only access to the active book's serialized metadata payload.
    MetadataRead,
    /// Read-only access to the active book's raw format bytes.
    FormatRead,
    /// Explicit declaration that network access is denied.
    NetworkDenied,
    /// Explicit declaration that filesystem access is denied.
    FsDenied,
}

impl Capability {
    /// Returns `true` when this marker explicitly denotes a denied authority.
    pub fn is_denial_marker(self) -> bool {
        matches!(self, Self::NetworkDenied | Self::FsDenied)
    }
}

/// Versioned manifest describing a WASM plugin and its requested capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub abi_version: u32,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
}

impl PluginManifest {
    /// Parse a manifest from JSON text.
    pub fn from_json_str(raw: &str) -> Result<Self> {
        Ok(serde_json::from_str(raw)?)
    }

    /// Validate manifest fields, ABI compatibility, and requested capabilities.
    ///
    /// Denial markers (`NetworkDenied`, `FsDenied`) are accepted as explicit
    /// documentation that the plugin has no network or filesystem access;
    /// grantable capabilities (`MetadataRead`, `FormatRead`) must appear in
    /// `allowed_capabilities`.
    pub fn validate(
        &self,
        expected_abi_version: u32,
        allowed_capabilities: &BTreeSet<Capability>,
    ) -> Result<()> {
        if self.id.trim().is_empty() {
            return Err(PluginError::InvalidManifest("id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(PluginError::InvalidManifest(
                "name must not be empty".into(),
            ));
        }
        if self.version.trim().is_empty() {
            return Err(PluginError::InvalidManifest(
                "version must not be empty".into(),
            ));
        }
        if self.abi_version != expected_abi_version {
            return Err(PluginError::AbiMismatch {
                expected: expected_abi_version,
                found: self.abi_version,
            });
        }
        for &cap in &self.capabilities {
            if cap.is_denial_marker() {
                continue;
            }
            if !allowed_capabilities.contains(&cap) {
                return Err(PluginError::CapabilityDenied { capability: cap });
            }
        }
        Ok(())
    }

    /// Check whether this manifest declares a specific capability.
    pub fn has_capability(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }
}
