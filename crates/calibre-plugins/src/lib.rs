#![deny(warnings)]
//! Capability-gated WASM plugin host for `calibre-rs`.

pub mod error;
pub mod host;
pub mod manifest;

pub use error::{PluginError, Result};
pub use host::{LoadedPlugin, PluginHost, PluginPolicy, SandboxLimits};
pub use manifest::{Capability, PLUGIN_ABI_VERSION, PluginManifest};
