//! Capability-gated Wasmtime plugin host with fuel metering and memory limits.

use std::collections::BTreeSet;
use std::path::Path;

use wasmtime::{Caller, Config, Engine, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

use crate::error::{PluginError, Result};
use crate::manifest::{Capability, PLUGIN_ABI_VERSION, PluginManifest};

/// Resource ceilings applied to every instantiated plugin store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxLimits {
    /// Maximum Wasmtime execution fuel granted to a plugin instance.
    pub max_fuel: u64,
    /// Maximum linear memory size (in bytes).
    pub max_memory_bytes: usize,
    /// Maximum number of tables allowed.
    pub max_tables: usize,
    /// Maximum number of entries per table.
    pub max_table_elements: usize,
    /// Maximum number of WASM instances inside the store.
    pub max_instances: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_fuel: 1_000_000,
            max_memory_bytes: 16 * 1024 * 1024,
            max_tables: 4,
            max_table_elements: 10_000,
            max_instances: 1,
        }
    }
}

/// Host security policy governing ABI checks, capabilities, and sandbox limits.
#[derive(Debug, Clone)]
pub struct PluginPolicy {
    pub abi_version: u32,
    pub allowed_capabilities: BTreeSet<Capability>,
    pub limits: SandboxLimits,
}

impl Default for PluginPolicy {
    fn default() -> Self {
        let mut allowed_capabilities = BTreeSet::new();
        allowed_capabilities.insert(Capability::MetadataRead);
        allowed_capabilities.insert(Capability::FormatRead);
        Self {
            abi_version: PLUGIN_ABI_VERSION,
            allowed_capabilities,
            limits: SandboxLimits::default(),
        }
    }
}

impl PluginPolicy {
    /// Policy with zero grantable capabilities (pure computation only).
    pub fn deny_all() -> Self {
        Self {
            abi_version: PLUGIN_ABI_VERSION,
            allowed_capabilities: BTreeSet::new(),
            limits: SandboxLimits::default(),
        }
    }

    /// Replace the fuel budget for plugins loaded under this policy.
    pub fn with_max_fuel(mut self, max_fuel: u64) -> Self {
        self.limits.max_fuel = max_fuel;
        self
    }

    /// Replace the linear memory limit (in bytes).
    pub fn with_max_memory_bytes(mut self, max_memory_bytes: usize) -> Self {
        self.limits.max_memory_bytes = max_memory_bytes;
        self
    }
}

struct HostState {
    limiter: StoreLimits,
    metadata: Vec<u8>,
    format_bytes: Vec<u8>,
}

/// Reusable Wasmtime engine configured for deterministic, metered plugin execution.
pub struct PluginHost {
    engine: Engine,
}

