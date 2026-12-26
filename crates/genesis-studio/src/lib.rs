#![deny(warnings)]
//! Shared Audiobook Direction, Narration & Editing Studio SDK.
//!
//! With `default-features = false`, this crate compiles cleanly to `wasm32-unknown-unknown`
//! and exposes only [`dto`] and [`session`] so server, CLI, desktop, and Leptos WASM clients
//! share identical DTOs and interactive editing semantics with zero duplication.
//!
//! With the default `native` feature enabled, [`ollama`] and [`runner`] add the persistent
//! Ollama direction client, bounded concurrent scene directing, VRAM eviction, coalescing
//! revision queue, rolling EMA ETA tracking, and `voicebox-core`/`voicebox-engines` synthesis.

pub mod cover_gen;
pub mod discuss;
pub mod dto;
pub mod judge;
pub mod musical;
pub mod research;
pub mod session;
pub mod voice_cloning;
pub mod voice_judge;
pub mod vram;

#[cfg(feature = "native")]
pub mod mixer;
#[cfg(feature = "native")]
pub mod models;
#[cfg(feature = "native")]
pub mod ollama;
#[cfg(feature = "native")]
pub mod runner;

pub use cover_gen::{
    CoverGenBackendChoice, CoverGenConfig, CoverGenRequest, CoverStylePreset,
    DEFAULT_COVER_HEIGHT, DEFAULT_COVER_STEPS, DEFAULT_COVER_WIDTH, GeneratedCoverCandidate,
    build_cover_prompt,
};
pub use discuss::{
    BookDiscussRequest, BookDiscussResponse, DEFAULT_DISCUSS_HF_REPO, DEFAULT_DISCUSS_KEEP_ALIVE,
    DEFAULT_DISCUSS_KEEP_ALIVE_SECS, DEFAULT_DISCUSS_MODEL, DEFAULT_DISCUSS_NUM_CTX,
    DEFAULT_DISCUSS_NUM_GPU, DEFAULT_DISCUSS_NUM_PREDICT, DiscussConfig, DiscussMessage,
    MAX_DISCUSS_CONTEXT_CHARS, MAX_DISCUSS_HISTORY_MESSAGE_CHARS, MAX_DISCUSS_HISTORY_MESSAGES,
    MAX_DISCUSS_PASSAGE_CHARS, MAX_DISCUSS_QUESTION_CHARS, OPEN_DISCUSS_SYSTEM_PROMPT,
    SPOILER_SAFE_SYSTEM_PROMPT, build_discuss_messages, discuss_adaptive_num_ctx,
    discuss_system_prompt, offline_discuss_fallback,
};
pub use research::{
    BookMetadataSnapshot, BookResearchResult, CoverArtBrief, FieldProvenance, MetadataGapKind,
    MetadataGapReport, RelatedBookSuggestion, ResearchApplySelection, ResearchedCharacter,
    detect_metadata_gaps, sanitize_hex_color, sanitize_palette,
};
pub use dto::{
    ALLOWED_INTENSITIES, ALLOWED_PAUSES_MS, AiRuntimeConfig, Baseline, BookAuthUser, CastMember,
    ChunkStatus, ChunkSummary, CueNode, CueSpec, DEEPSEEK_R1_32B_OLLAMA_TAG,
    DEFAULT_AHA_PROFILE_ID, DEFAULT_AHA_PROFILE_NAME, DEFAULT_AHA_SAMPLE_PATH,
    DEFAULT_DESIGN_HF_REPO, DEFAULT_DESIGN_LOCAL_DIR, DEFAULT_DESIGN_SAMPLE_PATH,
    DEFAULT_DESIGN_VOICE_ID, DEFAULT_DESIGN_VOICE_NAME, DEFAULT_OLLAMA_URL,
    DEFAULT_VOICEBOX_DATA_DIR, DirectionConfig, DistributionProfile, EditCommand,
    GEMMA4_31B_OLLAMA_TAG, GpuBackendChoice, LlmDirectorChoice, MISTRAL_SMALL3_2_24B_OLLAMA_TAG,
    ModelAssetSpec, ModelDownloadState, ModelKind, ModelSource, ModelStatusDto, Mood,
    PHI4_14B_OLLAMA_TAG, Pace, PronunciationRule, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG,
    QWEN4_UNCENSORED_HF_REPO, QWEN4_UNCENSORED_OLLAMA_TAG, RevisionRequest, SttEngineChoice,
    StudioPhase, StudioProgressEvent, StudioSnapshot, SyncPositionDto, TakeVersion,
    TtsEngineChoice, VoiceProfileDto, resolve_voice_or_default_aha, resolve_voice_or_default_design,
};
pub use judge::{
    DEFAULT_JUDGE_KEEP_ALIVE, DEFAULT_JUDGE_NUM_CTX, DEFAULT_JUDGE_NUM_GPU,
    DEFAULT_JUDGE_NUM_PREDICT, JudgeConfig, JudgeFamily, JudgePanelConfig, JudgePanelMember,
    JudgePassageInput, JudgeRequest, JudgeRubricScores, JudgeVerdict, PanelConsensus,
    PanelMeanScores, RawJudgePayload, WEIGHT_DIALOGUE_SEPARATION, WEIGHT_EMOTIONAL_COHERENCE,
    WEIGHT_PACING_AND_PAUSES, WEIGHT_SPEAKER_ATTRIBUTION, WEIGHT_TRANSCRIPT_FIDELITY,
    compute_panel_consensus, format_judge_context, is_cross_model, judge_schema,
    judge_system_prompt, parse_judge_verdict,
};
pub use musical::{
    CueKind, MusicalAct, MusicalCue, MusicalCueMeta, MusicalNumber, MusicalScore, NonVerbalTag,
    parse_libretto,
};
pub use session::{
    StudioError, StudioSession, apply_pronunciations, cast_index, name_key,
    validate_pronunciation_token,
};
pub use voice_cloning::{
    CLIP_PEAK_THRESHOLD, ClipValidationReport, DEFAULT_MIN_CLIP_RMS,
    OMNIVOICE_HARD_MAX_CLIP_SECS, OMNIVOICE_HARD_MIN_CLIP_SECS, OMNIVOICE_MAX_CLIP_SECS,
    OMNIVOICE_MIN_CLIP_SECS, TARGET_PEAK_DBFS, VOICEBOX_DEFAULT_FADE_MS,
    VOICEBOX_MAX_COMPOSITE_SECS, VOICEBOX_RECOMMENDED_COMPOSITE_SECS, VoiceboxCompositeMetadata,
    validate_omnivoice_clip, validate_voicebox_composite,
};
pub use voice_judge::{
    BlindPairComparison, BlindPairRequest, BlindPairWinner, CrossModelVoiceJudgePanel,
    DEFAULT_GEMINI_AUDIO_JUDGE_MODEL, DEFAULT_VOICE_JUDGE_KEEP_ALIVE,
    DEFAULT_VOICE_JUDGE_NUM_CTX, DEFAULT_VOICE_JUDGE_NUM_GPU, DEFAULT_VOICE_JUDGE_NUM_PREDICT,
    DEFAULT_VOICE_MAX_DISAGREEMENT_SPREAD, DEFAULT_VOICE_MIN_DIMENSION_SCORE,
    DEFAULT_VOICE_PASS_THRESHOLD, GEMINI_API_KEY_ENV_VAR, GeminiAudioJudgeRequest,
    RawBlindPairPayload, RawVoiceJudgePayload, VOICE_WEIGHT_ARTIFACT_CLEANLINESS,
    VOICE_WEIGHT_EMOTIONAL_RANGE, VOICE_WEIGHT_PRONUNCIATION_INTELLIGIBILITY,
    VOICE_WEIGHT_PROSODY_CADENCE, VOICE_WEIGHT_SPEAKER_LIKENESS, VoiceAcousticMetrics,
    VoiceJudgeConfig, VoiceJudgeDecision, VoiceJudgePanelConfig, VoiceJudgePanelMember,
    VoicePanelGatePolicy, VoicePanelMeanScores, VoicePerformanceJudgeRequest,
    VoicePerformanceRubricScores, VoicePerformanceVerdict, VoiceRevisionAction,
    VoiceRevisionRecommendation, format_blind_pair_context, format_voice_judge_context,
    parse_blind_pair_comparison, parse_voice_verdict, voice_blind_pair_schema,
    voice_blind_pair_system_prompt, voice_judge_schema, voice_judge_system_prompt,
};
pub use vram::{
    BatchStep, DEFAULT_KEEP_ALIVE, DEFAULT_KEEP_ALIVE_SECS, DEFAULT_KV_CACHE_MB,
    DEFAULT_VRAM_BUDGET_MB, LOW_VRAM_BUDGET_MB, ModelFootprintMb, PhaseGroupedBatchPlan,
    ResidencyAction, ResidentModel, VramBudgetPlanner, VramResidencyPolicy, estimate_llm_vram_mb,
    estimate_stt_vram_mb, estimate_tts_vram_mb, format_keep_alive,
};

