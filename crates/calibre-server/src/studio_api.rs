//! Live Audiobook Direction & Narration Studio REST + SSE API backed by
//! `calibre-studio::StudioRunner`, `StudioSession`, and `voicebox-engines`.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use calibre_formats::{Block, BlockKind, Chapter, Document, parse_file};
use calibre_studio::voice_cloning::{
    ClipValidationReport, DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE, DesignBundleStyleSample,
    DesignVoiceBundle, OMNIVOICE_MAX_CLIP_SECS, OMNIVOICE_MIN_CLIP_SECS,
    VOICEBOX_MAX_COMPOSITE_SECS, VOICEBOX_RECOMMENDED_COMPOSITE_SECS, VoiceboxCompositeMetadata,
    decode_wav_mono, validate_omnivoice_clip, validate_voicebox_composite,
};
use calibre_studio::voice_judge::{
    BlindPairComparison, BlindPairRequest, BlindPairWinner, CrossModelVoiceJudgePanel,
    DEFAULT_VOICE_JUDGE_NUM_CTX, DEFAULT_VOICE_JUDGE_NUM_GPU, DEFAULT_VOICE_JUDGE_NUM_PREDICT,
    OllamaVoiceJudge, VoiceAcousticMetrics, VoiceJudgeBackend, VoiceJudgeConfig,
    VoiceJudgeDecision, VoiceJudgePanelConfig, VoiceJudgePanelMember, VoicePanelGatePolicy,
    VoicePerformanceJudgeRequest, VoicePerformanceRubricScores, VoicePerformanceVerdict,
    VoiceRevisionAction, VoiceRevisionRecommendation, evaluate_blind_pair, evaluate_voice_panel,
};
use calibre_studio::{
    ALLOWED_PAUSES_MS, AiRuntimeConfig, Baseline, CastMember, ChunkSummary,
    DEFAULT_DESIGN_VOICE_ID, EditCommand, JudgeFamily, RevisionRequest, StudioError, StudioPhase,
    StudioProgressEvent, StudioRunner, StudioSession, TakeVersion, TtsEngine, TtsEngineChoice,
    validate_pronunciation_token,
};
use futures_util::stream::{self, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, broadcast};
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;
use voicebox_core::CpuBackend;
use voicebox_engines::{OmniVoiceEngine, QwenTtsEngine, QwenTtsVariant};

use crate::mime::resolve_safe_asset_path;
use crate::range::parse_byte_range;
use crate::{ApiError, AppState, READABLE_FORMAT_PRIORITY, validate_http_url_no_metadata};

const MAX_EVENT_HISTORY: usize = 512;
const BROADCAST_CAPACITY: usize = 128;

/// Enriched chunk metadata including full A/B take history and `calibre-studio` cue details.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioChunk {
    pub chunk_id: String,
    pub index: usize,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub scene: String,
    pub speaker: String,
    pub mood: String,
    pub intensity: u8,
    pub pace: String,
    pub pause_ms: u32,
    pub status: String,
    pub text: String,
    pub spoken_text: String,
    pub active_take_index: usize,
    pub take_count: usize,
    pub takes: Vec<TakeVersion>,
    pub audio_url: String,
}

/// Real-time SSE progress / chunk update event emitted for a studio job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioEvent {
    pub job_id: String,
    pub book_id: i64,
    pub phase: String,
    pub completed: usize,
    pub total: usize,
    pub elapsed_s: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta_s: Option<f64>,
    pub rate_cps: f64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk: Option<StudioChunk>,
}

