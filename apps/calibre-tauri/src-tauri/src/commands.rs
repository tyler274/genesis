//! Unified Tauri v2 IPC command layer supporting both:
//! - **Local Desktop Mode**: direct in-process `calibre_db::Library` (SeaORM 2.0),
//!   `calibre_formats::parse_file`, `calibre_reader::AnchorStore`, and `calibre_studio::StudioRunner`.
//! - **Remote Authenticated Mode**: `calibre-server-rs` HTTP API with saved Bearer JWT token.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use calibre_db::{
    BookRecord, BulkMetadataPatch, Library, LibraryHealthReport, MetadataUpdate,
    TagBrowserCategory, TrashedBook, build_tag_browser_tree, bulk_edit_metadata, check_library,
    export_catalog_bibtex, export_catalog_csv, export_catalog_epub, export_catalog_xml,
    list_trash as db_list_trash, move_book_to_trash as db_move_book_to_trash,
    restore_book_from_trash as db_restore_book_from_trash,
};
use calibre_devices::{
    DiscoveredCalibreLibrary, FullBackupOptions, FullBackupReport, FullRestoreReport,
    MediaServerConfig, MediaServerKind, MediaSyncEngine, MediaSyncReport, SyncDirection,
    build_connector, create_full_db_backup as device_create_full_db_backup,
    discover_python_calibre_libraries as device_discover_python_calibre_libraries,
    restore_full_db_backup as device_restore_full_db_backup,
};
use calibre_formats::{
    BlockKind, Chapter, ConvertOptions, Document, EpubMetadataUpdate, PolishOptions, PolishReport,
    apply_convert_options, markup::escape_xml, parse_file, polish_epub_bytes,
    polish_epub_with_options, write_epub_bytes, write_text,
};
use calibre_i18n::{
    DEFAULT_GEMINI_MODEL, GeminiTranslator, LanguageSpec, TranslationBackend, TranslationRequest,
    TranslationResponse, WORLD_LANGUAGES, builtin_locale_bundle,
};
use calibre_reader::{AnchorStore, BookKey, Edition, ReadingMark};
use calibre_studio::voice_cloning::{
    ClonedVoiceSummary, CreateClonedVoiceRequest, DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE,
    DecodedVoiceSample, VoiceSampleInput, combine_voice_samples, decode_voice_sample_input,
    decode_wav_mono, encode_wav_pcm16_mono, synthesize_cloned_voice_wav,
};
use calibre_studio::{
    AiCoverStudio, AiRuntimeConfig, BookMetadataSnapshot, BookResearchBackend, BookResearchResult,
    ChunkStatus, ChunkSummary, CoverArtBrief, CoverGenBackendChoice, CoverGenConfig,
    CoverGenRequest, CoverGenerator, CoverStylePreset, CueNode, CueSpec, DEFAULT_AHA_PROFILE_ID,
    DEFAULT_DESIGN_VOICE_ID, DirectionConfig, GeneratedCoverCandidate, MAX_EXCERPT_CHARS,
    MetadataGapReport, ModelManager, ModelStatusDto, Mood, MusicalScore, OllamaBookResearcher,
    OllamaClient, OpenLibraryLookup, Pace, QWEN4_UNCENSORED_OLLAMA_TAG, ResearchApplySelection,
    RevisionRequest, StudioError, StudioPhase, StudioRunner, StudioSnapshot, SyncPositionDto,
    TakeVersion, TtsEngine, TtsEngineChoice, VoiceProfileDto, VramResidencyPolicy,
    detect_metadata_gaps, parse_libretto, resolve_voice_or_default_design,
};
use chrono::Utc;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::RwLock;
use uuid::Uuid;
use voicebox_core::ProfileStore;

use crate::desktop::{
    DesktopBootstrap, DesktopMode, DesktopState, DesktopWindowState, EmbeddedServerHandle,
    ImportBookPathsResult, RevealFolderResult, default_desktop_state_path,
    format_reader_window_title, import_paths_into_library, open_or_create_library,
    open_path_in_file_manager, reader_window_label, reader_window_url_path,
    resolve_book_folder_path, resolve_startup_library_from_env,
};
#[cfg(feature = "tauri-runtime")]
use crate::desktop::{
    BACKUP_CREATED_EVENT, DEFAULT_BACKUP_FILENAME, FILES_DROPPED_EVENT, LIBRARY_SWITCHED_EVENT,
    PICKER_BOOK_EXTENSIONS,
};
use crate::mobile_ai::{
    BundleVerificationReport, DeviceContext, ExecutionTarget, HybridInferenceRouter, MobileAiError,
    MobileBudgetProfile, ModelWorkload, NetworkState, RoutingPreference, TargetPlatform,
    ThermalState, WeightBundleManifest, verify_bundle_dir,
};

const AI_CONFIG_FILE: &str = "ai_config.json";
const A11Y_PREFS_FILE: &str = "a11y_preferences.json";
const ANCHORS_FILE: &str = "readalong_anchors.json";
const COVER_CANDIDATES_DIR: &str = "cover_candidates";
const COVER_ALT_TEXT_FILE: &str = "cover_alt_text.txt";

/// Universal accessibility preferences persisted locally for desktop, mobile, and web parity.
/// Mirrors `calibre_web::components::a11y::A11yPreferences` field-for-field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct A11yPreferences {
    pub simple_mode: bool,
    pub high_contrast: bool,
    pub reduced_motion: bool,
    pub large_targets: bool,
    pub dyslexia_font: bool,
    pub ui_scale_pct: u16,
    pub blind_first_voice: bool,
    pub speech_rate: f32,
}

impl Default for A11yPreferences {
    fn default() -> Self {
        Self {
            simple_mode: false,
            high_contrast: false,
            reduced_motion: false,
            large_targets: false,
            dyslexia_font: false,
            ui_scale_pct: 100,
            blind_first_voice: false,
            speech_rate: 1.0,
        }
    }
}

impl A11yPreferences {
    pub fn clamp(mut self) -> Self {
        self.ui_scale_pct = [100u16, 115, 130, 150]
            .into_iter()
            .min_by_key(|step| (*step as i32 - self.ui_scale_pct as i32).unsigned_abs())
            .unwrap_or(100);
        self.speech_rate = if self.speech_rate.is_finite() {
            (self.speech_rate.clamp(0.7, 2.5) * 100.0).round() / 100.0
        } else {
            1.0
        };
        self
    }
}

fn default_true_flag() -> bool {
    true
}

/// Spoiler-safe glossary / character / pronunciation entry exposed for accessible study views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossaryEntry {
    pub term: String,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pronunciation: Option<String>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_index: Option<usize>,
    #[serde(default = "default_true_flag")]
    pub spoiler_safe: bool,
}

/// Response returned by `research_book_metadata`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookResearchResponse {
    pub book_id: i64,
    pub snapshot: BookMetadataSnapshot,
    pub gaps: MetadataGapReport,
    pub research: BookResearchResult,
}

/// Serializable error returned across the Tauri IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct IpcError {
    pub code: String,
    pub message: String,
}

impl IpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn not_connected() -> Self {
        Self::new(
            "not_connected",
            "no local library or remote server is currently connected",
        )
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new("not_found", msg)
    }

    pub fn invalid_input(msg: impl Into<String>) -> Self {
        Self::new("invalid_input", msg)
    }

    pub fn remote(msg: impl Into<String>) -> Self {
        Self::new("remote_error", msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new("internal_error", msg)
    }
}

impl From<MobileAiError> for IpcError {
    fn from(err: MobileAiError) -> Self {
        let code = match err {
            MobileAiError::PolicyDenied { .. } => "policy_denied",
            MobileAiError::MissingFile { .. } => "missing_file",
            MobileAiError::SizeMismatch { .. } => "size_mismatch",
            MobileAiError::ChecksumMismatch { .. } => "checksum_mismatch",
            MobileAiError::UnsafePath(_) => "unsafe_path",
            MobileAiError::Io(_) => "io_error",
            MobileAiError::Json(_) => "json_error",
        };
        Self::new(code, err.to_string())
    }
}

/// Active connection session metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ConnectionInfo {
    Local {
        library_path: String,
        book_count: usize,
    },
    Remote {
        base_url: String,
        has_token: bool,
        username: Option<String>,
    },
}

/// Chapter payload returned by `get_chapters`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterDto {
    pub index: usize,
    pub title: String,
    pub block_count: usize,
    pub char_count: usize,
    pub preview: String,
}

impl ChapterDto {
    fn from_chapter(index: usize, chapter: &Chapter) -> Self {
        let text = calibre_formats::chapter_text(&chapter.blocks);
        let preview: String = text.chars().take(160).collect();
        Self {
            index,
            title: chapter.title.clone(),
            block_count: calibre_formats::coalesce_reader_blocks(&chapter.blocks).len(),
            char_count: text.chars().count(),
            preview,
        }
    }
}

/// Structured chapter block returned by `get_chapter_content`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterBlockDto {
    pub index: usize,
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub href: Option<String>,
    pub mathml: Option<String>,
    pub tex: Option<String>,
}

/// Full parsed chapter payload returned by `get_chapter_content`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterContentDto {
    pub book_id: i64,
    pub index: usize,
    pub title: String,
    pub total_chapters: usize,
    pub word_count: usize,
    pub char_count: usize,
    pub blocks: Vec<ChapterBlockDto>,
}

/// Input payload for starting an audiobook studio job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAudiobookJobRequest {
    pub book_id: i64,
    #[serde(default)]
    pub config: Option<DirectionConfig>,
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub run_immediately: bool,
}

/// Response emitted by `start_audiobook_job`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAudiobookJobResponse {
    pub job_id: String,
    pub book_id: i64,
    pub mode: String,
    pub chunk_count: usize,
}

/// Response emitted by `sync_reading_position`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPositionResult {
    pub position: SyncPositionDto,
    pub applied: bool,
    pub mode: String,
}

/// Request payload for `get_mobile_bundle_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileBundleStatusRequest {
    pub bundle_dir: String,
    pub manifest_path: String,
    #[serde(default)]
    pub device: Option<DeviceContext>,
}

/// Response emitted by `get_mobile_bundle_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileBundleStatusResponse {
    pub budget_profile: MobileBudgetProfile,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<BundleVerificationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub license_notice: String,
}

/// Response emitted by `submit_chunk_revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionResult {
    pub job_id: String,
    pub queued: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_chunk: Option<ChunkSummary>,
}

enum BackendConnection {
    Disconnected,
    Local {
        library: Arc<Library>,
        state_dir: PathBuf,
    },
    Remote {
        base_url: String,
        bearer_token: Option<String>,
    },
}

struct AppStateInner {
    connection: BackendConnection,
    ai_config: AiRuntimeConfig,
    a11y_preferences: A11yPreferences,
    model_manager: Arc<ModelManager>,
    http: Client,
    jobs: HashMap<String, Arc<StudioRunner>>,
    job_book_ids: HashMap<String, i64>,
    default_tts_engine: Option<Arc<dyn TtsEngine>>,
    research_backend: Option<Arc<dyn BookResearchBackend>>,
    cover_generator: Option<Arc<dyn CoverGenerator>>,
    translator: Option<Arc<dyn TranslationBackend>>,
    ui_language: String,
    media_servers: Vec<MediaServerConfig>,
    user_voices: Vec<(ClonedVoiceSummary, Vec<String>)>,
    desktop_state: DesktopState,
    desktop_state_path: PathBuf,
    embedded_server: Option<Arc<EmbeddedServerHandle>>,
    pending_open_book_id: Option<i64>,
}

/// Shared Tauri application controller managing local SeaORM libraries,
/// remote authenticated `calibre-server-rs` sessions, AI runtime config, and studio jobs.
#[derive(Clone)]
pub struct AppController {
    inner: Arc<RwLock<AppStateInner>>,
}

impl Default for AppController {
    fn default() -> Self {
        Self::new()
    }
}

impl AppController {
    pub fn new() -> Self {
        let http = Client::builder().build().expect("reqwest client builder");
        let ai_config = AiRuntimeConfig::default();
        let model_manager = Arc::new(
            ModelManager::from_config(&ai_config).expect("default ModelManager initialization"),
        );
        let desktop_state_path = default_desktop_state_path();
        let desktop_state = DesktopState::load_from(&desktop_state_path);
        Self {
            inner: Arc::new(RwLock::new(AppStateInner {
                connection: BackendConnection::Disconnected,
                ai_config,
                a11y_preferences: A11yPreferences::default(),
                model_manager,
                http,
                jobs: HashMap::new(),
                job_book_ids: HashMap::new(),
                default_tts_engine: None,
                research_backend: None,
                cover_generator: None,
                translator: None,
                ui_language: "en".to_string(),
                media_servers: Vec::new(),
                user_voices: Vec::new(),
                desktop_state,
                desktop_state_path,
                embedded_server: None,
                pending_open_book_id: None,
            })),
        }
    }

    /// Overrides the persisted `desktop_state.json` path (primarily for isolated tests).
    pub async fn set_desktop_state_path(&self, path: PathBuf) {
        let loaded = DesktopState::load_from(&path);
        let mut guard = self.inner.write().await;
        guard.desktop_state_path = path;
        guard.desktop_state = loaded;
    }

    /// Resolves and opens/creates the startup library, persists desktop state, and starts
    /// the embedded loopback `calibre-server` listener on `127.0.0.1:0`.
    pub async fn bootstrap_desktop_runtime(&self) -> Result<DesktopBootstrap, IpcError> {
        let (state_snapshot, state_path) = {
            let guard = self.inner.read().await;
            (guard.desktop_state.clone(), guard.desktop_state_path.clone())
        };
        let lib_path = resolve_startup_library_from_env(&state_snapshot);
        let library = Arc::new(open_or_create_library(&lib_path).await?);
        let local_state_dir = lib_path.join(".calibre-tauri");
        let loaded_cfg = load_ai_config(&local_state_dir);
        let loaded_a11y = load_a11y_prefs(&local_state_dir);

        let embedded = Arc::new(
            EmbeddedServerHandle::start(Arc::clone(&library), Some(local_state_dir.clone()))
                .await?,
        );

        {
            let mut guard = self.inner.write().await;
            if let Some(cfg) = loaded_cfg {
                guard
                    .model_manager
                    .set_distribution_profile(cfg.distribution_profile);
                guard.model_manager.set_ollama_url(cfg.ollama_url.clone());
                guard.ai_config = cfg;
            }
            if let Some(prefs) = loaded_a11y {
                guard.a11y_preferences = prefs;
            }
            guard.connection = BackendConnection::Local {
                library,
                state_dir: local_state_dir,
            };
            guard.desktop_state.record_library(&lib_path);
            guard.embedded_server = Some(embedded);
            let _ = guard.desktop_state.save_to(&state_path);
        }

        self.get_desktop_bootstrap().await
    }

    /// Records or clears the book ID requested via CLI / OS file association on startup.
    pub async fn set_pending_open_book_id(&self, book_id: Option<i64>) {
        self.inner.write().await.pending_open_book_id = book_id;
    }

    /// Imports book paths passed via CLI / OS file association and records the first added
    /// book ID as `pending_open_book_id` so the reader opens it automatically on launch.
    pub async fn import_cli_book_paths(&self, paths: Vec<PathBuf>) -> Result<Option<i64>, IpcError> {
        if paths.is_empty() {
            return Ok(None);
        }
        let raw_paths: Vec<String> = paths
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let imported = self.import_book_paths(raw_paths).await?;
        let first_id = imported
            .added_ids
            .first()
            .or_else(|| imported.reused_ids.first())
            .copied();
        if let Some(id) = first_id {
            self.set_pending_open_book_id(Some(id)).await;
        }
        Ok(first_id)
    }

