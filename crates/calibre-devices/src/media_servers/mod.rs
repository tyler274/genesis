//! Pure-Rust home media server connectors, bidirectional reading-progress sync,
//! and Kodi/Jellyfin/Emby/Audiobookshelf NFO & metadata export.

pub mod audiobookshelf;
pub mod jellyfin_emby;
pub mod kavita_komga;
pub mod nfo;
pub mod plex;
pub mod sync;

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use audiobookshelf::AudiobookshelfConnector;
pub use jellyfin_emby::{EmbyConnector, JellyfinConnector, TICKS_PER_MS, ms_to_ticks, ticks_to_ms};
pub use kavita_komga::{KavitaConnector, KomgaConnector};
pub use nfo::{NfoExportReport, export_for_media_server};
pub use plex::PlexConnector;
pub use sync::{MediaSyncEngine, match_book};

/// Default per-request HTTP timeout for media server calls.
pub(crate) const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

fn default_true() -> bool {
    true
}

/// Supported home media server backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaServerKind {
    Plex,
    Jellyfin,
    Emby,
    Audiobookshelf,
    Kavita,
    Komga,
}

impl MediaServerKind {
    /// All supported media server kinds in canonical display order.
    pub const ALL: [Self; 6] = [
        Self::Plex,
        Self::Jellyfin,
        Self::Emby,
        Self::Audiobookshelf,
        Self::Kavita,
        Self::Komga,
    ];

    /// Canonical snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plex => "plex",
            Self::Jellyfin => "jellyfin",
            Self::Emby => "emby",
            Self::Audiobookshelf => "audiobookshelf",
            Self::Kavita => "kavita",
            Self::Komga => "komga",
        }
    }

    /// Human-readable display name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Plex => "Plex",
            Self::Jellyfin => "Jellyfin",
            Self::Emby => "Emby",
            Self::Audiobookshelf => "Audiobookshelf",
            Self::Kavita => "Kavita",
            Self::Komga => "Komga",
        }
    }

    /// Default TCP port for the server software.
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Plex => 32400,
            Self::Jellyfin => 8096,
            Self::Emby => 8096,
            Self::Audiobookshelf => 13378,
            Self::Kavita => 5000,
            Self::Komga => 25600,
        }
    }
}

impl fmt::Display for MediaServerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MediaServerKind {
    type Err = MediaServerError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "plex" => Ok(Self::Plex),
            "jellyfin" => Ok(Self::Jellyfin),
            "emby" => Ok(Self::Emby),
            "audiobookshelf" | "abs" => Ok(Self::Audiobookshelf),
            "kavita" => Ok(Self::Kavita),
            "komga" => Ok(Self::Komga),
            other => Err(MediaServerError::Config(format!(
                "unknown media server kind `{other}`"
            ))),
        }
    }
}

/// Direction policy for bidirectional reading/playback progress synchronization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    #[default]
    TwoWay,
    PullOnly,
    PushOnly,
}

/// Kind of remote media item exposed by a home media server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteMediaKind {
    Audiobook,
    Ebook,
    Comic,
}

/// Connection configuration for a home media server instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaServerConfig {
    pub id: String,
    pub name: String,
    pub kind: MediaServerKind,
    pub base_url: String,
    pub api_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default)]
    pub sync_direction: SyncDirection,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Errors produced by media server connectors, sync, and NFO export.
#[derive(Debug, Error)]
pub enum MediaServerError {
    #[error("media server configuration error: {0}")]
    Config(String),

    #[error("media server HTTP {status}: {message}")]
    Http { status: u16, message: String },