/// Request payload to start or resume a studio narration job.
#[derive(Debug, Default, Deserialize)]
pub struct StartJobRequest {
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub max_chunks: Option<usize>,
    #[serde(default)]
    pub step_delay_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct StartJobResponse {
    pub job_id: String,
    pub book_id: i64,
    pub status: String,
}

#[derive(Debug, Serialize)]
pub struct ChunksResponse {
    pub job_id: String,
    pub book_id: i64,
    pub status: String,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub chunks: Vec<StudioChunk>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AudioQuery {
    #[serde(default)]
    pub take: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct RevisionResponse {
    pub job_id: String,
    pub status: String,
    pub chunk: StudioChunk,
}

/// Request body for `POST .../chunks/{chunk_id}/select-take`.
#[derive(Debug, Deserialize)]
pub struct SelectTakeRequest {
    pub take_index: usize,
}

#[derive(Debug, Serialize)]
pub struct SelectTakeResponse {
    pub job_id: String,
    pub chunk: StudioChunk,
    pub undo_depth: usize,
    pub redo_depth: usize,
}

#[derive(Debug, Serialize)]
pub struct UndoRedoResponse {
    pub job_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<EditCommand>,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub chunks: Vec<StudioChunk>,
}

/// Cast assignment mapping a character/speaker name to a voice preset.
/// Accepts both `id` (shared `calibre_studio::CastMember`) and `speaker` aliases.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CastEntry {
    #[serde(alias = "id")]
    pub speaker: String,
    #[serde(default)]
    pub baseline: Baseline,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl CastEntry {
    fn to_studio_member(&self) -> CastMember {
        CastMember {
            id: self.speaker.clone(),
            baseline: self.baseline,
            aliases: self.aliases.clone(),
            voice_id: self.voice_id.clone(),
            style: self.style.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CastConfig {
    pub cast: Vec<CastEntry>,
}

/// Pronunciation override entry for narration synthesis.
/// Accepts both `reading` (shared `calibre_studio::PronunciationRule`) and `phonetic` aliases.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PronunciationEntry {
    pub term: String,
    #[serde(alias = "reading")]
    pub phonetic: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PronunciationsConfig {
    pub pronunciations: Vec<PronunciationEntry>,
}

struct JobEventsState {
    status: String,
    history: Vec<StudioEvent>,
    tx: broadcast::Sender<StudioEvent>,
}

struct StudioJob {
    book_id: i64,
    job_id: String,
    runner: Arc<StudioRunner>,
    events: RwLock<JobEventsState>,
    revision_lock: Mutex<()>,
}

#[derive(Default)]
struct StudioStore {
    jobs: HashMap<String, Arc<StudioJob>>,
    cast: HashMap<i64, CastConfig>,
    pronunciations: HashMap<i64, PronunciationsConfig>,
}

/// Coordinates live narration jobs backed by [`StudioRunner`], broadcast SSE channels,
/// cast assignments, and validated pronunciation lexicons.
pub struct StudioManager {
    store: RwLock<StudioStore>,
    state_dir: Option<PathBuf>,
    engine_override: Option<Arc<dyn TtsEngine>>,
    design_bundle_dir_override: Option<PathBuf>,
    voice_judge_backend_override: Option<Arc<dyn VoiceJudgeBackend>>,
}

impl StudioManager {
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        Self {
            store: RwLock::new(StudioStore::default()),
            state_dir,
            engine_override: None,
            design_bundle_dir_override: None,
            voice_judge_backend_override: None,
        }
    }

    /// Overrides the TTS engine used for newly spawned jobs (e.g. custom fixtures in tests).
    pub fn with_engine(mut self, engine: Arc<dyn TtsEngine>) -> Self {
        self.engine_override = Some(engine);
        self
    }

    /// Overrides the directory scanned for `voice_bundle.json` (used in offline tests).
    pub fn with_design_bundle_dir(mut self, dir: PathBuf) -> Self {
        self.design_bundle_dir_override = Some(dir);
        self
    }

    /// Overrides the [`VoiceJudgeBackend`] used by `POST /api/studio/voice/judge` (for offline tests).
    pub fn with_voice_judge_backend(mut self, backend: Arc<dyn VoiceJudgeBackend>) -> Self {
        self.voice_judge_backend_override = Some(backend);
        self
    }

    fn studio_book_dir(&self, book_id: i64) -> Option<PathBuf> {
        self.state_dir
            .as_ref()
            .map(|dir| dir.join("studio").join(book_id.to_string()))
    }

    fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(value)?;
        fs::write(path, bytes)
    }

    async fn get_job(&self, book_id: i64, job_id: &str) -> Option<Arc<StudioJob>> {
        let store = self.store.read().await;
        let job = store.jobs.get(job_id)?.clone();
        if job.book_id == book_id {
            Some(job)
        } else {
            None
        }
    }

    async fn load_cast_map(&self, book_id: i64) -> BTreeMap<String, CastMember> {
        let cfg = {
            let store = self.store.read().await;
            store.cast.get(&book_id).cloned()
        }
        .or_else(|| {
            self.studio_book_dir(book_id)
                .and_then(|dir| Self::load_json::<CastConfig>(&dir.join("cast.json")))
        });

        let mut map = BTreeMap::new();
        if let Some(cfg) = cfg {
            for entry in cfg.cast {
                let key = entry.speaker.trim();
                if key.is_empty() || key.eq_ignore_ascii_case("narrator") {
                    continue;
                }
                map.insert(key.to_string(), entry.to_studio_member());
            }
        }
        map
    }

    async fn load_pronunciations_map(&self, book_id: i64) -> BTreeMap<String, String> {
        let cfg = {
            let store = self.store.read().await;
            store.pronunciations.get(&book_id).cloned()
        }
        .or_else(|| {
            self.studio_book_dir(book_id).and_then(|dir| {
                Self::load_json::<PronunciationsConfig>(&dir.join("pronunciations.json"))
            })
        });

        let mut map = BTreeMap::new();
        if let Some(cfg) = cfg {
            for entry in cfg.pronunciations {
                if validate_pronunciation_token(&entry.term)
                    && validate_pronunciation_token(&entry.phonetic)
                {
                    map.insert(entry.term, entry.phonetic);
                }
            }
        }
        map
    }
}

/// Builds a `voicebox-engines` fixture TTS engine honoring [`AiRuntimeConfig`].
fn build_engine_from_config(cfg: &AiRuntimeConfig) -> Arc<dyn TtsEngine> {
    let backend = Arc::new(CpuBackend);
    match cfg.tts_engine {
        TtsEngineChoice::OmniVoice if cfg.distribution_profile.allows_non_commercial() => {
            Arc::new(OmniVoiceEngine::fixture(backend))
        }
        TtsEngineChoice::Qwen3Tts0_6B => {
            Arc::new(QwenTtsEngine::fixture(QwenTtsVariant::Base0_6B, backend))
        }
        TtsEngineChoice::Qwen3Tts1_7B
        | TtsEngineChoice::Kokoro82M
        | TtsEngineChoice::OmniVoice => {
            Arc::new(QwenTtsEngine::fixture(QwenTtsVariant::Base1_7B, backend))
        }
    }
}

fn push_event(events: &mut JobEventsState, event: StudioEvent) {
    if events.history.len() >= MAX_EVENT_HISTORY {
        events.history.remove(0);
    }
    events.history.push(event.clone());
    let _ = events.tx.send(event);
}

fn chunk_from_summary(
    book_id: i64,
    job_id: &str,
    summary: &ChunkSummary,
    session: &StudioSession,
) -> StudioChunk {
    let takes = session
        .takes(&summary.id)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let encoded_id =
        percent_encoding::utf8_percent_encode(&summary.id, percent_encoding::NON_ALPHANUMERIC);
    StudioChunk {
        chunk_id: summary.id.clone(),
        index: summary.index,
        chapter_index: summary.chapter_index,
        chapter_title: summary.chapter_title.clone(),
        scene: summary.scene.clone(),
        speaker: summary.cue.speaker.clone(),
        mood: summary.cue.mood.as_str().to_string(),
        intensity: summary.cue.intensity,
        pace: summary.cue.pace.as_str().to_string(),
        pause_ms: summary.cue.pause_ms,
        status: summary.status.as_str().to_string(),
        text: summary.text.clone(),
        spoken_text: summary.spoken_text.clone(),
        active_take_index: summary.active_take_index,
        take_count: summary.take_count,
        takes,
        audio_url: format!("/api/books/{book_id}/audiobook/jobs/{job_id}/chunks/{encoded_id}/audio"),
    }
}

fn map_studio_error(err: StudioError) -> ApiError {
    match err {
        StudioError::UnknownChunk(id) => ApiError::not_found(format!("chunk {id} not found")),
        StudioError::InvalidTakeIndex {
            chunk_id,
            index,
            count,
        } => ApiError::bad_request(format!(
            "invalid take index {index} for chunk '{chunk_id}' (available takes: {count})"
        )),
        StudioError::InvalidSpeaker(_)
        | StudioError::InvalidControl(_)
        | StudioError::InvalidPronunciation { .. }
        | StudioError::InvalidCharacter(_)
        | StudioError::AmbiguousAlias(_)
        | StudioError::SceneMismatch { .. } => ApiError::bad_request(err.to_string()),
        other => ApiError::internal(other.to_string()),
    }
}

fn truncate_document_blocks(doc: Document, max_chunks: usize) -> Document {
    let mut remaining = max_chunks.max(1);
    let mut chapters = Vec::new();
    for ch in &doc.chapters {
        if remaining == 0 {
            break;
        }
        let mut kept_blocks = Vec::new();
        for block in &ch.blocks {
            if block.text.trim().is_empty() {
                continue;
            }
            kept_blocks.push(block.clone());
            remaining = remaining.saturating_sub(1);
            if remaining == 0 {
                break;
            }
        }
        if !kept_blocks.is_empty() {
            chapters.push(Chapter::from_blocks(ch.title.clone(), kept_blocks));
        }
    }
    if chapters.is_empty() {
        return doc;
    }
    let mut out = Document::new(doc.title, doc.format, chapters);
    out.authors = doc.authors;
    out
}

async fn load_book_document(
    state: &AppState,
    book_id: i64,
    max_chunks: usize,
) -> Result<Document, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let mut chosen: Option<PathBuf> = None;
    for preferred in READABLE_FORMAT_PRIORITY {
        if let Some(fmt) = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(preferred))
            && let Ok(safe) = resolve_safe_asset_path(library.root(), &book.path, &fmt.path)
        {
            chosen = Some(safe);
            break;
        }
    }

    if let Some(path) = chosen
        && let Ok(Ok(doc)) = tokio::task::spawn_blocking(move || parse_file(&path, None)).await
    {
        let truncated = truncate_document_blocks(doc, max_chunks);
        if !calibre_formats::passages(&truncated.chapters).is_empty() {
            return Ok(truncated);
        }
    }

    let fallback_blocks = vec![
        Block::new(
            "b1",
            BlockKind::Paragraph,
            "ch1.xhtml#0",
            format!("Opening narration for {}.", book.title),
        ),
        Block::new(
            "b2",
            BlockKind::Paragraph,
            "ch1.xhtml#1",
            "The scene unfolds across a quiet horizon.",
        ),
        Block::new(
            "b3",
            BlockKind::Paragraph,
            "ch1.xhtml#2",
            "Every voice carries the cadence of the chapter.",
        ),
    ];
    let doc = Document::new(
        book.title,
        "synthetic",
        vec![Chapter::from_blocks("Chapter 1", fallback_blocks)],
    );
    Ok(truncate_document_blocks(doc, max_chunks))
}

fn normalize_revision_request(mut rev: RevisionRequest) -> RevisionRequest {
    if let Some(ref speaker) = rev.speaker
        && speaker.eq_ignore_ascii_case("narrator")
    {
        rev.speaker = Some("narrator".to_string());
    }
    rev
}

async fn convert_progress_event(
    job: &StudioJob,
    ev: StudioProgressEvent,
) -> StudioEvent {
    let chunk = if let Some(ref summary) = ev.chunk {
        let session_arc = job.runner.session();
        let session = session_arc.read().await;
        Some(chunk_from_summary(job.book_id, &job.job_id, summary, &session))
    } else {
        None
    };

    StudioEvent {
        job_id: ev.job_id,
        book_id: job.book_id,
        phase: ev.phase.as_str().to_string(),
        completed: ev.completed,
        total: ev.total,
        elapsed_s: ev.elapsed_s,
        eta_s: ev.eta_s,
        rate_cps: ev.rate_cps,
        message: ev.message,
        chunk,
    }
}

fn is_valid_job_id(job_id: &str) -> bool {
    !job_id.is_empty()
        && job_id.len() <= 64
        && job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `POST /api/books/{id}/audiobook/jobs` — starts or resumes an async `StudioRunner` job.
pub async fn api_studio_start_job(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    body: axum::body::Bytes,
) -> Result<(StatusCode, Json<StartJobResponse>), ApiError> {
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;
    let req: StartJobRequest = if body.is_empty() {
        StartJobRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?
    };

    let job_id = match req.job_id {
        Some(raw) => {
            if raw.contains('\0') {
                return Err(ApiError::bad_request(
                    "job_id must match [A-Za-z0-9_-]{1,64}",
                ));
            }
            if raw.trim().is_empty() {
                Uuid::new_v4().to_string()
            } else if !is_valid_job_id(&raw) {
                return Err(ApiError::bad_request(
                    "job_id must match [A-Za-z0-9_-]{1,64}",
                ));
            } else {
                raw
            }
        }
        None => Uuid::new_v4().to_string(),
    };

    if let Some(existing) = state.studio.get_job(book_id, &job_id).await {
        let status = existing.events.read().await.status.clone();
        return Ok((
            StatusCode::OK,
            Json(StartJobResponse {
                job_id,
                book_id,
                status,
            }),
        ));
    }

    let max_chunks = req.max_chunks.unwrap_or(8).clamp(1, 64);
    let doc = load_book_document(&state, book_id, max_chunks).await?;
    let cast_map = state.studio.load_cast_map(book_id).await;
    let pronunciations = state.studio.load_pronunciations_map(book_id).await;
    let ai_cfg = state.ai.get_config().await;

    let engine = state
        .studio
        .engine_override
        .clone()
        .unwrap_or_else(|| build_engine_from_config(&ai_cfg));

    let mut dir_cfg = calibre_studio::DirectionConfig::default();
    if let Some(tag) = ai_cfg.llm_director.ollama_tag() {
        dir_cfg.model = tag.to_string();
    }
    dir_cfg.base_url = ai_cfg.ollama_url.clone();
    dir_cfg.tts_model = ai_cfg.tts_engine.as_str().to_string();
    dir_cfg.default_voice = ai_cfg.default_voice_id.clone();

    let mut builder = StudioRunner::builder(doc)
        .job_id(&job_id)
        .config(dir_cfg)
        .engine(engine)
        .pronunciations(pronunciations);

    if let Some(dir) = state.studio.studio_book_dir(book_id) {
        builder = builder.output_dir(dir.join("jobs").join(&job_id));
    }

    let runner = Arc::new(builder.build().map_err(map_studio_error)?);

    // Seed persisted cast entries into the StudioSession.
    if !cast_map.is_empty() {
        let session_arc = runner.session();
        let mut session = session_arc.write().await;
        session.cast = cast_map;
    }

    // Subscribe to runner events BEFORE spawning run() so zero events are missed.
    let mut runner_rx = runner.subscribe();
    let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
    let job = Arc::new(StudioJob {
        book_id,
        job_id: job_id.clone(),
        runner: Arc::clone(&runner),
        events: RwLock::new(JobEventsState {
            status: "running".to_string(),
            history: Vec::new(),
            tx,
        }),
        revision_lock: Mutex::new(()),
    });

    {
        let mut store = state.studio.store.write().await;
        store.jobs.insert(job_id.clone(), Arc::clone(&job));
    }

    // Forward StudioRunner broadcast events into SSE history + broadcast stream.
    let job_fwd = Arc::clone(&job);
    tokio::spawn(async move {
        loop {
            match runner_rx.recv().await {
                Ok(ev) => {
                    let is_complete = ev.phase == StudioPhase::Complete;
                    let sse_ev = convert_progress_event(&job_fwd, ev).await;
                    let mut guard = job_fwd.events.write().await;
                    if is_complete {
                        guard.status = "completed".to_string();
                    }
                    push_event(&mut guard, sse_ev);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let job_run = Arc::clone(&job);
    let runner_bg = Arc::clone(&runner);
    let job_id_bg = job_id.clone();
    tokio::spawn(async move {
        let outcome = runner_bg.run().await;
        if let Err(err) = outcome {
            let mut guard = job_run.events.write().await;
            guard.status = "failed".to_string();
            push_event(
                &mut guard,
                StudioEvent {
                    job_id: job_id_bg,
                    book_id,
                    phase: "failed".to_string(),
                    completed: 0,
                    total: 0,
                    elapsed_s: 0.0,
                    eta_s: None,
                    rate_cps: 0.0,
                    message: err.to_string(),
                    chunk: None,
                },
            );
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(StartJobResponse {
            job_id,
            book_id,
            status: "running".to_string(),
        }),
    ))
}

/// `GET /api/books/{id}/audiobook/jobs/{job_id}/events` — SSE stream of real-time job events.
pub async fn api_studio_job_events(
    State(state): State<AppState>,
    AxumPath((book_id, job_id)): AxumPath<(i64, String)>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let (history, rx) = {
        let guard = job.events.read().await;
        (guard.history.clone(), guard.tx.subscribe())
    };

    let replay_stream = stream::iter(history.into_iter().map(|ev| {
        let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
        Ok::<Event, Infallible>(Event::default().event(ev.phase).data(data))
    }));

    let live_stream = BroadcastStream::new(rx).filter_map(|msg| async move {
        let ev = msg.ok()?;
        let data = serde_json::to_string(&ev).ok()?;
        Some(Ok::<Event, Infallible>(
            Event::default().event(ev.phase).data(data),
        ))
    });

    let combined = replay_stream.chain(live_stream);
    Ok(Sse::new(combined).keep_alive(KeepAlive::default()))
}

async fn snapshot_chunks(job: &StudioJob) -> (Vec<StudioChunk>, usize, usize) {
    let session_arc = job.runner.session();
    let session = session_arc.read().await;
    let summaries = session.chunk_summaries();
    let chunks = summaries
        .iter()
        .map(|s| chunk_from_summary(job.book_id, &job.job_id, s, &session))
        .collect();
    (chunks, session.undo_depth(), session.redo_depth())
}

/// `GET /api/books/{id}/audiobook/jobs/{job_id}/chunks` — returns chunks, A/B takes, and undo/redo depths.
pub async fn api_studio_job_chunks(
    State(state): State<AppState>,
    AxumPath((book_id, job_id)): AxumPath<(i64, String)>,
) -> Result<Json<ChunksResponse>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let status = job.events.read().await.status.clone();
    let (chunks, undo_depth, redo_depth) = snapshot_chunks(&job).await;

    Ok(Json(ChunksResponse {
        job_id,
        book_id,
        status,
        undo_depth,
        redo_depth,
        chunks,
    }))
}

/// `GET /api/books/{id}/audiobook/jobs/{job_id}/chunks/{chunk_id}/audio` — returns WAV bytes
/// for the active take (or specific take when `?take=<index>` is supplied). Supports HTTP `Range`.
pub async fn api_studio_chunk_audio(
    State(state): State<AppState>,
    AxumPath((book_id, job_id, chunk_id)): AxumPath<(i64, String, String)>,
    Query(query): Query<AudioQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let audio_ref = {
        let session_arc = job.runner.session();
        let session = session_arc.read().await;
        let takes = session
            .takes(&chunk_id)
            .ok_or_else(|| ApiError::not_found(format!("chunk {chunk_id} not found")))?;
        let take = match query.take {
            Some(idx) => takes.get(idx).ok_or_else(|| {
                ApiError::not_found(format!("take {idx} not found for chunk {chunk_id}"))
            })?,
            None => session
                .active_take(&chunk_id)
                .ok_or_else(|| ApiError::not_found(format!("chunk {chunk_id} has no audio yet")))?,
        };
        take.audio_ref.clone()
    };

    let bytes = job
        .runner
        .get_audio_bytes(&audio_ref)
        .await
        .or_else(|| fs::read(&audio_ref).ok())
        .ok_or_else(|| ApiError::not_found(format!("audio bytes unavailable for {chunk_id}")))?;

    let total_len = bytes.len() as u64;
    let accept_ranges_val = HeaderValue::from_static("bytes");

    if let Some(range_header) = headers.get(header::RANGE) {
        let range_str = range_header.to_str().unwrap_or("");
        match parse_byte_range(range_str, total_len) {
            Ok(range) => {
                let start = range.start as usize;
                let end = range.end as usize;
                let slice = bytes[start..=end].to_vec();
                let content_range = range.content_range_header(total_len);
                let content_range_val = HeaderValue::from_str(&content_range)
                    .map_err(|e| ApiError::internal(e.to_string()))?;
                let content_len_val = HeaderValue::from_str(&slice.len().to_string())
                    .unwrap_or_else(|_| HeaderValue::from_static("0"));
                return Ok((
                    StatusCode::PARTIAL_CONTENT,
                    [
                        (header::CONTENT_TYPE, HeaderValue::from_static("audio/wav")),
                        (header::ACCEPT_RANGES, accept_ranges_val),
                        (header::CONTENT_RANGE, content_range_val),
                        (header::CONTENT_LENGTH, content_len_val),
                    ],
                    slice,
                )
                    .into_response());
            }
            Err(_) => {
                let content_range_val = HeaderValue::from_str(&format!("bytes */{total_len}"))
                    .map_err(|e| ApiError::internal(e.to_string()))?;
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::ACCEPT_RANGES, accept_ranges_val),
                        (header::CONTENT_RANGE, content_range_val),
                        (header::CONTENT_LENGTH, HeaderValue::from_static("0")),
                    ],
                )
                    .into_response());
            }
        }
    }

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("audio/wav")),
            (header::ACCEPT_RANGES, accept_ranges_val),
            (
                header::CONTENT_LENGTH,
                HeaderValue::from_str(&bytes.len().to_string())
                    .unwrap_or_else(|_| HeaderValue::from_static("0")),
            ),
        ],
        bytes,
    )
        .into_response())
}