impl PluginHost {
    /// Create a new plugin host with fuel consumption enabled and zero ambient WASI grants.
    pub fn new() -> Result<Self> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.max_wasm_stack(512 * 1024);
        let engine = Engine::new(&config).map_err(|e| PluginError::Runtime(e.to_string()))?;
        Ok(Self { engine })
    }

    /// Load and instantiate a plugin from raw WASM bytes or WAT text.
    pub fn load_wasm(
        &self,
        manifest: PluginManifest,
        wasm_bytes: &[u8],
        policy: &PluginPolicy,
    ) -> Result<LoadedPlugin> {
        // Reject ABI mismatches and denied capabilities before compilation/instantiation.
        manifest.validate(policy.abi_version, &policy.allowed_capabilities)?;

        let module = Module::new(&self.engine, wasm_bytes)
            .map_err(|e| PluginError::Runtime(e.to_string()))?;

        // Reject any import that is not an explicitly permitted host capability function.
        validate_module_imports(&module, &manifest)?;

        let limiter = StoreLimitsBuilder::new()
            .memory_size(policy.limits.max_memory_bytes)
            .tables(policy.limits.max_tables)
            .table_elements(policy.limits.max_table_elements)
            .instances(policy.limits.max_instances)
            .trap_on_grow_failure(true)
            .build();

        let state = HostState {
            limiter,
            metadata: Vec::new(),
            format_bytes: Vec::new(),
        };

        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limiter);
        store
            .set_fuel(policy.limits.max_fuel)
            .map_err(|e| PluginError::Runtime(e.to_string()))?;

        let mut linker = Linker::<HostState>::new(&self.engine);
        register_host_functions(&mut linker, &manifest)?;

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| map_instantiate_error(e, policy.limits.max_memory_bytes))?;

        Ok(LoadedPlugin {
            manifest,
            store,
            instance,
            max_memory_bytes: policy.limits.max_memory_bytes,
        })
    }

    /// Load and instantiate a plugin from WebAssembly text format (WAT).
    pub fn load_wat(
        &self,
        manifest: PluginManifest,
        wat_source: &str,
        policy: &PluginPolicy,
    ) -> Result<LoadedPlugin> {
        self.load_wasm(manifest, wat_source.as_bytes(), policy)
    }

    /// Load a plugin and its JSON manifest from disk.
    pub fn load_from_files(
        &self,
        manifest_path: &Path,
        wasm_path: &Path,
        policy: &PluginPolicy,
    ) -> Result<LoadedPlugin> {
        let raw_manifest = std::fs::read_to_string(manifest_path)?;
        let manifest = PluginManifest::from_json_str(&raw_manifest)?;
        manifest.validate(policy.abi_version, &policy.allowed_capabilities)?;
        let wasm_bytes = std::fs::read(wasm_path)?;
        self.load_wasm(manifest, &wasm_bytes, policy)
    }
}

/// An instantiated, sandboxed WASM plugin instance.
pub struct LoadedPlugin {
    manifest: PluginManifest,
    store: Store<HostState>,
    instance: Instance,
    max_memory_bytes: usize,
}

impl LoadedPlugin {
    /// Return the validated manifest for this plugin.
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// Return remaining execution fuel in this plugin store.
    pub fn remaining_fuel(&self) -> Option<u64> {
        self.store.get_fuel().ok()
    }

    /// Refill execution fuel for subsequent calls.
    pub fn set_fuel(&mut self, fuel: u64) -> Result<()> {
        self.store
            .set_fuel(fuel)
            .map_err(|e| PluginError::Runtime(e.to_string()))
    }

    /// Supply read-only serialized metadata bytes to a plugin granted `MetadataRead`.
    pub fn set_metadata(&mut self, bytes: Vec<u8>) -> Result<()> {
        if !self.manifest.has_capability(Capability::MetadataRead) {
            return Err(PluginError::CapabilityDenied {
                capability: Capability::MetadataRead,
            });
        }
        self.store.data_mut().metadata = bytes;
        Ok(())
    }

    /// Supply read-only format bytes to a plugin granted `FormatRead`.
    pub fn set_format_bytes(&mut self, bytes: Vec<u8>) -> Result<()> {
        if !self.manifest.has_capability(Capability::FormatRead) {
            return Err(PluginError::CapabilityDenied {
                capability: Capability::FormatRead,
            });
        }
        self.store.data_mut().format_bytes = bytes;
        Ok(())
    }

    /// Invoke an exported `() -> i32` function.
    pub fn call_unit_to_i32(&mut self, func_name: &str) -> Result<i32> {
        let func = self
            .instance
            .get_typed_func::<(), i32>(&mut self.store, func_name)
            .map_err(|_| PluginError::MissingExport {
                name: func_name.to_string(),
            })?;
        func.call(&mut self.store, ())
            .map_err(|e| map_trap_error(e, self.max_memory_bytes))
    }

    /// Invoke an exported `(i32) -> i32` function.
    pub fn call_i32_to_i32(&mut self, func_name: &str, arg: i32) -> Result<i32> {
        let func = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, func_name)
            .map_err(|_| PluginError::MissingExport {
                name: func_name.to_string(),
            })?;
        func.call(&mut self.store, arg)
            .map_err(|e| map_trap_error(e, self.max_memory_bytes))
    }

    /// Invoke an exported `(i32, i32) -> i32` function.
    pub fn call_i32_pair(&mut self, func_name: &str, a: i32, b: i32) -> Result<i32> {
        let func = self
            .instance
            .get_typed_func::<(i32, i32), i32>(&mut self.store, func_name)
            .map_err(|_| PluginError::MissingExport {
                name: func_name.to_string(),
            })?;
        func.call(&mut self.store, (a, b))
            .map_err(|e| map_trap_error(e, self.max_memory_bytes))
    }
}

