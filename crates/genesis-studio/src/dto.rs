//! WASM-safe strongly-typed DTOs shared across `genesis-studio`, `genesis-server`,
//! `genesis-cli`, `calibre-tauri`, and Wave 7's Leptos WASM SPA.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::cover_gen::CoverGenBackendChoice;
use crate::vram::{DEFAULT_KEEP_ALIVE, VramResidencyPolicy};

/// Discrete intensity values matching `director.py`.
pub const ALLOWED_INTENSITIES: &[u8] = &[0, 1, 2];

/// Discrete post-speech pause durations (milliseconds) matching `director.py`.
pub const ALLOWED_PAUSES_MS: &[u32] = &[0, 120, 250, 500];

/// Emotional delivery mood matching `director.py::MOODS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    #[default]
    Neutral,
    Relief,
    Suspicion,
    Joy,
    Fear,
    Anger,
    Sadness,
}

impl Mood {
    pub const ALL: &'static [Mood] = &[
        Mood::Neutral,
        Mood::Relief,
        Mood::Suspicion,
        Mood::Joy,
        Mood::Fear,
        Mood::Anger,
        Mood::Sadness,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Mood::Neutral => "neutral",
            Mood::Relief => "relief",
            Mood::Suspicion => "suspicion",
            Mood::Joy => "joy",
            Mood::Fear => "fear",
            Mood::Anger => "anger",
            Mood::Sadness => "sadness",
        }
    }
}

impl fmt::Display for Mood {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Mood {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "neutral" => Ok(Mood::Neutral),
            "relief" => Ok(Mood::Relief),
            "suspicion" => Ok(Mood::Suspicion),
            "joy" => Ok(Mood::Joy),
            "fear" => Ok(Mood::Fear),
            "anger" => Ok(Mood::Anger),
            "sadness" => Ok(Mood::Sadness),
            other => Err(format!("unsupported mood '{other}'")),
        }
    }
}

/// Baseline character vocal delivery matching `director.py::BASELINES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Baseline {
    #[default]
    Neutral,
    Bright,
    Low,
    Brisk,
    Measured,
}

impl Baseline {
    pub const ALL: &'static [Baseline] = &[
        Baseline::Neutral,
        Baseline::Bright,
        Baseline::Low,
        Baseline::Brisk,
        Baseline::Measured,
    ];

    pub const NON_NEUTRAL: &'static [Baseline] = &[
        Baseline::Bright,
        Baseline::Low,
        Baseline::Brisk,
        Baseline::Measured,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Baseline::Neutral => "neutral",
            Baseline::Bright => "bright",
            Baseline::Low => "low",
            Baseline::Brisk => "brisk",
            Baseline::Measured => "measured",
        }
    }
}

impl fmt::Display for Baseline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Baseline {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "neutral" => Ok(Baseline::Neutral),
            "bright" => Ok(Baseline::Bright),
            "low" => Ok(Baseline::Low),
            "brisk" => Ok(Baseline::Brisk),
            "measured" => Ok(Baseline::Measured),
            other => Err(format!("unsupported baseline '{other}'")),
        }
    }
}

/// Speaking pace matching `director.py`'s cue schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pace {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl Pace {
    pub const ALL: &'static [Pace] = &[Pace::Slow, Pace::Normal, Pace::Fast];

    pub const fn as_str(self) -> &'static str {
        match self {
            Pace::Slow => "slow",
            Pace::Normal => "normal",
            Pace::Fast => "fast",
        }
    }

    pub const fn speed_multiplier(self) -> f32 {
        match self {
            Pace::Slow => 0.88,
            Pace::Normal => 1.0,
            Pace::Fast => 1.14,
        }
    }
}

impl fmt::Display for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Pace {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "slow" => Ok(Pace::Slow),
            "normal" => Ok(Pace::Normal),
            "fast" => Ok(Pace::Fast),
            other => Err(format!("unsupported pace '{other}'")),
        }
    }
}

/// Speaking character cast entry mapping a canonical speaker key to aliases and voice preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CastMember {
    pub id: String,
    #[serde(default)]
    pub baseline: Baseline,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl CastMember {
    pub fn new(id: impl Into<String>, baseline: Baseline) -> Self {
        Self {
            id: id.into(),
            baseline,
            aliases: Vec::new(),
            voice_id: None,
            style: None,
        }
    }
}