    #[error("HTTP request error: {0}")]
    Request(#[from] reqwest::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("database error: {0}")]
    Database(#[from] calibre_db::Error),

    #[error("sea-orm error: {0}")]
    SeaOrm(#[from] sea_orm::DbErr),

    #[error("reader store error: {0}")]
    Reader(#[from] calibre_reader::ReaderError),

    #[error("device error: {0}")]
    Device(#[from] crate::error::DeviceError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Outcome of probing a home media server connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProbeResult {
    pub ok: bool,
    pub server_name: String,
    pub version: String,
    pub library_count: usize,
    pub message: String,
}

/// Remote library/section descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteLibrary {
    pub id: String,
    pub name: String,
    pub kind: RemoteMediaKind,
}

/// Normalized remote media item and its current playback/reading progress.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteMediaItem {
    pub remote_id: String,
    pub library_id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub series: Option<String>,
    pub isbn: Option<String>,
    pub kind: RemoteMediaKind,
    pub duration_ms: Option<u64>,
    pub position_ms: u64,
    pub page_num: Option<u32>,
    pub total_pages: Option<u32>,
    pub progress_pct: f32,
    pub is_finished: bool,
    pub updated_at_ms: i64,
    pub cover_url: Option<String>,
    pub stream_url: Option<String>,
}

/// Request payload to push local reading/playback progress to a remote server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressPushRequest {
    pub remote_id: String,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub page_num: Option<u32>,
    pub total_pages: Option<u32>,
    pub is_finished: bool,
}

/// Summary report returned by [`MediaSyncEngine`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSyncReport {
    pub matched: usize,
    pub pulled: usize,
    pub pushed: usize,
    pub unchanged: usize,
    pub unmatched: usize,
    pub whispersync_bridged: usize,
    pub errors: Vec<String>,
}

/// Unified async interface implemented by all 6 home media server connectors.
#[async_trait]
pub trait MediaServerConnector: Send + Sync {
    /// Server kind handled by this connector.
    fn kind(&self) -> MediaServerKind;

    /// Check connectivity, auth, server version, and library count.
    async fn probe(&self) -> Result<ServerProbeResult, MediaServerError>;

    /// List accessible libraries/sections on the remote server.
    async fn list_libraries(&self) -> Result<Vec<RemoteLibrary>, MediaServerError>;

    /// List media items and their progress inside `library_id`.
    async fn list_items(&self, library_id: &str) -> Result<Vec<RemoteMediaItem>, MediaServerError>;

    /// Push updated reading/playback progress for an item to the remote server.
    async fn push_progress(&self, req: &ProgressPushRequest) -> Result<(), MediaServerError>;
}

/// Instantiate the concrete [`MediaServerConnector`] matching `config.kind`.
pub fn build_connector(config: &MediaServerConfig) -> Box<dyn MediaServerConnector> {
    match config.kind {
        MediaServerKind::Plex => Box::new(PlexConnector::new(config)),
        MediaServerKind::Jellyfin => Box::new(JellyfinConnector::new(config)),
        MediaServerKind::Emby => Box::new(EmbyConnector::new(config)),
        MediaServerKind::Audiobookshelf => Box::new(AudiobookshelfConnector::new(config)),
        MediaServerKind::Kavita => Box::new(KavitaConnector::new(config)),
        MediaServerKind::Komga => Box::new(KomgaConnector::new(config)),
    }
}

pub(crate) fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

pub(crate) fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(DEFAULT_HTTP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(crate) async fn ensure_success(
    resp: reqwest::Response,
) -> Result<reqwest::Response, MediaServerError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let snippet = body.chars().take(240).collect::<String>();
    Err(MediaServerError::Http {
        status: status.as_u16(),
        message: snippet,
    })
}

pub(crate) fn compute_progress_pct(
    position_ms: u64,
    duration_ms: Option<u64>,
    page_num: Option<u32>,
    total_pages: Option<u32>,
    is_finished: bool,
) -> f32 {
    if is_finished {
        return 100.0;
    }
    if let Some(dur) = duration_ms
        && dur > 0
    {
        return ((position_ms as f64 / dur as f64) * 100.0).clamp(0.0, 100.0) as f32;
    }
    if let (Some(page), Some(total)) = (page_num, total_pages)
        && total > 0
    {
        return ((page as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32;
    }
    0.0
}

pub(crate) fn parse_timestamp_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(ndt.and_utc().timestamp_millis());
        }
    }
    None
}

pub(crate) fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper((b >> 4) & 0x0f));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}

pub(crate) fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}