fn validate_module_imports(module: &Module, manifest: &PluginManifest) -> Result<()> {
    for import in module.imports() {
        let m = import.module();
        let name = import.name();
        if m == "calibre" {
            match name {
                "metadata_len" | "metadata_byte" => {
                    if !manifest.has_capability(Capability::MetadataRead) {
                        return Err(PluginError::CapabilityDenied {
                            capability: Capability::MetadataRead,
                        });
                    }
                    continue;
                }
                "format_len" | "format_byte" => {
                    if !manifest.has_capability(Capability::FormatRead) {
                        return Err(PluginError::CapabilityDenied {
                            capability: Capability::FormatRead,
                        });
                    }
                    continue;
                }
                _ => {}
            }
        }
        // Any WASI, filesystem, network, or unknown import is rejected unconditionally.
        return Err(PluginError::ForbiddenImport {
            module: m.to_string(),
            name: name.to_string(),
        });
    }
    Ok(())
}

fn register_host_functions(linker: &mut Linker<HostState>, manifest: &PluginManifest) -> Result<()> {
    if manifest.has_capability(Capability::MetadataRead) {
        linker
            .func_wrap("calibre", "metadata_len", |caller: Caller<'_, HostState>| -> i32 {
                i32::try_from(caller.data().metadata.len()).unwrap_or(i32::MAX)
            })
            .map_err(|e| PluginError::Runtime(e.to_string()))?;

        linker
            .func_wrap(
                "calibre",
                "metadata_byte",
                |caller: Caller<'_, HostState>, idx: i32| -> i32 {
                    if idx < 0 {
                        return -1;
                    }
                    caller
                        .data()
                        .metadata
                        .get(idx as usize)
                        .map(|&b| i32::from(b))
                        .unwrap_or(-1)
                },
            )
            .map_err(|e| PluginError::Runtime(e.to_string()))?;
    }

    if manifest.has_capability(Capability::FormatRead) {
        linker
            .func_wrap("calibre", "format_len", |caller: Caller<'_, HostState>| -> i32 {
                i32::try_from(caller.data().format_bytes.len()).unwrap_or(i32::MAX)
            })
            .map_err(|e| PluginError::Runtime(e.to_string()))?;

        linker
            .func_wrap(
                "calibre",
                "format_byte",
                |caller: Caller<'_, HostState>, idx: i32| -> i32 {
                    if idx < 0 {
                        return -1;
                    }
                    caller
                        .data()
                        .format_bytes
                        .get(idx as usize)
                        .map(|&b| i32::from(b))
                        .unwrap_or(-1)
                },
            )
            .map_err(|e| PluginError::Runtime(e.to_string()))?;
    }

    Ok(())
}

fn map_trap_error(err: wasmtime::Error, max_memory_bytes: usize) -> PluginError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        if matches!(trap, Trap::OutOfFuel) {
            return PluginError::FuelExhausted;
        }
        return PluginError::ExecutionTrapped(trap.to_string());
    }
    let msg = err.to_string();
    let lower = msg.to_lowercase();
    if lower.contains("memory")
        && (lower.contains("limit") || lower.contains("exceed") || lower.contains("growing"))
    {
        return PluginError::MemoryLimitExceeded {
            limit_bytes: max_memory_bytes,
        };
    }
    PluginError::ExecutionTrapped(msg)
}

fn map_instantiate_error(err: wasmtime::Error, max_memory_bytes: usize) -> PluginError {
    let msg = err.to_string();
    let lower = msg.to_lowercase();
    if lower.contains("memory")
        && (lower.contains("limit")
            || lower.contains("exceed")
            || lower.contains("larger")
            || lower.contains("growing"))
    {
        return PluginError::MemoryLimitExceeded {
            limit_bytes: max_memory_bytes,
        };
    }
    PluginError::Runtime(msg)
}