    /// Returns the desktop bootstrap metadata used by the WebView UI on startup.
    pub async fn get_desktop_bootstrap(&self) -> Result<DesktopBootstrap, IpcError> {
        let (
            mode,
            api_base_url,
            active_library_path,
            recent_libraries,
            local_auth_bypass,
            pending_open_book_id,
        ) = {
            let guard = self.inner.read().await;
            let embedded_url = guard
                .embedded_server
                .as_ref()
                .map(|s| s.api_base_url().to_string());
            let active_lib = match &guard.connection {
                BackendConnection::Local { library, .. } => {
                    Some(library.root().to_string_lossy().into_owned())
                }
                _ => guard.desktop_state.last_library_path.clone(),
            };
            match &guard.connection {
                BackendConnection::Remote { base_url, .. } => (
                    DesktopMode::Remote,
                    base_url.clone(),
                    active_lib,
                    guard.desktop_state.recent_libraries.clone(),
                    false,
                    guard.pending_open_book_id,
                ),
                BackendConnection::Local { .. } | BackendConnection::Disconnected => {
                    let has_loopback = embedded_url.is_some();
                    (
                        DesktopMode::Local,
                        embedded_url.unwrap_or_default(),
                        active_lib,
                        guard.desktop_state.recent_libraries.clone(),
                        has_loopback,
                        guard.pending_open_book_id,
                    )
                }
            }
        };

        let discovered_calibre_libraries =
            device_discover_python_calibre_libraries(None, None).await;

        Ok(DesktopBootstrap {
            api_base_url,
            mode,
            active_library_path,
            recent_libraries,
            discovered_calibre_libraries,
            local_auth_bypass,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: std::env::consts::OS.to_string(),
            pending_open_book_id,
        })
    }

    /// Validates and computes `(label, url_path, window_title)` for a standalone reader window.
    pub fn prepare_reader_window(
        &self,
        book_id: i64,
        title: Option<String>,
    ) -> Result<(String, String, String), IpcError> {
        let label = reader_window_label(book_id)?;
        let url_path = reader_window_url_path(book_id);
        let window_title = format_reader_window_title(book_id, title.as_deref());
        Ok((label, url_path, window_title))
    }

    /// Opens the on-disk folder containing `book_id` in the host OS file manager.
    pub async fn reveal_book_folder(&self, book_id: i64) -> Result<RevealFolderResult, IpcError> {
        let library = {
            let guard = self.inner.read().await;
            match &guard.connection {
                BackendConnection::Local { library, .. } => Arc::clone(library),
                BackendConnection::Remote { .. } => {
                    return Err(IpcError::invalid_input(
                        "reveal_book_folder is only available in local desktop mode",
                    ));
                }
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
            }
        };
        let book = library
            .get_book(book_id)
            .await
            .map_err(|e| IpcError::not_found(e.to_string()))?;
        let dir = resolve_book_folder_path(library.root(), &book.path)?;
        open_path_in_file_manager(&dir)?;
        Ok(RevealFolderResult {
            book_id,
            path: dir.to_string_lossy().into_owned(),
            opened: true,
        })
    }

    /// Imports dropped or selected ebook/audiobook paths into the active local library.
    pub async fn import_book_paths(
        &self,
        paths: Vec<String>,
    ) -> Result<ImportBookPathsResult, IpcError> {
        let library = {
            let guard = self.inner.read().await;
            match &guard.connection {
                BackendConnection::Local { library, .. } => Arc::clone(library),
                BackendConnection::Remote { .. } => {
                    return Err(IpcError::invalid_input(
                        "import_book_paths is only available in local desktop mode",
                    ));
                }
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
            }
        };
        Ok(import_paths_into_library(&library, paths).await)
    }