/// `POST /api/books/{id}/audiobook/jobs/{job_id}/revisions` — enqueues a coalescing live revision
/// onto `StudioRunner::revision_queue()` and executes it to produce a new take preserving A/B history.
pub async fn api_studio_submit_revision(
    State(state): State<AppState>,
    AxumPath((book_id, job_id)): AxumPath<(i64, String)>,
    Json(rev_raw): Json<RevisionRequest>,
) -> Result<Json<RevisionResponse>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let rev = normalize_revision_request(rev_raw);
    let chunk_id = rev.chunk_id.clone();

    if let Some(pause_ms) = rev.pause_ms
        && !ALLOWED_PAUSES_MS.contains(&pause_ms)
    {
        return Err(ApiError::bad_request(format!(
            "pause_ms {pause_ms} not in {ALLOWED_PAUSES_MS:?}"
        )));
    }

    // Validate chunk exists and speaker is known before queuing.
    let chunk_preview = {
        let session_arc = job.runner.session();
        let session = session_arc.read().await;
        let summary = session
            .chunk_summary(&chunk_id)
            .ok_or_else(|| ApiError::not_found(format!("chunk {chunk_id} not found")))?;
        if let Some(ref speaker) = rev.speaker
            && speaker != "narrator"
            && !session.cast.contains_key(speaker)
        {
            return Err(ApiError::bad_request(format!("unknown speaker '{speaker}'")));
        }
        chunk_from_summary(book_id, &job_id, &summary, &session)
    };

    job.runner.enqueue_revision(rev);

    // Trigger revision drain safely whether the runner is still mid-synthesis or already completed.
    let job_bg = Arc::clone(&job);
    tokio::spawn(async move {
        let _guard = job_bg.revision_lock.lock().await;
        let is_running = job_bg.events.read().await.status == "running";
        if !is_running && !job_bg.runner.revision_queue().is_empty() {
            if let Err(err) = job_bg.runner.process_pending_revisions().await {
                let mut evs = job_bg.events.write().await;
                push_event(
                    &mut evs,
                    StudioEvent {
                        job_id: job_bg.job_id.clone(),
                        book_id: job_bg.book_id,
                        phase: "failed".to_string(),
                        completed: 0,
                        total: 0,
                        elapsed_s: 0.0,
                        eta_s: None,
                        rate_cps: 0.0,
                        message: err.to_string(),
                        chunk: None,
                    },
                );
            }
            return;
        }
        // If still running, give the synthesis loop a chance; drain afterward if still pending.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if !job_bg.runner.revision_queue().is_empty() {
            let _ = job_bg.runner.process_pending_revisions().await;
        }
    });

    Ok(Json(RevisionResponse {
        job_id,
        status: "revising".to_string(),
        chunk: chunk_preview,
    }))
}