/// Validated exact-word pronunciation override entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PronunciationRule {
    pub term: String,
    pub reading: String,
}

impl PronunciationRule {
    pub fn new(term: impl Into<String>, reading: impl Into<String>) -> Self {
        Self {
            term: term.into(),
            reading: reading.into(),
        }
    }
}

/// Per-passage delivery cue specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueSpec {
    pub id: String,
    pub scene: String,
    pub speaker: String,
    #[serde(default)]
    pub mood: Mood,
    #[serde(default)]
    pub intensity: u8,
    #[serde(default)]
    pub pace: Pace,
    #[serde(default)]
    pub pause_ms: u32,
    #[serde(default)]
    pub uncertain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_override: Option<String>,
}

impl CueSpec {
    pub fn neutral(id: impl Into<String>, scene: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            scene: scene.into(),
            speaker: "narrator".to_string(),
            mood: Mood::Neutral,
            intensity: 0,
            pace: Pace::Normal,
            pause_ms: 0,
            uncertain: false,
            text_override: None,
        }
    }

    pub fn uncertain_narrator(id: impl Into<String>, scene: impl Into<String>) -> Self {
        let mut cue = Self::neutral(id, scene);
        cue.uncertain = true;
        cue
    }

    /// Formats a compact TTS direction instruction string from mood, intensity, and pace.
    pub fn to_instruct(&self, cast_style: Option<&str>) -> String {
        let mut parts = Vec::with_capacity(3);
        if let Some(style) = cast_style.filter(|s| !s.trim().is_empty()) {
            parts.push(style.trim().to_string());
        }
        if self.mood != Mood::Neutral || self.intensity > 0 {
            let strength = match self.intensity {
                0 => "subtle",
                1 => "moderate",
                _ => "strong",
            };
            parts.push(format!("{strength} {}", self.mood));
        }
        if self.pace != Pace::Normal {
            parts.push(format!("{} pace", self.pace));
        }
        parts.join(", ")
    }
}

/// Recorded synthesis version for A/B take comparison on a chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeVersion {
    pub take_number: u32,
    pub created_at: DateTime<Utc>,
    pub audio_ref: String,
    pub duration_ms: u64,
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    pub cue: CueSpec,
    pub spoken_text: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub is_verified: bool,
}

/// Verification / synthesis status of a chunk matching `director.py::ChunkStatus` plus lifecycle states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkStatus {
    #[default]
    Pending,
    Synthesizing,
    Verified,
    Flagged,
    Revising,
    Unchecked,
}

impl ChunkStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            ChunkStatus::Pending => "pending",
            ChunkStatus::Synthesizing => "synthesizing",
            ChunkStatus::Verified => "verified",
            ChunkStatus::Flagged => "flagged",
            ChunkStatus::Revising => "revising",
            ChunkStatus::Unchecked => "unchecked",
        }
    }
}

impl fmt::Display for ChunkStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Pipeline phase matching `director.py::ProgressPhase` plus `Complete`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StudioPhase {
    #[default]
    Direction,
    Synthesis,
    Verification,
    Mastering,
    Revision,
    Complete,
}

impl StudioPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            StudioPhase::Direction => "direction",
            StudioPhase::Synthesis => "synthesis",
            StudioPhase::Verification => "verification",
            StudioPhase::Mastering => "mastering",
            StudioPhase::Revision => "revision",
            StudioPhase::Complete => "complete",
        }
    }
}

impl fmt::Display for StudioPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compact chunk summary emitted in progress events and studio listing endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkSummary {
    pub id: String,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub scene: String,
    pub index: usize,
    pub text: String,
    pub spoken_text: String,
    pub cue: CueSpec,
    pub status: ChunkStatus,
    #[serde(default)]
    pub reason: String,
    pub active_take_index: usize,
    pub take_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wav_path: Option<String>,
    pub source_start: usize,
    pub source_end: usize,
    pub source_utf16_start: usize,
    pub source_utf16_end: usize,
}

/// Real-time studio progress event ready for SSE (`genesis-server`) and IPC (`calibre-tauri`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioProgressEvent {
    pub job_id: String,
    pub phase: StudioPhase,
    pub completed: usize,
    pub total: usize,
    pub elapsed_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_s: Option<f64>,
    pub rate_cps: f64,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk: Option<ChunkSummary>,
}