#[cfg(feature = "native")]
pub use cover_gen::{
    AiCoverStudio, CoverGenerator, DiffusionTransport, HttpDiffusionTransport,
    OllamaSvgCoverBackend, SvgCoverBackend, decode_and_normalize_cover_jpeg,
    extract_svg_fragment, render_procedural_cover_jpeg, render_procedural_cover_svg, sanitize_svg,
};

#[cfg(feature = "native")]
pub use discuss::{BookDiscussBackend, OllamaBookDiscusser};

#[cfg(feature = "native")]
pub use research::{
    BookResearchBackend, DEFAULT_OPEN_LIBRARY_URL, DEFAULT_RESEARCH_NUM_PREDICT,
    ExternalBookFacts, MAX_EXCERPT_CHARS, MetadataLookupSource, OllamaBookResearcher,
    OpenLibraryLookup, build_metadata_research_prompt, parse_research_response,
    research_json_schema,
};

#[cfg(feature = "native")]
pub use judge::{JudgeBackend, OllamaJudge, evaluate_panel, evaluate_scene};

#[cfg(feature = "native")]
pub use voice_judge::{
    OllamaVoiceJudge, VoiceJudgeBackend, evaluate_blind_pair, evaluate_voice_panel,
    evaluate_voice_performance,
};