    /// Switches the active desktop library, persists `desktop_state.json`, and hot-swaps
    /// the embedded loopback `calibre-server` instance.
    pub async fn switch_desktop_library(
        &self,
        path: String,
        create: bool,
    ) -> Result<DesktopBootstrap, IpcError> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(IpcError::invalid_input("library path must not be empty"));
        }
        let target = PathBuf::from(trimmed);
        let opened = if target.join("metadata.db").is_file() {
            Library::open(&target)
                .await
                .map_err(|e| IpcError::new("library_open_failed", e.to_string()))?
        } else if create {
            Library::create(&target)
                .await
                .map_err(|e| IpcError::new("library_create_failed", e.to_string()))?
        } else {
            return Err(IpcError::not_found(format!(
                "no Calibre library found at {} (missing metadata.db)",
                target.display()
            )));
        };

        let lib = Arc::new(opened);
        let local_state_dir = target.join(".calibre-tauri");
        let loaded_cfg = load_ai_config(&local_state_dir);
        let loaded_a11y = load_a11y_prefs(&local_state_dir);

        let existing_server = {
            let mut guard = self.inner.write().await;
            if let Some(cfg) = loaded_cfg {
                guard
                    .model_manager
                    .set_distribution_profile(cfg.distribution_profile);
                guard.model_manager.set_ollama_url(cfg.ollama_url.clone());
                guard.ai_config = cfg;
            }
            if let Some(prefs) = loaded_a11y {
                guard.a11y_preferences = prefs;
            }
            guard.connection = BackendConnection::Local {
                library: Arc::clone(&lib),
                state_dir: local_state_dir.clone(),
            };
            guard.desktop_state.record_library(&target);
            let path_to_save = guard.desktop_state_path.clone();
            guard.desktop_state.save_to(&path_to_save)?;
            guard.embedded_server.clone()
        };

        if let Some(server) = existing_server {
            server.swap_library(lib).await;
        } else {
            let server = Arc::new(
                EmbeddedServerHandle::start(lib, Some(local_state_dir)).await?,
            );
            self.inner.write().await.embedded_server = Some(server);
        }

        self.get_desktop_bootstrap().await
    }

    /// Returns the persisted native desktop window geometry.
    pub async fn get_desktop_window_state(&self) -> Result<DesktopWindowState, IpcError> {
        Ok(self.inner.read().await.desktop_state.window.clone())
    }

    /// Persists updated native desktop window geometry to `desktop_state.json`.
    pub async fn save_desktop_window_state(
        &self,
        window: DesktopWindowState,
    ) -> Result<DesktopWindowState, IpcError> {
        let clamped = window.clamped();
        let mut guard = self.inner.write().await;
        guard.desktop_state.window = clamped.clone();
        let path_to_save = guard.desktop_state_path.clone();
        guard.desktop_state.save_to(&path_to_save)?;
        Ok(clamped)
    }

    /// Stops the embedded loopback server if active.
    pub async fn shutdown_embedded_server(&self) {
        let server = self.inner.write().await.embedded_server.take();
        if let Some(handle) = server
            && let Ok(owned) = Arc::try_unwrap(handle)
        {
            owned.shutdown().await;
        }
    }

    /// Installs a custom `TranslationBackend` (useful for deterministic offline testing).
    pub async fn set_translator(&self, backend: Arc<dyn TranslationBackend>) {
        self.inner.write().await.translator = Some(backend);
    }

    /// Installs a custom `BookResearchBackend` (useful for deterministic offline testing).
    pub async fn set_research_backend(&self, backend: Arc<dyn BookResearchBackend>) {
        self.inner.write().await.research_backend = Some(backend);
    }

    /// Installs a custom `CoverGenerator` (useful for deterministic offline testing).
    pub async fn set_cover_generator(&self, generator: Arc<dyn CoverGenerator>) {
        self.inner.write().await.cover_generator = Some(generator);
    }

    /// Installs a default `TtsEngine` used by local `start_audiobook_job` calls
    /// (e.g., deterministic fixture engine in offline tests or local GPU engine at startup).
    pub async fn set_default_tts_engine(&self, engine: Arc<dyn TtsEngine>) {
        self.inner.write().await.default_tts_engine = Some(engine);
    }

    /// Opens a local Calibre 9.x library directory backed by typed SeaORM 2.0 entities.
    pub async fn open_local_library(&self, library_path: String) -> Result<ConnectionInfo, IpcError> {
        let path = PathBuf::from(library_path.trim());
        if path.as_os_str().is_empty() {
            return Err(IpcError::invalid_input("library_path must not be empty"));
        }
        let library = Library::open(&path)
            .await
            .map_err(|e| IpcError::new("library_open_failed", e.to_string()))?;
        let books = library
            .list_books()
            .await
            .map_err(|e| IpcError::internal(e.to_string()))?;
        let state_dir = path.join(".calibre-tauri");
        let loaded_cfg = load_ai_config(&state_dir);
        let loaded_a11y = load_a11y_prefs(&state_dir);

        let lib_arc = Arc::new(library);
        let existing_server = {
            let mut guard = self.inner.write().await;
            if let Some(cfg) = loaded_cfg {
                guard
                    .model_manager
                    .set_distribution_profile(cfg.distribution_profile);
                guard.model_manager.set_ollama_url(cfg.ollama_url.clone());
                guard.ai_config = cfg;
            }
            if let Some(prefs) = loaded_a11y {
                guard.a11y_preferences = prefs;
            }
            guard.connection = BackendConnection::Local {
                library: Arc::clone(&lib_arc),
                state_dir,
            };
            guard.desktop_state.record_library(&path);
            let save_path = guard.desktop_state_path.clone();
            let _ = guard.desktop_state.save_to(&save_path);
            guard.embedded_server.clone()
        };
        if let Some(server) = existing_server {
            server.swap_library(lib_arc).await;
        }
        Ok(ConnectionInfo::Local {
            library_path: path.to_string_lossy().into_owned(),
            book_count: books.len(),
        })
    }

    /// Connects to a remote `calibre-server-rs` instance with an optional saved Bearer JWT token.
    pub async fn connect_remote_server(
        &self,
        base_url: String,
        bearer_token: Option<String>,
    ) -> Result<ConnectionInfo, IpcError> {
        let trimmed = base_url.trim().trim_end_matches('/').to_string();
        if trimmed.is_empty() {
            return Err(IpcError::invalid_input("base_url must not be empty"));
        }
        let token = bearer_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        let http = self.inner.read().await.http.clone();
        let health_url = format!("{trimmed}/api/health");
        let resp = http
            .get(&health_url)
            .send()
            .await
            .map_err(|e| IpcError::remote(format!("health check failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(IpcError::remote(format!(
                "server health check returned HTTP {}",
                resp.status()
            )));
        }

        let mut username = None;
        if let Some(ref jwt) = token {
            let me_url = format!("{trimmed}/api/auth/me");
            let me_resp = http
                .get(&me_url)
                .bearer_auth(jwt)
                .send()
                .await
                .map_err(|e| IpcError::remote(format!("auth check failed: {e}")))?;
            if !me_resp.status().is_success() {
                return Err(IpcError::new(
                    "unauthorized",
                    format!("saved Bearer token rejected with HTTP {}", me_resp.status()),
                ));
            }
            if let Ok(body) = me_resp.json::<serde_json::Value>().await {
                username = body
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(|u| u.as_str())
                    .map(ToOwned::to_owned);
            }
        }

        let has_token = token.is_some();
        let mut guard = self.inner.write().await;
        guard.connection = BackendConnection::Remote {
            base_url: trimmed.clone(),
            bearer_token: token,
        };
        guard.desktop_state.mode = DesktopMode::Remote;
        guard.desktop_state.remote_server_url = Some(trimmed.clone());
        let save_path = guard.desktop_state_path.clone();
        let _ = guard.desktop_state.save_to(&save_path);
        drop(guard);
        Ok(ConnectionInfo::Remote {
            base_url: trimmed,
            has_token,
            username,
        })
    }

    /// Lists all books from the active local library or remote server.
    pub async fn list_books(&self) -> Result<Vec<BookRecord>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                lib.list_books()
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<Vec<BookRecord>>()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid books payload: {e}")))
            }
        }
    }

    /// Searches books using Calibre query syntax (local SeaORM) or server search endpoint.
    pub async fn search_books(&self, query: String) -> Result<Vec<BookRecord>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                lib.search(&query)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url).query(&[("q", query)]);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<Vec<BookRecord>>()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid search payload: {e}")))
            }
        }
    }

    /// Parses and returns chapter metadata for `book_id`.
    pub async fn get_chapters(&self, book_id: i64) -> Result<Vec<ChapterDto>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                let doc = load_local_book_document(&lib, book_id).await?;
                Ok(doc
                    .chapters
                    .iter()
                    .enumerate()
                    .map(|(i, c)| ChapterDto::from_chapter(i, c))
                    .collect())
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}/chapters");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let raw: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid chapters payload: {e}")))?;
                let chapters = raw
                    .get("chapters")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                Ok(chapters
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let index = v
                            .get("index")
                            .and_then(|x| x.as_u64())
                            .map(|x| x as usize)
                            .unwrap_or(i);
                        let title = v
                            .get("title")
                            .and_then(|t| t.as_str())
                            .unwrap_or("Untitled")
                            .to_string();
                        let block_count = v
                            .get("block_count")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(0) as usize;
                        let preview_src = v
                            .get("preview")
                            .or_else(|| v.get("text"))
                            .and_then(|t| t.as_str())
                            .unwrap_or_default();
                        let char_count = v
                            .get("char_count")
                            .and_then(|x| x.as_u64())
                            .map(|x| x as usize)
                            .unwrap_or_else(|| preview_src.chars().count());
                        let preview: String = preview_src.chars().take(160).collect();
                        ChapterDto {
                            index,
                            title,
                            block_count,
                            char_count,
                            preview,
                        }
                    })
                    .collect())
            }
        }
    }

    /// Parses and returns structured chapter content for `book_id` at `index`.
    pub async fn get_chapter_content(
        &self,
        book_id: i64,
        index: usize,
    ) -> Result<ChapterContentDto, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                let doc = load_local_book_document(&lib, book_id).await?;
                let total_chapters = doc.chapters.len();
                let Some(chapter) = doc.chapters.into_iter().nth(index) else {
                    return Err(IpcError::not_found(format!(
                        "chapter {index} not found for book {book_id} (total {total_chapters})"
                    )));
                };
                let full_text = calibre_formats::chapter_text(&chapter.blocks);
                let char_count = full_text.chars().count();
                let word_count = full_text.split_whitespace().count();
                let blocks = calibre_formats::coalesce_reader_blocks(&chapter.blocks)
                    .into_iter()
                    .map(|block| ChapterBlockDto {
                        index: block.index,
                        kind: block.kind.as_str().to_string(),
                        text: block.text,
                        html: block.html,
                        href: block.href,
                        mathml: block.mathml,
                        tex: block.tex,
                    })
                    .collect();
                Ok(ChapterContentDto {
                    book_id,
                    index,
                    title: chapter.title,
                    total_chapters,
                    word_count,
                    char_count,
                    blocks,
                })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}/chapters/{index}");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<ChapterContentDto>()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid chapter content payload: {e}")))
            }
        }
    }

    /// Synchronizes a Whispersync reading/listening position using local `AnchorStore`
    /// or remote `PUT /api/sync/position/{book_uuid}`.
    pub async fn sync_reading_position(
        &self,
        pos: SyncPositionDto,
    ) -> Result<SyncPositionResult, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { state_dir, .. } => {
                let anchors_path = state_dir.join(ANCHORS_FILE);
                drop(guard);
                let edition: Edition = pos
                    .edition
                    .parse()
                    .map_err(|_| IpcError::invalid_input(format!("invalid edition '{}'", pos.edition)))?;
                let mut store = AnchorStore::open(&anchors_path)
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                let updated_at_ms = chrono::DateTime::parse_from_rfc3339(&pos.updated_at)
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or_else(|_| Utc::now().timestamp_millis());
                let book_key = BookKey::new("local-library", &pos.book_uuid);
                let mark = ReadingMark::new(
                    &book_key,
                    edition,
                    &pos.recording_sha256,
                    &pos.source_anchor,
                    pos.offset_ms.max(0) as u64,
                    updated_at_ms,
                );
                let applied = store
                    .record_mark(mark)
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                if applied {
                    store
                        .save()
                        .map_err(|e| IpcError::internal(e.to_string()))?;
                }
                Ok(SyncPositionResult {
                    position: pos,
                    applied,
                    mode: "local".to_string(),
                })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/sync/position/{}", pos.book_uuid);
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.put(&url).json(&pos);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid sync payload: {e}")))?;
                let applied = body
                    .get("applied")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                Ok(SyncPositionResult {
                    position: pos,
                    applied,
                    mode: "remote".to_string(),
                })
            }
        }
    }

    /// Reads the active [`AiRuntimeConfig`] (from local memory/disk or remote `/api/ai/config`).
    pub async fn get_ai_config(&self) -> Result<AiRuntimeConfig, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/ai/config");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<AiRuntimeConfig>()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid ai config payload: {e}")))
            }
            BackendConnection::Local { .. } | BackendConnection::Disconnected => {
                Ok(guard.ai_config.clone())
            }
        }
    }

    /// Validates and persists [`AiRuntimeConfig`] (fail-closed commercial licensing gate).
    pub async fn set_ai_config(&self, cfg: AiRuntimeConfig) -> Result<AiRuntimeConfig, IpcError> {
        cfg.validate()
            .map_err(|e| IpcError::new("policy_denied", e))?;
        let mut guard = self.inner.write().await;
        match &guard.connection {
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/ai/config");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.put(&url).json(&cfg);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let updated: AiRuntimeConfig = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid ai config payload: {e}")))?;
                let mut inner = self.inner.write().await;
                inner
                    .model_manager
                    .set_distribution_profile(updated.distribution_profile);
                inner
                    .model_manager
                    .set_ollama_url(updated.ollama_url.clone());
                inner.ai_config = updated.clone();
                Ok(updated)
            }
            BackendConnection::Local { state_dir, .. } => {
                persist_ai_config(state_dir, &cfg)?;
                guard
                    .model_manager
                    .set_distribution_profile(cfg.distribution_profile);
                guard.model_manager.set_ollama_url(cfg.ollama_url.clone());
                guard.ai_config = cfg.clone();
                Ok(cfg)
            }
            BackendConnection::Disconnected => {
                guard
                    .model_manager
                    .set_distribution_profile(cfg.distribution_profile);
                guard.model_manager.set_ollama_url(cfg.ollama_url.clone());
                guard.ai_config = cfg.clone();
                Ok(cfg)
            }
        }
    }

    /// Starts an audiobook narration studio job (local `StudioRunner` or remote server).
    pub async fn start_audiobook_job(
        &self,
        req: StartAudiobookJobRequest,
    ) -> Result<StartAudiobookJobResponse, IpcError> {
        self.start_audiobook_job_with_engine(req, None).await
    }

    /// Starts an audiobook job with an optional explicit [`TtsEngine`] override (used by offline tests).
    pub async fn start_audiobook_job_with_engine(
        &self,
        req: StartAudiobookJobRequest,
        engine_override: Option<Arc<dyn TtsEngine>>,
    ) -> Result<StartAudiobookJobResponse, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                let engine = engine_override.or_else(|| guard.default_tts_engine.clone());
                drop(guard);

                let doc = load_local_book_document(&lib, req.book_id).await?;
                let job_id = Uuid::new_v4().to_string();
                let config = req.config.unwrap_or_default();
                let mut builder = StudioRunner::builder(doc)
                    .job_id(job_id.clone())
                    .config(config);
                if let Some(eng) = engine {
                    builder = builder.engine(eng);
                }
                if let Some(out_dir) = req.output_dir {
                    builder = builder.output_dir(PathBuf::from(out_dir));
                }
                let runner = Arc::new(
                    builder
                        .build()
                        .map_err(|e| IpcError::internal(e.to_string()))?,
                );
                let snapshot = if req.run_immediately {
                    runner
                        .run()
                        .await
                        .map_err(|e| IpcError::internal(e.to_string()))?
                } else {
                    runner.session().read().await.snapshot()
                };
                let chunk_count = snapshot.cues.len();
                let mut inner = self.inner.write().await;
                inner.jobs.insert(job_id.clone(), runner);
                inner.job_book_ids.insert(job_id.clone(), req.book_id);

                Ok(StartAudiobookJobResponse {
                    job_id,
                    book_id: req.book_id,
                    mode: "local".to_string(),
                    chunk_count,
                })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{}/audiobook/jobs", req.book_id);
                let token = bearer_token.clone();
                drop(guard);
                let mut http_req = http.post(&url).json(&serde_json::json!({
                    "config": req.config,
                }));
                if let Some(jwt) = token {
                    http_req = http_req.bearer_auth(jwt);
                }
                let resp = http_req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid job response: {e}")))?;
                let job_id = body
                    .get("job_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| IpcError::remote("missing job_id in server response"))?
                    .to_string();
                let chunk_count = body
                    .get("chunk_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                self.inner
                    .write()
                    .await
                    .job_book_ids
                    .insert(job_id.clone(), req.book_id);
                Ok(StartAudiobookJobResponse {
                    job_id,
                    book_id: req.book_id,
                    mode: "remote".to_string(),
                    chunk_count,
                })
            }
        }
    }

    /// Submits a live chunk revision to a local `StudioRunner` and immediately processes it
    /// when `process_now` is true (or forwards to the remote server in remote mode).
    pub async fn submit_chunk_revision(
        &self,
        job_id: String,
        revision: RevisionRequest,
        process_now: bool,
    ) -> Result<RevisionResult, IpcError> {
        let guard = self.inner.read().await;
        if let Some(runner) = guard.jobs.get(&job_id).cloned() {
            drop(guard);
            runner.enqueue_revision(revision);
            let updated_chunk = if process_now {
                runner
                    .process_pending_revisions()
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?
                    .pop()
            } else {
                None
            };
            return Ok(RevisionResult {
                job_id,
                queued: !process_now,
                updated_chunk,
            });
        }
        Err(IpcError::not_found(format!("unknown studio job '{job_id}'")))
    }

    /// Returns the full [`StudioSnapshot`] for a running or completed local studio job.
    pub async fn get_studio_snapshot(&self, job_id: String) -> Result<StudioSnapshot, IpcError> {
        let runner = self
            .inner
            .read()
            .await
            .jobs
            .get(&job_id)
            .cloned()
            .ok_or_else(|| IpcError::not_found(format!("unknown studio job '{job_id}'")))?;
        let snapshot = runner.session().read().await.snapshot();
        Ok(snapshot)
    }

    /// Verifies an on-device mobile/desktop AI weight bundle directory against its manifest.
    pub async fn get_mobile_bundle_status(
        &self,
        req: MobileBundleStatusRequest,
    ) -> Result<MobileBundleStatusResponse, IpcError> {
        let manifest = WeightBundleManifest::from_json_file(Path::new(&req.manifest_path))?;
        let verification = verify_bundle_dir(Path::new(&req.bundle_dir), &manifest);
        match verification {
            Ok(report) => Ok(MobileBundleStatusResponse {
                budget_profile: manifest.budget_profile,
                verified: true,
                report: Some(report),
                error: None,
                license_notice: manifest.license_notice,
            }),
            Err(err) => Ok(MobileBundleStatusResponse {
                budget_profile: manifest.budget_profile,
                verified: false,
                report: None,
                error: Some(err.to_string()),
                license_notice: manifest.license_notice,
            }),
        }
    }

    /// Parses a musical libretto into a structured [`MusicalScore`] identically to `calibre-server`
    /// and `calibre-web` WASM.
    pub fn parse_musical_libretto(
        &self,
        title: String,
        text: String,
    ) -> Result<MusicalScore, IpcError> {
        Ok(parse_libretto(title, &text))
    }

    /// Selects an A/B take version on `chunk_id` for a local or remote studio job (undoable).
    pub async fn select_chunk_take(
        &self,
        job_id: String,
        chunk_id: String,
        take_index: usize,
    ) -> Result<StudioSnapshot, IpcError> {
        let guard = self.inner.read().await;
        if let Some(runner) = guard.jobs.get(&job_id).cloned() {
            drop(guard);
            let session_arc = runner.session();
            let mut session = session_arc.write().await;
            session
                .select_take(&chunk_id, take_index)
                .map_err(map_studio_error)?;
            return Ok(session.snapshot());
        }
        if let BackendConnection::Remote {
            base_url,
            bearer_token,
        } = &guard.connection
        {
            let book_id = guard.job_book_ids.get(&job_id).copied().ok_or_else(|| {
                IpcError::not_found(format!("unknown remote studio job '{job_id}'"))
            })?;
            let http = guard.http.clone();
            let url = format!(
                "{base_url}/api/books/{book_id}/audiobook/jobs/{job_id}/chunks/{chunk_id}/select-take"
            );
            let token = bearer_token.clone();
            drop(guard);
            let mut req = http
                .post(&url)
                .json(&serde_json::json!({ "take_index": take_index }));
            if let Some(jwt) = token {
                req = req.bearer_auth(jwt);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| IpcError::remote(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(IpcError::remote(format!("HTTP {}", resp.status())));
            }
            let body: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| IpcError::remote(format!("invalid select_take payload: {e}")))?;
            return parse_remote_snapshot(&job_id, body);
        }
        Err(IpcError::not_found(format!("unknown studio job '{job_id}'")))
    }

    /// Undoes the most recent studio edit for a local or remote studio job.
    pub async fn studio_undo(&self, job_id: String) -> Result<StudioSnapshot, IpcError> {
        let guard = self.inner.read().await;
        if let Some(runner) = guard.jobs.get(&job_id).cloned() {
            drop(guard);
            let session_arc = runner.session();
            let mut session = session_arc.write().await;
            let _ = session.undo();
            return Ok(session.snapshot());
        }
        if let BackendConnection::Remote {
            base_url,
            bearer_token,
        } = &guard.connection
        {
            let book_id = guard.job_book_ids.get(&job_id).copied().ok_or_else(|| {
                IpcError::not_found(format!("unknown remote studio job '{job_id}'"))
            })?;
            let http = guard.http.clone();
            let url = format!("{base_url}/api/books/{book_id}/audiobook/jobs/{job_id}/undo");
            let token = bearer_token.clone();
            drop(guard);
            let mut req = http.post(&url);
            if let Some(jwt) = token {
                req = req.bearer_auth(jwt);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| IpcError::remote(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(IpcError::remote(format!("HTTP {}", resp.status())));
            }
            let body: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| IpcError::remote(format!("invalid undo payload: {e}")))?;
            return parse_remote_snapshot(&job_id, body);
        }
        Err(IpcError::not_found(format!("unknown studio job '{job_id}'")))
    }

    /// Re-applies the most recently undone studio edit for a local or remote studio job.
    pub async fn studio_redo(&self, job_id: String) -> Result<StudioSnapshot, IpcError> {
        let guard = self.inner.read().await;
        if let Some(runner) = guard.jobs.get(&job_id).cloned() {
            drop(guard);
            let session_arc = runner.session();
            let mut session = session_arc.write().await;
            let _ = session.redo();
            return Ok(session.snapshot());
        }
        if let BackendConnection::Remote {
            base_url,
            bearer_token,
        } = &guard.connection
        {
            let book_id = guard.job_book_ids.get(&job_id).copied().ok_or_else(|| {
                IpcError::not_found(format!("unknown remote studio job '{job_id}'"))
            })?;
            let http = guard.http.clone();
            let url = format!("{base_url}/api/books/{book_id}/audiobook/jobs/{job_id}/redo");
            let token = bearer_token.clone();
            drop(guard);
            let mut req = http.post(&url);
            if let Some(jwt) = token {
                req = req.bearer_auth(jwt);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| IpcError::remote(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(IpcError::remote(format!("HTTP {}", resp.status())));
            }
            let body: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| IpcError::remote(format!("invalid redo payload: {e}")))?;
            return parse_remote_snapshot(&job_id, body);
        }
        Err(IpcError::not_found(format!("unknown studio job '{job_id}'")))
    }

    /// Lists all catalog models (incl. `Qwen4-35B-A3B-Uncensored-A8E4-128K`) with active
    /// distribution licensing verdicts via `calibre_studio::ModelManager` or remote `/api/ai/models`.
    pub async fn list_models(&self) -> Result<Vec<ModelStatusDto>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/ai/models");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid models payload: {e}")))?;
                if let Some(models_val) = body.get("models") {
                    serde_json::from_value(models_val.clone())
                        .map_err(|e| IpcError::remote(format!("invalid models list: {e}")))
                } else {
                    serde_json::from_value(body)
                        .map_err(|e| IpcError::remote(format!("invalid models list: {e}")))
                }
            }
            BackendConnection::Local { .. } | BackendConnection::Disconnected => {
                Ok(guard.model_manager.list_models())
            }
        }
    }

    /// Lists available Voicebox profiles, always guaranteeing the authorized default
    /// **Aha narrator clone** fallback entry.
    pub async fn list_voices(&self) -> Result<Vec<VoiceProfileDto>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/ai/voices");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(jwt) = token {
                    req = req.bearer_auth(jwt);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(format!("invalid voices payload: {e}")))?;
                let mut voices: Vec<VoiceProfileDto> = if let Some(list_val) = body.get("voices") {
                    serde_json::from_value(list_val.clone())
                        .map_err(|e| IpcError::remote(format!("invalid voices list: {e}")))?
                } else {
                    serde_json::from_value(body)
                        .map_err(|e| IpcError::remote(format!("invalid voices list: {e}")))?
                };
                ensure_default_aha_voice(&mut voices);
                Ok(voices)
            }
            BackendConnection::Local { .. } | BackendConnection::Disconnected => {
                let cfg = guard.ai_config.clone();
                drop(guard);
                let store = ProfileStore::new(PathBuf::from(&cfg.voicebox_data_dir));
                let mut voices: Vec<VoiceProfileDto> = match store.list_profiles_async().await {
                    Ok(rows) => rows
                        .into_iter()
                        .map(|p| {
                            let sample_path = p.samples.first().and_then(|s| {
                                s.resolved_path
                                    .as_ref()
                                    .map(|rp| rp.to_string_lossy().into_owned())
                                    .or_else(|| Some(s.audio_path.clone()))
                            });
                            let is_default_aha =
                                p.id == DEFAULT_DESIGN_VOICE_ID || p.id == DEFAULT_AHA_PROFILE_ID;
                            let is_cloned =
                                p.voice_type.eq_ignore_ascii_case("cloned") || !p.samples.is_empty();
                            let engine = p
                                .default_engine
                                .or(p.preset_engine)
                                .unwrap_or_else(|| cfg.tts_engine.as_str().to_string());
                            VoiceProfileDto {
                                id: p.id,
                                name: p.name,
                                engine,
                                is_default_aha,
                                sample_path,
                                is_cloned,
                                supported_engines: VoiceProfileDto::default_dual_engines(),
                            }
                        })
                        .collect(),
                    Err(_) => Vec::new(),
                };
                ensure_default_aha_voice(&mut voices);
                Ok(voices)
            }
        }
    }

    /// Resolves whether an inference workload should run on-device via `wgpu` or offload to
    /// the configured remote `calibre-server-rs` instance.
    pub async fn resolve_hybrid_route(
        &self,
        profile: MobileBudgetProfile,
        is_online: bool,
        battery_pct: u8,
        model_vram_mb: u64,
        pref: RoutingPreference,
    ) -> Result<ExecutionTarget, IpcError> {
        let guard = self.inner.read().await;
        let remote_server_url = match &guard.connection {
            BackendConnection::Remote { base_url, .. } => Some(base_url.clone()),
            BackendConnection::Local { .. } | BackendConnection::Disconnected => {
                guard.ai_config.hybrid_offload_url.clone()
            }
        };
        drop(guard);

        let platform = if cfg!(target_os = "android") {
            TargetPlatform::Android
        } else if cfg!(target_os = "ios") {
            TargetPlatform::Ios
        } else {
            TargetPlatform::Desktop
        };
        let ctx = DeviceContext {
            platform,
            network: if is_online {
                NetworkState::WifiOrEthernet
            } else {
                NetworkState::Offline
            },
            available_ram_mb: profile.min_ram_mb(),
            battery_percent: battery_pct.min(100),
            is_charging: false,
            thermal_state: ThermalState::Nominal,
            remote_server_url,
            local_bundle_ready: true,
        };
        let workload = ModelWorkload {
            model_id: format!("vram-{model_vram_mb}mb"),
            approx_ram_mb: model_vram_mb,
            is_heavy_director: false,
        };
        let router = HybridInferenceRouter::default().with_preference(pref);
        Ok(router.decide(&ctx, &workload).target)
    }

    /// Returns the active [`VramResidencyPolicy`] from [`AiRuntimeConfig`].
    pub async fn get_vram_policy(&self) -> Result<VramResidencyPolicy, IpcError> {
        Ok(self.get_ai_config().await?.vram_policy)
    }

    /// Persists an updated [`VramResidencyPolicy`] into [`AiRuntimeConfig`] (local disk or remote).
    pub async fn set_vram_policy(
        &self,
        policy: VramResidencyPolicy,
    ) -> Result<AiRuntimeConfig, IpcError> {
        let mut cfg = self.get_ai_config().await?;
        cfg.vram_policy = policy;
        self.set_ai_config(cfg).await
    }

    /// Runs local Qwen4 (or injected/remote) metadata research grounded in book snapshot + excerpt.
    pub async fn research_book_metadata(
        &self,
        book_id: i64,
        model: Option<String>,
    ) -> Result<BookResearchResponse, IpcError> {
        let (mode, http, cfg, injected) = {
            let guard = self.inner.read().await;
            let mode = match &guard.connection {
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
                BackendConnection::Local { library, .. } => Ok(Arc::clone(library)),
                BackendConnection::Remote {
                    base_url,
                    bearer_token,
                } => Err((base_url.clone(), bearer_token.clone())),
            };
            (
                mode,
                guard.http.clone(),
                guard.ai_config.clone(),
                guard.research_backend.clone(),
            )
        };

        match mode {
            Ok(library) => {
                let record = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let snapshot = build_local_book_snapshot(&record);
                let gaps = detect_metadata_gaps(&snapshot);
                let backend: Arc<dyn BookResearchBackend> = if let Some(b) = injected {
                    b
                } else {
                    let chosen_model = model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| cfg.llm_director.ollama_tag().map(str::to_string))
                        .unwrap_or_else(|| QWEN4_UNCENSORED_OLLAMA_TAG.to_string());
                    let client =
                        OllamaClient::new(&cfg.ollama_url, std::time::Duration::from_secs(120))
                            .map_err(|e| {
                                IpcError::internal(format!("Ollama client init failed: {e}"))
                            })?;
                    let mut r = OllamaBookResearcher::new(client)
                        .with_model(chosen_model)
                        .with_policy(cfg.vram_policy);
                    if let Ok(ol) = OpenLibraryLookup::default_client() {
                        r = r.with_lookup(Arc::new(ol));
                    }
                    Arc::new(r)
                };
                let research = backend
                    .research(&snapshot, None)
                    .await
                    .map_err(|e| IpcError::remote(format!("book research failed: {e}")))?;
                Ok(BookResearchResponse {
                    book_id,
                    snapshot,
                    gaps,
                    research,
                })
            }
            Err((base_url, token)) => {
                let mut req = http
                    .post(format!("{base_url}/api/books/{book_id}/research"))
                    .json(&serde_json::json!({ "model": model }));
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!(
                        "POST /api/books/{book_id}/research returned {}",
                        resp.status()
                    )));
                }
                resp.json::<BookResearchResponse>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
        }
    }

    /// Applies selected researched metadata fields to a book (local SeaORM or remote API).
    pub async fn apply_book_research(
        &self,
        book_id: i64,
        research: BookResearchResult,
        selection: ResearchApplySelection,
    ) -> Result<BookRecord, IpcError> {
        let (mode, http) = {
            let guard = self.inner.read().await;
            let mode = match &guard.connection {
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
                BackendConnection::Local { library, .. } => Ok(Arc::clone(library)),
                BackendConnection::Remote {
                    base_url,
                    bearer_token,
                } => Err((base_url.clone(), bearer_token.clone())),
            };
            (mode, guard.http.clone())
        };

        match mode {
            Ok(library) => {
                let book = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let overwrite = selection.overwrite_existing;
                let mut update = MetadataUpdate::default();
                let mut epub_meta = EpubMetadataUpdate::default();
                let mut changed = false;

                if selection.title
                    && let Some(ref val) = research.title
                    && !val.trim().is_empty()
                    && (overwrite || book.title.trim().is_empty())
                {
                    update.title = Some(val.trim().to_string());
                    epub_meta.title = Some(val.trim().to_string());
                    changed = true;
                }
                if selection.authors
                    && !research.authors.is_empty()
                    && (overwrite || book.authors.is_empty())
                {
                    update.authors = Some(research.authors.clone());
                    epub_meta.authors = Some(research.authors.clone());
                    changed = true;
                }
                if selection.series
                    && let Some(ref val) = research.series
                    && !val.trim().is_empty()
                    && (overwrite || book.series.as_deref().is_none_or(|s| s.trim().is_empty()))
                {
                    update.series = Some(Some(val.trim().to_string()));
                    if let Some(idx) = research.series_index {
                        update.series_index = Some(idx as f64);
                    }
                    changed = true;
                }
                if selection.publisher
                    && let Some(ref val) = research.publisher
                    && !val.trim().is_empty()
                    && (overwrite
                        || book.publisher.as_deref().is_none_or(|s| s.trim().is_empty()))
                {
                    update.publisher = Some(Some(val.trim().to_string()));
                    epub_meta.publisher = Some(val.trim().to_string());
                    changed = true;
                }
                if selection.isbn
                    && let Some(val) = research.isbn_candidates.first()
                    && !val.trim().is_empty()
                    && (overwrite || !book.identifiers.contains_key("isbn"))
                {
                    let mut ids = book.identifiers.clone();
                    ids.insert("isbn".to_string(), val.trim().to_string());
                    update.identifiers = Some(ids);
                    epub_meta.identifier = Some(format!("urn:isbn:{}", val.trim()));
                    changed = true;
                }
                if selection.language
                    && let Some(ref val) = research.language
                    && !val.trim().is_empty()
                    && (overwrite || book.languages.is_empty())
                {
                    update.languages = Some(vec![val.trim().to_string()]);
                    epub_meta.language = Some(val.trim().to_string());
                    changed = true;
                }
                if selection.synopsis
                    && let Some(ref val) = research.synopsis
                    && !val.trim().is_empty()
                    && (overwrite
                        || book
                            .comments
                            .as_deref()
                            .map(|s| s.trim().chars().count())
                            .unwrap_or(0)
                            < 20)
                {
                    update.comments = Some(Some(val.trim().to_string()));
                    epub_meta.description = Some(val.trim().to_string());
                    changed = true;
                }
                if selection.tags
                    && !research.tags.is_empty()
                    && (overwrite || book.tags.is_empty())
                {
                    update.tags = Some(research.tags.clone());
                    epub_meta.subjects = Some(research.tags.clone());
                    changed = true;
                }

                let updated = if changed {
                    let rec = library
                        .set_metadata(book_id, update)
                        .await
                        .map_err(|e| IpcError::internal(e.to_string()))?;
                    let _ = library.write_metadata_opf(book_id).await;
                    rec
                } else {
                    book
                };

                if selection.polish_epub && changed {
                    polish_local_epub(&library, &updated, &epub_meta, None).await?;
                }
                Ok(updated)
            }
            Err((base_url, token)) => {
                let mut req = http
                    .post(format!("{base_url}/api/books/{book_id}/research/apply"))
                    .json(&serde_json::json!({
                        "research": research,
                        "selection": selection,
                    }));
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!(
                        "POST /api/books/{book_id}/research/apply returned {}",
                        resp.status()
                    )));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                let book_val = body.get("book").cloned().unwrap_or(body);
                serde_json::from_value(book_val).map_err(|e| IpcError::remote(e.to_string()))
            }
        }
    }

    /// Generates 1..=4 cover candidates (with rich screen-reader `alt_text`).
    pub async fn generate_book_cover(
        &self,
        book_id: i64,
        style: Option<CoverStylePreset>,
        backend: Option<CoverGenBackendChoice>,
        count: Option<u8>,
        seed: Option<u64>,
        brief: Option<CoverArtBrief>,
    ) -> Result<Vec<GeneratedCoverCandidate>, IpcError> {
        let (mode, http, cfg, injected) = {
            let guard = self.inner.read().await;
            let mode = match &guard.connection {
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
                BackendConnection::Local { library, state_dir } => {
                    Ok((Arc::clone(library), state_dir.clone()))
                }
                BackendConnection::Remote {
                    base_url,
                    bearer_token,
                } => Err((base_url.clone(), bearer_token.clone())),
            };
            (
                mode,
                guard.http.clone(),
                guard.ai_config.clone(),
                guard.cover_generator.clone(),
            )
        };

        match mode {
            Ok((library, state_dir)) => {
                let book = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let chosen_backend = backend.unwrap_or(cfg.cover_gen_backend);
                let req = CoverGenRequest {
                    title: book.title.clone(),
                    author: book
                        .authors
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "Unknown".to_string()),
                    series: book.series.clone(),
                    brief: brief.unwrap_or_default(),
                    style: style.unwrap_or_default(),
                    count: count.unwrap_or(1).clamp(1, 4),
                    seed,
                    config: CoverGenConfig {
                        backend: chosen_backend,
                        endpoint_url: cfg.cover_gen_url.clone(),
                        overlay_typography: true,
                        ..Default::default()
                    },
                };
                let generator: Arc<dyn CoverGenerator> = if let Some(g) = injected {
                    g
                } else if chosen_backend == CoverGenBackendChoice::Procedural {
                    Arc::new(AiCoverStudio::procedural_only())
                } else {
                    match OllamaClient::new(&cfg.ollama_url, std::time::Duration::from_secs(120))
                        .and_then(AiCoverStudio::default_with_ollama)
                    {
                        Ok(studio) => Arc::new(studio),
                        Err(_) => Arc::new(AiCoverStudio::procedural_only()),
                    }
                };
                let candidates = generator
                    .generate_covers(&req)
                    .await
                    .map_err(|e| IpcError::internal(format!("cover generation failed: {e}")))?;

                let dir = state_dir
                    .join(COVER_CANDIDATES_DIR)
                    .join(book_id.to_string());
                let _ = std::fs::create_dir_all(&dir);
                for cand in &candidates {
                    if let Some(ref b64) = cand.image_bytes_base64
                        && let Ok(bytes) = decode_base64_std(b64)
                    {
                        let _ = std::fs::write(dir.join(format!("{}.jpg", cand.candidate_id)), bytes);
                    }
                    if !cand.alt_text.trim().is_empty() {
                        let _ = std::fs::write(
                            dir.join(format!("{}.alt.txt", cand.candidate_id)),
                            cand.alt_text.trim(),
                        );
                    }
                }
                Ok(candidates)
            }
            Err((base_url, token)) => {
                let mut req = http
                    .post(format!("{base_url}/api/books/{book_id}/cover/generate"))
                    .json(&serde_json::json!({
                        "style": style,
                        "backend": backend,
                        "count": count,
                        "seed": seed,
                        "brief": brief,
                    }));
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!(
                        "POST /api/books/{book_id}/cover/generate returned {}",
                        resp.status()
                    )));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                let arr = body
                    .get("candidates")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([]));
                serde_json::from_value(arr).map_err(|e| IpcError::remote(e.to_string()))
            }
        }
    }

    /// Applies a generated or supplied cover image to a book, saving `cover_alt_text.txt` and
    /// optionally polishing the book's `.epub`.
    pub async fn apply_book_cover(
        &self,
        book_id: i64,
        candidate_id: Option<String>,
        image_bytes_base64: Option<String>,
        alt_text: Option<String>,
        polish_epub: Option<bool>,
    ) -> Result<BookRecord, IpcError> {
        let (mode, http) = {
            let guard = self.inner.read().await;
            let mode = match &guard.connection {
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
                BackendConnection::Local { library, state_dir } => {
                    Ok((Arc::clone(library), state_dir.clone()))
                }
                BackendConnection::Remote {
                    base_url,
                    bearer_token,
                } => Err((base_url.clone(), bearer_token.clone())),
            };
            (mode, guard.http.clone())
        };

        match mode {
            Ok((library, state_dir)) => {
                let book = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let dir = state_dir
                    .join(COVER_CANDIDATES_DIR)
                    .join(book_id.to_string());
                let (bytes, resolved_alt) = if let Some(ref cid) = candidate_id {
                    let safe = validate_simple_token(cid)?;
                    let bytes = std::fs::read(dir.join(format!("{safe}.jpg")))
                        .map_err(|_| IpcError::not_found(format!("candidate '{safe}' not found")))?;
                    let alt = alt_text
                        .or_else(|| std::fs::read_to_string(dir.join(format!("{safe}.alt.txt"))).ok())
                        .unwrap_or_default();
                    (bytes, alt)
                } else if let Some(ref b64) = image_bytes_base64 {
                    (decode_base64_std(b64)?, alt_text.unwrap_or_default())
                } else {
                    return Err(IpcError::invalid_input(
                        "either candidate_id or image_bytes_base64 is required",
                    ));
                };

                library
                    .set_cover_bytes(book_id, &bytes)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                if !resolved_alt.trim().is_empty() {
                    let book_dir = library.root().join(&book.path);
                    let _ = std::fs::create_dir_all(&book_dir);
                    let _ = std::fs::write(book_dir.join(COVER_ALT_TEXT_FILE), resolved_alt.trim());
                }
                let updated = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                if polish_epub.unwrap_or(false) {
                    polish_local_epub(&library, &updated, &EpubMetadataUpdate::default(), Some(&bytes))
                        .await?;
                }
                Ok(updated)
            }
            Err((base_url, token)) => {
                let mut req = http
                    .post(format!("{base_url}/api/books/{book_id}/cover/apply"))
                    .json(&serde_json::json!({
                        "candidate_id": candidate_id,
                        "image_bytes_base64": image_bytes_base64,
                        "alt_text": alt_text,
                        "polish_epub": polish_epub,
                    }));
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!(
                        "POST /api/books/{book_id}/cover/apply returned {}",
                        resp.status()
                    )));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                let book_val = body.get("book").cloned().unwrap_or(body);
                serde_json::from_value(book_val).map_err(|e| IpcError::remote(e.to_string()))
            }
        }
    }

    /// Reads the active [`A11yPreferences`].
    pub async fn get_a11y_preferences(&self) -> Result<A11yPreferences, IpcError> {
        Ok(self.inner.read().await.a11y_preferences.clone())
    }

    /// Validates and persists [`A11yPreferences`] (to `state_dir/a11y_preferences.json` when local).
    pub async fn set_a11y_preferences(
        &self,
        prefs: A11yPreferences,
    ) -> Result<A11yPreferences, IpcError> {
        let prefs = prefs.clamp();
        let mut guard = self.inner.write().await;
        if let BackendConnection::Local { ref state_dir, .. } = guard.connection {
            persist_a11y_prefs(state_dir, &prefs)?;
        }
        guard.a11y_preferences = prefs.clone();
        Ok(prefs)
    }

    /// Returns spoiler-safe glossary entries for a book (characters, terms, and pronunciations).
    pub async fn get_glossary_entries(
        &self,
        book_id: i64,
        max_chapter: Option<usize>,
    ) -> Result<Vec<GlossaryEntry>, IpcError> {
        let (mode, http) = {
            let guard = self.inner.read().await;
            let mode = match &guard.connection {
                BackendConnection::Disconnected => return Err(IpcError::not_connected()),
                BackendConnection::Local { library, state_dir } => {
                    Ok((Arc::clone(library), state_dir.clone()))
                }
                BackendConnection::Remote {
                    base_url,
                    bearer_token,
                } => Err((base_url.clone(), bearer_token.clone())),
            };
            (mode, guard.http.clone())
        };

        match mode {
            Ok((library, state_dir)) => {
                let book = library
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let mut entries = Vec::new();
                // Pull character cast & pronunciation glossary if stored in studio state.
                let cast_path = state_dir
                    .join("studio")
                    .join(book_id.to_string())
                    .join("cast.json");
                if let Ok(bytes) = std::fs::read(&cast_path)
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
                    && let Some(cast) = val.get("cast").and_then(|v| v.as_array())
                {
                    for member in cast {
                        if let Some(name) = member
                            .get("speaker")
                            .or_else(|| member.get("id"))
                            .and_then(|v| v.as_str())
                        {
                            let style = member
                                .get("style")
                                .and_then(|v| v.as_str())
                                .unwrap_or("character");
                            entries.push(GlossaryEntry {
                                term: name.to_string(),
                                definition: format!("Speaker profile ({style}) in '{}'", book.title),
                                pronunciation: None,
                                category: "character".to_string(),
                                chapter_index: Some(0),
                                spoiler_safe: true,
                            });
                        }
                    }
                }
                let pron_path = state_dir
                    .join("studio")
                    .join(book_id.to_string())
                    .join("pronunciations.json");
                if let Ok(bytes) = std::fs::read(&pron_path)
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
                    && let Some(map) = val.get("pronunciations").and_then(|v| v.as_object())
                {
                    for (term, reading) in map {
                        entries.push(GlossaryEntry {
                            term: term.clone(),
                            definition: format!("Pronounced '{}'", reading.as_str().unwrap_or("")),
                            pronunciation: reading.as_str().map(str::to_string),
                            category: "pronunciation".to_string(),
                            chapter_index: None,
                            spoiler_safe: true,
                        });
                    }
                }
                // Always include tags/series context entries as spoiler-safe reference entries.
                for tag in &book.tags {
                    if !tag.trim().is_empty() {
                        entries.push(GlossaryEntry {
                            term: tag.trim().to_string(),
                            definition: format!("Subject tag for '{}'", book.title),
                            pronunciation: None,
                            category: "topic".to_string(),
                            chapter_index: Some(0),
                            spoiler_safe: true,
                        });
                    }
                }
                if let Some(max_ch) = max_chapter {
                    entries.retain(|e| e.chapter_index.is_none_or(|c| c <= max_ch));
                }
                Ok(entries)
            }
            Err((base_url, token)) => {
                let url = match max_chapter {
                    Some(mc) => format!("{base_url}/api/books/{book_id}/fictionary?max_chapter={mc}"),
                    None => format!("{base_url}/api/books/{book_id}/fictionary"),
                };
                let mut req = http.get(url);
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!(
                        "GET /api/books/{book_id}/fictionary returned {}",
                        resp.status()
                    )));
                }
                let body: serde_json::Value = resp
                    .json()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                let mut out = Vec::new();
                if let Some(arr) = body.get("entries").and_then(|v| v.as_array()) {
                    for item in arr {
                        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let role = item
                            .get("role")
                            .and_then(|v| v.as_str())
                            .unwrap_or("character");
                        let first_seen = item
                            .get("first_seen_chapter")
                            .and_then(|v| v.as_u64())
                            .map(|c| c as usize);
                        let style = item.get("style").and_then(|v| v.as_str());
                        let def = match style {
                            Some(s) if !s.is_empty() => format!("{role} — {s}"),
                            _ => role.to_string(),
                        };
                        out.push(GlossaryEntry {
                            term: name.to_string(),
                            definition: def,
                            pronunciation: None,
                            category: "character".to_string(),
                            chapter_index: first_seen,
                            spoiler_safe: true,
                        });
                    }
                }
                Ok(out)
            }
        }
    }
}