/// Live revision submission for a specific chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRequest {
    pub chunk_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mood: Option<Mood>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<Pace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_override: Option<String>,
    #[serde(default)]
    pub clear_text_override: bool,
    #[serde(default)]
    pub reroll: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RevisionRequest {
    pub fn new(chunk_id: impl Into<String>) -> Self {
        Self {
            chunk_id: chunk_id.into(),
            speaker: None,
            mood: None,
            intensity: None,
            pace: None,
            pause_ms: None,
            text_override: None,
            clear_text_override: false,
            reroll: false,
            reason: None,
        }
    }

    /// Merges a newer revision request into `self` for thread-safe coalescing.
    pub fn coalesce(&mut self, newer: RevisionRequest) {
        if let Some(speaker) = newer.speaker {
            self.speaker = Some(speaker);
        }
        if let Some(mood) = newer.mood {
            self.mood = Some(mood);
        }
        if let Some(intensity) = newer.intensity {
            self.intensity = Some(intensity);
        }
        if let Some(pace) = newer.pace {
            self.pace = Some(pace);
        }
        if let Some(pause_ms) = newer.pause_ms {
            self.pause_ms = Some(pause_ms);
        }
        if newer.clear_text_override {
            self.text_override = None;
            self.clear_text_override = true;
        } else if let Some(text_override) = newer.text_override {
            self.text_override = Some(text_override);
            self.clear_text_override = false;
        }
        self.reroll |= newer.reroll;
        if let Some(reason) = newer.reason {
            self.reason = Some(reason);
        }
    }
}

/// Interactive undoable edit command applied to a [`crate::session::StudioSession`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditCommand {
    UpdateCue {
        chunk_id: String,
        cue: CueSpec,
    },
    SelectTake {
        chunk_id: String,
        take_index: usize,
    },
    UpsertCast {
        member: CastMember,
    },
    RemoveCast {
        id: String,
    },
    SetPronunciation {
        term: String,
        reading: String,
    },
    RemovePronunciation {
        term: String,
    },
    ApplyScenePatch {
        scene_id: String,
        cues: Vec<CueSpec>,
    },
}

/// Direction and synthesis runtime configuration shared by clients and native runners.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectionConfig {
    pub model: String,
    pub base_url: String,
    pub single_pass: bool,
    pub concurrency: usize,
    pub skip_narration_cast: bool,
    pub unload_after_direction: bool,
    pub num_predict_cast: u32,
    pub num_predict_cues: u32,
    pub request_timeout_secs: u64,
    pub keep_alive: String,
    pub default_voice: String,
    pub tts_model: String,
    pub language: String,
}

impl Default for DirectionConfig {
    fn default() -> Self {
        Self {
            model: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            base_url: "http://127.0.0.1:11434".to_string(),
            single_pass: true,
            concurrency: 1,
            skip_narration_cast: false,
            unload_after_direction: true,
            num_predict_cast: 1024,
            num_predict_cues: 4096,
            request_timeout_secs: 300,
            keep_alive: DEFAULT_KEEP_ALIVE.to_string(),
            default_voice: "default".to_string(),
            tts_model: "omnivoice".to_string(),
            language: "en".to_string(),
        }
    }
}

/// Editable script cue node holding source offsets, current cue, status, and A/B take history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueNode {
    pub chunk_id: String,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub scene: String,
    pub index: usize,
    pub is_dialogue: bool,
    #[serde(default)]
    pub turn: String,
    pub text: String,
    pub source_start: usize,
    pub source_end: usize,
    pub source_utf16_start: usize,
    pub source_utf16_end: usize,
    pub cue: CueSpec,
    #[serde(default)]
    pub status: ChunkStatus,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub takes: Vec<TakeVersion>,
    #[serde(default)]
    pub active_take: usize,
    #[serde(default)]
    pub user_override: bool,
}

impl CueNode {
    pub fn active_take_version(&self) -> Option<&TakeVersion> {
        self.takes.get(self.active_take)
    }

    pub fn effective_text(&self) -> &str {
        self.cue.text_override.as_deref().unwrap_or(&self.text)
    }
}

/// Serializable full snapshot of a studio editing session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioSnapshot {
    pub job_id: String,
    pub book_title: String,
    pub phase: StudioPhase,
    pub config: DirectionConfig,
    #[serde(default)]
    pub continuity: String,
    #[serde(default)]
    pub cast: BTreeMap<String, CastMember>,
    #[serde(default)]
    pub pronunciations: BTreeMap<String, String>,
    #[serde(default)]
    pub cues: Vec<CueNode>,
    #[serde(default)]
    pub undo_depth: usize,
    #[serde(default)]
    pub redo_depth: usize,
}

