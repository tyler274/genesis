//! On-device mobile AI weight bundler, SHA-256 manifest verifier, licensing gate,
//! `wgpu` platform backend selector, and hybrid local/remote inference router (`DAB-821`).

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use calibre_studio::{
    DistributionProfile, GpuBackendChoice, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Default attribution notice embedded in non-commercial mobile weight bundles.
pub const DEFAULT_NON_COMMERCIAL_LICENSE_NOTICE: &str =
    "This mobile weight bundle includes components licensed under CC-BY-NC-4.0 \
     (non-commercial use only; e.g. k2-fsa/OmniVoice) and Apache-2.0 / MIT \
     (Kokoro-82M, Qwen3-TTS, Whisper, quantized local GGUF director). Commercial \
     redistribution requires DistributionProfile::Commercial and excluding all \
     non_commercial_only assets.";

/// Errors produced by weight bundle manifest validation and asset verification.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MobileAiError {
    #[error(
        "model '{model_id}' ({license}) is non-commercial only and cannot be included in a 'commercial' distribution bundle"
    )]
    PolicyDenied { model_id: String, license: String },

    #[error("unsafe relative path in bundle manifest: '{0}'")]
    UnsafePath(String),

    #[error("missing bundle asset '{relative_path}' at '{resolved_path}'")]
    MissingFile {
        relative_path: String,
        resolved_path: PathBuf,
    },

    #[error("size mismatch for '{relative_path}': expected {expected} bytes, found {actual} bytes")]
    SizeMismatch {
        relative_path: String,
        expected: u64,
        actual: u64,
    },

    #[error("sha256 mismatch for '{relative_path}': expected {expected}, found {actual}")]
    ChecksumMismatch {
        relative_path: String,
        expected: String,
        actual: String,
    },

    #[error("io error: {0}")]
    Io(String),

    #[error("json error: {0}")]
    Json(String),
}

/// Target device platform for packaging and `wgpu` backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetPlatform {
    #[default]
    Desktop,
    Android,
    Ios,
    Web,
}

impl TargetPlatform {
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetPlatform::Desktop => "desktop",
            TargetPlatform::Android => "android",
            TargetPlatform::Ios => "ios",
            TargetPlatform::Web => "web",
        }
    }
}

impl fmt::Display for TargetPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Concrete `wgpu` compute backend target selected per platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WgpuTarget {
    Vulkan,
    Metal,
    WebGpu,
}

impl WgpuTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            WgpuTarget::Vulkan => "vulkan",
            WgpuTarget::Metal => "metal",
            WgpuTarget::WebGpu => "webgpu",
        }
    }
}

impl fmt::Display for WgpuTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Selects the optimal `wgpu` compute backend for the given target platform.
pub const fn select_wgpu_target(platform: TargetPlatform) -> WgpuTarget {
    match platform {
        TargetPlatform::Android => WgpuTarget::Vulkan,
        TargetPlatform::Ios => WgpuTarget::Metal,
        TargetPlatform::Web => WgpuTarget::WebGpu,
        TargetPlatform::Desktop => {
            if cfg!(target_os = "macos") {
                WgpuTarget::Metal
            } else {
                WgpuTarget::Vulkan
            }
        }
    }
}

/// On-device model storage and RAM budget tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MobileBudgetProfile {
    /// ~350 MB: `kokoro-82m` + `whisper-tiny` + quantized local GGUF director.
    #[default]
    MobileCompact,
    /// ~1.5 GB: `qwen3-tts-0.6b` + quantized `omnivoice` + `whisper-base`.
    MobileFull,
    /// Full desktop RTX workstation: `qwen3-tts-1.7b` + `omnivoice` + `qwen4` + `whisper-large-v3-turbo`.
    DesktopRtx,
}