/// `POST /api/books/{id}/audiobook/jobs/{job_id}/chunks/{chunk_id}/select-take` — switches the
/// active A/B take on `chunk_id` (undoable via `StudioSession`).
pub async fn api_studio_select_take(
    State(state): State<AppState>,
    AxumPath((book_id, job_id, chunk_id)): AxumPath<(i64, String, String)>,
    Json(req): Json<SelectTakeRequest>,
) -> Result<Json<SelectTakeResponse>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let (chunk, undo_depth, redo_depth) = {
        let session_arc = job.runner.session();
        let mut session = session_arc.write().await;
        session
            .select_take(&chunk_id, req.take_index)
            .map_err(map_studio_error)?;
        let summary = session
            .chunk_summary(&chunk_id)
            .ok_or_else(|| ApiError::not_found(format!("chunk {chunk_id} not found")))?;
        (
            chunk_from_summary(book_id, &job_id, &summary, &session),
            session.undo_depth(),
            session.redo_depth(),
        )
    };

    Ok(Json(SelectTakeResponse {
        job_id,
        chunk,
        undo_depth,
        redo_depth,
    }))
}

/// `POST /api/books/{id}/audiobook/jobs/{job_id}/undo` — undoes the most recent studio edit.
pub async fn api_studio_undo(
    State(state): State<AppState>,
    AxumPath((book_id, job_id)): AxumPath<(i64, String)>,
) -> Result<Json<UndoRedoResponse>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let command = {
        let session_arc = job.runner.session();
        let mut session = session_arc.write().await;
        session.undo()
    };
    let (chunks, undo_depth, redo_depth) = snapshot_chunks(&job).await;

    Ok(Json(UndoRedoResponse {
        job_id,
        ok: command.is_some(),
        command,
        undo_depth,
        redo_depth,
        chunks,
    }))
}

/// `POST /api/books/{id}/audiobook/jobs/{job_id}/redo` — redoes the most recently undone edit.
pub async fn api_studio_redo(
    State(state): State<AppState>,
    AxumPath((book_id, job_id)): AxumPath<(i64, String)>,
) -> Result<Json<UndoRedoResponse>, ApiError> {
    let job = state
        .studio
        .get_job(book_id, &job_id)
        .await
        .ok_or_else(|| ApiError::not_found(format!("studio job {job_id} not found")))?;

    let command = {
        let session_arc = job.runner.session();
        let mut session = session_arc.write().await;
        session.redo()
    };
    let (chunks, undo_depth, redo_depth) = snapshot_chunks(&job).await;

    Ok(Json(UndoRedoResponse {
        job_id,
        ok: command.is_some(),
        command,
        undo_depth,
        redo_depth,
        chunks,
    }))
}

/// `GET /api/books/{id}/audiobook/cast`
pub async fn api_studio_get_cast(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<CastConfig>, ApiError> {
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;
    {
        let store = state.studio.store.read().await;
        if let Some(cfg) = store.cast.get(&book_id) {
            return Ok(Json(cfg.clone()));
        }
    }
    if let Some(dir) = state.studio.studio_book_dir(book_id)
        && let Some(cfg) = StudioManager::load_json::<CastConfig>(&dir.join("cast.json"))
    {
        state
            .studio
            .store
            .write()
            .await
            .cast
            .insert(book_id, cfg.clone());
        return Ok(Json(cfg));
    }
    Ok(Json(CastConfig::default()))
}

/// `PUT /api/books/{id}/audiobook/cast`
pub async fn api_studio_put_cast(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Json(cfg): Json<CastConfig>,
) -> Result<Json<CastConfig>, ApiError> {
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;
    if let Some(dir) = state.studio.studio_book_dir(book_id) {
        StudioManager::save_json(&dir.join("cast.json"), &cfg)
            .map_err(|e| ApiError::internal(format!("failed to save cast config: {e}")))?;
    }
    state
        .studio
        .store
        .write()
        .await
        .cast
        .insert(book_id, cfg.clone());
    Ok(Json(cfg))
}

/// `GET /api/books/{id}/audiobook/pronunciations`
pub async fn api_studio_get_pronunciations(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<PronunciationsConfig>, ApiError> {
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;
    {
        let store = state.studio.store.read().await;
        if let Some(cfg) = store.pronunciations.get(&book_id) {
            return Ok(Json(cfg.clone()));
        }
    }
    if let Some(dir) = state.studio.studio_book_dir(book_id)
        && let Some(cfg) =
            StudioManager::load_json::<PronunciationsConfig>(&dir.join("pronunciations.json"))
    {
        state
            .studio
            .store
            .write()
            .await
            .pronunciations
            .insert(book_id, cfg.clone());
        return Ok(Json(cfg));
    }
    Ok(Json(PronunciationsConfig::default()))
}

/// `PUT /api/books/{id}/audiobook/pronunciations`
pub async fn api_studio_put_pronunciations(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Json(cfg): Json<PronunciationsConfig>,
) -> Result<Json<PronunciationsConfig>, ApiError> {
    let library = state.current_library().await;
    let _book = library.get_book(book_id).await?;
    for entry in &cfg.pronunciations {
        if !validate_pronunciation_token(&entry.term)
            || !validate_pronunciation_token(&entry.phonetic)
        {
            return Err(ApiError::bad_request(format!(
                "invalid pronunciation rule: '{}' -> '{}'",
                entry.term, entry.phonetic
            )));
        }
    }
    if let Some(dir) = state.studio.studio_book_dir(book_id) {
        StudioManager::save_json(&dir.join("pronunciations.json"), &cfg)
            .map_err(|e| ApiError::internal(format!("failed to save pronunciations: {e}")))?;
    }
    state
        .studio
        .store
        .write()
        .await
        .pronunciations
        .insert(book_id, cfg.clone());
    Ok(Json(cfg))
}

// ---------------------------------------------------------------------------
// Wave 21 (M25.2 / DAB-1103): Multi-Clip Design Personas, Clip Compliance
// Validation, and Cross-Model Voice Judge Studio APIs
// ---------------------------------------------------------------------------

/// Clip metadata returned inside [`DesignPersonaDto`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignPersonaClipDto {
    pub id: String,
    pub label: String,
    pub path: String,
    pub transcript: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub omnivoice_range_ok: bool,
}

/// Expanded `DesignVoiceBundle` persona entry (`composite`, `aha`, `remielle`, `furina`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignPersonaDto {
    pub key: String,
    pub voice_id: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite_transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite_duration_s: Option<f32>,
    pub composite_gap_ms: u32,
    pub voicebox_headroom_ok: bool,
    pub voicebox_max_ok: bool,
    pub clip_count: usize,
    pub clips: Vec<DesignPersonaClipDto>,
}