fn validate_simple_token(raw: &str) -> Result<String, IpcError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(IpcError::invalid_input("invalid candidate_id"));
    }
    Ok(trimmed.to_string())
}

fn decode_base64_std(raw: &str) -> Result<Vec<u8>, IpcError> {
    let trimmed = raw.trim();
    let payload = trimmed
        .split_once(";base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let mut out = Vec::with_capacity(payload.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in payload.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(IpcError::invalid_input("invalid base64 character")),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn build_local_book_snapshot(book: &BookRecord) -> BookMetadataSnapshot {
    let pub_year = book.pubdate.as_deref().and_then(|raw| {
        let mut digits = String::new();
        for ch in raw.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                if digits.len() == 4 {
                    if let Ok(year) = digits.parse::<i32>()
                        && (1000..=2100).contains(&year)
                    {
                        return Some(year);
                    }
                    digits.remove(0);
                }
            } else {
                digits.clear();
            }
        }
        None
    });
    let excerpt = book
        .formats
        .iter()
        .find(|f| {
            matches!(
                f.format.to_ascii_uppercase().as_str(),
                "EPUB" | "HTML" | "HTM" | "XHTML" | "TXT" | "MD"
            )
        })
        .and_then(|f| parse_file(&f.path, None).ok())
        .map(|doc| {
            let mut text = String::new();
            for ch in doc.chapters {
                let t = ch.text.trim();
                if !t.is_empty() {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(t);
                    if text.chars().count() >= MAX_EXCERPT_CHARS {
                        break;
                    }
                }
            }
            text.chars().take(MAX_EXCERPT_CHARS).collect::<String>()
        })
        .filter(|s| !s.trim().is_empty());

    BookMetadataSnapshot {
        id: book.id,
        title: book.title.clone(),
        authors: book.authors.clone(),
        series: book.series.clone(),
        series_index: if book.series.is_some() {
            Some(book.series_index as f32)
        } else {
            None
        },
        publisher: book.publisher.clone(),
        pub_year,
        isbn: book
            .identifiers
            .get("isbn")
            .or_else(|| book.identifiers.get("ISBN"))
            .cloned(),
        language: book.languages.first().cloned(),
        synopsis: book.comments.clone(),
        tags: book.tags.clone(),
        has_cover: book.has_cover,
        excerpt,
    }
}

