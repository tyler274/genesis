//! Steam environment detection and licensing policy gate.
//!
//! Steam releases of `Genesis` are 100% free (non-commercial) and therefore
//! default to [`DistributionProfile::NonCommercial`] (permitting `k2-fsa/OmniVoice`
//! `CC-BY-NC-4.0` with attribution). Opt-in commercial mode
//! (`GENESIS_DISTRIBUTION_PROFILE=commercial` or `GENESIS_COMMERCIAL_SAFE=1`, with legacy `CALIBRE_RS_*` fallbacks)
//! switches to fail-closed [`DistributionProfile::Commercial`].

use std::path::PathBuf;

use genesis_studio::{AiRuntimeConfig, DistributionProfile};
use thiserror::Error;

/// Native Steam Deck display width in pixels.
pub const STEAM_DECK_WIDTH: u32 = 1280;
/// Native Steam Deck display height in pixels.
pub const STEAM_DECK_HEIGHT: u32 = 800;

/// Errors returned by `genesis-steam` operations.
#[derive(Debug, Error)]
pub enum SteamError {
    #[error("commercial policy violation: {0}")]
    PolicyViolation(String),

    #[error("Steam Cloud directory is unavailable in the current environment")]
    CloudUnavailable,

    #[error("invalid Steam Cloud identifier `{0}`")]
    InvalidIdentifier(String),