/// Authenticated user DTO matching `genesis-server::auth_db::UserInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookAuthUser {
    pub id: i64,
    pub username: String,
    pub role: String,
    pub created_at: String,
}

/// Cross-device Whispersync reading/listening position DTO matching `genesis-server`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPositionDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<i64>,
    pub book_uuid: String,
    pub edition: String,
    pub recording_sha256: String,
    pub source_anchor: String,
    pub offset_ms: i64,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Wave 7 (M10.1): Configurable GPU/AI Backends, Model Manager & Default Aha
// ---------------------------------------------------------------------------

/// Default voice profile ID for the personal **Design** OmniVoice bundle.
pub const DEFAULT_DESIGN_VOICE_ID: &str = "design-omnivoice";

/// Display name for the personal **Design** OmniVoice default voice profile.
pub const DEFAULT_DESIGN_VOICE_NAME: &str = "Design (OmniVoice Personal)";

/// Default Hugging Face repository ID for the private personal **Design** OmniVoice bundle.
pub const DEFAULT_DESIGN_HF_REPO: &str = "tyler274/omnivoice-design";

/// Default local directory holding the packaged **Design** OmniVoice bundle.
pub const DEFAULT_DESIGN_LOCAL_DIR: &str = "/home/luluco/models/omnivoice-design";

/// Default local reference WAV sample path for the **Design** OmniVoice voice.
pub const DEFAULT_DESIGN_SAMPLE_PATH: &str =
    "/home/luluco/models/omnivoice-design/samples/design_ref.wav";

/// Authorized fallback Voicebox profile ID for the Calibre Aha narrator clone.
pub const DEFAULT_AHA_PROFILE_ID: &str = "00613a3b-6460-4b4c-81df-13b06418310e";

/// Display name for the authorized fallback Calibre Aha narrator clone.
pub const DEFAULT_AHA_PROFILE_NAME: &str = "Aha · Calibre narrator";

/// Default local WAV sample path for the authorized Calibre Aha narrator clone.
pub const DEFAULT_AHA_SAMPLE_PATH: &str =
    "/home/luluco/.local/share/calibre-voicebox/narrator/narrator.wav";

/// Default Voicebox data directory on Linux hosts.
pub const DEFAULT_VOICEBOX_DATA_DIR: &str = "/home/luluco/.local/share/calibre-voicebox";

/// Default local Ollama server URL.
pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";

/// Standard (non-uncensored) Ollama tag for Qwen4 35B-A3B A8E4 128K, kept selectable as an alternative.
pub const QWEN4_OLLAMA_TAG: &str = "MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest";

/// Canonical Hugging Face repository ID for the uncensored Qwen4 35B-A3B A8E4 128K director weights.
pub const QWEN4_UNCENSORED_HF_REPO: &str = "MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K";

/// Canonical Ollama tag for [`LlmDirectorChoice::Qwen4`] (uncensored Qwen4 35B-A3B A8E4 128K pulled from Hugging Face).
pub const QWEN4_UNCENSORED_OLLAMA_TAG: &str =
    "hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K";

/// Canonical Ollama tag for [`LlmDirectorChoice::Qwen3_8_27B`].
pub const QWEN3_8_27B_OLLAMA_TAG: &str = "qwen3.8:27b";

/// Canonical Ollama tag for Google Gemma 4 31B (~19.5 GB Q4, multimodal judge panel member).
pub const GEMMA4_31B_OLLAMA_TAG: &str = "gemma4:31b";

/// Canonical Ollama tag for Mistral Small 3.2 24B (~15 GB Q4, strict JSON rubric judge panel member).
pub const MISTRAL_SMALL3_2_24B_OLLAMA_TAG: &str = "mistral-small3.2:24b";

/// Canonical Ollama tag for DeepSeek-R1 32B (~19.5 GB Q4, CoT reasoning judge panel member).
pub const DEEPSEEK_R1_32B_OLLAMA_TAG: &str = "deepseek-r1:32b";

/// Canonical Ollama tag for Microsoft Phi-4 14B (~9 GB Q4, fast tie-breaker judge panel member).
pub const PHI4_14B_OLLAMA_TAG: &str = "phi4:14b";