async fn polish_local_epub(
    library: &Library,
    book: &BookRecord,
    meta: &EpubMetadataUpdate,
    cover_jpeg: Option<&[u8]>,
) -> Result<bool, IpcError> {
    let Some(epub_fmt) = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
    else {
        return Ok(false);
    };
    let bytes = std::fs::read(&epub_fmt.path).map_err(|e| IpcError::internal(e.to_string()))?;
    let polished = polish_epub_bytes(&bytes, meta, cover_jpeg)
        .map_err(|e| IpcError::internal(format!("EPUB polish failed: {e}")))?;
    library
        .attach_format_bytes(book.id, "EPUB", &polished, true)
        .await
        .map_err(|e| IpcError::internal(e.to_string()))?;
    Ok(true)
}

fn load_a11y_prefs(state_dir: &Path) -> Option<A11yPreferences> {
    let bytes = std::fs::read(state_dir.join(A11Y_PREFS_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn persist_a11y_prefs(state_dir: &Path, prefs: &A11yPreferences) -> Result<(), IpcError> {
    std::fs::create_dir_all(state_dir).map_err(|e| IpcError::internal(e.to_string()))?;
    let bytes =
        serde_json::to_vec_pretty(prefs).map_err(|e| IpcError::internal(e.to_string()))?;
    std::fs::write(state_dir.join(A11Y_PREFS_FILE), bytes)
        .map_err(|e| IpcError::internal(e.to_string()))
}

async fn load_local_book_document(library: &Library, book_id: i64) -> Result<Document, IpcError> {
    const READABLE_PRIORITY: &[&str] = &["EPUB", "HTML", "HTM", "XHTML", "TXT", "MD", "FB2"];

    let record = library
        .get_book(book_id)
        .await
        .map_err(|e| IpcError::not_found(e.to_string()))?;
    let format = READABLE_PRIORITY
        .iter()
        .find_map(|pref| {
            record
                .formats
                .iter()
                .find(|f| f.format.eq_ignore_ascii_case(pref))
        })
        .or_else(|| record.formats.first())
        .ok_or_else(|| IpcError::not_found(format!("book {book_id} has no attached formats")))?;
    let parse_path = format.path.clone();
    tokio::task::spawn_blocking(move || parse_file(&parse_path, None))
        .await
        .map_err(|e| IpcError::internal(format!("parse task failed: {e}")))?
        .map_err(|e| IpcError::internal(format!("parse format failed: {e}")))
}

fn load_ai_config(state_dir: &Path) -> Option<AiRuntimeConfig> {
    let bytes = std::fs::read(state_dir.join(AI_CONFIG_FILE)).ok()?;
    let cfg: AiRuntimeConfig = serde_json::from_slice(&bytes).ok()?;
    cfg.validate().ok().map(|()| cfg)
}

fn persist_ai_config(state_dir: &Path, cfg: &AiRuntimeConfig) -> Result<(), IpcError> {
    std::fs::create_dir_all(state_dir).map_err(|e| IpcError::internal(e.to_string()))?;
    let bytes =
        serde_json::to_vec_pretty(cfg).map_err(|e| IpcError::internal(e.to_string()))?;
    std::fs::write(state_dir.join(AI_CONFIG_FILE), bytes)
        .map_err(|e| IpcError::internal(e.to_string()))
}

fn ensure_default_aha_voice(voices: &mut Vec<VoiceProfileDto>) {
    if !voices.iter().any(|v| {
        v.id == DEFAULT_DESIGN_VOICE_ID || v.id == DEFAULT_AHA_PROFILE_ID || v.is_default_aha
    }) {
        voices.push(resolve_voice_or_default_design(None, voices));
    }
}

/// Public masked projection of a saved media server connection for Tauri IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TauriMediaServerDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub has_token: bool,
    pub api_token_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub sync_direction: SyncDirection,
    pub enabled: bool,
}

impl From<&MediaServerConfig> for TauriMediaServerDto {
    fn from(c: &MediaServerConfig) -> Self {
        let trimmed = c.api_token.trim();
        let (has_token, api_token_preview) = if trimmed.is_empty() {
            (false, String::new())
        } else {
            let chars: Vec<char> = trimmed.chars().collect();
            if chars.len() <= 4 {
                (true, "••••".to_string())
            } else {
                let tail: String = chars[chars.len() - 4..].iter().collect();
                (true, format!("••••{tail}"))
            }
        };
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            kind: c.kind.as_str().to_string(),
            base_url: c.base_url.clone(),
            has_token,
            api_token_preview,
            user_id: c.user_id.clone(),
            sync_direction: c.sync_direction,
            enabled: c.enabled,
        }
    }
}

/// Input payload for saving a media server connection via Tauri IPC.
#[derive(Debug, Clone, Deserialize)]
pub struct SaveMediaServerIpcRequest {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_token: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub sync_direction: SyncDirection,
}

/// Result returned by `set_ui_language`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiLanguageResponse {
    pub lang: String,
    pub direction: String,
    pub strings: std::collections::BTreeMap<String, String>,
}

/// Result returned by `export_library_catalog`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogExportResponse {
    pub format: String,
    pub bytes_base64: String,
    pub byte_len: usize,
}

fn parse_tauri_engine(raw: Option<&str>, fallback: TtsEngineChoice) -> Result<TtsEngineChoice, IpcError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(fallback);
    };
    match s.to_ascii_lowercase().as_str() {
        "omnivoice" => Ok(TtsEngineChoice::OmniVoice),
        "qwen3_tts_1_7b" | "qwen3-tts-1.7b" | "qwen3_1_7b" => Ok(TtsEngineChoice::Qwen3Tts1_7B),
        "qwen3_tts_0_6b" | "qwen3-tts-0.6b" | "qwen3_0_6b" => Ok(TtsEngineChoice::Qwen3Tts0_6B),
        "kokoro_82m" | "kokoro-82m" | "kokoro" => Ok(TtsEngineChoice::Kokoro82M),
        other => Err(IpcError::invalid_input(format!(
            "unsupported TTS engine '{other}'"
        ))),
    }
}

impl AppController {
    fn tauri_voice_dir(state_dir: &Path, voice_id: &str) -> PathBuf {
        state_dir.join("user_voices").join(voice_id)
    }