    #[error("reader error: {0}")]
    Reader(#[from] genesis_reader::ReaderError),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Detected Steam runtime environment and licensing policy anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamEnvironment {
    /// True when launched under Steam (`SteamAppId` present and non-empty, or `GENESIS_STEAM_BUILD=1`).
    pub is_steam_build: bool,
    /// True when running on Steam Deck Game Mode (`SteamDeck=1`).
    pub is_steam_deck: bool,
    /// True when opt-in fail-closed commercial mode is enabled
    /// (`GENESIS_DISTRIBUTION_PROFILE=commercial` or `GENESIS_COMMERCIAL_SAFE=1`; legacy `CALIBRE_RS_*` accepted).
    /// Defaults to `false` because the Steam release is 100% free (non-commercial).
    pub commercial_safe: bool,
    /// Parsed `SteamAppId` if provided and numeric.
    pub steam_app_id: Option<u32>,
    /// Proton/Steam compatibility prefix from `STEAM_COMPAT_DATA_PATH`.
    pub compat_data_path: Option<PathBuf>,
    /// Explicit override for the Steam Auto-Cloud directory.
    cloud_root_override: Option<PathBuf>,
    /// Resolved platform default data root for Steam Auto-Cloud.
    platform_cloud_root: Option<PathBuf>,
}

impl SteamEnvironment {
    /// Detects the active Steam environment from process environment variables.
    pub fn detect() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Detects a Steam environment using a custom lookup function (ideal for offline tests).
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let raw_app_id = lookup("SteamAppId")
            .or_else(|| lookup("STEAM_APP_ID"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let steam_app_id = raw_app_id.as_deref().and_then(|s| s.parse::<u32>().ok());
        let forced_steam = lookup("GENESIS_STEAM_BUILD")
            .or_else(|| lookup("CALIBRE_RS_STEAM_BUILD"))
            .map(|s| is_truthy(&s))
            .unwrap_or(false);

        let profile_commercial = lookup("GENESIS_DISTRIBUTION_PROFILE")
            .or_else(|| lookup("CALIBRE_RS_DISTRIBUTION_PROFILE"))
            .map(|s| s.trim().eq_ignore_ascii_case("commercial"))
            .unwrap_or(false);
        let flag_commercial = lookup("GENESIS_COMMERCIAL_SAFE")
            .or_else(|| lookup("CALIBRE_RS_COMMERCIAL_SAFE"))
            .map(|s| is_truthy(&s))
            .unwrap_or(false);
        let commercial_safe = profile_commercial || flag_commercial;

        let compat_data_path = lookup("STEAM_COMPAT_DATA_PATH")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let is_steam_deck = lookup("SteamDeck")
            .map(|s| s.trim() == "1")
            .unwrap_or(false);

        let is_steam_build = raw_app_id.is_some() || forced_steam || is_steam_deck;

        let cloud_root_override = lookup("GENESIS_STEAM_CLOUD_DIR")
            .or_else(|| lookup("CALIBRE_RS_STEAM_CLOUD_DIR"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let platform_cloud_root = resolve_platform_cloud_root(&lookup);

        Self {
            is_steam_build,
            is_steam_deck,
            commercial_safe,
            steam_app_id,
            compat_data_path,
            cloud_root_override,
            platform_cloud_root,
        }
    }

    /// Constructs a canonical non-Steam environment.
    pub fn non_steam() -> Self {
        Self {
            is_steam_build: false,
            is_steam_deck: false,
            commercial_safe: false,
            steam_app_id: None,
            compat_data_path: None,
            cloud_root_override: None,
            platform_cloud_root: None,
        }
    }

    /// Constructs a default free (non-commercial) Steam build environment.
    pub fn steam_build(app_id: u32, is_steam_deck: bool) -> Self {
        Self {
            is_steam_build: true,
            is_steam_deck,
            commercial_safe: false,
            steam_app_id: Some(app_id),
            compat_data_path: None,
            cloud_root_override: None,
            platform_cloud_root: None,
        }
    }

    /// Constructs an opt-in commercial-safe Steam build environment (fail-closed against `CC-BY-NC`).
    pub fn steam_commercial(app_id: u32, is_steam_deck: bool) -> Self {
        Self::steam_build(app_id, is_steam_deck).with_commercial_safe(true)
    }

    /// Enables or disables the opt-in fail-closed commercial licensing gate.
    pub fn with_commercial_safe(mut self, commercial_safe: bool) -> Self {
        self.commercial_safe = commercial_safe;
        self
    }

    /// Overrides the Steam Auto-Cloud directory path (useful in tests and portable launchers).
    pub fn with_cloud_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.cloud_root_override = Some(path.into());
        self
    }

    /// Returns the default [`DistributionProfile`] for this runtime.
    ///
    /// Free Steam releases default to [`DistributionProfile::NonCommercial`].
    /// Opt-in `--commercial-safe` / `GENESIS_DISTRIBUTION_PROFILE=commercial`
    /// returns [`DistributionProfile::Commercial`].
    pub fn default_distribution_profile(&self) -> DistributionProfile {
        if self.commercial_safe {
            DistributionProfile::Commercial
        } else {
            DistributionProfile::NonCommercial
        }
    }

    /// Builds a default [`AiRuntimeConfig`] honoring the active distribution profile.
    pub fn default_ai_config(&self) -> AiRuntimeConfig {
        AiRuntimeConfig {
            distribution_profile: self.default_distribution_profile(),
            ..AiRuntimeConfig::default()
        }
    }

    /// Enforces [`DistributionProfile::Commercial`] on `config` when `commercial_safe` is enabled
    /// and validates policy invariants (rejecting `CC-BY-NC` engines fail-closed).
    ///
    /// In default free (`NonCommercial`) mode, `OmniVoice` (`CC-BY-NC-4.0`) is permitted with attribution.
    pub fn enforce_ai_config(&self, config: &mut AiRuntimeConfig) -> Result<(), SteamError> {
        if self.commercial_safe {
            config.distribution_profile = DistributionProfile::Commercial;
        }
        config.validate().map_err(SteamError::PolicyViolation)
    }

    /// Strictly validates `config` without mutating it.
    ///
    /// When `commercial_safe` is enabled, both non-commercial distribution profiles and
    /// non-commercial-only TTS engines (such as `OmniVoice`) are rejected fail-closed.
    pub fn validate_ai_config(&self, config: &AiRuntimeConfig) -> Result<(), SteamError> {
        if self.commercial_safe && config.distribution_profile != DistributionProfile::Commercial {
            return Err(SteamError::PolicyViolation(
                "commercial-safe mode requires DistributionProfile::Commercial".to_string(),
            ));
        }
        if self.commercial_safe && config.tts_engine.non_commercial_only() {
            return Err(SteamError::PolicyViolation(format!(
                "TTS engine '{}' ({}) is non-commercial only and blocked in commercial-safe mode",
                config.tts_engine.display_name(),
                config.tts_engine.model_id()
            )));
        }
        config.validate().map_err(SteamError::PolicyViolation)
    }

    /// Checks whether a model asset may be downloaded or enabled under this environment.
    ///
    /// Free Steam builds (`NonCommercial`) allow `CC-BY-NC-4.0` models such as `k2-fsa/OmniVoice`
    /// with attribution. Opt-in `commercial_safe` builds block them fail-closed.
    pub fn validate_model_download(
        &self,
        model_id: &str,
        license: &str,
        non_commercial_only: bool,
    ) -> Result<(), SteamError> {
        if !self.commercial_safe {
            return Ok(());
        }
        let id_lower = model_id.to_ascii_lowercase();
        let license_lower = license.to_ascii_lowercase();
        if non_commercial_only
            || license_lower.contains("cc-by-nc")
            || id_lower.contains("omnivoice")
            || id_lower.contains("k2-fsa/omnivoice")
        {
            return Err(SteamError::PolicyViolation(format!(
                "model '{model_id}' ({license}) is blocked under commercial-safe policy"
            )));
        }
        Ok(())
    }

    /// Resolves the Steam Auto-Cloud directory matching `packaging/steam/store-metadata.json`.
    pub fn steam_cloud_root(&self) -> Option<PathBuf> {
        self.cloud_root_override
            .clone()
            .or_else(|| self.platform_cloud_root.clone())
    }
}

fn is_truthy(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

fn resolve_platform_cloud_root<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    #[cfg(target_os = "windows")]
    {
        return lookup("APPDATA")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|base| PathBuf::from(base).join("genesis").join("steam-cloud"));
    }

    #[cfg(target_os = "macos")]
    {
        return lookup("HOME")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("genesis")
                    .join("steam-cloud")
            });
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = lookup("XDG_DATA_HOME")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return Some(PathBuf::from(xdg).join("genesis").join("steam-cloud"));
        }
        lookup("HOME")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("genesis")
                    .join("steam-cloud")
            })
    }
}