impl MobileBudgetProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            MobileBudgetProfile::MobileCompact => "mobile_compact",
            MobileBudgetProfile::MobileFull => "mobile_full",
            MobileBudgetProfile::DesktopRtx => "desktop_rtx",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            MobileBudgetProfile::MobileCompact => "Mobile Compact (~350 MB)",
            MobileBudgetProfile::MobileFull => "Mobile Full (~1.5 GB)",
            MobileBudgetProfile::DesktopRtx => "Desktop RTX (Full Quality)",
        }
    }

    /// Approximate disk footprint in MiB.
    pub const fn approx_total_mb(self) -> u64 {
        match self {
            MobileBudgetProfile::MobileCompact => 350,
            MobileBudgetProfile::MobileFull => 1500,
            MobileBudgetProfile::DesktopRtx => 27_800,
        }
    }

    /// Recommended minimum device RAM in MiB to run this bundle comfortably on-device.
    pub const fn min_ram_mb(self) -> u64 {
        match self {
            MobileBudgetProfile::MobileCompact => 2_048,
            MobileBudgetProfile::MobileFull => 6_144,
            MobileBudgetProfile::DesktopRtx => 24_576,
        }
    }

    /// Model IDs included in this budget profile.
    pub const fn included_models(self) -> &'static [&'static str] {
        match self {
            MobileBudgetProfile::MobileCompact => &[
                "kokoro-82m",
                "openai/whisper-tiny",
                "local-director-q4-gguf",
            ],
            MobileBudgetProfile::MobileFull => &[
                "Qwen/Qwen3-TTS-12Hz-0.6B-Base",
                "k2-fsa/OmniVoice",
                "openai/whisper-base",
            ],
            MobileBudgetProfile::DesktopRtx => &[
                "Qwen/Qwen3-TTS-12Hz-1.7B-Base",
                "k2-fsa/OmniVoice",
                QWEN4_OLLAMA_TAG,
                "openai/whisper-large-v3-turbo",
            ],
        }
    }
}

impl fmt::Display for MobileBudgetProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// License attribution metadata bundled alongside mobile weights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleAttribution {
    pub model_id: String,
    pub license: String,
    #[serde(default)]
    pub non_commercial_only: bool,
    pub source_url: String,
    pub notice: String,
}

/// Single checksummed file entry inside a [`WeightBundleManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFileEntry {
    pub relative_path: String,
    pub model_id: String,
    pub license: String,
    #[serde(default)]
    pub non_commercial_only: bool,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Versioned, SHA-256 checksummed mobile/desktop AI weight bundle manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeightBundleManifest {
    pub schema_version: u32,
    pub bundle_id: String,
    pub budget_profile: MobileBudgetProfile,
    pub distribution_profile: DistributionProfile,
    pub target_platform: TargetPlatform,
    pub gpu_backend: WgpuTarget,
    pub approximate_total_mb: u64,
    pub license_notice: String,
    #[serde(default)]
    pub attributions: Vec<BundleAttribution>,
    #[serde(default)]
    pub files: Vec<BundleFileEntry>,
}

impl WeightBundleManifest {
    /// Builds a manifest with default attributions for the requested profile and validates licensing policy.
    pub fn for_profile(
        bundle_id: impl Into<String>,
        budget_profile: MobileBudgetProfile,
        distribution_profile: DistributionProfile,
        target_platform: TargetPlatform,
        files: Vec<BundleFileEntry>,
    ) -> Result<Self, MobileAiError> {
        let attributions = default_attributions_for_profile(budget_profile);
        let license_notice = match distribution_profile {
            DistributionProfile::NonCommercial => DEFAULT_NON_COMMERCIAL_LICENSE_NOTICE.to_string(),
            DistributionProfile::Commercial => {
                "Commercial-safe weight bundle containing only Apache-2.0 / MIT licensed assets."
                    .to_string()
            }
        };

        let manifest = Self {
            schema_version: 1,
            bundle_id: bundle_id.into(),
            budget_profile,
            distribution_profile,
            target_platform,
            gpu_backend: select_wgpu_target(target_platform),
            approximate_total_mb: budget_profile.approx_total_mb(),
            license_notice,
            attributions,
            files,
        };
        manifest.validate_policy()?;
        Ok(manifest)
    }

