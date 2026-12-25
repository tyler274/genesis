#![deny(warnings)]
//! Steamworks integration layer, licensing policy toggle, Steam Cloud monotonic
//! sync, Rich Presence formatting, and Steam Deck gamepad adapter.
//!
//! Designed to run cleanly offline and outside Steam: when `SteamAppId` is unset,
//! [`SteamEnvironment::detect`] gracefully returns a non-Steam environment.
//!
//! The Steam release of `calibre-rs` is 100% free (non-commercial), so Steam builds
//! default to [`calibre_studio::DistributionProfile::NonCommercial`] (permitting
//! `k2-fsa/OmniVoice` `CC-BY-NC-4.0` with full attribution). Setting
//! `CALIBRE_RS_DISTRIBUTION_PROFILE=commercial` (or `CALIBRE_RS_COMMERCIAL_SAFE=1`
//! / [`SteamEnvironment::with_commercial_safe`]) activates fail-closed
//! [`calibre_studio::DistributionProfile::Commercial`] enforcement.

pub mod cloud;
pub mod env;
pub mod gamepad;
pub mod presence;

pub use cloud::{
    ANCHORS_FILENAME, AnchorSyncReport, CLOUD_STUDIO_SCHEMA_VERSION, CloudStudioEnvelope,
    SNAPSHOTS_DIR, SnapshotSyncResult, SteamCloudSync, sanitize_job_id,
};
pub use env::{STEAM_DECK_HEIGHT, STEAM_DECK_WIDTH, SteamEnvironment, SteamError};
pub use gamepad::{GamepadButton, GamepadInput, NavAction, SteamDeckUiAdapter, UiView};
pub use presence::{RichPresence, RichPresenceActivity};