/// Response payload for `GET /api/studio/voice/personas`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignPersonasResponse {
    pub bundle_available: bool,
    pub voice_id: String,
    pub display_name: String,
    pub engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite_duration_s: Option<f32>,
    pub composite_gap_ms: u32,
    pub recommended_composite_secs: f32,
    pub max_composite_secs: f32,
    pub omnivoice_min_clip_secs: f32,
    pub omnivoice_max_clip_secs: f32,
    pub personas: Vec<DesignPersonaDto>,
}

/// Request payload for `POST /api/studio/voice/validate-clip`.
/// Accepts either `audio_wav_base64` or raw `samples_f32` PCM frames.
#[derive(Debug, Default, Deserialize)]
pub struct ValidateClipRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub audio_wav_base64: Option<String>,
    #[serde(default)]
    pub samples_f32: Option<Vec<f32>>,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub channels: Option<u16>,
    #[serde(default)]
    pub composite: Option<VoiceboxCompositeMetadata>,
}

/// Response payload for `POST /api/studio/voice/validate-clip`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidateClipResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub omnivoice: ClipValidationReport,
    pub voicebox: ClipValidationReport,
    pub omnivoice_valid: bool,
    pub omnivoice_optimal: bool,
    pub voicebox_valid: bool,
    pub voicebox_optimal: bool,
    pub overall_valid: bool,
    pub composite_metadata: VoiceboxCompositeMetadata,
}

/// Request payload for `POST /api/studio/voice/judge`.
#[derive(Debug, Clone, Deserialize)]
pub struct StudioVoiceJudgeRequest {
    pub performance: VoicePerformanceJudgeRequest,
    #[serde(default)]
    pub blind_pair: Option<BlindPairRequest>,
    #[serde(default)]
    pub judge_models: Vec<String>,
    #[serde(default)]
    pub ollama_url: Option<String>,
    #[serde(default)]
    pub num_gpu: Option<i32>,
    #[serde(default)]
    pub use_ollama: bool,
    #[serde(default)]
    pub gate_policy: Option<VoicePanelGatePolicy>,
    #[serde(default)]
    pub verdicts: Option<Vec<VoicePerformanceVerdict>>,
}

/// Response payload for `POST /api/studio/voice/judge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioVoiceJudgeResponse {
    pub evaluation_mode: String,
    pub sample_id: String,
    pub persona_id: String,
    pub engine: String,
    pub synthesis_model: String,
    pub metrics: VoiceAcousticMetrics,
    pub hard_acoustic_issues: bool,
    pub panel: CrossModelVoiceJudgePanel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blind_comparison: Option<BlindPairComparison>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn build_clip_dto(sample: &DesignBundleStyleSample) -> DesignPersonaClipDto {
    let id = sample.id.clone();
    let label = sample
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| id.clone());
    let omnivoice_range_ok = sample
        .duration_s
        .is_some_and(|d| (OMNIVOICE_MIN_CLIP_SECS..=OMNIVOICE_MAX_CLIP_SECS).contains(&d));
    DesignPersonaClipDto {
        id,
        label,
        path: sample.path.clone(),
        transcript: sample.transcript.clone(),
        duration_s: sample.duration_s,
        sha256: sample.sha256.clone(),
        omnivoice_range_ok,
    }
}

fn build_persona_dto(
    bundle: &DesignVoiceBundle,
    key: &str,
    voice_id: &str,
    fallback_display_name: &str,
) -> DesignPersonaDto {
    let entry = bundle.personas.get(key);
    let display_name = entry
        .and_then(|e| e.display_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_display_name)
        .to_string();

    let clips: Vec<DesignPersonaClipDto> = bundle
        .persona_samples(key)
        .into_iter()
        .map(build_clip_dto)
        .collect();

    let composite_reference = entry
        .and_then(|e| e.composite_reference.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            if key == "composite" {
                bundle
                    .composite_reference
                    .clone()
                    .or_else(|| Some(bundle.primary_reference.clone()))
            } else {
                bundle
                    .persona_composite_path(key)
                    .map(|p| p.display().to_string())
            }
        });

    let composite_transcript = entry
        .and_then(|e| e.composite_transcript.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            if key == "composite" {
                Some(bundle.composite_transcript_text().to_string())
            } else {
                None
            }
        });

    let composite_gap_ms = entry
        .and_then(|e| e.composite_gap_ms)
        .or(bundle.composite_gap_ms)
        .unwrap_or(DEFAULT_CLONE_GAP_MS);

    let composite_duration_s = entry
        .and_then(|e| e.composite_duration_s)
        .or_else(|| {
            if key == "composite" {
                bundle.composite_duration_s
            } else {
                None
            }
        })
        .or_else(|| {
            let durations: Vec<f32> = clips.iter().filter_map(|c| c.duration_s).collect();
            if durations.is_empty() {
                None
            } else {
                let gaps = durations.len().saturating_sub(1) as f32 * (composite_gap_ms as f32 / 1000.0);
                Some(durations.iter().sum::<f32>() + gaps)
            }
        });

    let voicebox_headroom_ok =
        composite_duration_s.is_none_or(|d| d <= VOICEBOX_RECOMMENDED_COMPOSITE_SECS);
    let voicebox_max_ok = composite_duration_s.is_none_or(|d| d <= VOICEBOX_MAX_COMPOSITE_SECS);

    DesignPersonaDto {
        key: key.to_string(),
        voice_id: voice_id.to_string(),
        display_name,
        composite_reference,
        composite_transcript,
        composite_duration_s,
        composite_gap_ms,
        voicebox_headroom_ok,
        voicebox_max_ok,
        clip_count: clips.len(),
        clips,
    }
}

fn default_personas_response() -> DesignPersonasResponse {
    let specs = [
        ("composite", DEFAULT_DESIGN_VOICE_ID, "Design · Composite"),
        ("aha", "design-aha", "Design · Aha"),
        ("remielle", "design-remielle", "Design · Remielle"),
        ("furina", "design-furina", "Design · Furina"),
    ];
    let personas = specs
        .into_iter()
        .map(|(key, voice_id, name)| DesignPersonaDto {
            key: key.to_string(),
            voice_id: voice_id.to_string(),
            display_name: name.to_string(),
            composite_reference: None,
            composite_transcript: None,
            composite_duration_s: None,
            composite_gap_ms: DEFAULT_CLONE_GAP_MS,
            voicebox_headroom_ok: true,
            voicebox_max_ok: true,
            clip_count: 0,
            clips: Vec::new(),
        })
        .collect();

    DesignPersonasResponse {
        bundle_available: false,
        voice_id: DEFAULT_DESIGN_VOICE_ID.to_string(),
        display_name: "Design".to_string(),
        engine: TtsEngineChoice::OmniVoice.as_str().to_string(),
        license: Some("CC-BY-NC-4.0".to_string()),
        upstream_repo: Some(calibre_studio::DEFAULT_DESIGN_HF_REPO.to_string()),
        composite_reference: None,
        composite_duration_s: None,
        composite_gap_ms: DEFAULT_CLONE_GAP_MS,
        recommended_composite_secs: VOICEBOX_RECOMMENDED_COMPOSITE_SECS,
        max_composite_secs: VOICEBOX_MAX_COMPOSITE_SECS,
        omnivoice_min_clip_secs: OMNIVOICE_MIN_CLIP_SECS,
        omnivoice_max_clip_secs: OMNIVOICE_MAX_CLIP_SECS,
        personas,
    }
}