/// Selectable GPU / compute backend for local inference and synthesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackendChoice {
    #[default]
    Auto,
    #[serde(rename = "cutile")]
    CuTile,
    #[serde(rename = "cuda_oxide")]
    CudaOxide,
    Cuda,
    Wgpu,
    Cpu,
}

impl GpuBackendChoice {
    pub const ALL: &'static [GpuBackendChoice] = &[
        GpuBackendChoice::Auto,
        GpuBackendChoice::CuTile,
        GpuBackendChoice::CudaOxide,
        GpuBackendChoice::Cuda,
        GpuBackendChoice::Wgpu,
        GpuBackendChoice::Cpu,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            GpuBackendChoice::Auto => "auto",
            GpuBackendChoice::CuTile => "cutile",
            GpuBackendChoice::CudaOxide => "cuda_oxide",
            GpuBackendChoice::Cuda => "cuda",
            GpuBackendChoice::Wgpu => "wgpu",
            GpuBackendChoice::Cpu => "cpu",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            GpuBackendChoice::Auto => "Auto (Best Available)",
            GpuBackendChoice::CuTile => "cuTile (NVIDIA)",
            GpuBackendChoice::CudaOxide => "cuda-oxide (Rust CUDA)",
            GpuBackendChoice::Cuda => "CUDA",
            GpuBackendChoice::Wgpu => "WGPU (Cross-Platform)",
            GpuBackendChoice::Cpu => "CPU Fallback",
        }
    }
}

impl fmt::Display for GpuBackendChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GpuBackendChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(GpuBackendChoice::Auto),
            "cutile" | "cu_tile" | "cu-tile" => Ok(GpuBackendChoice::CuTile),
            "cuda_oxide" | "cuda-oxide" | "cudaoxide" => Ok(GpuBackendChoice::CudaOxide),
            "cuda" => Ok(GpuBackendChoice::Cuda),
            "wgpu" => Ok(GpuBackendChoice::Wgpu),
            "cpu" => Ok(GpuBackendChoice::Cpu),
            other => Err(format!("unsupported gpu backend '{other}'")),
        }
    }
}

/// Selectable Text-to-Speech synthesis engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TtsEngineChoice {
    #[default]
    #[serde(rename = "qwen3_tts_1_7b")]
    Qwen3Tts1_7B,
    #[serde(rename = "qwen3_tts_0_6b")]
    Qwen3Tts0_6B,
    #[serde(rename = "omnivoice")]
    OmniVoice,
    #[serde(rename = "kokoro_82m")]
    Kokoro82M,
}

impl TtsEngineChoice {
    pub const ALL: &'static [TtsEngineChoice] = &[
        TtsEngineChoice::Qwen3Tts1_7B,
        TtsEngineChoice::Qwen3Tts0_6B,
        TtsEngineChoice::OmniVoice,
        TtsEngineChoice::Kokoro82M,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            TtsEngineChoice::Qwen3Tts1_7B => "qwen3_tts_1_7b",
            TtsEngineChoice::Qwen3Tts0_6B => "qwen3_tts_0_6b",
            TtsEngineChoice::OmniVoice => "omnivoice",
            TtsEngineChoice::Kokoro82M => "kokoro_82m",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            TtsEngineChoice::Qwen3Tts1_7B => "Qwen3-TTS 1.7B",
            TtsEngineChoice::Qwen3Tts0_6B => "Qwen3-TTS 0.6B",
            TtsEngineChoice::OmniVoice => "OmniVoice (CC-BY-NC)",
            TtsEngineChoice::Kokoro82M => "Kokoro-82M",
        }
    }

    pub const fn model_id(self) -> &'static str {
        match self {
            TtsEngineChoice::Qwen3Tts1_7B => "Qwen/Qwen3-TTS-12Hz-1.7B-Base",
            TtsEngineChoice::Qwen3Tts0_6B => "Qwen/Qwen3-TTS-12Hz-0.6B-Base",
            TtsEngineChoice::OmniVoice => "k2-fsa/OmniVoice",
            TtsEngineChoice::Kokoro82M => "kokoro-82m",
        }
    }

    pub const fn non_commercial_only(self) -> bool {
        matches!(self, TtsEngineChoice::OmniVoice)
    }
}