    /// Loads and parses a [`WeightBundleManifest`] JSON file from disk.
    pub fn from_json_file(path: &Path) -> Result<Self, MobileAiError> {
        let raw = std::fs::read_to_string(path).map_err(|e| MobileAiError::Io(e.to_string()))?;
        serde_json::from_str(&raw).map_err(|e| MobileAiError::Json(e.to_string()))
    }

    /// Fail-closed check ensuring no `non_commercial_only` files or attributions appear
    /// under [`DistributionProfile::Commercial`].
    pub fn validate_policy(&self) -> Result<(), MobileAiError> {
        if self.distribution_profile != DistributionProfile::Commercial {
            return Ok(());
        }
        for file in &self.files {
            if file.non_commercial_only || is_nc_license(&file.license) {
                return Err(MobileAiError::PolicyDenied {
                    model_id: file.model_id.clone(),
                    license: file.license.clone(),
                });
            }
        }
        for attr in &self.attributions {
            if attr.non_commercial_only || is_nc_license(&attr.license) {
                return Err(MobileAiError::PolicyDenied {
                    model_id: attr.model_id.clone(),
                    license: attr.license.clone(),
                });
            }
        }
        Ok(())
    }

    /// Produces a commercial-safe copy of this manifest with all `non_commercial_only`
    /// assets and attributions stripped out.
    pub fn commercial_filtered(&self) -> Self {
        let files: Vec<BundleFileEntry> = self
            .files
            .iter()
            .filter(|f| !f.non_commercial_only && !is_nc_license(&f.license))
            .cloned()
            .collect();
        let attributions: Vec<BundleAttribution> = self
            .attributions
            .iter()
            .filter(|a| !a.non_commercial_only && !is_nc_license(&a.license))
            .cloned()
            .collect();
        Self {
            schema_version: self.schema_version,
            bundle_id: format!("{}-commercial", self.bundle_id),
            budget_profile: self.budget_profile,
            distribution_profile: DistributionProfile::Commercial,
            target_platform: self.target_platform,
            gpu_backend: self.gpu_backend,
            approximate_total_mb: self.approximate_total_mb,
            license_notice:
                "Commercial-safe weight bundle containing only Apache-2.0 / MIT licensed assets."
                    .to_string(),
            attributions,
            files,
        }
    }
}

fn is_nc_license(license: &str) -> bool {
    let lower = license.to_ascii_lowercase();
    lower.contains("-nc") || lower.contains("non-commercial") || lower.contains("noncommercial")
}