/// `GET /api/studio/voice/personas` — returns expanded `DesignVoiceBundle` personas
/// (`composite`, `aha`, `remielle`, `furina`) with clip metadata and duration headroom flags.
pub async fn api_studio_voice_personas(
    State(state): State<AppState>,
) -> Result<Json<DesignPersonasResponse>, ApiError> {
    let loaded = match &state.studio.design_bundle_dir_override {
        Some(dir) => match DesignVoiceBundle::load_from_dir(dir) {
            Ok(bundle) => Some(bundle),
            Err(err) => {
                return Err(ApiError::not_found(format!(
                    "design voice bundle unavailable at {}: {err}",
                    dir.display()
                )));
            }
        },
        None => DesignVoiceBundle::detect().ok().flatten(),
    };

    let Some(bundle) = loaded else {
        return Ok(Json(default_personas_response()));
    };

    let personas = vec![
        build_persona_dto(&bundle, "composite", DEFAULT_DESIGN_VOICE_ID, "Design · Composite"),
        build_persona_dto(&bundle, "aha", "design-aha", "Design · Aha"),
        build_persona_dto(&bundle, "remielle", "design-remielle", "Design · Remielle"),
        build_persona_dto(&bundle, "furina", "design-furina", "Design · Furina"),
    ];

    Ok(Json(DesignPersonasResponse {
        bundle_available: true,
        voice_id: bundle.voice_id.clone(),
        display_name: bundle.display_name.clone(),
        engine: bundle.engine.clone(),
        license: bundle.license.clone(),
        upstream_repo: bundle.upstream_repo.clone(),
        composite_reference: bundle
            .composite_reference
            .clone()
            .or_else(|| Some(bundle.primary_reference.clone())),
        composite_duration_s: bundle.composite_duration_s,
        composite_gap_ms: bundle.composite_gap_ms.unwrap_or(DEFAULT_CLONE_GAP_MS),
        recommended_composite_secs: VOICEBOX_RECOMMENDED_COMPOSITE_SECS,
        max_composite_secs: VOICEBOX_MAX_COMPOSITE_SECS,
        omnivoice_min_clip_secs: OMNIVOICE_MIN_CLIP_SECS,
        omnivoice_max_clip_secs: OMNIVOICE_MAX_CLIP_SECS,
        personas,
    }))
}

fn peek_wav_channels_and_rate(bytes: &[u8]) -> Option<(u32, u16)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        offset += 8;
        let end = offset.checked_add(size)?;
        if end > bytes.len() {
            return None;
        }
        if id == b"fmt " && size >= 16 {
            let channels = u16::from_le_bytes([bytes[offset + 2], bytes[offset + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]);
            return Some((sample_rate, channels));
        }
        offset = end + (size & 1);
    }
    None
}

/// `POST /api/studio/voice/validate-clip` — validates an audio clip or composite WAV against
/// `calibre-studio::voice_cloning::{validate_omnivoice_clip, validate_voicebox_composite}`.
pub async fn api_studio_validate_clip(
    req: axum::extract::Request,
) -> Result<Json<ValidateClipResponse>, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let payload: ValidateClipRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let (samples, sample_rate, channels) = if let Some(raw_b64) = payload.audio_wav_base64.as_deref()
    {
        let stripped = raw_b64
            .trim()
            .split_once(',')
            .map(|(_, rest)| rest)
            .unwrap_or(raw_b64.trim());
        let wav_bytes = base64::engine::general_purpose::STANDARD
            .decode(stripped)
            .map_err(|e| ApiError::bad_request(format!("invalid base64 WAV: {e}")))?;
        let header_fmt = peek_wav_channels_and_rate(&wav_bytes);
        let (pcm, decoded_sr) = decode_wav_mono(&wav_bytes)
            .map_err(|e| ApiError::bad_request(format!("invalid WAV payload: {e}")))?;
        let sr = payload
            .sample_rate
            .unwrap_or_else(|| header_fmt.map(|(r, _)| r).unwrap_or(decoded_sr));
        let ch = payload
            .channels
            .unwrap_or_else(|| header_fmt.map(|(_, c)| c).unwrap_or(1));
        (pcm, sr, ch)
    } else if let Some(pcm) = payload.samples_f32 {
        let sr = payload.sample_rate.unwrap_or(DEFAULT_CLONE_SAMPLE_RATE);
        let ch = payload.channels.unwrap_or(1);
        (pcm, sr, ch)
    } else {
        return Err(ApiError::bad_request(
            "provide either 'audio_wav_base64' or 'samples_f32'",
        ));
    };

    let composite_metadata = payload.composite.unwrap_or_default();
    let omnivoice = validate_omnivoice_clip(&samples, sample_rate, channels);
    let voicebox = validate_voicebox_composite(&samples, sample_rate, channels, &composite_metadata);

    let omnivoice_valid = omnivoice.is_valid();
    let omnivoice_optimal = omnivoice.is_optimal();
    let voicebox_valid = voicebox.is_valid();
    let voicebox_optimal = voicebox.is_optimal();
    let overall_valid = omnivoice_valid && voicebox_valid;

    Ok(Json(ValidateClipResponse {
        label: payload.label,
        omnivoice,
        voicebox,
        omnivoice_valid,
        omnivoice_optimal,
        voicebox_valid,
        voicebox_optimal,
        overall_valid,
        composite_metadata,
    }))
}

