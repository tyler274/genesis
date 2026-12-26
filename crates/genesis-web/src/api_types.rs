//! Typed REST and SSE DTOs mirroring `genesis-server` and re-exporting `genesis-studio` DTOs.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub use genesis_studio::cover_gen::{CoverGenBackendChoice, CoverStylePreset};
pub use genesis_studio::dto::{
    AiRuntimeConfig, BookAuthUser, DEFAULT_AHA_PROFILE_ID, DEFAULT_AHA_PROFILE_NAME,
    DEFAULT_DESIGN_HF_REPO, DEFAULT_DESIGN_VOICE_ID, DEFAULT_DESIGN_VOICE_NAME,
    DistributionProfile, GpuBackendChoice, LlmDirectorChoice, ModelAssetSpec, ModelDownloadState,
    ModelKind, ModelSource, ModelStatusDto, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG,
    QWEN4_UNCENSORED_HF_REPO, QWEN4_UNCENSORED_OLLAMA_TAG, SttEngineChoice, SyncPositionDto,
    TtsEngineChoice, VoiceProfileDto,
};
pub use genesis_studio::research::{
    BookMetadataSnapshot, BookResearchResult, CoverArtBrief, FieldProvenance, MetadataGapKind,
    MetadataGapReport, RelatedBookSuggestion, ResearchApplySelection, ResearchedCharacter,
};
pub use genesis_studio::voice_cloning::{
    ALL_CLONE_ENGINES, CloneEngineTarget, ClonedVoiceSummary, CreateClonedVoiceRequest,
    DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE, GUIDED_VOICE_PROMPTS, GuidedPromptScript,
    VoiceSampleInput,
};
pub use genesis_studio::vram::{
    DEFAULT_KEEP_ALIVE_SECS, DEFAULT_VRAM_BUDGET_MB, LOW_VRAM_BUDGET_MB, VramResidencyPolicy,
    format_keep_alive,
};

/// Shared UX selector controlling local on-device vs remote server execution across
/// Desktop, Web WASM, and Mobile (Android/iOS). Mirrors `genesis-tauri`'s `RoutingPreference`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridExecutionMode {
    #[default]
    AutoHybrid,
    PreferLocal,
    PreferRemote,
}

impl HybridExecutionMode {
    pub const ALL: &'static [HybridExecutionMode] = &[
        HybridExecutionMode::AutoHybrid,
        HybridExecutionMode::PreferLocal,
        HybridExecutionMode::PreferRemote,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            HybridExecutionMode::AutoHybrid => "auto_hybrid",
            HybridExecutionMode::PreferLocal => "prefer_local",
            HybridExecutionMode::PreferRemote => "prefer_remote",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            HybridExecutionMode::AutoHybrid => "Auto Hybrid (Recommended)",
            HybridExecutionMode::PreferLocal => "Prefer Local",
            HybridExecutionMode::PreferRemote => "Prefer Remote Server",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            HybridExecutionMode::AutoHybrid => {
                "Uses local GPU/wgpu when VRAM & battery allow, seamlessly offloading heavy models to genesis-server."
            }
            HybridExecutionMode::PreferLocal => {
                "Forces on-device execution via Tauri IPC / WebGPU / Vulkan / Metal whenever weights are available."
            }
            HybridExecutionMode::PreferRemote => {
                "Always dispatches AI direction, synthesis, and verification to your self-hosted genesis-server."
            }
        }
    }
}

impl fmt::Display for HybridExecutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HybridExecutionMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto_hybrid" | "auto-hybrid" | "auto" => Ok(HybridExecutionMode::AutoHybrid),
            "prefer_local" | "prefer-local" | "local" => Ok(HybridExecutionMode::PreferLocal),
            "prefer_remote" | "prefer-remote" | "remote" => Ok(HybridExecutionMode::PreferRemote),
            other => Err(format!("unsupported hybrid execution mode '{other}'")),
        }
    }
}

/// Returns the `<select>` value key for a [`VramResidencyPolicy`] variant.
pub const fn vram_policy_mode_key(policy: VramResidencyPolicy) -> &'static str {
    match policy {
        VramResidencyPolicy::PhaseGrouped { .. } => "phase_grouped",
        VramResidencyPolicy::KeepWarm { .. } => "keep_warm",
        VramResidencyPolicy::EvictAfterPhase => "evict_after_phase",
    }
}

/// Formats a concise human-readable summary for a [`VramResidencyPolicy`].
pub fn vram_policy_summary(policy: VramResidencyPolicy) -> String {
    match policy {
        VramResidencyPolicy::PhaseGrouped {
            vram_budget_mb,
            keep_alive_secs,
        } => format!(
            "Phase-Grouped · {:.1} GB budget · keep_alive {}",
            vram_budget_mb as f64 / 1000.0,
            format_keep_alive(keep_alive_secs)
        ),
        VramResidencyPolicy::KeepWarm { keep_alive_secs } => {
            format!("Keep Warm · keep_alive {}", format_keep_alive(keep_alive_secs))
        }
        VramResidencyPolicy::EvictAfterPhase => "Evict After Phase (<= 12 GB mode)".to_string(),
    }
}

/// Applies the RTX 4090 24 GB preset: `Qwen4-35B-A3B-Uncensored-A8E4-128K` director with
/// `PhaseGrouped` residency (`22_500 MiB` budget, `900s` keep-alive).
pub fn apply_qwen4_uncensored_4090_preset(cfg: &mut AiRuntimeConfig) {
    cfg.llm_director = LlmDirectorChoice::Qwen4;
    cfg.vram_policy = VramResidencyPolicy::PhaseGrouped {
        vram_budget_mb: DEFAULT_VRAM_BUDGET_MB,
        keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
    };
}