/// Default license attribution entries for a given [`MobileBudgetProfile`].
pub fn default_attributions_for_profile(profile: MobileBudgetProfile) -> Vec<BundleAttribution> {
    match profile {
        MobileBudgetProfile::MobileCompact => vec![
            BundleAttribution {
                model_id: "kokoro-82m".to_string(),
                license: "Apache-2.0".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/hexgrad/Kokoro-82M".to_string(),
                notice: "Kokoro-82M compact on-device TTS weights.".to_string(),
            },
            BundleAttribution {
                model_id: "openai/whisper-tiny".to_string(),
                license: "MIT".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/openai/whisper-tiny".to_string(),
                notice: "Whisper Tiny on-device alignment and transcript verification.".to_string(),
            },
            BundleAttribution {
                model_id: "local-director-q4-gguf".to_string(),
                license: "Apache-2.0".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/Qwen".to_string(),
                notice: "Quantized local GGUF narration director for offline scene cueing."
                    .to_string(),
            },
        ],
        MobileBudgetProfile::MobileFull => vec![
            BundleAttribution {
                model_id: "Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string(),
                license: "Apache-2.0".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string(),
                notice: "Qwen3-TTS 0.6B compact neural speech synthesis.".to_string(),
            },
            BundleAttribution {
                model_id: "k2-fsa/OmniVoice".to_string(),
                license: "CC-BY-NC-4.0".to_string(),
                non_commercial_only: true,
                source_url: "https://huggingface.co/k2-fsa/OmniVoice".to_string(),
                notice: "Quantized OmniVoice (non-commercial use only).".to_string(),
            },
            BundleAttribution {
                model_id: "openai/whisper-base".to_string(),
                license: "MIT".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/openai/whisper-base".to_string(),
                notice: "Whisper Base on-device alignment and verification.".to_string(),
            },
        ],
        MobileBudgetProfile::DesktopRtx => vec![
            BundleAttribution {
                model_id: "Qwen/Qwen3-TTS-12Hz-1.7B-Base".to_string(),
                license: "Apache-2.0".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/Qwen/Qwen3-TTS-12Hz-1.7B-Base".to_string(),
                notice: "Qwen3-TTS 1.7B full quality synthesis.".to_string(),
            },
            BundleAttribution {
                model_id: "k2-fsa/OmniVoice".to_string(),
                license: "CC-BY-NC-4.0".to_string(),
                non_commercial_only: true,
                source_url: "https://huggingface.co/k2-fsa/OmniVoice".to_string(),
                notice: "OmniVoice expressive voice-cloning engine (non-commercial use only)."
                    .to_string(),
            },
            BundleAttribution {
                model_id: QWEN4_OLLAMA_TAG.to_string(),
                license: "Apache-2.0".to_string(),
                non_commercial_only: false,
                source_url: "https://ollama.com/MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K"
                    .to_string(),
                notice: "Qwen4 35B-A3B narrative direction model.".to_string(),
            },
            BundleAttribution {
                model_id: "openai/whisper-large-v3-turbo".to_string(),
                license: "MIT".to_string(),
                non_commercial_only: false,
                source_url: "https://huggingface.co/openai/whisper-large-v3-turbo".to_string(),
                notice: "Whisper Large v3 Turbo verification model.".to_string(),
            },
        ],
    }
}

/// Summary emitted after verifying a weight bundle directory against its manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleVerificationReport {
    pub bundle_id: String,
    pub verified_files: usize,
    pub total_bytes: u64,
    pub distribution_profile: DistributionProfile,
    pub gpu_backend: WgpuTarget,
}

/// Computes the lowercase hex SHA-256 digest of a file on disk.
pub fn compute_sha256_hex(path: &Path) -> Result<String, MobileAiError> {
    let mut file = File::open(path).map_err(|e| MobileAiError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| MobileAiError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in &digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn resolve_safe_bundle_path(dir: &Path, relative_path: &str) -> Result<PathBuf, MobileAiError> {
    let rel = Path::new(relative_path);
    if relative_path.is_empty() || rel.is_absolute() {
        return Err(MobileAiError::UnsafePath(relative_path.to_string()));
    }
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(MobileAiError::UnsafePath(relative_path.to_string()));
            }
        }
    }
    Ok(dir.join(clean))
}

/// Verifies policy compliance, file existence, byte sizes, and SHA-256 digests of every
/// asset declared in `manifest` inside `dir`.
pub fn verify_bundle_dir(
    dir: &Path,
    manifest: &WeightBundleManifest,
) -> Result<BundleVerificationReport, MobileAiError> {
    manifest.validate_policy()?;

    let mut total_bytes = 0u64;
    for entry in &manifest.files {
        let path = resolve_safe_bundle_path(dir, &entry.relative_path)?;
        if !path.is_file() {
            return Err(MobileAiError::MissingFile {
                relative_path: entry.relative_path.clone(),
                resolved_path: path,
            });
        }
        let meta = std::fs::metadata(&path).map_err(|e| MobileAiError::Io(e.to_string()))?;
        if meta.len() != entry.size_bytes {
            return Err(MobileAiError::SizeMismatch {
                relative_path: entry.relative_path.clone(),
                expected: entry.size_bytes,
                actual: meta.len(),
            });
        }
        let actual_sha = compute_sha256_hex(&path)?;
        if !actual_sha.eq_ignore_ascii_case(&entry.sha256) {
            return Err(MobileAiError::ChecksumMismatch {
                relative_path: entry.relative_path.clone(),
                expected: entry.sha256.clone(),
                actual: actual_sha,
            });
        }
        total_bytes = total_bytes.saturating_add(meta.len());
    }

    Ok(BundleVerificationReport {
        bundle_id: manifest.bundle_id.clone(),
        verified_files: manifest.files.len(),
        total_bytes,
        distribution_profile: manifest.distribution_profile,
        gpu_backend: manifest.gpu_backend,
    })
}