impl fmt::Display for TtsEngineChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TtsEngineChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "qwen3_tts_1_7b" | "qwen3-tts-1.7b" | "qwen3-tts-12hz-1.7b-base" => {
                Ok(TtsEngineChoice::Qwen3Tts1_7B)
            }
            "qwen3_tts_0_6b" | "qwen3-tts-0.6b" | "qwen3-tts-12hz-0.6b-base" => {
                Ok(TtsEngineChoice::Qwen3Tts0_6B)
            }
            "omnivoice" | "omni_voice" | "omni-voice" => Ok(TtsEngineChoice::OmniVoice),
            "kokoro_82m" | "kokoro-82m" | "kokoro" => Ok(TtsEngineChoice::Kokoro82M),
            other => Err(format!("unsupported tts engine '{other}'")),
        }
    }
}

/// Selectable Speech-to-Text verification / transcription engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttEngineChoice {
    #[default]
    WhisperBase,
    WhisperLargeV3Turbo,
    WhisperTiny,
}

impl SttEngineChoice {
    pub const ALL: &'static [SttEngineChoice] = &[
        SttEngineChoice::WhisperBase,
        SttEngineChoice::WhisperLargeV3Turbo,
        SttEngineChoice::WhisperTiny,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            SttEngineChoice::WhisperBase => "whisper_base",
            SttEngineChoice::WhisperLargeV3Turbo => "whisper_large_v3_turbo",
            SttEngineChoice::WhisperTiny => "whisper_tiny",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            SttEngineChoice::WhisperBase => "Whisper Base",
            SttEngineChoice::WhisperLargeV3Turbo => "Whisper Large v3 Turbo",
            SttEngineChoice::WhisperTiny => "Whisper Tiny",
        }
    }

    pub const fn model_id(self) -> &'static str {
        match self {
            SttEngineChoice::WhisperBase => "openai/whisper-base",
            SttEngineChoice::WhisperLargeV3Turbo => "openai/whisper-large-v3-turbo",
            SttEngineChoice::WhisperTiny => "openai/whisper-tiny",
        }
    }
}

impl fmt::Display for SttEngineChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SttEngineChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "whisper_base" | "whisper-base" | "base" => Ok(SttEngineChoice::WhisperBase),
            "whisper_large_v3_turbo" | "whisper-large-v3-turbo" | "turbo" => {
                Ok(SttEngineChoice::WhisperLargeV3Turbo)
            }
            "whisper_tiny" | "whisper-tiny" | "tiny" => Ok(SttEngineChoice::WhisperTiny),
            other => Err(format!("unsupported stt engine '{other}'")),
        }
    }
}

/// Selectable LLM director model backend for cast discovery and scene cueing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmDirectorChoice {
    #[default]
    Qwen4,
    #[serde(rename = "qwen3_8_27b")]
    Qwen3_8_27B,
    LocalGguf,
    Custom(String),
}

impl LlmDirectorChoice {
    /// Returns the Ollama model tag corresponding to this director selection, if any.
    pub fn ollama_tag(&self) -> Option<&str> {
        match self {
            LlmDirectorChoice::Qwen4 => Some(QWEN4_UNCENSORED_OLLAMA_TAG),
            LlmDirectorChoice::Qwen3_8_27B => Some(QWEN3_8_27B_OLLAMA_TAG),
            LlmDirectorChoice::LocalGguf => None,
            LlmDirectorChoice::Custom(tag) => {
                let trimmed = tag.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            LlmDirectorChoice::Qwen4 => {
                "Qwen4 35B-A3B Uncensored (128K, 24 GB VRAM)".to_string()
            }
            LlmDirectorChoice::Qwen3_8_27B => "Qwen3.8 27B (Ollama)".to_string(),
            LlmDirectorChoice::LocalGguf => "Local GGUF".to_string(),
            LlmDirectorChoice::Custom(tag) => format!("Custom ({tag})"),
        }
    }
}

/// Licensing distribution policy controlling non-commercial model weights (fail-closed in `Commercial`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistributionProfile {
    /// Default profile: allows `CC-BY-NC` weights such as `k2-fsa/OmniVoice`.
    #[default]
    NonCommercial,
    /// Fail-closed commercial profile: rejects any `non_commercial_only` model weights.
    Commercial,
}

impl DistributionProfile {
    pub const fn as_str(self) -> &'static str {
        match self {
            DistributionProfile::NonCommercial => "non_commercial",
            DistributionProfile::Commercial => "commercial",
        }
    }

    pub const fn allows_non_commercial(self) -> bool {
        matches!(self, DistributionProfile::NonCommercial)
    }
}