fn score_metrics_rubric(
    metrics: &VoiceAcousticMetrics,
    bias_offset: i8,
) -> (VoicePerformanceRubricScores, Vec<String>, Vec<String>, Vec<VoiceRevisionRecommendation>) {
    let mut strengths = Vec::new();
    let mut issues = Vec::new();
    let mut revisions = Vec::new();

    let clamp_u8 = |raw: i32| raw.clamp(1, 5) as u8;

    let speaker_raw: i32 = match metrics.speaker_cosine_similarity {
        Some(sim) if sim >= 0.85 => {
            strengths.push(format!("High speaker similarity (SIM {sim:.3})"));
            5
        }
        Some(sim) if sim >= 0.75 => {
            strengths.push(format!("Strong speaker similarity (SIM {sim:.3})"));
            4
        }
        Some(sim) if sim >= 0.60 => {
            issues.push(format!("Moderate speaker similarity drift (SIM {sim:.3})"));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::RebalanceComposite,
                target: "composite_reference".to_string(),
                rationale: format!(
                    "Speaker cosine similarity {sim:.3} is below 0.75; rebalance persona composite clips."
                ),
                priority: 2,
            });
            3
        }
        Some(sim) => {
            issues.push(format!("Low speaker similarity (SIM {sim:.3})"));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::ReplacePromptClip,
                target: "primary_reference".to_string(),
                rationale: format!(
                    "Speaker cosine similarity {sim:.3} is weak; swap in a cleaner 3–10 s dry reference clip."
                ),
                priority: 1,
            });
            2
        }
        None => 3,
    };

    let emotion_raw: i32 = match (metrics.f0_std_hz_delta, metrics.utmos) {
        (Some(std_d), _) if std_d.abs() <= 12.0 => {
            strengths.push(format!("Balanced pitch expressiveness (F0 std delta {std_d:+.1} Hz)"));
            4
        }
        (Some(std_d), _) if std_d.abs() <= 28.0 => 3,
        (Some(std_d), _) => {
            issues.push(format!("Pitch spread shifted noticeably (F0 std delta {std_d:+.1} Hz)"));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::TuneInstructPrompt,
                target: "instruct_prompt".to_string(),
                rationale: format!(
                    "F0 std delta {std_d:+.1} Hz suggests flat or exaggerated delivery; refine instruct prompt register."
                ),
                priority: 2,
            });
            2
        }
        (None, Some(u)) if u >= 4.0 => 4,
        (None, Some(u)) if u >= 3.2 => 3,
        _ => 3,
    };

    let prosody_raw: i32 = {
        let rate_abs = metrics.speaking_rate_delta.map(f32::abs).unwrap_or(0.0);
        let pause_abs = metrics.pause_ratio_delta.map(f32::abs).unwrap_or(0.0);
        let f0_mean_abs = metrics.f0_mean_hz_delta.map(f32::abs).unwrap_or(0.0);
        if metrics.duration_s > VOICEBOX_MAX_COMPOSITE_SECS {
            issues.push(format!(
                "Duration {:.2} s exceeds Voicebox {:.0} s ceiling",
                metrics.duration_s, VOICEBOX_MAX_COMPOSITE_SECS
            ));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::TrimSilence,
                target: "composite_reference".to_string(),
                rationale: format!(
                    "Trim inter-clip silence or remove lowest-scoring clip so duration stays <= {:.0} s.",
                    VOICEBOX_RECOMMENDED_COMPOSITE_SECS
                ),
                priority: 1,
            });
            2
        } else if rate_abs <= 0.12 && pause_abs <= 0.08 && f0_mean_abs <= 25.0 {
            strengths.push("Natural pacing and pause cadence".to_string());
            4
        } else if rate_abs <= 0.25 && pause_abs <= 0.15 {
            3
        } else {
            issues.push("Speaking rate or pause ratio deviates from reference cadence".to_string());
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::AdjustSpeedOrSeed,
                target: "synthesis_params".to_string(),
                rationale: "Tune speaking speed/seed or insert 200 ms inter-clip pauses to restore natural cadence.".to_string(),
                priority: 3,
            });
            2
        }
    };

    let pron_raw: i32 = match metrics.whisper_wer {
        Some(wer) if wer <= 0.05 => {
            strengths.push(format!("Crisp intelligibility (WER {:.1}%)", wer * 100.0));
            5
        }
        Some(wer) if wer <= 0.12 => {
            strengths.push(format!("Good intelligibility (WER {:.1}%)", wer * 100.0));
            4
        }
        Some(wer) if wer <= 0.25 => {
            issues.push(format!("Elevated transcription error rate (WER {:.1}%)", wer * 100.0));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::UpdateRefTranscript,
                target: "ref_transcript".to_string(),
                rationale: format!(
                    "Whisper WER is {:.1}%; verify reference transcript alignment and trim clipped word endings.",
                    wer * 100.0
                ),
                priority: 1,
            });
            3
        }
        Some(wer) => {
            issues.push(format!("Severe intelligibility failure (WER {:.1}%)", wer * 100.0));
            revisions.push(VoiceRevisionRecommendation {
                action: VoiceRevisionAction::SwitchEngine,
                target: "engine".to_string(),
                rationale: format!(
                    "Whisper WER {:.1}% exceeds 25% hard limit; test alternate engine or re-splice reference.",
                    wer * 100.0
                ),
                priority: 1,
            });
            1
        }
        None => 3,
    };

    let artifact_raw: i32 = if metrics.clipped_samples > 0 || metrics.peak_dbfs > -0.1 {
        issues.push(format!(
            "Peak/clipping violation ({:.2} dBFS, {} clipped sample(s))",
            metrics.peak_dbfs, metrics.clipped_samples
        ));
        revisions.push(VoiceRevisionRecommendation {
            action: VoiceRevisionAction::NormalizePeak,
            target: "audio_master".to_string(),
            rationale: format!(
                "Peak {:.2} dBFS with {} clipped samples; normalize to -1.0 dBFS with 15 ms cosine fades.",
                metrics.peak_dbfs, metrics.clipped_samples
            ),
            priority: 1,
        });
        1
    } else if (metrics.peak_dbfs - (-1.0)).abs() > 2.5 {
        issues.push(format!(
            "Peak loudness {:.2} dBFS drifts from -1.0 dBFS target",
            metrics.peak_dbfs
        ));
        revisions.push(VoiceRevisionRecommendation {
            action: VoiceRevisionAction::NormalizePeak,
            target: "audio_master".to_string(),
            rationale: "Apply -1.0 dBFS peak normalization for consistent Voicebox conditioning."
                .to_string(),
            priority: 2,
        });
        3
    } else if let Some(lufs) = metrics.integrated_lufs
        && !(-24.0..=-11.0).contains(&lufs)
    {
        issues.push(format!("Integrated loudness {lufs:.1} LUFS outside -24..-11 LUFS window"));
        revisions.push(VoiceRevisionRecommendation {
            action: VoiceRevisionAction::AdjustFade,
            target: "splice_boundaries".to_string(),
            rationale: "Review gain staging and cosine splice fades to balance integrated LUFS."
                .to_string(),
            priority: 3,
        });
        3
    } else {
        strengths.push(format!("Clean headroom ({:.2} dBFS, 0 clips)", metrics.peak_dbfs));
        5
    };

    let scores = VoicePerformanceRubricScores {
        speaker_likeness: clamp_u8(speaker_raw + i32::from(bias_offset)),
        emotional_range: clamp_u8(emotion_raw),
        prosody_cadence: clamp_u8(prosody_raw),
        pronunciation_intelligibility: clamp_u8(pron_raw),
        artifact_cleanliness: clamp_u8(artifact_raw),
    };
    (scores, strengths, issues, revisions)
}

fn heuristic_voice_verdicts(req: &VoicePerformanceJudgeRequest) -> Vec<VoicePerformanceVerdict> {
    let synth_lower = req.synthesis_model.to_ascii_lowercase();
    let judges = if synth_lower.contains("qwen") {
        [
            ("acoustic-heuristic/gemma-rubric", 0i8),
            ("acoustic-heuristic/mistral-prosody", 0i8),
        ]
    } else {
        [
            ("acoustic-heuristic/qwen-rubric", 0i8),
            ("acoustic-heuristic/gemma-prosody", 0i8),
        ]
    };

    judges
        .into_iter()
        .map(|(judge_model, offset)| {
            let (scores, strengths, issues, revisions) = score_metrics_rubric(&req.metrics, offset);
            let overall = scores.weighted_overall();
            let decision = if overall < 2.5 || req.metrics.has_hard_acoustic_issues() {
                VoiceJudgeDecision::Reject
            } else if overall >= 3.8
                && scores.speaker_likeness >= 3
                && scores.emotional_range >= 3
                && scores.prosody_cadence >= 3
                && scores.pronunciation_intelligibility >= 3
                && scores.artifact_cleanliness >= 3
            {
                VoiceJudgeDecision::Pass
            } else {
                VoiceJudgeDecision::NeedsRevision
            };
            let summary = if issues.is_empty() {
                format!(
                    "Offline telemetry verdict ({overall:.2}/5.00): clean acoustic profile for persona '{}'.",
                    req.persona_id
                )
            } else {
                format!(
                    "Offline telemetry verdict ({overall:.2}/5.00): {} issue(s) flagged for persona '{}'.",
                    issues.len(),
                    req.persona_id
                )
            };
            VoicePerformanceVerdict {
                sample_id: req.sample_id.clone(),
                persona_id: req.persona_id.clone(),
                engine: req.engine.clone(),
                synthesis_model: req.synthesis_model.clone(),
                judge_model: judge_model.to_string(),
                cross_model: true,
                scores,
                decision,
                strengths,
                issues,
                revisions,
                summary,
            }
        })
        .collect()
}

fn heuristic_blind_comparison(req: &BlindPairRequest) -> BlindPairComparison {
    let (scores_a, _, _, _) = score_metrics_rubric(&req.metrics_a, 0);
    let (scores_b, _, _, _) = score_metrics_rubric(&req.metrics_b, 0);
    let ov_a = scores_a.weighted_overall();
    let ov_b = scores_b.weighted_overall();
    let diff = ov_a - ov_b;
    let (winner, confidence, rationale) = if diff.abs() < 0.08 {
        (
            BlindPairWinner::Tie,
            0.55,
            format!("Candidate A ({ov_a:.2}) and Candidate B ({ov_b:.2}) are acoustically tied."),
        )
    } else if diff > 0.0 {
        (
            BlindPairWinner::A,
            (0.55 + (diff / 4.0) * 0.45).clamp(0.55, 0.99),
            format!("Candidate A ({ov_a:.2}) outperformed Candidate B ({ov_b:.2}) on acoustic telemetry."),
        )
    } else {
        (
            BlindPairWinner::B,
            (0.55 + (diff.abs() / 4.0) * 0.45).clamp(0.55, 0.99),
            format!("Candidate B ({ov_b:.2}) outperformed Candidate A ({ov_a:.2}) on acoustic telemetry."),
        )
    };
    BlindPairComparison {
        pair_id: req.pair_id.clone(),
        persona_id: req.persona_id.clone(),
        judge_model: "acoustic-heuristic/gemma-blind-ab".to_string(),
        cross_model: true,
        winner,
        confidence,
        candidate_a_label: req.candidate_a_label.clone(),
        candidate_b_label: req.candidate_b_label.clone(),
        candidate_a_scores: scores_a,
        candidate_b_scores: scores_b,
        rationale,
    }
}