/// User preference controlling hybrid on-device vs remote server execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPreference {
    PreferLocal,
    PreferRemote,
    #[default]
    AutoHybrid,
}

/// Current network connectivity class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkState {
    Offline,
    Cellular,
    #[default]
    WifiOrEthernet,
}

/// Current device thermal headroom classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThermalState {
    #[default]
    Nominal,
    Warm,
    Critical,
}

/// Resource requirements for a single inference workload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWorkload {
    pub model_id: String,
    pub approx_ram_mb: u64,
    #[serde(default)]
    pub is_heavy_director: bool,
}

impl ModelWorkload {
    pub fn kokoro_82m() -> Self {
        Self {
            model_id: "kokoro-82m".to_string(),
            approx_ram_mb: 320,
            is_heavy_director: false,
        }
    }

    pub fn whisper_tiny() -> Self {
        Self {
            model_id: "openai/whisper-tiny".to_string(),
            approx_ram_mb: 200,
            is_heavy_director: false,
        }
    }

    pub fn qwen3_tts_0_6b() -> Self {
        Self {
            model_id: "Qwen/Qwen3-TTS-12Hz-0.6B-Base".to_string(),
            approx_ram_mb: 1_500,
            is_heavy_director: false,
        }
    }

    pub fn omnivoice_quantized() -> Self {
        Self {
            model_id: "k2-fsa/OmniVoice".to_string(),
            approx_ram_mb: 1_900,
            is_heavy_director: false,
        }
    }

    pub fn qwen3_8_27b() -> Self {
        Self {
            model_id: QWEN3_8_27B_OLLAMA_TAG.to_string(),
            approx_ram_mb: 18_000,
            is_heavy_director: true,
        }
    }

    pub fn qwen4_35b() -> Self {
        Self {
            model_id: QWEN4_OLLAMA_TAG.to_string(),
            approx_ram_mb: 22_000,
            is_heavy_director: true,
        }
    }
}

/// Live device telemetry consulted by [`HybridInferenceRouter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceContext {
    pub platform: TargetPlatform,
    pub network: NetworkState,
    pub available_ram_mb: u64,
    pub battery_percent: u8,
    pub is_charging: bool,
    pub thermal_state: ThermalState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_server_url: Option<String>,
    pub local_bundle_ready: bool,
}

/// Selected execution target returned by [`HybridInferenceRouter::decide`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ExecutionTarget {
    OnDevice {
        gpu_backend: GpuBackendChoice,
        wgpu_target: WgpuTarget,
    },
    RemoteServer {
        base_url: String,
    },
}

/// Routing outcome with human-readable explanation for UI display and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub target: ExecutionTarget,
    pub reason: String,
}

/// Decides cleanly between on-device `wgpu` inference and remote `calibre-server-rs` offload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HybridInferenceRouter {
    pub preference: RoutingPreference,
    pub min_battery_percent: u8,
    pub ram_headroom_mb: u64,
    pub allow_cellular_offload: bool,
}

impl Default for HybridInferenceRouter {
    fn default() -> Self {
        Self {
            preference: RoutingPreference::AutoHybrid,
            min_battery_percent: 20,
            ram_headroom_mb: 512,
            allow_cellular_offload: false,
        }
    }
}