/// Returns `true` when `cfg.llm_director` selects the Uncensored Qwen4 35B-A3B A8E4 128K model.
pub fn is_qwen4_uncensored_selected(director: &LlmDirectorChoice) -> bool {
    match director {
        LlmDirectorChoice::Qwen4 => true,
        LlmDirectorChoice::Custom(tag) => {
            tag == QWEN4_UNCENSORED_OLLAMA_TAG || tag == QWEN4_UNCENSORED_HF_REPO
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HealthResponse {
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegisterRequest {
    pub username: String,
    pub password: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: BookAuthUser,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MeResponse {
    pub user: BookAuthUser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatInfoDto {
    pub format: String,
    pub name: String,
    pub uncompressed_size: i64,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookRecordDto {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub author_sort: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub series_index: f64,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub identifiers: BTreeMap<String, String>,
    #[serde(default)]
    pub custom_columns: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub formats: Vec<FormatInfoDto>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub pubdate: Option<String>,
    #[serde(default)]
    pub last_modified: String,
    #[serde(default)]
    pub has_cover: bool,
}

impl BookRecordDto {
    pub fn primary_author(&self) -> String {
        if self.authors.is_empty() {
            "Unknown Author".to_string()
        } else {
            self.authors.join(", ")
        }
    }

    pub fn sync_uuid(&self) -> String {
        self.uuid
            .clone()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| format!("book-{}", self.id))
    }

    pub fn audio_format(&self) -> Option<&FormatInfoDto> {
        const AUDIO: &[&str] = &["M4B", "MP3", "M4A", "OGG", "OPUS", "WAV", "FLAC"];
        for ext in AUDIO {
            if let Some(f) = self
                .formats
                .iter()
                .find(|fmt| fmt.format.eq_ignore_ascii_case(ext))
            {
                return Some(f);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BooksListResponse {
    pub books: Vec<BookRecordDto>,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChapterSummaryDto {
    pub index: usize,
    pub title: String,
    #[serde(default)]
    pub block_count: usize,
    pub char_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterBlockDto {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub mathml: Option<String>,
    #[serde(default)]
    pub tex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterContentDto {
    pub book_id: i64,
    pub index: usize,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub total_chapters: usize,
    #[serde(default)]
    pub word_count: usize,
    #[serde(default)]
    pub char_count: usize,
    #[serde(default)]
    pub blocks: Vec<ChapterBlockDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChaptersResponse {
    pub book_id: i64,
    pub format: String,
    pub chapters: Vec<ChapterSummaryDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongPassageDto {
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub chapter: String,
    pub text: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub source_start: Option<usize>,
    #[serde(default)]
    pub source_end: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongIntervalDto {
    pub ms: u64,
    pub passage: ReadAlongPassageDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongBundleDto {
    pub version: u32,
    pub edition: String,
    pub digest: String,
    pub duration: u64,
    pub intervals: Vec<ReadAlongIntervalDto>,
    #[serde(default)]
    pub checksum: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PositionsResponse {
    pub book_uuid: String,
    pub positions: Vec<SyncPositionDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpsertPositionRequest {
    pub edition: String,
    pub recording_sha256: String,
    pub source_anchor: String,
    pub offset_ms: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertPositionResponse {
    pub position: SyncPositionDto,
    pub applied: bool,
}

/// Studio chunk payload matching `genesis-server::studio_api::StudioChunk` (with optional fields for upgrades).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioChunkDto {
    pub chunk_id: String,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub mood: String,
    #[serde(default)]
    pub intensity: u8,
    #[serde(default = "default_pace")]
    pub pace: String,
    #[serde(default)]
    pub pause_ms: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_take_count")]
    pub take_count: usize,
    #[serde(default)]
    pub active_take_index: usize,
    #[serde(default)]
    pub audio_url: String,
}

impl StudioChunkDto {
    pub fn pace_enum(&self) -> genesis_studio::Pace {
        self.pace.parse().unwrap_or(genesis_studio::Pace::Normal)
    }

    pub fn pace_multiplier(&self) -> f32 {
        match self.pace_enum() {
            genesis_studio::Pace::Slow => 0.88,
            genesis_studio::Pace::Normal => 1.0,
            genesis_studio::Pace::Fast => 1.14,
        }
    }
}

fn default_pace() -> String {
    "normal".to_string()
}

fn default_take_count() -> usize {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioEventDto {
    pub job_id: String,
    #[serde(default)]
    pub book_id: i64,
    pub phase: String,
    #[serde(default)]
    pub completed: usize,
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub elapsed_s: f64,
    #[serde(default)]
    pub eta_s: Option<f64>,
    #[serde(default)]
    pub rate_cps: f64,
    #[serde(default)]
    pub chunk: Option<StudioChunkDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartStudioJobRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_chunks: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_delay_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StartStudioJobResponse {
    pub job_id: String,
    pub book_id: i64,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StudioChunksResponse {
    pub job_id: String,
    pub book_id: i64,
    pub status: String,
    pub chunks: Vec<StudioChunkDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubmitRevisionPayload {
    pub chunk_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mood: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_override: Option<String>,
    pub reroll: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RevisionResponseDto {
    pub job_id: String,
    pub chunk: StudioChunkDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CastMemberDto {
    pub speaker: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CastConfigDto {
    #[serde(default)]
    pub cast: Vec<CastMemberDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PronunciationEntryDto {
    pub term: String,
    pub phonetic: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PronunciationsConfigDto {
    #[serde(default)]
    pub pronunciations: Vec<PronunciationEntryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelectTakeRequest {
    pub take_index: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ModelsApiResponse {
    Wrapped { models: Vec<ModelStatusDto> },
    List(Vec<ModelStatusDto>),
}

impl ModelsApiResponse {
    pub fn into_vec(self) -> Vec<ModelStatusDto> {
        match self {
            ModelsApiResponse::Wrapped { models } => models,
            ModelsApiResponse::List(models) => models,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum VoicesApiResponse {
    Wrapped { voices: Vec<VoiceProfileDto> },
    List(Vec<VoiceProfileDto>),
}

impl VoicesApiResponse {
    pub fn into_vec(self) -> Vec<VoiceProfileDto> {
        match self {
            VoicesApiResponse::Wrapped { voices } => voices,
            VoicesApiResponse::List(voices) => voices,
        }
    }
}

/// Optional metadata patch payload (used by the Library detail drawer).
#[derive(Debug, Clone, Serialize)]
pub struct BookMetadataPatch {
    pub tags: Vec<String>,
    pub rating: Option<i64>,
}

// ---- Pro E-Reader Preferences, Annotations, Search & Fictionary DTOs ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderFont {
    #[default]
    EditorialSerif,
    CleanSans,
    DyslexicFriendly,
    Monospace,
}

impl ReaderFont {
    pub const ALL: &'static [ReaderFont] = &[
        ReaderFont::EditorialSerif,
        ReaderFont::CleanSans,
        ReaderFont::DyslexicFriendly,
        ReaderFont::Monospace,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ReaderFont::EditorialSerif => "editorial_serif",
            ReaderFont::CleanSans => "clean_sans",
            ReaderFont::DyslexicFriendly => "dyslexic_friendly",
            ReaderFont::Monospace => "monospace",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ReaderFont::EditorialSerif => "Editorial Serif",
            ReaderFont::CleanSans => "Clean Sans",
            ReaderFont::DyslexicFriendly => "OpenDyslexic-Friendly",
            ReaderFont::Monospace => "Monospace",
        }
    }

    pub const fn css_family(self) -> &'static str {
        match self {
            ReaderFont::EditorialSerif => "var(--font-serif)",
            ReaderFont::CleanSans => "var(--font-sans)",
            ReaderFont::DyslexicFriendly => {
                "\"OpenDyslexic\", \"Atkinson Hyperlegible\", \"Comic Sans MS\", \"Trebuchet MS\", sans-serif"
            }
            ReaderFont::Monospace => "var(--font-mono)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderTheme {
    LightPaper,
    WarmSepia,
    #[default]
    EditorialDark,
    AmoledBlack,
}

impl ReaderTheme {
    pub const ALL: &'static [ReaderTheme] = &[
        ReaderTheme::LightPaper,
        ReaderTheme::WarmSepia,
        ReaderTheme::EditorialDark,
        ReaderTheme::AmoledBlack,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ReaderTheme::LightPaper => "light_paper",
            ReaderTheme::WarmSepia => "warm_sepia",
            ReaderTheme::EditorialDark => "editorial_dark",
            ReaderTheme::AmoledBlack => "amoled_black",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ReaderTheme::LightPaper => "Light Paper",
            ReaderTheme::WarmSepia => "Warm Sepia",
            ReaderTheme::EditorialDark => "Editorial Dark",
            ReaderTheme::AmoledBlack => "AMOLED True Black",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderMeasure {
    Narrow,
    #[default]
    Comfortable,
    Wide,
}

impl ReaderMeasure {
    pub const ALL: &'static [ReaderMeasure] = &[
        ReaderMeasure::Narrow,
        ReaderMeasure::Comfortable,
        ReaderMeasure::Wide,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ReaderMeasure::Narrow => "narrow",
            ReaderMeasure::Comfortable => "comfortable",
            ReaderMeasure::Wide => "wide",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ReaderMeasure::Narrow => "Narrow",
            ReaderMeasure::Comfortable => "Comfortable",
            ReaderMeasure::Wide => "Wide",
        }
    }

    pub const fn max_width_px(self) -> u32 {
        match self {
            ReaderMeasure::Narrow => 580,
            ReaderMeasure::Comfortable => 780,
            ReaderMeasure::Wide => 1040,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderLayoutMode {
    #[default]
    Scroll,
    Paged,
}

impl ReaderLayoutMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReaderLayoutMode::Scroll => "scroll",
            ReaderLayoutMode::Paged => "paged",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ReaderLayoutMode::Scroll => "Scroll",
            ReaderLayoutMode::Paged => "Paged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReaderPrefs {
    #[serde(default)]
    pub font: ReaderFont,
    #[serde(default = "default_font_size_px")]
    pub font_size_px: u8,
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    #[serde(default)]
    pub measure: ReaderMeasure,
    #[serde(default)]
    pub theme: ReaderTheme,
    #[serde(default)]
    pub layout: ReaderLayoutMode,
    #[serde(default = "default_wpm")]
    pub wpm: u16,
    #[serde(default = "default_playback_rate")]
    pub playback_rate: f64,
}

fn default_font_size_px() -> u8 {
    18
}

fn default_line_height() -> f32 {
    1.75
}

fn default_wpm() -> u16 {
    240
}

fn default_playback_rate() -> f64 {
    1.0
}

impl Default for ReaderPrefs {
    fn default() -> Self {
        Self {
            font: ReaderFont::default(),
            font_size_px: default_font_size_px(),
            line_height: default_line_height(),
            measure: ReaderMeasure::default(),
            theme: ReaderTheme::default(),
            layout: ReaderLayoutMode::default(),
            wpm: default_wpm(),
            playback_rate: default_playback_rate(),
        }
    }
}

impl ReaderPrefs {
    pub fn sanitized(mut self) -> Self {
        self.font_size_px = self.font_size_px.clamp(12, 32);
        self.line_height = if self.line_height.is_finite() {
            (self.line_height.clamp(1.2, 2.2) * 10.0).round() / 10.0
        } else {
            1.75
        };
        self.wpm = self.wpm.clamp(80, 900);
        self.playback_rate = if self.playback_rate.is_finite() {
            self.playback_rate.clamp(0.5, 3.0)
        } else {
            1.0
        };
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationDto {
    pub id: i64,
    #[serde(default)]
    pub user_id: i64,
    #[serde(default)]
    pub book_uuid: String,
    pub chapter_index: i64,
    pub start_offset: i64,
    pub end_offset: i64,
    pub color: String,
    pub kind: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AnnotationsListResponseDto {
    pub book_id: i64,
    pub book_uuid: String,
    #[serde(default)]
    pub annotations: Vec<AnnotationDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateAnnotationRequest {
    pub chapter_index: i64,
    pub start_offset: i64,
    pub end_offset: i64,
    pub color: String,
    pub kind: String,
    pub quote: String,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateAnnotationResponseDto {
    pub annotation: AnnotationDto,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteAnnotationResponseDto {
    pub deleted: bool,
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BookSearchHitDto {
    pub chapter_index: usize,
    pub chapter_title: String,
    pub offset: usize,
    pub end_offset: usize,
    #[serde(default)]
    pub match_text: String,
    pub snippet: String,
    #[serde(default)]
    pub snippet_before: String,
    #[serde(default)]
    pub snippet_match: String,
    #[serde(default)]
    pub snippet_after: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BookSearchResponseDto {
    pub book_id: i64,
    pub query: String,
    pub total: usize,
    #[serde(default)]
    pub results: Vec<BookSearchHitDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FictionaryOccurrenceDto {
    pub chapter_index: usize,
    pub chapter_title: String,
    pub offset: usize,
    pub snippet: String,
    #[serde(default)]
    pub snippet_before: String,
    #[serde(default)]
    pub snippet_match: String,
    #[serde(default)]
    pub snippet_after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FictionaryEntryDto {
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub baseline: Option<String>,
    pub first_seen_chapter: usize,
    pub occurrence_count: usize,
    #[serde(default)]
    pub occurrences: Vec<FictionaryOccurrenceDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FictionaryResponseDto {
    pub book_id: i64,
    pub query: String,
    pub max_chapter: usize,
    pub total: usize,
    #[serde(default)]
    pub entries: Vec<FictionaryEntryDto>,
}

// ---- AI Book Research & Cover Studio DTOs (#156) ----

#[derive(Debug, Default, Clone, Serialize)]
pub struct ResearchBookRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_excerpt: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_open_library: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldDiffEntryDto {
    pub field: String,
    #[serde(default)]
    pub current: Option<serde_json::Value>,
    #[serde(default)]
    pub proposed: Option<serde_json::Value>,
    #[serde(default)]
    pub has_gap: bool,
    #[serde(default)]
    pub would_fill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchBookResponseDto {
    pub book_id: i64,
    pub snapshot: BookMetadataSnapshot,
    pub gaps: MetadataGapReport,
    pub research: BookResearchResult,
    #[serde(default)]
    pub diff: Vec<FieldDiffEntryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyResearchRequestDto {
    pub research: BookResearchResult,
    pub selection: ResearchApplySelection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApplyResearchResponseDto {
    pub book_id: i64,
    #[serde(default)]
    pub applied_fields: Vec<String>,
    #[serde(default)]
    pub skipped_fields: Vec<String>,
    #[serde(default)]
    pub polished_epub: bool,
    pub book: BookRecordDto,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct CoverGenerateRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<CoverStylePreset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<CoverGenBackendChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_typography: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<CoverArtBrief>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverCandidateDto {
    pub candidate_id: String,
    pub backend_used: CoverGenBackendChoice,
    pub style: CoverStylePreset,
    #[serde(default)]
    pub prompt_used: String,
    pub mime_type: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub alt_text: String,
    pub preview_url: String,
    #[serde(default)]
    pub svg_preview_url: Option<String>,
    #[serde(default)]
    pub svg_source: Option<String>,
    #[serde(default)]
    pub image_bytes_base64: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CoverGenerateResponseDto {
    pub book_id: i64,
    #[serde(default)]
    pub candidates: Vec<CoverCandidateDto>,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct CoverApplyRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_bytes_base64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polish_epub: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CoverApplyResponseDto {
    pub book_id: i64,
    pub has_cover: bool,
    pub cover_url: String,
    #[serde(default)]
    pub alt_text: String,
    #[serde(default)]
    pub polished_epub: bool,
    pub book: BookRecordDto,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct EnrichGapsRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite_existing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polish_epub: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_books: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_excerpt: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnrichBookStatusDto {
    pub book_id: i64,
    pub title: String,
    #[serde(default)]
    pub completeness_score: f32,
    #[serde(default)]
    pub gaps: Vec<MetadataGapKind>,
    #[serde(default)]
    pub enriched: bool,
    #[serde(default)]
    pub applied_fields: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnrichGapsResponseDto {
    pub scanned: usize,
    pub gaps_found: usize,
    pub enriched: usize,
    #[serde(default)]
    pub keep_alive: String,
    #[serde(default)]
    pub books: Vec<EnrichBookStatusDto>,
}

// ---- Dual-Engine Voice Cloning & Neural Read-Aloud DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicePromptScriptDto {
    pub id: String,
    pub title: String,
    pub mood: String,
    pub text: String,
    pub approx_secs: u8,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VoicePromptsResponseDto {
    #[serde(default)]
    pub prompts: Vec<VoicePromptScriptDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClonedVoiceResponseDto {
    pub voice: ClonedVoiceSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoicePreviewRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TtsSpeakRequestDto {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeletedResponseDto {
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub id: String,
}

// ---- Home Media Servers DTOs (Plex, Jellyfin, Emby, ABS, Kavita, Komga) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaServerSummaryDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default = "default_sync_dir")]
    pub sync_direction: String,
    #[serde(default)]
    pub has_token: bool,
    #[serde(default)]
    pub api_token_preview: String,
    #[serde(default)]
    pub last_synced_at: Option<String>,
}

fn default_sync_dir() -> String {
    "two_way".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaServersListResponseDto {
    #[serde(default)]
    pub servers: Vec<MediaServerSummaryDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaServerSingleResponseDto {
    pub server: MediaServerSummaryDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateMediaServerRequestDto {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub api_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub sync_direction: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerProbeResultDto {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub library_count: Option<usize>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RemoteMediaItemDto {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub media_kind: String,
    #[serde(default)]
    pub progress_pct: Option<f32>,
    #[serde(default)]
    pub position_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaServerItemsResponseDto {
    pub server_id: String,
    #[serde(default)]
    pub items: Vec<RemoteMediaItemDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaSyncRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaSyncReportDto {
    #[serde(default)]
    pub matched: usize,
    #[serde(default)]
    pub pulled: usize,
    #[serde(default)]
    pub pushed: usize,
    #[serde(default)]
    pub whispersync_bridged: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ExportNfoRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExportNfoResponseDto {
    #[serde(default)]
    pub exported_books: usize,
    #[serde(default)]
    pub out_dir: String,
}

// ---- Global i18n & Gemini Parallel Translation DTOs ----

pub const DEFAULT_GEMINI_TRANSLATION_MODEL: &str = "gemini-4-neon";
pub const RECOMMENDED_GEMINI_MODELS: &[&str] = &["gemini-4-neon", "gemini-4-helium"];
pub const KEY_UI_LANG: &str = "genesis_lang_v1";

#[derive(Debug, Clone, Deserialize)]
pub struct LanguageItemDto {
    pub code: String,
    pub english_name: String,
    pub native_name: String,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub is_semitic: bool,
    #[serde(default)]
    pub is_tonal: bool,
    #[serde(default)]
    pub has_diacritics_or_cantillation: bool,
    #[serde(default)]
    pub supports_ruby_annotations: bool,
    #[serde(default)]
    pub supports_vertical_rl: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LanguagesResponseDto {
    pub total: usize,
    #[serde(default)]
    pub population_coverage_pct: f32,
    #[serde(default)]
    pub recommended_models: Vec<String>,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub languages: Vec<LanguageItemDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocaleBundleResponseDto {
    pub lang: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub strings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranslateBookRequestDto {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_lang: Option<String>,
    pub target_lang: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub include_furigana: bool,
    #[serde(default)]
    pub include_vocalization: bool,
    #[serde(default)]
    pub preserve_cantillation: bool,
    #[serde(default)]
    pub preserve_tones: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranslationResponseDto {
    #[serde(default)]
    pub translated_text: String,
    #[serde(default)]
    pub ruby_or_annotated_html: Option<String>,
    #[serde(default)]
    pub phonetic_reading: Option<String>,
    #[serde(default)]
    pub model_used: String,
    #[serde(default)]
    pub detected_source_lang: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalyzeScriptRequestDto {
    pub text: String,
}

// ---- Calibre Parity Tools DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TagBrowserItemDto {
    #[serde(default)]
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub search_query: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TagBrowserCategoryDto {
    #[serde(alias = "key")]
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub is_custom: bool,
    #[serde(default)]
    pub items: Vec<TagBrowserItemDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TagBrowserResponseDto {
    #[serde(default)]
    pub categories: Vec<TagBrowserCategoryDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearchDto {
    pub name: String,
    pub query: String,
}

fn deserialize_saved_searches<'de, D>(deserializer: D) -> Result<Vec<SavedSearchDto>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SearchesWire {
        Map(BTreeMap<String, String>),
        List(Vec<SavedSearchDto>),
    }
    match SearchesWire::deserialize(deserializer)? {
        SearchesWire::Map(map) => Ok(map
            .into_iter()
            .map(|(name, query)| SavedSearchDto { name, query })
            .collect()),
        SearchesWire::List(list) => Ok(list),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SavedSearchesResponseDto {
    #[serde(default, deserialize_with = "deserialize_saved_searches")]
    pub searches: Vec<SavedSearchDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteSavedSearchResponseDto {
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub name: String,
}

fn serialize_option_string_as_string<S>(
    value: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(value.as_deref().unwrap_or(""))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagMapperRuleDto {
    pub action: String,
    #[serde(rename = "match_pattern", alias = "match_value")]
    pub match_value: String,
    #[serde(default, serialize_with = "serialize_option_string_as_string")]
    pub replacement: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagMapperRequestDto {
    pub rules: Vec<TagMapperRuleDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TagMapperResponseDto {
    #[serde(default)]
    pub changed_books: usize,
}

fn deserialize_missing_formats<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Item {
        Str(String),
        Tuple((i64, String, String)),
    }
    let items: Vec<Item> = Vec::deserialize(deserializer)?;
    Ok(items
        .into_iter()
        .map(|item| match item {
            Item::Str(s) => s,
            Item::Tuple((id, fmt, path)) => format!("book {id} ({fmt}): {path}"),
        })
        .collect())
}

fn deserialize_string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        One(String),
        Many(Vec<String>),
    }
    match Wire::deserialize(deserializer)? {
        Wire::One(s) if s.is_empty() => Ok(Vec::new()),
        Wire::One(s) => Ok(vec![s]),
        Wire::Many(v) => Ok(v),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LibraryHealthReportDto {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub total_books: usize,
    #[serde(
        default,
        alias = "missing_format_files",
        deserialize_with = "deserialize_missing_formats"
    )]
    pub missing_formats: Vec<String>,
    #[serde(default, alias = "extra_unindexed_files")]
    pub extra_files: Vec<String>,
    #[serde(default)]
    pub orphan_folders: Vec<String>,
    #[serde(
        default,
        alias = "pragma_integrity",
        deserialize_with = "deserialize_string_or_vec"
    )]
    pub integrity_messages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GlobalAnnotationItemDto {
    pub id: i64,
    #[serde(default)]
    pub book_id: Option<i64>,
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub book_title: String,
    #[serde(default)]
    pub chapter_index: i64,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GlobalAnnotationsResponseDto {
    #[serde(default)]
    pub annotations: Vec<GlobalAnnotationItemDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimilarBooksResponseDto {
    pub book_id: i64,
    #[serde(default)]
    pub books: Vec<BookRecordDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RandomBookResponseDto {
    pub book: BookRecordDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct TemplateTestRequestDto {
    pub template: String,
    pub book_id: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TemplateTestResponseDto {
    pub book_id: i64,
    pub template: String,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EpubEditorEntryDto {
    #[serde(alias = "name")]
    pub path: String,
    #[serde(default)]
    pub media_type: String,
    #[serde(default, alias = "size")]
    pub size_bytes: usize,
    #[serde(default)]
    pub is_text: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EpubEditorFilesResponseDto {
    pub book_id: i64,
    #[serde(default)]
    pub entries: Vec<EpubEditorEntryDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EpubEditorFileResponseDto {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EpubEditorSaveRequestDto {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EpubEditorSaveResponseDto {
    #[serde(default)]
    pub saved: bool,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BookCheckIssueDto {
    #[serde(default)]
    pub severity: String,
    #[serde(default, alias = "location")]
    pub path: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EpubEditorCheckResponseDto {
    pub book_id: i64,
    #[serde(default)]
    pub issues: Vec<BookCheckIssueDto>,
}

// ---- Pure-Rust WASM-safe PCM -> WAV & Base64 helpers for Voice Cloning ----

/// Encodes mono floating-point PCM samples (`-1.0..=1.0`) as a 16-bit PCM RIFF WAV byte vector.
pub fn encode_pcm_f32_to_wav_i16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format = 1
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let clamped = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        let q = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

/// Pure-Rust standard base64 encoder (used for uploading mic/file WAV clips).
pub fn base64_encode_bytes(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for c in &mut chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Computes whether a book record has visible metadata/cover gaps worth highlighting.
pub fn book_has_metadata_gap(book: &BookRecordDto) -> bool {
    !book.has_cover
        || book.comments.as_deref().map(str::trim).unwrap_or("").is_empty()
        || book.tags.is_empty()
        || book.publisher.as_deref().map(str::trim).unwrap_or("").is_empty()
}

/// Generates a rich, screen-reader-friendly cover `alt` description for a book record.
pub fn format_book_cover_alt(book: &BookRecordDto) -> String {
    if !book.has_cover {
        return format!(
            "No cover image yet for {} by {}. Open AI Research & Cover to generate one.",
            book.title,
            book.primary_author()
        );
    }
    let series_part = book
        .series
        .as_deref()
        .map(|s| format!(", book {} of {}", book.series_index, s))
        .unwrap_or_default();
    let tag_part = if book.tags.is_empty() {
        String::new()
    } else {
        let preview = book.tags.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        format!(" ({preview})")
    };
    format!(
        "Cover art for {} by {}{}{}",
        book.title,
        book.primary_author(),
        series_part,
        tag_part
    )
}

// ---- M21.2 Python Calibre Switchover & Single-File Full-DB Backup DTOs ----

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct DiscoveredCalibreLibraryDto {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub book_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub format_counts: std::collections::BTreeMap<String, usize>,
    #[serde(default)]
    pub custom_column_count: usize,
    #[serde(default)]
    pub virtual_library_count: usize,
    #[serde(default)]
    pub saved_search_count: usize,
    #[serde(default)]
    pub source_hint: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiscoverCalibreResponseDto {
    #[serde(default)]
    pub libraries: Vec<DiscoveredCalibreLibraryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigratePlanRequestDto {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct CustomColumnInfoDto {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub datatype: String,
    #[serde(default)]
    pub is_multiple: bool,
    #[serde(default)]
    pub normalized: bool,
    #[serde(default)]
    pub mark_for_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct MigrationPlanDto {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub book_count: usize,
    #[serde(default)]
    pub format_count: usize,
    #[serde(default)]
    pub opf_count: usize,
    #[serde(default)]
    pub readalong_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub integrity_ok: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub custom_columns: Vec<CustomColumnInfoDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct MigrationReportDto {
    #[serde(default)]
    pub applied: bool,
    #[serde(default)]
    pub rollback_snapshot: Option<String>,
    #[serde(default)]
    pub verified_files: usize,
    #[serde(default)]
    pub target_book_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrateExecuteRequestDto {
    pub source: String,
    pub target: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct SwitchReportDto {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default)]
    pub migration_report: Option<MigrationReportDto>,
    #[serde(default)]
    pub verified_book_count: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullBackupCreateRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_state: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_voices: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct FullBackupSummaryDto {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub calibre_rs_version: String,
    #[serde(default)]
    pub source_library_uuid: String,
    #[serde(default)]
    pub book_count: usize,
    #[serde(default)]
    pub file_count: usize,
    #[serde(default)]
    pub unique_blob_count: usize,
    #[serde(default)]
    pub uncompressed_bytes: u64,
    #[serde(default)]
    pub stored_bytes: u64,
    #[serde(default)]
    pub dedup_saved_bytes: u64,
    #[serde(default)]
    pub manifest_sha256: String,
    #[serde(default)]
    pub includes_state: bool,
    #[serde(default)]
    pub includes_voices: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct FullBackupReportDto {
    #[serde(default)]
    pub backup_path: String,
    #[serde(default)]
    pub summary: FullBackupSummaryDto,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullBackupPathRequestDto {
    pub backup_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct FullBackupVerificationDto {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub integrity_ok: bool,
    #[serde(default)]
    pub manifest_ok: bool,
    #[serde(default)]
    pub blobs_checked: usize,
    #[serde(default)]
    pub files_checked: usize,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FullBackupRestoreRequestDto {
    pub backup_path: String,
    pub target_library_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_state_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct FullRestoreReportDto {
    #[serde(default)]
    pub restored_library_dir: String,
    #[serde(default)]
    pub restored_state_dir: Option<String>,
    #[serde(default)]
    pub restored_files: usize,
    #[serde(default)]
    pub restored_bytes: u64,
    #[serde(default)]
    pub verified_book_count: usize,
}

// ---- Wave 22B Category Notes (notes.db) & Multi-Library Switcher DTOs ----

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CategoryNoteDto {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub item: String,
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub searchable_text: String,
    #[serde(default)]
    pub mtime: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NotesListResponseDto {
    #[serde(default)]
    pub notes: Vec<CategoryNoteDto>,
    #[serde(default)]
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpsertNoteRequestDto {
    pub doc: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeleteNoteResponseDto {
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub item: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct LibraryEntryDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub exists: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LibrariesListResponseDto {
    #[serde(default)]
    pub active: LibraryEntryDto,
    #[serde(default)]
    pub libraries: Vec<LibraryEntryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SwitchLibraryRequestDto {
    pub path: String,
    #[serde(default)]
    pub create: bool,
}

// ---- M45/M46 Manga, Comic Reader & Mihon Ecosystem DTOs ----

/// Builds the server-relative URL for a comic page image with optional thumbnail, crop, and split params.
pub fn comic_page_url(
    book_id: i64,
    page_index: usize,
    thumb: bool,
    crop: bool,
    split: Option<&str>,
) -> String {
    let mut params = Vec::with_capacity(3);
    if thumb {
        params.push("thumb=1".to_string());
    }
    if crop {
        params.push("crop=1".to_string());
    }
    if let Some(half) = split.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(format!("split={}", urlencoding::encode(half)));
    }
    let base = format!("/api/books/{book_id}/comic/pages/{page_index}");
    if params.is_empty() {
        base
    } else {
        format!("{base}?{}", params.join("&"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComicInfoPageDto {
    #[serde(default)]
    pub image: usize,
    #[serde(default)]
    pub page_type: String,
    #[serde(default)]
    pub double_page: bool,
    #[serde(default)]
    pub image_width: Option<u32>,
    #[serde(default)]
    pub image_height: Option<u32>,
    #[serde(default)]
    pub bookmark: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComicInfoDto {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub number: Option<String>,
    #[serde(default)]
    pub volume: Option<i32>,
    #[serde(default)]
    pub count: Option<i32>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub month: Option<i32>,
    #[serde(default)]
    pub day: Option<i32>,
    #[serde(default)]
    pub writer: Option<String>,
    #[serde(default)]
    pub penciller: Option<String>,
    #[serde(default)]
    pub inker: Option<String>,
    #[serde(default)]
    pub colorist: Option<String>,
    #[serde(default)]
    pub letterer: Option<String>,
    #[serde(default)]
    pub cover_artist: Option<String>,
    #[serde(default)]
    pub editor: Option<String>,
    #[serde(default)]
    pub translator: Option<String>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub imprint: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub web: Option<String>,
    #[serde(default)]
    pub page_count: Option<u32>,
    #[serde(default)]
    pub language_iso: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub black_and_white: Option<String>,
    #[serde(default)]
    pub manga: Option<String>,
    #[serde(default)]
    pub characters: Option<String>,
    #[serde(default)]
    pub teams: Option<String>,
    #[serde(default)]
    pub locations: Option<String>,
    #[serde(default)]
    pub story_arc: Option<String>,
    #[serde(default)]
    pub story_arc_number: Option<String>,
    #[serde(default)]
    pub age_rating: Option<String>,
    #[serde(default)]
    pub pages: Vec<ComicInfoPageDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComicPageDto {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub aspect_ratio: Option<f64>,
    #[serde(default)]
    pub is_landscape: bool,
    #[serde(default)]
    pub is_tall_strip: bool,
    #[serde(default)]
    pub is_double_page: bool,
    #[serde(default)]
    pub page_type: Option<String>,
    #[serde(default)]
    pub bookmark: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicSeriesNavDto {
    #[serde(default)]
    pub series_name: String,
    #[serde(default)]
    pub prev_book_id: Option<i64>,
    #[serde(default)]
    pub next_book_id: Option<i64>,
    #[serde(default)]
    pub volume_label: Option<String>,
    #[serde(default)]
    pub prev_volume_label: Option<String>,
    #[serde(default)]
    pub next_volume_label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ComicManifestDto {
    #[serde(default)]
    pub book_id: i64,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub page_count: usize,
    #[serde(default)]
    pub pages: Vec<ComicPageDto>,
    #[serde(default)]
    pub comic_info: Option<ComicInfoDto>,
    #[serde(default)]
    pub reading_direction: String,
    #[serde(default)]
    pub is_webtoon_hint: bool,
    #[serde(default)]
    pub series_nav: Option<ComicSeriesNavDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MihonCategoryDto {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub flags: i64,
    #[serde(default)]
    pub book_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateCategoryRequestDto {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateCategoryRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CategorySingleResponseDto {
    pub category: MihonCategoryDto,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CategoriesListResponseDto {
    #[serde(default)]
    pub categories: Vec<MihonCategoryDto>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BookCategoriesResponseDto {
    #[serde(default)]
    pub book_id: i64,
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub category_ids: Vec<i64>,
    #[serde(default)]
    pub categories: Vec<MihonCategoryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetBookCategoriesRequestDto {
    pub category_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MihonSeriesSummaryDto {
    #[serde(default, alias = "name")]
    pub series_name: String,
    #[serde(default, alias = "total_chapters")]
    pub book_count: usize,
    #[serde(default)]
    pub read_count: usize,
    #[serde(default)]
    pub unread_count: usize,
    #[serde(default)]
    pub bookmarked_count: usize,
    #[serde(default)]
    pub cover_book_id: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub categories: Vec<MihonCategoryDto>,
    #[serde(default, alias = "latest_updated_at")]
    pub last_read_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeriesListResponseDto {
    #[serde(default)]
    pub series: Vec<MihonSeriesSummaryDto>,
    #[serde(default)]
    pub total: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MihonSeriesChapterDto {
    #[serde(default)]
    pub book_id: i64,
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub volume_label: Option<String>,
    #[serde(default)]
    pub series_index: f64,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub is_read: bool,
    #[serde(default)]
    pub is_bookmarked: bool,
    #[serde(default)]
    pub last_page_read: usize,
    #[serde(default)]
    pub total_pages: usize,
    #[serde(default)]
    pub scanlator: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SeriesDetailResponseDto {
    #[serde(default, alias = "name")]
    pub series_name: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub cover_book_id: Option<i64>,
    #[serde(default)]
    pub total_chapters: usize,
    #[serde(default)]
    pub unread_count: usize,
    #[serde(default)]
    pub bookmarked_count: usize,
    #[serde(default)]
    pub next_unread_book_id: Option<i64>,
    #[serde(default)]
    pub chapters: Vec<MihonSeriesChapterDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MarkSeriesChaptersRequestDto {
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up_to_book_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub book_ids: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MarkSeriesChaptersResponseDto {
    #[serde(default)]
    pub series_name: String,
    #[serde(default)]
    pub action: String,
    #[serde(default, alias = "updated")]
    pub updated_count: usize,
    #[serde(default)]
    pub updated_book_ids: Vec<i64>,
    #[serde(default)]
    pub advanced_trackers: Vec<TrackerLinkDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChapterStateRecordDto {
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub is_read: bool,
    #[serde(default)]
    pub is_bookmarked: bool,
    #[serde(default)]
    pub last_page_read: i64,
    #[serde(default)]
    pub total_pages: i64,
    #[serde(default)]
    pub scanlator: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChapterStateRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_read: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_bookmarked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_page_read: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_pages: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanlator: Option<String>,
    #[serde(default)]
    pub incognito: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChapterStateResponseDto {
    #[serde(default)]
    pub incognito: bool,
    #[serde(default)]
    pub persisted: bool,
    #[serde(default)]
    pub state: Option<ChapterStateRecordDto>,
    #[serde(default)]
    pub transitioned_to_read: Option<bool>,
    #[serde(default)]
    pub advanced_trackers: Vec<TrackerLinkDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerServiceDto {
    #[serde(default, alias = "id")]
    pub key: String,
    #[serde(default, alias = "name")]
    pub display_name: String,
    #[serde(default)]
    pub url_template: String,
    #[serde(default)]
    pub self_hosted: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrackerServicesResponseDto {
    #[serde(default)]
    pub services: Vec<TrackerServiceDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackerLinkDto {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub book_id: i64,
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub remote_id: String,
    #[serde(default)]
    pub remote_url: Option<String>,
    #[serde(default, alias = "title")]
    pub remote_title: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub last_chapter_read: Option<f64>,
    #[serde(default)]
    pub total_chapters: Option<i64>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrackerSingleResponseDto {
    pub tracker: TrackerLinkDto,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrackerLinksResponseDto {
    #[serde(default)]
    pub book_id: i64,
    #[serde(default)]
    pub book_uuid: String,
    #[serde(default)]
    pub trackers: Vec<TrackerLinkDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateTrackerLinkRequestDto {
    pub service: String,
    pub remote_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_chapter_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_chapters: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateTrackerLinkRequestDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<Option<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_chapter_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_chapters: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_title: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportMihonLocalRequestDto {
    pub source_dir: String,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_loose_dir: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ImportMihonLocalResponseDto {
    #[serde(default)]
    pub series_count: usize,
    #[serde(default, alias = "chapters_found")]
    pub chapter_count: usize,
    #[serde(default, alias = "packed_loose_chapters")]
    pub packed_count: usize,
    #[serde(default, alias = "imported_books")]
    pub imported_count: usize,
    #[serde(default)]
    pub skipped_count: usize,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MihonBackupBundleDto {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub categories: Vec<serde_json::Value>,
    #[serde(default)]
    pub book_categories: Vec<serde_json::Value>,
    #[serde(default)]
    pub chapter_states: Vec<serde_json::Value>,
    #[serde(default)]
    pub tracker_links: Vec<serde_json::Value>,
    #[serde(default)]
    pub reader_overrides: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MihonRestoreResponseDto {
    #[serde(default)]
    pub restored_categories: usize,
    #[serde(default)]
    pub restored_book_categories: usize,
    #[serde(default)]
    pub restored_chapter_states: usize,
    #[serde(default, alias = "restored_tracker_links")]
    pub restored_trackers: usize,
    #[serde(default)]
    pub restored_overrides: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epub_editor_entry_dto_accepts_name_and_size_aliases() {
        let json = r#"{"name":"OEBPS/content.opf","size":1234,"compressed_size":500,"media_type":"application/oebps-package+xml","is_text":true}"#;
        let entry: EpubEditorEntryDto =
            serde_json::from_str(json).expect("EpubEditorEntryDto should parse name/size aliases");
        assert_eq!(entry.path, "OEBPS/content.opf");
        assert_eq!(entry.size_bytes, 1234);
        assert_eq!(entry.media_type, "application/oebps-package+xml");
        assert!(entry.is_text);
    }

    #[test]
    fn chapter_summary_and_content_dtos_parse_defaults() {
        let summary: ChapterSummaryDto =
            serde_json::from_str(r#"{"index":0,"title":"Prologue","char_count":1200}"#)
                .expect("ChapterSummaryDto should default block_count");
        assert_eq!(summary.index, 0);
        assert_eq!(summary.block_count, 0);
        assert_eq!(summary.char_count, 1200);

        let content_json = r#"{
            "book_id": 7,
            "index": 1,
            "title": "Chapter 1",
            "total_chapters": 5,
            "word_count": 320,
            "char_count": 1800,
            "blocks": [
                {"index": 0, "kind": "Heading", "text": "Arrival", "href": null, "mathml": null, "tex": null},
                {"index": 1, "kind": "Equation", "text": "E = mc^2", "mathml": "<math><mi>E</mi></math>", "tex": "E = mc^2"}
            ]
        }"#;
        let content: ChapterContentDto =
            serde_json::from_str(content_json).expect("ChapterContentDto should deserialize");
        assert_eq!(content.book_id, 7);
        assert_eq!(content.total_chapters, 5);
        assert_eq!(content.blocks.len(), 2);
        assert_eq!(content.blocks[0].kind, "Heading");
        assert_eq!(
            content.blocks[1].mathml.as_deref(),
            Some("<math><mi>E</mi></math>")
        );
        assert_eq!(content.blocks[1].tex.as_deref(), Some("E = mc^2"));
    }

    #[test]
    fn tag_browser_dto_deserializes_server_payload() {
        let json = r#"{"categories":[{"key":"authors","label":"Authors","is_custom":false,"items":[{"name":"Lewis Carroll","value":"Lewis Carroll","count":1,"search_query":"authors:\"Lewis Carroll\""}]}]}"#;
        let resp: TagBrowserResponseDto =
            serde_json::from_str(json).expect("TagBrowserResponseDto should deserialize");
        assert_eq!(resp.categories.len(), 1);
        let cat = &resp.categories[0];
        assert_eq!(cat.id, "authors");
        assert!(!cat.is_custom);
        assert_eq!(cat.items[0].name, "Lewis Carroll");
        assert_eq!(cat.items[0].value, "Lewis Carroll");
        assert_eq!(cat.items[0].count, 1);
    }

    #[test]
    fn saved_searches_dto_deserializes_map_and_list_payloads() {
        let server_json = r#"{"searches":{"favorites":"rating:>=4","sci-fi":"tag:\"Sci-Fi\""}}"#;
        let resp: SavedSearchesResponseDto =
            serde_json::from_str(server_json).expect("server map payload should deserialize");
        assert_eq!(
            resp.searches,
            vec![
                SavedSearchDto {
                    name: "favorites".into(),
                    query: "rating:>=4".into(),
                },
                SavedSearchDto {
                    name: "sci-fi".into(),
                    query: r#"tag:"Sci-Fi""#.into(),
                },
            ]
        );

        let list_json = r#"{"searches":[{"name":"unread","query":"tags:unread"}]}"#;
        let list_resp: SavedSearchesResponseDto =
            serde_json::from_str(list_json).expect("legacy list payload should deserialize");
        assert_eq!(list_resp.searches.len(), 1);
        assert_eq!(list_resp.searches[0].name, "unread");
    }

    #[test]
    fn tag_mapper_rule_dto_matches_server_wire_format() {
        let server_json = r#"{
            "match_pattern": "sci-fi",
            "is_regex": false,
            "action": "rename",
            "replacement": "Science Fiction",
            "delimiter": null,
            "case_sensitive": false
        }"#;
        let rule: TagMapperRuleDto =
            serde_json::from_str(server_json).expect("server MapperRule JSON should deserialize");
        assert_eq!(rule.action, "rename");
        assert_eq!(rule.match_value, "sci-fi");
        assert_eq!(rule.replacement.as_deref(), Some("Science Fiction"));

        let wire = serde_json::to_value(&rule).expect("serialize TagMapperRuleDto");
        assert_eq!(wire["match_pattern"], "sci-fi");
        assert_eq!(wire["replacement"], "Science Fiction");
        assert!(wire.get("match_value").is_none());

        let remove_rule = TagMapperRuleDto {
            action: "remove".into(),
            match_value: "obsolete".into(),
            replacement: None,
        };
        let remove_wire = serde_json::to_value(&remove_rule).expect("serialize remove rule");
        assert_eq!(remove_wire["match_pattern"], "obsolete");
        assert_eq!(remove_wire["replacement"], "");

        let legacy: TagMapperRuleDto =
            serde_json::from_str(r#"{"action":"rename","match_value":"old","replacement":"new"}"#)
                .expect("legacy match_value alias should deserialize");
        assert_eq!(legacy.match_value, "old");
        assert_eq!(legacy.replacement.as_deref(), Some("new"));
    }

    #[test]
    fn library_health_report_dto_deserializes_server_payload() {
        let server_json = r#"{
            "ok": false,
            "pragma_integrity": "ok",
            "missing_book_dirs": [],
            "missing_format_files": [[1, "EPUB", "/lib/Author/Book/book.epub"]],
            "size_mismatches": [],
            "missing_metadata_opf": [],
            "extra_unindexed_files": ["/lib/Author/Book/stray.txt"],
            "orphan_folders": ["/lib/Ghost"],
            "orphan_links": []
        }"#;
        let report: LibraryHealthReportDto =
            serde_json::from_str(server_json).expect("server LibraryHealthReport should parse");
        assert!(!report.ok);
        assert_eq!(report.total_books, 0);
        assert_eq!(
            report.missing_formats,
            vec!["book 1 (EPUB): /lib/Author/Book/book.epub"]
        );
        assert_eq!(report.extra_files, vec!["/lib/Author/Book/stray.txt"]);
        assert_eq!(report.orphan_folders, vec!["/lib/Ghost"]);
        assert_eq!(report.integrity_messages, vec!["ok"]);
    }

    #[test]
    fn book_check_issue_dto_deserializes_server_payload() {
        let server_json = r#"{
            "severity": "error",
            "code": "invalid_xhtml",
            "location": "OEBPS/ch1.xhtml",
            "message": "XHTML XML parse error: unexpected EOF"
        }"#;
        let issue: BookCheckIssueDto =
            serde_json::from_str(server_json).expect("server BookCheckIssue should parse");
        assert_eq!(issue.severity, "error");
        assert_eq!(issue.path, "OEBPS/ch1.xhtml");
        assert_eq!(issue.message, "XHTML XML parse error: unexpected EOF");
    }

    #[test]
    fn comic_page_url_and_mihon_dtos_work() {
        assert_eq!(
            comic_page_url(9, 3, false, false, None),
            "/api/books/9/comic/pages/3"
        );
        assert_eq!(
            comic_page_url(9, 3, true, true, Some("right")),
            "/api/books/9/comic/pages/3?thumb=1&crop=1&split=right"
        );
        assert_eq!(
            comic_page_url(12, 0, false, true, Some("left")),
            "/api/books/12/comic/pages/0?crop=1&split=left"
        );

        let manifest: ComicManifestDto = serde_json::from_str(
            r#"{
                "book_id": 42,
                "format": "CBZ",
                "page_count": 2,
                "pages": [
                    {"index": 0, "name": "001.png", "width": 1200, "height": 1800, "aspect_ratio": 0.667, "is_landscape": false, "is_tall_strip": false},
                    {"index": 1, "name": "002.png", "width": 2400, "height": 1800, "aspect_ratio": 1.333, "is_landscape": true, "is_tall_strip": false}
                ],
                "reading_direction": "rtl",
                "is_webtoon_hint": false,
                "series_nav": {"series_name": "Blade", "prev_book_id": 41, "next_book_id": 43, "volume_label": "Vol. 42", "prev_volume_label": "Vol. 41", "next_volume_label": "Vol. 43"}
            }"#,
        )
        .expect("ComicManifestDto should deserialize");
        assert_eq!(manifest.book_id, 42);
        assert_eq!(manifest.pages.len(), 2);
        assert!(manifest.pages[1].is_landscape);
        assert_eq!(manifest.series_nav.as_ref().and_then(|n| n.next_book_id), Some(43));
        assert_eq!(
            manifest
                .series_nav
                .as_ref()
                .and_then(|n| n.prev_volume_label.as_deref()),
            Some("Vol. 41")
        );
        assert_eq!(
            manifest
                .series_nav
                .as_ref()
                .and_then(|n| n.next_volume_label.as_deref()),
            Some("Vol. 43")
        );

        let legacy_nav: ComicSeriesNavDto = serde_json::from_str(
            r#"{"series_name": "Blade", "prev_book_id": 41, "next_book_id": 43, "volume_label": "Vol. 42"}"#,
        )
        .expect("legacy ComicSeriesNavDto should deserialize");
        assert_eq!(legacy_nav.prev_volume_label, None);
        assert_eq!(legacy_nav.next_volume_label, None);

        let req = ChapterStateRequestDto {
            is_read: Some(true),
            last_page_read: Some(19),
            total_pages: Some(20),
            incognito: true,
            ..Default::default()
        };
        let wire = serde_json::to_value(&req).expect("serialize ChapterStateRequestDto");
        assert_eq!(wire["is_read"], true);
        assert_eq!(wire["incognito"], true);
        assert!(wire.get("is_bookmarked").is_none());

        // Verify live `genesis-server::mihon_api` & `trackers_api` wire formats deserialize cleanly.
        let ch_resp: ChapterStateResponseDto = serde_json::from_str(
            r#"{"incognito":false,"persisted":true,"state":{"book_uuid":"u-1","is_read":true,"is_bookmarked":false,"last_page_read":19,"total_pages":20,"scanlator":null,"updated_at":"2026-12-25T00:00:00Z"},"transitioned_to_read":true,"advanced_trackers":[]}"#,
        )
        .expect("ChapterStateResponseDto should parse live server payload");
        assert!(ch_resp.persisted);
        assert_eq!(ch_resp.transitioned_to_read, Some(true));

        let cat_resp: CategorySingleResponseDto = serde_json::from_str(
            r#"{"category":{"id":3,"name":"Manga","sort_order":1,"flags":0}}"#,
        )
        .expect("CategorySingleResponseDto should parse");
        assert_eq!(cat_resp.category.name, "Manga");

        let svc_resp: TrackerServicesResponseDto = serde_json::from_str(
            r#"{"services":[{"key":"anilist","display_name":"AniList","url_template":"https://anilist.co/manga/{remote_id}","self_hosted":false}]}"#,
        )
        .expect("TrackerServicesResponseDto should parse");
        assert_eq!(svc_resp.services[0].key, "anilist");
        assert_eq!(svc_resp.services[0].display_name, "AniList");

        let series_resp: SeriesDetailResponseDto = serde_json::from_str(
            r#"{"name":"Blade","total_chapters":2,"unread_count":1,"bookmarked_count":0,"next_unread_book_id":2,"chapters":[{"book_id":1,"book_uuid":"u-1","title":"Vol 1","series_index":1.0,"formats":["CBZ"],"is_read":true,"is_bookmarked":false,"last_page_read":19,"total_pages":20,"scanlator":null,"updated_at":null}]}"#,
        )
        .expect("SeriesDetailResponseDto should parse live server payload");
        assert_eq!(series_resp.series_name, "Blade");
        assert_eq!(series_resp.next_unread_book_id, Some(2));
    }
}