impl fmt::Display for DistributionProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DistributionProfile {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "non_commercial" | "non-commercial" | "noncommercial" => {
                Ok(DistributionProfile::NonCommercial)
            }
            "commercial" => Ok(DistributionProfile::Commercial),
            other => Err(format!("unsupported distribution profile '{other}'")),
        }
    }
}

/// Unified persisted AI/Voicebox runtime configuration shared across server, CLI, desktop, and WASM SPA.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRuntimeConfig {
    #[serde(default)]
    pub gpu_backend: GpuBackendChoice,
    #[serde(default)]
    pub tts_engine: TtsEngineChoice,
    #[serde(default)]
    pub stt_engine: SttEngineChoice,
    #[serde(default)]
    pub llm_director: LlmDirectorChoice,
    #[serde(default)]
    pub distribution_profile: DistributionProfile,
    #[serde(default = "default_design_voice_id_string")]
    pub default_voice_id: String,
    #[serde(default = "default_design_hf_repo_string")]
    pub design_voice_hf_repo: String,
    #[serde(default = "default_ollama_url_string")]
    pub ollama_url: String,
    #[serde(default = "default_voicebox_data_dir_string")]
    pub voicebox_data_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hybrid_offload_url: Option<String>,
    #[serde(default)]
    pub vram_policy: VramResidencyPolicy,
    #[serde(default)]
    pub cover_gen_backend: CoverGenBackendChoice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_gen_url: Option<String>,
}

fn default_design_voice_id_string() -> String {
    DEFAULT_DESIGN_VOICE_ID.to_string()
}

fn default_design_hf_repo_string() -> String {
    DEFAULT_DESIGN_HF_REPO.to_string()
}

fn default_ollama_url_string() -> String {
    DEFAULT_OLLAMA_URL.to_string()
}

fn default_voicebox_data_dir_string() -> String {
    DEFAULT_VOICEBOX_DATA_DIR.to_string()
}

impl Default for AiRuntimeConfig {
    fn default() -> Self {
        Self {
            gpu_backend: GpuBackendChoice::default(),
            tts_engine: TtsEngineChoice::default(),
            stt_engine: SttEngineChoice::default(),
            llm_director: LlmDirectorChoice::default(),
            distribution_profile: DistributionProfile::default(),
            default_voice_id: default_design_voice_id_string(),
            design_voice_hf_repo: default_design_hf_repo_string(),
            ollama_url: default_ollama_url_string(),
            voicebox_data_dir: default_voicebox_data_dir_string(),
            hybrid_offload_url: None,
            vram_policy: VramResidencyPolicy::default(),
            cover_gen_backend: CoverGenBackendChoice::default(),
            cover_gen_url: None,
        }
    }
}

impl AiRuntimeConfig {
    /// Validates runtime policy invariants (fail-closed commercial licensing gate + non-empty URLs).
    pub fn validate(&self) -> Result<(), String> {
        if self.distribution_profile == DistributionProfile::Commercial
            && self.tts_engine.non_commercial_only()
        {
            return Err(format!(
                "TTS engine '{}' ({}) is non-commercial only and disallowed under the 'commercial' distribution profile",
                self.tts_engine.display_name(),
                self.tts_engine.model_id()
            ));
        }
        if self.design_voice_hf_repo.trim().is_empty() {
            return Err("design_voice_hf_repo must not be empty".to_string());
        }
        if self.ollama_url.trim().is_empty() {
            return Err("ollama_url must not be empty".to_string());
        }
        if self.voicebox_data_dir.trim().is_empty() {
            return Err("voicebox_data_dir must not be empty".to_string());
        }
        if let Some(url) = &self.hybrid_offload_url
            && url.trim().is_empty()
        {
            return Err("hybrid_offload_url must not be empty when set".to_string());
        }
        if let Some(url) = &self.cover_gen_url
            && url.trim().is_empty()
        {
            return Err("cover_gen_url must not be empty when set".to_string());
        }
        Ok(())
    }
}

/// Functional category of a downloadable AI model asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    Tts,
    Stt,
    Llm,
    Codec,
    ImageGen,
}

impl ModelKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ModelKind::Tts => "tts",
            ModelKind::Stt => "stt",
            ModelKind::Llm => "llm",
            ModelKind::Codec => "codec",
            ModelKind::ImageGen => "image_gen",
        }
    }
}