    pub async fn create_cloned_voice(
        &self,
        req: CreateClonedVoiceRequest,
    ) -> Result<ClonedVoiceSummary, IpcError> {
        if req.name.trim().is_empty() {
            return Err(IpcError::invalid_input("voice name is required"));
        }
        if req.samples.is_empty() {
            return Err(IpcError::invalid_input("at least one sample is required"));
        }
        let mut decoded: Vec<DecodedVoiceSample> = Vec::with_capacity(req.samples.len());
        for s in &req.samples {
            decoded.push(decode_voice_sample_input(s).map_err(|e| IpcError::invalid_input(e.to_string()))?);
        }
        let combined = combine_voice_samples(&decoded, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
            .map_err(|e| IpcError::invalid_input(e.to_string()))?;

        let mut guard = self.inner.write().await;
        let state_dir = match &guard.connection {
            BackendConnection::Local { state_dir, .. } => state_dir.clone(),
            _ => std::env::temp_dir().join("calibre-tauri-state"),
        };
        let voice_id = format!("user-{}", Uuid::new_v4().simple());
        let dir = Self::tauri_voice_dir(&state_dir, &voice_id);
        let samples_dir = dir.join("samples");
        std::fs::create_dir_all(&samples_dir).map_err(|e| IpcError::internal(e.to_string()))?;
        let composite_path = dir.join("composite.wav");
        std::fs::write(&composite_path, &combined.wav_bytes)
            .map_err(|e| IpcError::internal(e.to_string()))?;

        let mut sample_paths = Vec::with_capacity(decoded.len());
        for (idx, d) in decoded.iter().enumerate() {
            let sp = samples_dir.join(format!("{idx}.wav"));
            std::fs::write(&sp, encode_wav_pcm16_mono(&d.samples, d.sample_rate))
                .map_err(|e| IpcError::internal(e.to_string()))?;
            sample_paths.push(sp.display().to_string());
        }

        let summary = ClonedVoiceSummary {
            id: voice_id.clone(),
            name: req.name.trim().to_string(),
            description: req.description,
            language: req.language,
            supported_engines: req.engine_target.supported_engines(),
            sample_count: combined.sample_count,
            total_duration_secs: combined.total_duration_secs,
            is_user_created: true,
            is_default: req.set_as_default,
            sample_path: composite_path.display().to_string(),
            transcript: combined.transcript,
            sha256: combined.sha256,
        };
        if req.set_as_default {
            guard.ai_config.default_voice_id = voice_id;
        }
        guard.user_voices.push((summary.clone(), sample_paths));
        Ok(summary)
    }

    pub async fn add_voice_sample(
        &self,
        voice_id: String,
        sample: VoiceSampleInput,
    ) -> Result<ClonedVoiceSummary, IpcError> {
        let new_decoded =
            decode_voice_sample_input(&sample).map_err(|e| IpcError::invalid_input(e.to_string()))?;
        let mut guard = self.inner.write().await;
        let state_dir = match &guard.connection {
            BackendConnection::Local { state_dir, .. } => state_dir.clone(),
            _ => std::env::temp_dir().join("calibre-tauri-state"),
        };
        let Some((summary, paths)) = guard
            .user_voices
            .iter_mut()
            .find(|(v, _)| v.id == voice_id)
        else {
            return Err(IpcError::not_found(format!("voice '{voice_id}' not found")));
        };
        let samples_dir = Self::tauri_voice_dir(&state_dir, &voice_id).join("samples");
        std::fs::create_dir_all(&samples_dir).map_err(|e| IpcError::internal(e.to_string()))?;
        let sp = samples_dir.join(format!("{}.wav", paths.len()));
        std::fs::write(&sp, encode_wav_pcm16_mono(&new_decoded.samples, new_decoded.sample_rate))
            .map_err(|e| IpcError::internal(e.to_string()))?;
        paths.push(sp.display().to_string());

        let mut all_decoded = Vec::with_capacity(paths.len());
        for p in paths.iter() {
            let raw = std::fs::read(p).map_err(|e| IpcError::internal(e.to_string()))?;
            let (pcm, sr) =
                decode_wav_mono(&raw).map_err(|e| IpcError::internal(e.to_string()))?;
            all_decoded.push(DecodedVoiceSample {
                label: "sample".to_string(),
                samples: pcm,
                sample_rate: sr,
                transcript: None,
            });
        }
        let combined = combine_voice_samples(&all_decoded, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
            .map_err(|e| IpcError::internal(e.to_string()))?;
        std::fs::write(&summary.sample_path, &combined.wav_bytes)
            .map_err(|e| IpcError::internal(e.to_string()))?;
        summary.sample_count = combined.sample_count;
        summary.total_duration_secs = combined.total_duration_secs;
        summary.sha256 = combined.sha256;
        Ok(summary.clone())
    }

    pub async fn preview_cloned_voice(
        &self,
        voice_id: String,
        text: Option<String>,
        engine: Option<String>,
        language: Option<String>,
    ) -> Result<String, IpcError> {
        let guard = self.inner.read().await;
        let fallback_engine = guard.ai_config.tts_engine;
        let (ref_path, ref_text, lang) = guard
            .user_voices
            .iter()
            .find(|(v, _)| v.id == voice_id)
            .map(|(v, _)| (PathBuf::from(&v.sample_path), Some(v.transcript.clone()), v.language.clone()))
            .ok_or_else(|| IpcError::not_found(format!("voice '{voice_id}' not found")))?;
        drop(guard);

        let eng = parse_tauri_engine(engine.as_deref(), fallback_engine)?;
        let txt = text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Previewing your cloned reading voice.");
        let use_lang = language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&lang);
        let wav = synthesize_cloned_voice_wav(
            txt,
            &ref_path,
            ref_text.as_deref(),
            eng,
            use_lang,
            None,
        )
        .await
        .map_err(|e| IpcError::internal(e.to_string()))?;
        Ok(BASE64_STD.encode(wav))
    }

    pub async fn delete_cloned_voice(&self, voice_id: String) -> Result<bool, IpcError> {
        let mut guard = self.inner.write().await;
        let before = guard.user_voices.len();
        guard.user_voices.retain(|(v, _)| v.id != voice_id);
        Ok(guard.user_voices.len() < before)
    }

    pub async fn list_media_servers(&self) -> Result<Vec<TauriMediaServerDto>, IpcError> {
        let guard = self.inner.read().await;
        Ok(guard.media_servers.iter().map(TauriMediaServerDto::from).collect())
    }

    pub async fn save_media_server(
        &self,
        req: SaveMediaServerIpcRequest,
    ) -> Result<TauriMediaServerDto, IpcError> {
        let kind: MediaServerKind = req
            .kind
            .parse()
            .map_err(|e: calibre_devices::MediaServerError| IpcError::invalid_input(e.to_string()))?;
        if req.name.trim().is_empty() || req.base_url.trim().is_empty() {
            return Err(IpcError::invalid_input("name and base_url are required"));
        }
        let cfg = MediaServerConfig {
            id: format!("ms-{}", Uuid::new_v4().simple()),
            name: req.name.trim().to_string(),
            kind,
            base_url: req.base_url.trim().trim_end_matches('/').to_string(),
            api_token: req.api_token.trim().to_string(),
            user_id: req.user_id.filter(|s| !s.trim().is_empty()),
            sync_direction: req.sync_direction,
            enabled: true,
        };
        let dto = TauriMediaServerDto::from(&cfg);
        self.inner.write().await.media_servers.push(cfg);
        Ok(dto)
    }

    pub async fn sync_media_server(
        &self,
        server_id: String,
    ) -> Result<MediaSyncReport, IpcError> {
        let guard = self.inner.read().await;
        let cfg = guard
            .media_servers
            .iter()
            .find(|s| s.id == server_id)
            .cloned()
            .ok_or_else(|| IpcError::not_found(format!("media server '{server_id}' not found")))?;
        let (lib, state_dir) = match &guard.connection {
            BackendConnection::Local { library, state_dir } => {
                (Arc::clone(library), state_dir.clone())
            }
            _ => return Err(IpcError::not_connected()),
        };
        drop(guard);

        let connector = build_connector(&cfg);
        let mut store = AnchorStore::open(state_dir.join(ANCHORS_FILE))
            .map_err(|e| IpcError::internal(e.to_string()))?;
        let engine = MediaSyncEngine::new(cfg.sync_direction);
        engine
            .sync_all_libraries(
                connector.as_ref(),
                &lib,
                &mut store,
                Utc::now().timestamp_millis(),
            )
            .await
            .map_err(|e| IpcError::remote(e.to_string()))
    }

    pub async fn list_world_languages(&self) -> Result<Vec<LanguageSpec>, IpcError> {
        Ok(WORLD_LANGUAGES.to_vec())
    }

    pub async fn translate_book_passage(
        &self,
        text: String,
        target_lang: String,
        model: Option<String>,
        include_furigana: Option<bool>,
        include_vocalization: Option<bool>,
        preserve_cantillation: Option<bool>,
    ) -> Result<TranslationResponse, IpcError> {
        if text.trim().is_empty() || target_lang.trim().is_empty() {
            return Err(IpcError::invalid_input("text and target_lang are required"));
        }
        let req = TranslationRequest {
            text,
            source_lang: None,
            target_lang,
            include_furigana: include_furigana.unwrap_or(false),
            include_vocalization: include_vocalization.unwrap_or(false),
            preserve_cantillation: preserve_cantillation.unwrap_or(false),
            preserve_tones: true,
            context: None,
        };
        let translator_opt = self.inner.read().await.translator.clone();
        if let Some(translator) = translator_opt {
            return translator
                .translate(&req)
                .await
                .map_err(|e| IpcError::remote(e.to_string()));
        }
        let use_model = model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_GEMINI_MODEL);
        let translator = GeminiTranslator::from_env()
            .map_err(|e| IpcError::invalid_input(e.to_string()))?
            .with_model(use_model);
        translator
            .translate(&req)
            .await
            .map_err(|e| IpcError::remote(e.to_string()))
    }

    pub async fn set_ui_language(&self, lang: String) -> Result<UiLanguageResponse, IpcError> {
        let trimmed = lang.trim();
        let bundle = builtin_locale_bundle(trimmed)
            .or_else(|| builtin_locale_bundle("en"))
            .ok_or_else(|| IpcError::internal("built-in locale missing"))?;
        self.inner.write().await.ui_language = bundle.lang.clone();
        Ok(UiLanguageResponse {
            lang: bundle.lang,
            direction: format!("{:?}", bundle.direction).to_ascii_lowercase(),
            strings: bundle.strings,
        })
    }

    pub async fn get_tag_browser_tree(&self) -> Result<Vec<TagBrowserCategory>, IpcError> {
        let lib = match &self.inner.read().await.connection {
            BackendConnection::Local { library, .. } => Arc::clone(library),
            _ => return Err(IpcError::not_connected()),
        };
        build_tag_browser_tree(&lib)
            .await
            .map_err(|e| IpcError::internal(e.to_string()))
    }

    pub async fn export_library_catalog(
        &self,
        format: String,
    ) -> Result<CatalogExportResponse, IpcError> {
        let lib = match &self.inner.read().await.connection {
            BackendConnection::Local { library, .. } => Arc::clone(library),
            _ => return Err(IpcError::not_connected()),
        };
        let fmt = format.trim().to_ascii_lowercase();
        let bytes = match fmt.as_str() {
            "csv" => export_catalog_csv(&lib)
                .await
                .map_err(|e| IpcError::internal(e.to_string()))?
                .into_bytes(),
            "bibtex" | "bib" => export_catalog_bibtex(&lib)
                .await
                .map_err(|e| IpcError::internal(e.to_string()))?
                .into_bytes(),
            "xml" => export_catalog_xml(&lib)
                .await
                .map_err(|e| IpcError::internal(e.to_string()))?
                .into_bytes(),
            "epub" => export_catalog_epub(&lib, "Calibre Library Catalog")
                .await
                .map_err(|e| IpcError::internal(e.to_string()))?,
            other => return Err(IpcError::invalid_input(format!("unsupported catalog format '{other}'"))),
        };
        let byte_len = bytes.len();
        Ok(CatalogExportResponse {
            format: fmt,
            bytes_base64: BASE64_STD.encode(bytes),
            byte_len,
        })
    }

    pub async fn check_library_health(&self) -> Result<LibraryHealthReport, IpcError> {
        let lib = match &self.inner.read().await.connection {
            BackendConnection::Local { library, .. } => Arc::clone(library),
            _ => return Err(IpcError::not_connected()),
        };
        check_library(&lib)
            .await
            .map_err(|e| IpcError::internal(e.to_string()))
    }

    /// Discover existing Python Calibre libraries strictly read-only.
    pub async fn discover_python_calibre_libraries(
        &self,
        home_dir: Option<String>,
        config_dir: Option<String>,
    ) -> Result<Vec<DiscoveredCalibreLibrary>, IpcError> {
        let home_pb = home_dir.as_deref().map(PathBuf::from);
        let config_pb = config_dir.as_deref().map(PathBuf::from);
        Ok(
            device_discover_python_calibre_libraries(home_pb.as_deref(), config_pb.as_deref())
                .await,
        )
    }

    /// Create a verified single-file `.calibre-backup.db` full backup of the active local library.
    pub async fn create_full_db_backup(
        &self,
        out_path: String,
        include_state: Option<bool>,
        include_voices: Option<bool>,
        notes: Option<String>,
    ) -> Result<FullBackupReport, IpcError> {
        let (lib, state_dir) = match &self.inner.read().await.connection {
            BackendConnection::Local { library, .. } => (
                Arc::clone(library),
                Some(library.root().join(".calibre-rs-state")),
            ),
            _ => return Err(IpcError::not_connected()),
        };
        let out_pb = PathBuf::from(out_path);
        if let Some(parent) = out_pb.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| IpcError::internal(e.to_string()))?;
        }
        let include_state_dir = if include_state.unwrap_or(true) {
            state_dir.filter(|p| p.is_dir())
        } else {
            None
        };
        device_create_full_db_backup(
            lib.root(),
            &out_pb,
            &FullBackupOptions {
                include_state_dir,
                include_user_voices: include_voices.unwrap_or(true),
                exclude_secrets: true,
                compress_blobs: true,
                notes,
            },
        )
        .await
        .map_err(|e| IpcError::internal(e.to_string()))
    }

    /// Verify and restore a `.calibre-backup.db` archive into target directories.
    pub async fn restore_full_db_backup(
        &self,
        backup_path: String,
        target_library_dir: String,
        target_state_dir: Option<String>,
        overwrite: Option<bool>,
    ) -> Result<FullRestoreReport, IpcError> {
        let state_pb = target_state_dir.as_deref().map(PathBuf::from);
        device_restore_full_db_backup(
            Path::new(&backup_path),
            Path::new(&target_library_dir),
            state_pb.as_deref(),
            overwrite.unwrap_or(false),
        )
        .await
        .map_err(|e| IpcError::internal(e.to_string()))
    }

    /// Soft-delete a book by moving it to `.caltrash/` (or `DELETE /api/books/{id}` remotely).
    pub async fn move_book_to_trash(&self, book_id: i64) -> Result<TrashedBook, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                db_move_book_to_trash(&lib, book_id)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.delete(&url);
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<TrashedBook>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }

    /// List soft-deleted books currently in trash (or `GET /api/trash` remotely).
    pub async fn list_trash(&self) -> Result<Vec<TrashedBook>, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                db_list_trash(&lib)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                #[derive(Deserialize)]
                struct RemoteTrashList {
                    books: Vec<TrashedBook>,
                }
                let http = guard.http.clone();
                let url = format!("{base_url}/api/trash");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.get(&url);
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                let parsed = resp
                    .json::<RemoteTrashList>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))?;
                Ok(parsed.books)
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }

    /// Restore a soft-deleted book from `.caltrash/` (or `POST /api/books/{id}/restore` remotely).
    pub async fn restore_book_from_trash(&self, book_id: i64) -> Result<BookRecord, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                db_restore_book_from_trash(&lib, book_id)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}/restore");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.post(&url);
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<BookRecord>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }

    /// Apply a metadata patch across multiple books (or `POST /api/books/bulk-edit` remotely).
    pub async fn bulk_edit_books(
        &self,
        book_ids: Vec<i64>,
        patch: BulkMetadataPatch,
    ) -> Result<BulkEditIpcResponse, IpcError> {
        if book_ids.is_empty() {
            return Err(IpcError::invalid_input("book_ids cannot be empty"));
        }
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                let books = bulk_edit_metadata(&lib, &book_ids, &patch)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                let updated = books.len();
                Ok(BulkEditIpcResponse { updated, books })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                #[derive(Serialize)]
                struct RemoteBulkPayload {
                    book_ids: Vec<i64>,
                    #[serde(flatten)]
                    patch: BulkMetadataPatch,
                }
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/bulk-edit");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.post(&url).json(&RemoteBulkPayload { book_ids, patch });
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<BulkEditIpcResponse>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }

    /// Convert a book's source format to a target format (`EPUB`, `TXT`, `MD`, `HTML`) and attach it.
    pub async fn convert_book_format(
        &self,
        book_id: i64,
        source_format: Option<String>,
        target_format: String,
        options: Option<ConvertOptions>,
        replace: Option<bool>,
    ) -> Result<ConvertBookIpcResponse, IpcError> {
        let target_fmt = sanitize_format_token(&target_format)?;
        let do_replace = replace.unwrap_or(true);
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                let book = lib
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let (src_fmt, src_path) =
                    resolve_local_source_format(&lib, &book, source_format.as_deref())?;
                let opts = options.unwrap_or_default();
                let target_task = target_fmt.clone();
                let converted = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, IpcError> {
                    let parsed = parse_file(&src_path, None)
                        .map_err(|e| IpcError::internal(format!("parse failed: {e}")))?;
                    let doc = apply_convert_options(parsed, &opts)
                        .map_err(|e| IpcError::invalid_input(format!("convert options: {e}")))?;
                    render_ipc_target_format(&doc, &target_task)
                })
                .await
                .map_err(|e| IpcError::internal(e.to_string()))??;
                let size_bytes = converted.len();
                lib.attach_format_bytes(book_id, &target_fmt, &converted, do_replace)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                Ok(ConvertBookIpcResponse {
                    book_id,
                    source_format: src_fmt,
                    target_format: target_fmt,
                    size_bytes,
                })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                #[derive(Serialize)]
                struct RemoteConvertPayload {
                    #[serde(skip_serializing_if = "Option::is_none")]
                    source_format: Option<String>,
                    target_format: String,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    options: Option<ConvertOptions>,
                    replace: bool,
                }
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}/convert");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.post(&url).json(&RemoteConvertPayload {
                    source_format,
                    target_format: target_fmt,
                    options,
                    replace: do_replace,
                });
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<ConvertBookIpcResponse>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }

    /// Polish a book's EPUB with full [`PolishOptions`] (or `POST /api/books/{id}/polish` remotely).
    pub async fn polish_book_epub(
        &self,
        book_id: i64,
        options: PolishOptions,
    ) -> Result<PolishBookIpcResponse, IpcError> {
        let guard = self.inner.read().await;
        match &guard.connection {
            BackendConnection::Local { library, .. } => {
                let lib = Arc::clone(library);
                drop(guard);
                let book = lib
                    .get_book(book_id)
                    .await
                    .map_err(|e| IpcError::not_found(e.to_string()))?;
                let epub_info = book
                    .formats
                    .iter()
                    .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
                    .ok_or_else(|| {
                        IpcError::not_found(format!("book {book_id} has no EPUB format"))
                    })?;
                let epub_path = safe_book_asset_path(lib.root(), &book.path, &epub_info.path)?;
                let raw = std::fs::read(&epub_path).map_err(|e| IpcError::internal(e.to_string()))?;
                let (polished, report) = polish_epub_with_options(&raw, &options)
                    .map_err(|e| IpcError::invalid_input(format!("EPUB polish failed: {e}")))?;
                let size_bytes = polished.len();
                lib.attach_format_bytes(book_id, "EPUB", &polished, true)
                    .await
                    .map_err(|e| IpcError::internal(e.to_string()))?;
                Ok(PolishBookIpcResponse {
                    book_id,
                    size_bytes,
                    report,
                })
            }
            BackendConnection::Remote {
                base_url,
                bearer_token,
            } => {
                let http = guard.http.clone();
                let url = format!("{base_url}/api/books/{book_id}/polish");
                let token = bearer_token.clone();
                drop(guard);
                let mut req = http.post(&url).json(&options);
                if let Some(tok) = token {
                    req = req.bearer_auth(tok);
                }
                let resp = req.send().await.map_err(|e| IpcError::remote(e.to_string()))?;
                if !resp.status().is_success() {
                    return Err(IpcError::remote(format!("HTTP {}", resp.status())));
                }
                resp.json::<PolishBookIpcResponse>()
                    .await
                    .map_err(|e| IpcError::remote(e.to_string()))
            }
            BackendConnection::Disconnected => Err(IpcError::not_connected()),
        }
    }
}