#[cfg(feature = "native")]
pub use mixer::{
    AccompanimentSpec, LIMITER_CEILING, MASTER_SAMPLE_RATE, RenderedMusical, StemTrack,
    StereoAudioBuffer, StudioMixer, db_to_linear, encode_stereo_wav_pcm16, equal_power_gains,
    render_musical_score, soft_limit,
};

#[cfg(feature = "native")]
pub use models::{
    DEFAULT_EVENT_CAPACITY, DEFAULT_HF_BASE_URL, DownloadProgressFn, DownloadTransport, ModelError,
    ModelManager, ReqwestDownloadTransport, builtin_model_catalog, compute_file_sha256,
    default_hf_cache_dir, detect_local_design_bundle_dir,
};

#[cfg(feature = "native")]
pub use ollama::{
    CAST_AND_CUES_TASK, CAST_TASK, CUES_TASK, ChatMessage, DEFAULT_BASE_URL, DEFAULT_MODEL,
    DirectorBackend, DirectorOutput, OllamaClient, OllamaDirector, RawCastAndCues,
    RawCastResponse, RawCharacter, RawCue, RawCuesResponse, SceneDirectionResult, adaptive_num_ctx,
    cast_and_cues_schema, cast_schema, check_cast_and_cues, check_cues, cues_schema, merge_cast,
    system_prompt,
};
#[cfg(feature = "native")]
pub use runner::{
    ProgressTracker, RevisionQueue, StudioRunner, StudioRunnerBuilder, probe_tts_backends,
};
#[cfg(feature = "native")]
pub use voicebox_engines::{
    BackendKind, OmniVoiceConfig, OmniVoiceEngine, QwenTtsConfig, QwenTtsEngine, TtsEngine,
};