impl HybridInferenceRouter {
    pub fn with_preference(mut self, preference: RoutingPreference) -> Self {
        self.preference = preference;
        self
    }

    pub fn decide(&self, ctx: &DeviceContext, workload: &ModelWorkload) -> RoutingDecision {
        let wgpu_target = select_wgpu_target(ctx.platform);
        let on_device = ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            wgpu_target,
        };
        let remote_url = ctx
            .remote_server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string());
        let network_allows_remote = match ctx.network {
            NetworkState::WifiOrEthernet => true,
            NetworkState::Cellular => self.allow_cellular_offload,
            NetworkState::Offline => false,
        };
        let fits_ram = workload.approx_ram_mb
            <= ctx.available_ram_mb.saturating_sub(self.ram_headroom_mb);
        let low_battery = !ctx.is_charging && ctx.battery_percent <= self.min_battery_percent;

        if self.preference == RoutingPreference::PreferLocal {
            let reason = if fits_ram {
                format!(
                    "user preference PreferLocal; running '{}' on-device via wgpu ({wgpu_target})",
                    workload.model_id
                )
            } else {
                format!(
                    "user preference PreferLocal; running '{}' on-device via wgpu ({wgpu_target}) despite tight RAM budget ({} MB < {} MB + {} MB headroom)",
                    workload.model_id,
                    ctx.available_ram_mb,
                    workload.approx_ram_mb,
                    self.ram_headroom_mb
                )
            };
            return RoutingDecision {
                target: on_device,
                reason,
            };
        }

        if ctx.network == NetworkState::Offline {
            return RoutingDecision {
                target: on_device,
                reason: format!(
                    "device is offline; routing '{}' to on-device wgpu ({wgpu_target})",
                    workload.model_id
                ),
            };
        }

        if self.preference == RoutingPreference::PreferRemote
            && let Some(ref base_url) = remote_url
            && network_allows_remote
        {
            return RoutingDecision {
                target: ExecutionTarget::RemoteServer {
                    base_url: base_url.clone(),
                },
                reason: format!(
                    "user preference PreferRemote; offloading '{}' to {base_url}",
                    workload.model_id
                ),
            };
        }

        if let Some(ref base_url) = remote_url
            && network_allows_remote
        {
            if workload.is_heavy_director || !fits_ram {
                return RoutingDecision {
                    target: ExecutionTarget::RemoteServer {
                        base_url: base_url.clone(),
                    },
                    reason: format!(
                        "model '{}' ({} MB) exceeds on-device budget ({} MB free); offloading to {base_url}",
                        workload.model_id, workload.approx_ram_mb, ctx.available_ram_mb
                    ),
                };
            }
            if low_battery {
                return RoutingDecision {
                    target: ExecutionTarget::RemoteServer {
                        base_url: base_url.clone(),
                    },
                    reason: format!(
                        "battery is {}% (threshold {}%, not charging); offloading '{}' to {base_url}",
                        ctx.battery_percent, self.min_battery_percent, workload.model_id
                    ),
                };
            }
            if ctx.thermal_state == ThermalState::Critical {
                return RoutingDecision {
                    target: ExecutionTarget::RemoteServer {
                        base_url: base_url.clone(),
                    },
                    reason: format!(
                        "device thermal state is critical; offloading '{}' to {base_url}",
                        workload.model_id
                    ),
                };
            }
            if !ctx.local_bundle_ready {
                return RoutingDecision {
                    target: ExecutionTarget::RemoteServer {
                        base_url: base_url.clone(),
                    },
                    reason: format!(
                        "local weight bundle is not ready; offloading '{}' to {base_url}",
                        workload.model_id
                    ),
                };
            }
        }

        RoutingDecision {
            target: on_device,
            reason: format!(
                "running '{}' on-device via wgpu ({wgpu_target})",
                workload.model_id
            ),
        }
    }
}