/// Response returned by `bulk_edit_books`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkEditIpcResponse {
    pub updated: usize,
    pub books: Vec<BookRecord>,
}

/// Response returned by `convert_book_format`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertBookIpcResponse {
    pub book_id: i64,
    pub source_format: String,
    pub target_format: String,
    pub size_bytes: usize,
}

/// Response returned by `polish_book_epub`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolishBookIpcResponse {
    pub book_id: i64,
    pub size_bytes: usize,
    pub report: PolishReport,
}

const IPC_READABLE_FORMAT_PRIORITY: &[&str] = &["EPUB", "AZW3", "MOBI", "FB2", "HTML", "MD", "TXT"];

fn sanitize_format_token(raw: &str) -> Result<String, IpcError> {
    let clean = raw.trim().to_ascii_uppercase();
    if clean.is_empty()
        || clean.len() > 16
        || !clean.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(IpcError::invalid_input(format!(
            "invalid format token '{raw}'"
        )));
    }
    Ok(clean)
}

fn safe_book_asset_path(root: &Path, book_rel: &str, file_rel: &Path) -> Result<PathBuf, IpcError> {
    let book_dir = root.join(book_rel);
    let candidate = root.join(file_rel);
    let canon_root = std::fs::canonicalize(root).map_err(|e| IpcError::internal(e.to_string()))?;
    let canon_file = std::fs::canonicalize(file_rel)
        .or_else(|_| std::fs::canonicalize(&candidate))
        .or_else(|_| std::fs::canonicalize(book_dir.join(file_rel)))
        .map_err(|e| IpcError::not_found(format!("format file missing: {e}")))?;
    if !canon_file.starts_with(&canon_root) {
        return Err(IpcError::invalid_input("format path escapes library root"));
    }
    Ok(canon_file)
}

fn resolve_local_source_format(
    lib: &Library,
    book: &BookRecord,
    requested: Option<&str>,
) -> Result<(String, PathBuf), IpcError> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let wanted = sanitize_format_token(raw)?;
        let info = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(&wanted))
            .ok_or_else(|| {
                IpcError::not_found(format!("book {} has no format {wanted}", book.id))
            })?;
        let path = safe_book_asset_path(lib.root(), &book.path, &info.path)?;
        return Ok((info.format.to_ascii_uppercase(), path));
    }
    for preferred in IPC_READABLE_FORMAT_PRIORITY {
        if let Some(info) = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(preferred))
        {
            let path = safe_book_asset_path(lib.root(), &book.path, &info.path)?;
            return Ok((info.format.to_ascii_uppercase(), path));
        }
    }
    Err(IpcError::not_found(format!(
        "no convertible source format for book {}",
        book.id
    )))
}

fn render_ipc_target_format(doc: &Document, target_fmt: &str) -> Result<Vec<u8>, IpcError> {
    match target_fmt {
        "EPUB" => write_epub_bytes(doc)
            .map_err(|e| IpcError::internal(format!("EPUB write failed: {e}"))),
        "TXT" => Ok(write_text(doc).into_bytes()),
        "MD" | "MARKDOWN" => {
            let mut out = format!("# {}\n\n", doc.title);
            for ch in &doc.chapters {
                if !ch.title.trim().is_empty() {
                    out.push_str(&format!("## {}\n\n", ch.title));
                }
                for b in &ch.blocks {
                    match b.kind {
                        BlockKind::Heading => out.push_str(&format!("### {}\n\n", b.text)),
                        BlockKind::SceneBreak => out.push_str("---\n\n"),
                        BlockKind::Note => out.push_str(&format!("> {}\n\n", b.text)),
                        _ => {
                            out.push_str(&b.text);
                            out.push_str("\n\n");
                        }
                    }
                }
            }
            Ok(out.into_bytes())
        }
        "HTML" | "HTM" | "XHTML" => {
            let mut out = format!(
                "<!DOCTYPE html>\n<html lang=\"{}\">\n<head><meta charset=\"utf-8\"/><title>{}</title></head>\n<body>\n<h1>{}</h1>\n",
                escape_xml(&doc.language),
                escape_xml(&doc.title),
                escape_xml(&doc.title),
            );
            for ch in &doc.chapters {
                out.push_str("<section>\n");
                if !ch.title.trim().is_empty() {
                    out.push_str(&format!("<h2>{}</h2>\n", escape_xml(&ch.title)));
                }
                for b in &ch.blocks {
                    match b.kind {
                        BlockKind::Heading => {
                            out.push_str(&format!("<h3>{}</h3>\n", escape_xml(&b.text)));
                        }
                        BlockKind::SceneBreak => out.push_str("<hr/>\n"),
                        BlockKind::Note => {
                            out.push_str(&format!("<aside>{}</aside>\n", escape_xml(&b.text)));
                        }
                        _ => {
                            out.push_str(&format!("<p>{}</p>\n", escape_xml(&b.text)));
                        }
                    }
                }
                out.push_str("</section>\n");
            }
            out.push_str("</body>\n</html>\n");
            Ok(out.into_bytes())
        }
        other => Err(IpcError::invalid_input(format!(
            "unsupported conversion target format '{other}' (supported: EPUB, TXT, MD, HTML)"
        ))),
    }
}

fn map_studio_error(err: StudioError) -> IpcError {
    match err {
        StudioError::UnknownChunk(id) => IpcError::not_found(format!("unknown chunk '{id}'")),
        other => IpcError::invalid_input(other.to_string()),
    }
}