impl fmt::Display for ModelKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Remote origin describing how a model asset is fetched and cached locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    HuggingFace { repo_id: String, files: Vec<String> },
    Ollama { tag: String },
}

/// Catalog specification for a downloadable model asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAssetSpec {
    pub id: String,
    pub display_name: String,
    pub kind: ModelKind,
    pub source: ModelSource,
    pub license: String,
    pub non_commercial_only: bool,
    pub approx_size_mb: u64,
    #[serde(default)]
    pub sha256_manifest: BTreeMap<String, String>,
}

/// Live local installation / download state for a model asset.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ModelDownloadState {
    #[default]
    NotDownloaded,
    Downloading {
        bytes_done: u64,
        bytes_total: Option<u64>,
    },
    Downloaded {
        path: String,
    },
    Failed {
        error: String,
    },
}

/// Combined catalog spec, license gate verdict, and live download status for API/UI display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelStatusDto {
    pub spec: ModelAssetSpec,
    pub state: ModelDownloadState,
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_reason: Option<String>,
}

/// Voice profile descriptor exposed by `/api/ai/voices` and the Studio voice picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceProfileDto {
    pub id: String,
    pub name: String,
    pub engine: String,
    #[serde(default)]
    pub is_default_aha: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_path: Option<String>,
    #[serde(default)]
    pub is_cloned: bool,
    #[serde(default)]
    pub supported_engines: Vec<String>,
}

impl VoiceProfileDto {
    /// Default dual-engine list supported by cloned voice profiles.
    pub fn default_dual_engines() -> Vec<String> {
        vec![
            TtsEngineChoice::OmniVoice.as_str().to_string(),
            TtsEngineChoice::Qwen3Tts1_7B.as_str().to_string(),
            TtsEngineChoice::Qwen3Tts0_6B.as_str().to_string(),
        ]
    }

    /// Returns the default personal **Design** OmniVoice profile.
    pub fn default_design() -> Self {
        Self {
            id: DEFAULT_DESIGN_VOICE_ID.to_string(),
            name: DEFAULT_DESIGN_VOICE_NAME.to_string(),
            engine: TtsEngineChoice::OmniVoice.as_str().to_string(),
            is_default_aha: true,
            sample_path: Some(DEFAULT_DESIGN_SAMPLE_PATH.to_string()),
            is_cloned: true,
            supported_engines: Self::default_dual_engines(),
        }
    }

    /// Returns the legacy **Aha narrator clone** profile kept for backwards compatibility.
    pub fn default_aha() -> Self {
        Self {
            id: DEFAULT_AHA_PROFILE_ID.to_string(),
            name: DEFAULT_AHA_PROFILE_NAME.to_string(),
            engine: TtsEngineChoice::Qwen3Tts1_7B.as_str().to_string(),
            is_default_aha: true,
            sample_path: Some(DEFAULT_AHA_SAMPLE_PATH.to_string()),
            is_cloned: true,
            supported_engines: Self::default_dual_engines(),
        }
    }
}

/// Resolves a requested voice profile ID, resolving `None`, empty strings,
/// `"design-omnivoice"`, `"aha-default"`, and [`DEFAULT_AHA_PROFILE_ID`] to the
/// personal **Design** OmniVoice default profile.
pub fn resolve_voice_or_default_design(
    requested: Option<&str>,
    profiles: &[VoiceProfileDto],
) -> VoiceProfileDto {
    let trimmed = requested.map(str::trim).filter(|s| !s.is_empty());
    if let Some(req) = trimmed
        && req != DEFAULT_DESIGN_VOICE_ID
        && req != "aha-default"
        && req != DEFAULT_AHA_PROFILE_ID
        && let Some(found) = profiles.iter().find(|p| p.id == req)
    {
        return found.clone();
    }
    if let Some(design) = profiles.iter().find(|p| p.id == DEFAULT_DESIGN_VOICE_ID) {
        return design.clone();
    }
    VoiceProfileDto::default_design()
}

/// Backwards-compatible alias for [`resolve_voice_or_default_design`].
pub fn resolve_voice_or_default_aha(
    requested: Option<&str>,
    profiles: &[VoiceProfileDto],
) -> VoiceProfileDto {
    resolve_voice_or_default_design(requested, profiles)
}