fn build_panel_config(
    req: &StudioVoiceJudgeRequest,
    default_ollama_url: &str,
    policy: VoicePanelGatePolicy,
) -> VoiceJudgePanelConfig {
    let ollama_url = req
        .ollama_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_ollama_url)
        .to_string();

    let mut cfg = if req.judge_models.is_empty() {
        VoiceJudgePanelConfig::default_24gb_panel()
    } else {
        let members = req
            .judge_models
            .iter()
            .filter(|m| !m.trim().is_empty())
            .map(|model| VoiceJudgePanelMember {
                model: model.trim().to_string(),
                family: JudgeFamily::from_model_tag(model),
                approx_vram_mb: 16_000,
                num_gpu: req.num_gpu.or(Some(DEFAULT_VOICE_JUDGE_NUM_GPU)),
                role: "requested_cross_model_peer".to_string(),
            })
            .collect();
        VoiceJudgePanelConfig {
            members,
            num_ctx: DEFAULT_VOICE_JUDGE_NUM_CTX,
            keep_alive: calibre_studio::DEFAULT_VOICE_JUDGE_KEEP_ALIVE.to_string(),
            ollama_url: ollama_url.clone(),
            strict: false,
            vram_policy: Default::default(),
            gate_policy: policy.clone(),
        }
    };
    cfg.ollama_url = ollama_url;
    cfg.gate_policy = policy;
    if let Some(num_gpu) = req.num_gpu {
        for m in &mut cfg.members {
            m.num_gpu = Some(num_gpu);
        }
    }
    cfg
}

/// `POST /api/studio/voice/judge` — evaluates acoustic telemetry using `calibre-studio::voice_judge`
/// (`CrossModelVoiceJudgePanel`, `OllamaVoiceJudge`, and optional blind A/B comparison).
pub async fn api_studio_voice_judge(
    State(state): State<AppState>,
    Json(req): Json<StudioVoiceJudgeRequest>,
) -> Result<Json<StudioVoiceJudgeResponse>, ApiError> {
    req.performance.metrics.validate().map_err(map_studio_error)?;
    if let Some(ref bp) = req.blind_pair {
        bp.metrics_a.validate().map_err(map_studio_error)?;
        bp.metrics_b.validate().map_err(map_studio_error)?;
    }

    if let Some(ref url) = req.ollama_url
        && !url.trim().is_empty()
    {
        validate_http_url_no_metadata(url, "ollama_url")?;
    }

    let policy = req.gate_policy.clone().unwrap_or_default();
    let hard_acoustic_issues = req.performance.metrics.has_hard_acoustic_issues();
    let ai_cfg = state.ai.get_config().await;
    let panel_cfg = build_panel_config(&req, &ai_cfg.ollama_url, policy.clone());
    if req.use_ollama
        && req.verdicts.is_none()
        && state.studio.voice_judge_backend_override.is_none()
    {
        validate_http_url_no_metadata(&panel_cfg.ollama_url, "ollama_url")?;
    }

    let (evaluation_mode, panel, blind_comparison, warning) =
        if let Some(verdicts) = req.verdicts.clone() {
            let panel = CrossModelVoiceJudgePanel::from_verdicts(
                verdicts,
                &req.performance.synthesis_model,
                &policy,
            )
            .map_err(map_studio_error)?;
            let blind = req.blind_pair.as_ref().map(heuristic_blind_comparison);
            ("submitted_verdicts".to_string(), panel, blind, None)
        } else if let Some(backend) = state.studio.voice_judge_backend_override.as_deref() {
            let panel = evaluate_voice_panel(
                backend,
                &panel_cfg,
                &req.performance,
                DEFAULT_VOICE_JUDGE_NUM_PREDICT,
            )
            .await
            .map_err(map_studio_error)?;
            let blind = if let Some(ref bp) = req.blind_pair {
                let primary_model = panel_cfg
                    .members
                    .first()
                    .map(|m| m.model.clone())
                    .unwrap_or_else(|| calibre_studio::QWEN4_UNCENSORED_OLLAMA_TAG.to_string());
                let cfg = VoiceJudgeConfig {
                    judge_model: primary_model,
                    num_gpu: req.num_gpu.or(Some(DEFAULT_VOICE_JUDGE_NUM_GPU)),
                    num_ctx: panel_cfg.num_ctx,
                    keep_alive: panel_cfg.keep_alive.clone(),
                    ollama_url: panel_cfg.ollama_url.clone(),
                };
                Some(
                    evaluate_blind_pair(backend, &cfg, bp, DEFAULT_VOICE_JUDGE_NUM_PREDICT)
                        .await
                        .map_err(map_studio_error)?,
                )
            } else {
                None
            };
            ("backend_override".to_string(), panel, blind, None)
        } else if req.use_ollama {
            let primary_model = panel_cfg
                .members
                .first()
                .map(|m| m.model.clone())
                .unwrap_or_else(|| calibre_studio::QWEN4_UNCENSORED_OLLAMA_TAG.to_string());
            let judge_cfg = VoiceJudgeConfig {
                judge_model: primary_model,
                num_gpu: req.num_gpu.or(Some(DEFAULT_VOICE_JUDGE_NUM_GPU)),
                num_ctx: panel_cfg.num_ctx,
                keep_alive: panel_cfg.keep_alive.clone(),
                ollama_url: panel_cfg.ollama_url.clone(),
            };
            let judge_res = OllamaVoiceJudge::new(judge_cfg.clone(), std::time::Duration::from_secs(90));
            match judge_res {
                Ok(judge) => match evaluate_voice_panel(
                    &judge,
                    &panel_cfg,
                    &req.performance,
                    DEFAULT_VOICE_JUDGE_NUM_PREDICT,
                )
                .await
                {
                    Ok(panel) => {
                        let blind = if let Some(ref bp) = req.blind_pair {
                            judge.evaluate_blind_pair(bp).await.ok()
                        } else {
                            None
                        };
                        ("ollama_panel".to_string(), panel, blind, None)
                    }
                    Err(err) => {
                        let panel = CrossModelVoiceJudgePanel::from_verdicts(
                            heuristic_voice_verdicts(&req.performance),
                            &req.performance.synthesis_model,
                            &policy,
                        )
                        .map_err(map_studio_error)?;
                        let blind = req.blind_pair.as_ref().map(heuristic_blind_comparison);
                        (
                            "acoustic_heuristic".to_string(),
                            panel,
                            blind,
                            Some(format!(
                                "Ollama voice judge unavailable ({err}); returned deterministic acoustic telemetry panel."
                            )),
                        )
                    }
                },
                Err(err) => {
                    let panel = CrossModelVoiceJudgePanel::from_verdicts(
                        heuristic_voice_verdicts(&req.performance),
                        &req.performance.synthesis_model,
                        &policy,
                    )
                    .map_err(map_studio_error)?;
                    let blind = req.blind_pair.as_ref().map(heuristic_blind_comparison);
                    (
                        "acoustic_heuristic".to_string(),
                        panel,
                        blind,
                        Some(format!(
                            "Could not initialize Ollama client ({err}); returned deterministic acoustic telemetry panel."
                        )),
                    )
                }
            }
        } else {
            let panel = CrossModelVoiceJudgePanel::from_verdicts(
                heuristic_voice_verdicts(&req.performance),
                &req.performance.synthesis_model,
                &policy,
            )
            .map_err(map_studio_error)?;
            let blind = req.blind_pair.as_ref().map(heuristic_blind_comparison);
            ("acoustic_heuristic".to_string(), panel, blind, None)
        };

    Ok(Json(StudioVoiceJudgeResponse {
        evaluation_mode,
        sample_id: req.performance.sample_id,
        persona_id: req.performance.persona_id,
        engine: req.performance.engine,
        synthesis_model: req.performance.synthesis_model,
        metrics: req.performance.metrics,
        hard_acoustic_issues,
        panel,
        blind_comparison,
        warning,
    }))
}