fn remote_chunk_to_cue_node(val: &serde_json::Value) -> Option<CueNode> {
    let chunk_id = val.get("chunk_id")?.as_str()?.to_string();
    let speaker = val
        .get("speaker")
        .and_then(|v| v.as_str())
        .unwrap_or("narrator")
        .to_string();
    let mood = val
        .get("mood")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<Mood>().ok())
        .unwrap_or(Mood::Neutral);
    let intensity = val
        .get("intensity")
        .and_then(|v| v.as_u64())
        .unwrap_or(2) as u8;
    let pace = val
        .get("pace")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<Pace>().ok())
        .unwrap_or(Pace::Normal);
    let pause_ms = val
        .get("pause_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(300) as u32;
    let status = val
        .get("status")
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_value::<ChunkStatus>(serde_json::json!(s)).ok())
        .unwrap_or(ChunkStatus::Pending);
    let takes: Vec<TakeVersion> = val
        .get("takes")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let active_take = val
        .get("active_take_index")
        .or_else(|| val.get("active_take"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let text = val
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let scene = val
        .get("scene")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Some(CueNode {
        chunk_id: chunk_id.clone(),
        chapter_index: val
            .get("chapter_index")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize,
        chapter_title: val
            .get("chapter_title")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        scene: scene.clone(),
        index: val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
        is_dialogue: !speaker.eq_ignore_ascii_case("narrator"),
        turn: String::new(),
        text,
        source_start: 0,
        source_end: 0,
        source_utf16_start: 0,
        source_utf16_end: 0,
        cue: CueSpec {
            id: chunk_id,
            scene,
            speaker,
            mood,
            intensity,
            pace,
            pause_ms,
            uncertain: val
                .get("uncertain")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            text_override: None,
        },
        status,
        reason: String::new(),
        takes,
        active_take,
        user_override: false,
    })
}

fn parse_remote_snapshot(job_id: &str, body: serde_json::Value) -> Result<StudioSnapshot, IpcError> {
    if let Ok(snapshot) = serde_json::from_value::<StudioSnapshot>(body.clone()) {
        return Ok(snapshot);
    }
    let undo_depth = body
        .get("undo_depth")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let redo_depth = body
        .get("redo_depth")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    let cues: Vec<CueNode> = if let Some(chunks) = body.get("chunks").and_then(|v| v.as_array()) {
        chunks.iter().filter_map(remote_chunk_to_cue_node).collect()
    } else if let Some(chunk) = body.get("chunk") {
        remote_chunk_to_cue_node(chunk).into_iter().collect()
    } else {
        return Err(IpcError::remote(
            "remote studio response missing snapshot, chunks, or chunk field",
        ));
    };
    Ok(StudioSnapshot {
        job_id: body
            .get("job_id")
            .and_then(|v| v.as_str())
            .unwrap_or(job_id)
            .to_string(),
        book_title: String::new(),
        phase: StudioPhase::Complete,
        config: DirectionConfig::default(),
        continuity: String::new(),
        cast: Default::default(),
        pronunciations: Default::default(),
        cues,
        undo_depth,
        redo_depth,
    })
}

// ---------------------------------------------------------------------------
// Tauri v2 IPC command entry points (compiled cleanly with and without `tauri-runtime`)
// ---------------------------------------------------------------------------

#[cfg(feature = "tauri-runtime")]
type CmdState<'a> = tauri::State<'a, AppController>;
#[cfg(not(feature = "tauri-runtime"))]
type CmdState<'a> = &'a AppController;

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn open_local_library(
    state: CmdState<'_>,
    library_path: String,
) -> Result<ConnectionInfo, IpcError> {
    state.open_local_library(library_path).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn connect_remote_server(
    state: CmdState<'_>,
    base_url: String,
    bearer_token: Option<String>,
) -> Result<ConnectionInfo, IpcError> {
    state.connect_remote_server(base_url, bearer_token).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_books(state: CmdState<'_>) -> Result<Vec<BookRecord>, IpcError> {
    state.list_books().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn search_books(
    state: CmdState<'_>,
    query: String,
) -> Result<Vec<BookRecord>, IpcError> {
    state.search_books(query).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_chapters(
    state: CmdState<'_>,
    book_id: i64,
) -> Result<Vec<ChapterDto>, IpcError> {
    state.get_chapters(book_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_chapter_content(
    state: CmdState<'_>,
    book_id: i64,
    index: usize,
) -> Result<ChapterContentDto, IpcError> {
    state.get_chapter_content(book_id, index).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn sync_reading_position(
    state: CmdState<'_>,
    position: SyncPositionDto,
) -> Result<SyncPositionResult, IpcError> {
    state.sync_reading_position(position).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_ai_config(state: CmdState<'_>) -> Result<AiRuntimeConfig, IpcError> {
    state.get_ai_config().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn set_ai_config(
    state: CmdState<'_>,
    config: AiRuntimeConfig,
) -> Result<AiRuntimeConfig, IpcError> {
    state.set_ai_config(config).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn start_audiobook_job(
    state: CmdState<'_>,
    request: StartAudiobookJobRequest,
) -> Result<StartAudiobookJobResponse, IpcError> {
    state.start_audiobook_job(request).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn submit_chunk_revision(
    state: CmdState<'_>,
    job_id: String,
    revision: RevisionRequest,
    process_now: Option<bool>,
) -> Result<RevisionResult, IpcError> {
    state
        .submit_chunk_revision(job_id, revision, process_now.unwrap_or(true))
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_studio_snapshot(
    state: CmdState<'_>,
    job_id: String,
) -> Result<StudioSnapshot, IpcError> {
    state.get_studio_snapshot(job_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_mobile_bundle_status(
    state: CmdState<'_>,
    request: MobileBundleStatusRequest,
) -> Result<MobileBundleStatusResponse, IpcError> {
    state.get_mobile_bundle_status(request).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn parse_musical_libretto(
    state: CmdState<'_>,
    title: String,
    text: String,
) -> Result<MusicalScore, IpcError> {
    state.parse_musical_libretto(title, text)
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn select_chunk_take(
    state: CmdState<'_>,
    job_id: String,
    chunk_id: String,
    take_index: usize,
) -> Result<StudioSnapshot, IpcError> {
    state.select_chunk_take(job_id, chunk_id, take_index).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn studio_undo(
    state: CmdState<'_>,
    job_id: String,
) -> Result<StudioSnapshot, IpcError> {
    state.studio_undo(job_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn studio_redo(
    state: CmdState<'_>,
    job_id: String,
) -> Result<StudioSnapshot, IpcError> {
    state.studio_redo(job_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_models(state: CmdState<'_>) -> Result<Vec<ModelStatusDto>, IpcError> {
    state.list_models().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_voices(state: CmdState<'_>) -> Result<Vec<VoiceProfileDto>, IpcError> {
    state.list_voices().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn resolve_hybrid_route(
    state: CmdState<'_>,
    profile: MobileBudgetProfile,
    is_online: bool,
    battery_pct: u8,
    model_vram_mb: u64,
    pref: RoutingPreference,
) -> Result<ExecutionTarget, IpcError> {
    state
        .resolve_hybrid_route(profile, is_online, battery_pct, model_vram_mb, pref)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_vram_policy(state: CmdState<'_>) -> Result<VramResidencyPolicy, IpcError> {
    state.get_vram_policy().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn set_vram_policy(
    state: CmdState<'_>,
    policy: VramResidencyPolicy,
) -> Result<AiRuntimeConfig, IpcError> {
    state.set_vram_policy(policy).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn research_book_metadata(
    state: CmdState<'_>,
    book_id: i64,
    model: Option<String>,
) -> Result<BookResearchResponse, IpcError> {
    state.research_book_metadata(book_id, model).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn apply_book_research(
    state: CmdState<'_>,
    book_id: i64,
    research: BookResearchResult,
    selection: ResearchApplySelection,
) -> Result<BookRecord, IpcError> {
    state
        .apply_book_research(book_id, research, selection)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn generate_book_cover(
    state: CmdState<'_>,
    book_id: i64,
    style: Option<CoverStylePreset>,
    backend: Option<CoverGenBackendChoice>,
    count: Option<u8>,
    seed: Option<u64>,
    brief: Option<CoverArtBrief>,
) -> Result<Vec<GeneratedCoverCandidate>, IpcError> {
    state
        .generate_book_cover(book_id, style, backend, count, seed, brief)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn apply_book_cover(
    state: CmdState<'_>,
    book_id: i64,
    candidate_id: Option<String>,
    image_bytes_base64: Option<String>,
    alt_text: Option<String>,
    polish_epub: Option<bool>,
) -> Result<BookRecord, IpcError> {
    state
        .apply_book_cover(book_id, candidate_id, image_bytes_base64, alt_text, polish_epub)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_a11y_preferences(state: CmdState<'_>) -> Result<A11yPreferences, IpcError> {
    state.get_a11y_preferences().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn set_a11y_preferences(
    state: CmdState<'_>,
    preferences: A11yPreferences,
) -> Result<A11yPreferences, IpcError> {
    state.set_a11y_preferences(preferences).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_glossary_entries(
    state: CmdState<'_>,
    book_id: i64,
    max_chapter: Option<usize>,
) -> Result<Vec<GlossaryEntry>, IpcError> {
    state.get_glossary_entries(book_id, max_chapter).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn create_cloned_voice(
    state: CmdState<'_>,
    req: CreateClonedVoiceRequest,
) -> Result<ClonedVoiceSummary, IpcError> {
    state.create_cloned_voice(req).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn add_voice_sample(
    state: CmdState<'_>,
    voice_id: String,
    sample: VoiceSampleInput,
) -> Result<ClonedVoiceSummary, IpcError> {
    state.add_voice_sample(voice_id, sample).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn preview_cloned_voice(
    state: CmdState<'_>,
    voice_id: String,
    text: Option<String>,
    engine: Option<String>,
    language: Option<String>,
) -> Result<String, IpcError> {
    state
        .preview_cloned_voice(voice_id, text, engine, language)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn delete_cloned_voice(
    state: CmdState<'_>,
    voice_id: String,
) -> Result<bool, IpcError> {
    state.delete_cloned_voice(voice_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_media_servers(
    state: CmdState<'_>,
) -> Result<Vec<TauriMediaServerDto>, IpcError> {
    state.list_media_servers().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn save_media_server(
    state: CmdState<'_>,
    req: SaveMediaServerIpcRequest,
) -> Result<TauriMediaServerDto, IpcError> {
    state.save_media_server(req).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn sync_media_server(
    state: CmdState<'_>,
    server_id: String,
) -> Result<MediaSyncReport, IpcError> {
    state.sync_media_server(server_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_world_languages(state: CmdState<'_>) -> Result<Vec<LanguageSpec>, IpcError> {
    state.list_world_languages().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn translate_book_passage(
    state: CmdState<'_>,
    text: String,
    target_lang: String,
    model: Option<String>,
    include_furigana: Option<bool>,
    include_vocalization: Option<bool>,
    preserve_cantillation: Option<bool>,
) -> Result<TranslationResponse, IpcError> {
    state
        .translate_book_passage(
            text,
            target_lang,
            model,
            include_furigana,
            include_vocalization,
            preserve_cantillation,
        )
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn set_ui_language(
    state: CmdState<'_>,
    lang: String,
) -> Result<UiLanguageResponse, IpcError> {
    state.set_ui_language(lang).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_tag_browser_tree(
    state: CmdState<'_>,
) -> Result<Vec<TagBrowserCategory>, IpcError> {
    state.get_tag_browser_tree().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn export_library_catalog(
    state: CmdState<'_>,
    format: String,
) -> Result<CatalogExportResponse, IpcError> {
    state.export_library_catalog(format).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn check_library_health(state: CmdState<'_>) -> Result<LibraryHealthReport, IpcError> {
    state.check_library_health().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn discover_python_calibre_libraries(
    state: CmdState<'_>,
    home_dir: Option<String>,
    config_dir: Option<String>,
) -> Result<Vec<DiscoveredCalibreLibrary>, IpcError> {
    state
        .discover_python_calibre_libraries(home_dir, config_dir)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn create_full_db_backup(
    state: CmdState<'_>,
    out_path: String,
    include_state: Option<bool>,
    include_voices: Option<bool>,
    notes: Option<String>,
) -> Result<FullBackupReport, IpcError> {
    state
        .create_full_db_backup(out_path, include_state, include_voices, notes)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn restore_full_db_backup(
    state: CmdState<'_>,
    backup_path: String,
    target_library_dir: String,
    target_state_dir: Option<String>,
    overwrite: Option<bool>,
) -> Result<FullRestoreReport, IpcError> {
    state
        .restore_full_db_backup(backup_path, target_library_dir, target_state_dir, overwrite)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn move_book_to_trash(
    state: CmdState<'_>,
    book_id: i64,
) -> Result<TrashedBook, IpcError> {
    state.move_book_to_trash(book_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn list_trash(state: CmdState<'_>) -> Result<Vec<TrashedBook>, IpcError> {
    state.list_trash().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn restore_book_from_trash(
    state: CmdState<'_>,
    book_id: i64,
) -> Result<BookRecord, IpcError> {
    state.restore_book_from_trash(book_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn bulk_edit_books(
    state: CmdState<'_>,
    book_ids: Vec<i64>,
    patch: BulkMetadataPatch,
) -> Result<BulkEditIpcResponse, IpcError> {
    state.bulk_edit_books(book_ids, patch).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn convert_book_format(
    state: CmdState<'_>,
    book_id: i64,
    source_format: Option<String>,
    target_format: String,
    options: Option<ConvertOptions>,
    replace: Option<bool>,
) -> Result<ConvertBookIpcResponse, IpcError> {
    state
        .convert_book_format(book_id, source_format, target_format, options, replace)
        .await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn polish_book_epub(
    state: CmdState<'_>,
    book_id: i64,
    options: PolishOptions,
) -> Result<PolishBookIpcResponse, IpcError> {
    state.polish_book_epub(book_id, options).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_desktop_bootstrap(state: CmdState<'_>) -> Result<DesktopBootstrap, IpcError> {
    state.get_desktop_bootstrap().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn reveal_book_folder(
    state: CmdState<'_>,
    book_id: i64,
) -> Result<RevealFolderResult, IpcError> {
    state.reveal_book_folder(book_id).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn import_book_paths(
    state: CmdState<'_>,
    paths: Vec<String>,
) -> Result<ImportBookPathsResult, IpcError> {
    state.import_book_paths(paths).await
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn switch_desktop_library(
    app: tauri::AppHandle,
    state: CmdState<'_>,
    path: String,
    create: bool,
) -> Result<DesktopBootstrap, IpcError> {
    let bootstrap = state.switch_desktop_library(path, create).await?;
    crate::refresh_desktop_menu(&app, &bootstrap.recent_libraries);
    Ok(bootstrap)
}

#[cfg(not(feature = "tauri-runtime"))]
pub async fn switch_desktop_library(
    state: CmdState<'_>,
    path: String,
    create: bool,
) -> Result<DesktopBootstrap, IpcError> {
    state.switch_desktop_library(path, create).await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn get_desktop_window_state(
    state: CmdState<'_>,
) -> Result<DesktopWindowState, IpcError> {
    state.get_desktop_window_state().await
}

#[cfg_attr(feature = "tauri-runtime", tauri::command)]
pub async fn save_desktop_window_state(
    state: CmdState<'_>,
    window: DesktopWindowState,
) -> Result<DesktopWindowState, IpcError> {
    state.save_desktop_window_state(window).await
}

/// Opens a native OS folder picker, switches the active desktop library if selected, and emits
/// `genesis://library-switched`.
#[cfg(feature = "tauri-runtime")]
pub async fn run_pick_library_folder<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    controller: &AppController,
) -> Result<Option<DesktopBootstrap>, IpcError> {
    use tauri::{Emitter as _, Manager as _};

    let mut dialog = rfd::AsyncFileDialog::new().set_title("Open Genesis or Calibre Library");
    if let Some(win) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&win);
    }
    let Some(folder) = dialog.pick_folder().await else {
        return Ok(None);
    };
    let path = folder.path().to_string_lossy().into_owned();
    let bootstrap = controller.switch_desktop_library(path, false).await?;
    crate::refresh_desktop_menu(app, &bootstrap.recent_libraries);
    let _ = app.emit(LIBRARY_SWITCHED_EVENT, &bootstrap);
    Ok(Some(bootstrap))
}

/// Opens a native OS multi-file picker for supported ebook and audiobook formats, imports chosen
/// files into the active local library, and emits `genesis://files-dropped`.
#[cfg(feature = "tauri-runtime")]
pub async fn run_pick_book_files<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    controller: &AppController,
) -> Result<Option<ImportBookPathsResult>, IpcError> {
    use tauri::{Emitter as _, Manager as _};

    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Import Books & Audiobooks")
        .add_filter("Supported Books & Audio", PICKER_BOOK_EXTENSIONS);
    if let Some(win) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&win);
    }
    let Some(files) = dialog.pick_files().await else {
        return Ok(None);
    };
    let paths: Vec<String> = files
        .into_iter()
        .map(|f| f.path().to_string_lossy().into_owned())
        .collect();
    if paths.is_empty() {
        return Ok(None);
    }
    let result = controller.import_book_paths(paths.clone()).await?;
    let _ = app.emit(FILES_DROPPED_EVENT, &paths);
    Ok(Some(result))
}

/// Opens a native OS Save dialog defaulting to `genesis-library.calibre-backup.db`, writes a
/// full-DB backup to that exact path, and emits `genesis://backup-created`.
#[cfg(feature = "tauri-runtime")]
pub async fn run_pick_backup_save_path<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    controller: &AppController,
) -> Result<Option<FullBackupReport>, IpcError> {
    use tauri::{Emitter as _, Manager as _};

    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Save Full Library Backup")
        .set_file_name(DEFAULT_BACKUP_FILENAME)
        .add_filter("Genesis Full Backup", &["db"]);
    if let Some(win) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&win);
    }
    let Some(dest) = dialog.save_file().await else {
        return Ok(None);
    };
    let out_path = dest.path().to_string_lossy().into_owned();
    let report = controller
        .create_full_db_backup(out_path, Some(true), Some(true), None)
        .await?;
    let _ = app.emit(BACKUP_CREATED_EVENT, &report);
    Ok(Some(report))
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn pick_library_folder(
    app: tauri::AppHandle,
    state: CmdState<'_>,
) -> Result<Option<DesktopBootstrap>, IpcError> {
    run_pick_library_folder(&app, state.inner()).await
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn pick_book_files(
    app: tauri::AppHandle,
    state: CmdState<'_>,
) -> Result<Option<ImportBookPathsResult>, IpcError> {
    run_pick_book_files(&app, state.inner()).await
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn pick_backup_save_path(
    app: tauri::AppHandle,
    state: CmdState<'_>,
) -> Result<Option<FullBackupReport>, IpcError> {
    run_pick_backup_save_path(&app, state.inner()).await
}

pub fn sanitize_save_filename(raw: &str) -> String {
    let trimmed = raw.trim();
    let basename = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    let clean: String = basename
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0') && !c.is_control())
        .collect();
    let clean = clean.trim().trim_start_matches('.');
    if clean.is_empty() {
        "download".to_string()
    } else {
        clean.to_string()
    }
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn set_desktop_window_title(
    window: tauri::WebviewWindow,
    title: String,
) -> Result<(), IpcError> {
    let trimmed = title.trim();
    let effective = if trimmed.is_empty() {
        "Genesis: As I've Written"
    } else {
        trimmed
    };
    window
        .set_title(effective)
        .map_err(|e| IpcError::internal(format!("failed to set window title: {e}")))
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn open_book_in_new_window(
    app: tauri::AppHandle,
    controller: tauri::State<'_, AppController>,
    book_id: i64,
    title: Option<String>,
) -> Result<String, IpcError> {
    let (label, _url_path, win_title) = controller.prepare_reader_window(book_id, title)?;
    #[cfg(desktop)]
    {
        use tauri::Manager as _;

        if let Some(existing) = app.get_webview_window(&label) {
            let _ = existing.unminimize();
            let _ = existing.show();
            let _ = existing.set_focus();
            return Ok(label);
        }
        tauri::WebviewWindowBuilder::new(
            &app,
            &label,
            tauri::WebviewUrl::App(PathBuf::from(format!("read/{book_id}"))),
        )
        .title(&win_title)
        .inner_size(1024.0, 800.0)
        .min_inner_size(480.0, 560.0)
        .build()
        .map_err(|e| IpcError::internal(format!("failed to open reader window: {e}")))?;
        Ok(label)
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, label, win_title);
        Err(IpcError::new(
            "unsupported",
            "multi-window reading is desktop-only",
        ))
    }
}

#[cfg(feature = "tauri-runtime")]
#[tauri::command]
pub async fn save_bytes_with_dialog(
    app: tauri::AppHandle,
    filename: String,
    base64_bytes: String,
) -> Result<Option<String>, IpcError> {
    use tauri::Manager as _;

    let safe_name = sanitize_save_filename(&filename);
    let bytes = decode_base64_std(&base64_bytes)?;

    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title("Save File")
        .set_file_name(&safe_name);
    if let Some(ext) = Path::new(&safe_name).extension().and_then(|e| e.to_str())
        && !ext.is_empty()
    {
        dialog = dialog.add_filter(ext.to_ascii_uppercase(), &[ext]);
    }
    if let Some(win) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&win);
    }
    let Some(dest) = dialog.save_file().await else {
        return Ok(None);
    };
    let dest_path = dest.path().to_path_buf();
    tokio::fs::write(&dest_path, &bytes)
        .await
        .map_err(|e| IpcError::internal(format!("failed to write {}: {e}", dest_path.display())))?;
    Ok(Some(dest_path.to_string_lossy().into_owned()))
}
