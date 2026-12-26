//! Embedded live Audiobook Studio controller linking `voicebox-core` and `voicebox-engines`
//! directly (zero HTTP hop), with live rolling ETA telemetry, Completed Chunks table state,
//! playback hook, and thread-safe mid-run `RevisionQueue`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, TimeDelta};
use serde::{Deserialize, Serialize};
use voicebox_core::{AudioBuffer, CpuBackend, SpeechRequest, TtsEngine};
use voicebox_engines::OmniVoiceEngine;

/// Ordered columns displayed in the live Completed Chunks table.
pub const CHUNK_COLUMNS: &[&str] = &["Chapter", "#", "Speaker", "Delivery", "Status", "Text"];

/// Supported dramatic moods for chunk direction and mid-run revisions.
pub const MOODS: &[&str] = &[
    "neutral",
    "relief",
    "suspicion",
    "joy",
    "fear",
    "anger",
    "sadness",
];

/// Supported pace presets for chunk direction and mid-run revisions.
pub const PACES: &[&str] = &["slow", "normal", "fast"];

/// Pipeline phase reported in [`ProgressEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressPhase {
    Direction,
    Synthesis,
    Verification,
    Mastering,
    Revision,
}

impl ProgressPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direction => "Direction",
            Self::Synthesis => "Synthesis",
            Self::Verification => "Verification",
            Self::Mastering => "Mastering",
            Self::Revision => "Revision",
        }
    }
}

/// Verification/revision lifecycle status for a synthesized chunk row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkStatus {
    Verified,
    Flagged,
    Revising,
    Unchecked,
}

impl ChunkStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Flagged => "Flagged",
            Self::Revising => "Revising…",
            Self::Unchecked => "Unchecked",
        }
    }
}

/// Run state for the embedded Audiobook Studio controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StudioRunState {
    Idle,
    Running,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

impl StudioRunState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
        }
    }
}

/// Input chunk specification handed to [`StudioController`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudioChunkInput {
    pub id: String,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub index: usize,
    pub text: String,
    pub speaker: String,
    pub mood: String,
    pub intensity: u8,
    pub pace: String,
    pub pause_ms: u32,
}

impl StudioChunkInput {
    /// Build a small sample script for quick Studio previews and tests.
    pub fn sample_script(book_title: &str) -> Vec<Self> {
        vec![
            Self {
                id: "ch0-0".to_string(),
                chapter_index: 0,
                chapter_title: format!("Chapter 1 — {book_title}"),
                index: 1,
                text: "The rain tapped steadily against the observatory dome.".to_string(),
                speaker: "narrator".to_string(),
                mood: "neutral".to_string(),
                intensity: 0,
                pace: "normal".to_string(),
                pause_ms: 250,
            },
            Self {
                id: "ch0-1".to_string(),
                chapter_index: 0,
                chapter_title: format!("Chapter 1 — {book_title}"),
                index: 2,
                text: "\"Are you certain the signal came from the harbor?\"".to_string(),
                speaker: "elena".to_string(),
                mood: "suspicion".to_string(),
                intensity: 1,
                pace: "slow".to_string(),
                pause_ms: 400,
            },
            Self {
                id: "ch0-2".to_string(),
                chapter_index: 0,
                chapter_title: format!("Chapter 1 — {book_title}"),
                index: 3,
                text: "\"I calibrated the clockwork twice. It is already here.\"".to_string(),
                speaker: "marcus".to_string(),
                mood: "fear".to_string(),
                intensity: 2,
                pace: "fast".to_string(),
                pause_ms: 300,
            },
            Self {
                id: "ch1-0".to_string(),
                chapter_index: 1,
                chapter_title: "Chapter 2 — The Meridian Gate".to_string(),
                index: 4,
                text: "At dawn, the brass lanterns went out one by one.".to_string(),
                speaker: "narrator".to_string(),
                mood: "relief".to_string(),
                intensity: 1,
                pace: "normal".to_string(),
                pause_ms: 350,
            },
        ]
    }
}

/// Live chunk row rendered in the Completed Chunks table and updated in place by `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkEvent {
    pub id: String,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub index: usize,
    pub text: String,
    pub speaker: String,
    pub mood: String,
    pub intensity: u8,
    pub pace: String,
    pub pause_ms: u32,
    pub status: ChunkStatus,
    pub reason: String,
    pub sample_rate: u32,
    pub sample_count: usize,
    pub revision_count: u32,
}

impl ChunkEvent {
    pub fn from_input(input: &StudioChunkInput, status: ChunkStatus) -> Self {
        Self {
            id: input.id.clone(),
            chapter_index: input.chapter_index,
            chapter_title: input.chapter_title.clone(),
            index: input.index,
            text: input.text.clone(),
            speaker: input.speaker.clone(),
            mood: input.mood.clone(),
            intensity: input.intensity,
            pace: input.pace.clone(),
            pause_ms: input.pause_ms,
            status,
            reason: String::new(),
            sample_rate: 0,
            sample_count: 0,
            revision_count: 0,
        }
    }

    pub fn delivery_label(&self) -> String {
        format_delivery(&self.mood, self.intensity, &self.pace, self.pause_ms)
    }

    pub fn text_preview(&self, limit: usize) -> String {
        chunk_preview(&self.text, limit)
    }
}

/// Live telemetry event emitted during studio synthesis and revision passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub phase: ProgressPhase,
    pub completed: usize,
    pub total: usize,
    pub elapsed_s: f64,
    pub eta_s: Option<f64>,
    pub rate_cps: f64,
    pub message: String,
    pub chunk: Option<ChunkEvent>,
}

/// Mid-run revision request submitted from the **Revise chunk…** dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRequest {
    pub chunk_id: String,
    pub speaker: Option<String>,
    pub mood: Option<String>,
    pub intensity: Option<u8>,
    pub pace: Option<String>,
    pub pause: Option<u32>,
    pub text_override: Option<String>,
    pub reroll: bool,
}

/// Thread-safe FIFO queue of mid-run [`RevisionRequest`]s consumed by the render worker.
#[derive(Debug, Default, Clone)]
pub struct RevisionQueue {
    inner: Arc<Mutex<VecDeque<RevisionRequest>>>,
}

impl RevisionQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Submit a revision request. If a request for the same `chunk_id` is already queued,
    /// it is replaced so the worker renders only the latest requested settings.
    pub fn submit(&self, req: RevisionRequest) {
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        queue.retain(|existing| existing.chunk_id != req.chunk_id);
        queue.push_back(req);
    }

    /// Pop the next pending revision request, if any.
    pub fn take_next(&self) -> Option<RevisionRequest> {
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        queue.pop_front()
    }

    /// Drain all currently queued revision requests in FIFO order.
    pub fn drain(&self) -> Vec<RevisionRequest> {
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        queue.drain(..).collect()
    }

    /// Number of pending revision requests.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Rolling throughput & ETA estimator using an exponential moving average of chunk rates.
#[derive(Debug, Clone)]
pub struct EtaEstimator {
    alpha: f64,
    ema_rate_cps: Option<f64>,
    last_sample_elapsed_s: f64,
    last_completed: usize,
}

impl EtaEstimator {
    pub fn new(alpha: f64) -> Self {
        Self {
            alpha: alpha.clamp(0.05, 1.0),
            ema_rate_cps: None,
            last_sample_elapsed_s: 0.0,
            last_completed: 0,
        }
    }

    /// Record a completed count at `elapsed_s` and return `(rate_cps, eta_s)`.
    pub fn update(&mut self, completed: usize, total: usize, elapsed_s: f64) -> (f64, Option<f64>) {
        if completed > self.last_completed && elapsed_s > self.last_sample_elapsed_s {
            let delta_chunks = (completed - self.last_completed) as f64;
            let delta_t = (elapsed_s - self.last_sample_elapsed_s).max(1e-6);
            let inst_rate = delta_chunks / delta_t;
            self.ema_rate_cps = Some(match self.ema_rate_cps {
                Some(prev) => self.alpha * inst_rate + (1.0 - self.alpha) * prev,
                None => inst_rate,
            });
            self.last_completed = completed;
            self.last_sample_elapsed_s = elapsed_s;
        } else if self.ema_rate_cps.is_none() && completed > 0 && elapsed_s > 0.0 {
            self.ema_rate_cps = Some(completed as f64 / elapsed_s);
            self.last_completed = completed;
            self.last_sample_elapsed_s = elapsed_s;
        }

        let rate = self.ema_rate_cps.unwrap_or(0.0);
        let eta = if completed >= total && total > 0 {
            Some(0.0)
        } else if rate > 0.0 && total > completed {
            Some((total - completed) as f64 / rate)
        } else {
            None
        };
        (rate, eta)
    }
}

impl Default for EtaEstimator {
    fn default() -> Self {
        Self::new(0.35)
    }
}

/// Format a non-negative finite duration in compact human-readable form (`42s`, `3m 05s`, `1h 12m`).
pub fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "—".to_string();
    }
    let total = seconds.round() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

/// Format an ETA in seconds with an estimated local wall-clock finish timestamp.
pub fn format_eta(eta_s: Option<f64>) -> String {
    format_eta_at(eta_s, None)
}

/// Format an ETA relative to an optional reference Unix timestamp (seconds), for deterministic tests.
pub fn format_eta_at(eta_s: Option<f64>, now_unix_s: Option<i64>) -> String {
    let Some(eta) = eta_s else {
        return "calculating…".to_string();
    };
    if !eta.is_finite() || eta < 0.0 {
        return "calculating…".to_string();
    }
    let base = match now_unix_s {
        Some(ts) => chrono::DateTime::from_timestamp(ts, 0)
            .map(|dt| dt.with_timezone(&Local))
            .unwrap_or_else(Local::now),
        None => Local::now(),
    };
    let finish = base + TimeDelta::seconds(eta.round() as i64);
    format!("{} (finish ~{})", format_duration(eta), finish.format("%H:%M:%S"))
}

/// Format a single live telemetry line matching the Calibre-Voicebox Studio convention.
pub fn format_telemetry(snapshot: &ProgressEvent, now_unix_s: Option<i64>) -> String {
    let mut parts = Vec::with_capacity(5);
    parts.push(snapshot.phase.label().to_string());
    if snapshot.total > 0 {
        let pct = (100.0 * snapshot.completed as f64 / snapshot.total as f64).clamp(0.0, 100.0);
        parts.push(format!("{} / {} ({pct:.0}%)", snapshot.completed, snapshot.total));
    } else if snapshot.completed > 0 {
        parts.push(format!("{} done", snapshot.completed));
    }
    if snapshot.rate_cps.is_finite() && snapshot.rate_cps > 0.0 {
        parts.push(format!("{:.1} ch/s", snapshot.rate_cps));
    }
    if snapshot.elapsed_s.is_finite() && snapshot.elapsed_s >= 0.0 {
        parts.push(format!("Elapsed {}", format_duration(snapshot.elapsed_s)));
    }
    if snapshot.eta_s.is_some() {
        parts.push(format!("ETA {}", format_eta_at(snapshot.eta_s, now_unix_s)));
    } else if snapshot.total > 0 && snapshot.completed < snapshot.total {
        parts.push("ETA calculating…".to_string());
    }
    parts.join(" · ")
}

/// Format chunk delivery parameters (e.g. `suspicion (1) · slow · 400ms`).
pub fn format_delivery(mood: &str, intensity: u8, pace: &str, pause_ms: u32) -> String {
    let m = if mood.is_empty() { "neutral" } else { mood };
    let mut bits = vec![if intensity > 0 {
        format!("{m} ({intensity})")
    } else {
        m.to_string()
    }];
    if !pace.is_empty() && pace != "normal" {
        bits.push(pace.to_string());
    }
    if pause_ms > 0 {
        bits.push(format!("{pause_ms}ms"));
    }
    bits.join(" · ")
}

/// Format chunk status label.
pub fn format_chunk_status(status: ChunkStatus) -> &'static str {
    status.label()
}

/// Truncate chunk text cleanly on a character boundary with whitespace collapsed.
pub fn chunk_preview(text: &str, limit: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if limit == 0 {
        return String::new();
    }
    let char_count = compact.chars().count();
    if char_count <= limit {
        return compact;
    }
    let mut out: String = compact.chars().take(limit.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
}

/// Events pushed from the background Studio render thread to the UI thread.
#[derive(Debug, Clone)]
pub enum StudioEvent {
    StateChanged(StudioRunState),
    Progress(ProgressEvent),
    ChunkUpdated(ChunkEvent),
    ChunkRevising { chunk_id: String },
    PlaybackRequested {
        chunk_id: String,
        sample_rate: u32,
        sample_count: usize,
        duration_secs: f64,
    },
    Error(String),
}

/// UI state for the **Revise chunk…** dialog.
#[derive(Debug, Clone, Default)]
pub struct ReviseDialogState {
    pub open: bool,
    pub chunk_id: String,
    pub speaker: String,
    pub mood: String,
    pub intensity: u8,
    pub pace: String,
    pub pause_ms: u32,
    pub text_override: String,
    pub reroll: bool,
}

impl ReviseDialogState {
    /// Populate and open the revise dialog from an existing chunk row.
    pub fn open_for(&mut self, chunk: &ChunkEvent) {
        self.open = true;
        self.chunk_id = chunk.id.clone();
        self.speaker = chunk.speaker.clone();
        self.mood = if chunk.mood.is_empty() {
            "neutral".to_string()
        } else {
            chunk.mood.clone()
        };
        self.intensity = chunk.intensity.min(2);
        self.pace = if chunk.pace.is_empty() {
            "normal".to_string()
        } else {
            chunk.pace.clone()
        };
        self.pause_ms = chunk.pause_ms;
        self.text_override = chunk.text.clone();
        self.reroll = false;
    }

    /// Consume the dialog fields into a [`RevisionRequest`] and close the dialog.
    pub fn take_request(&mut self) -> Option<RevisionRequest> {
        if self.chunk_id.is_empty() {
            return None;
        }
        self.open = false;
        Some(RevisionRequest {
            chunk_id: self.chunk_id.clone(),
            speaker: Some(self.speaker.trim().to_string()).filter(|s| !s.is_empty()),
            mood: Some(self.mood.trim().to_string()).filter(|s| !s.is_empty()),
            intensity: Some(self.intensity),
            pace: Some(self.pace.trim().to_string()).filter(|s| !s.is_empty()),
            pause: Some(self.pause_ms),
            text_override: Some(self.text_override.clone()),
            reroll: self.reroll,
        })
    }
}

/// Headless UI state mirroring the latest Studio snapshot and Completed Chunks table.
#[derive(Debug, Clone)]
pub struct StudioState {
    pub run_state: StudioRunState,
    pub engine_name: String,
    pub latest_progress: Option<ProgressEvent>,
    pub chunks: Vec<ChunkEvent>,
    chunk_positions: HashMap<String, usize>,
    pub selected_chunk_id: Option<String>,
    pub revise_dialog: ReviseDialogState,
    pub play_requests: Vec<String>,
    pub last_error: Option<String>,
}

impl Default for StudioState {
    fn default() -> Self {
        Self {
            run_state: StudioRunState::Idle,
            engine_name: "OmniVoice (in-process fixture)".to_string(),
            latest_progress: None,
            chunks: Vec::new(),
            chunk_positions: HashMap::new(),
            selected_chunk_id: None,
            revise_dialog: ReviseDialogState::default(),
            play_requests: Vec::new(),
            last_error: None,
        }
    }
}

impl StudioState {
    /// Clear run state and completed chunks while keeping the configured engine name.
    pub fn reset(&mut self) {
        let engine_name = std::mem::take(&mut self.engine_name);
        *self = Self {
            engine_name,
            ..Self::default()
        };
    }

    /// Insert a new chunk row or update an existing row in place by `chunk.id`.
    pub fn upsert_chunk(&mut self, chunk: ChunkEvent) {
        if let Some(&pos) = self.chunk_positions.get(&chunk.id) {
            self.chunks[pos] = chunk;
        } else {
            let pos = self.chunks.len();
            self.chunk_positions.insert(chunk.id.clone(), pos);
            self.chunks.push(chunk);
        }
    }

    /// Look up a chunk row by `chunk_id`.
    pub fn chunk(&self, chunk_id: &str) -> Option<&ChunkEvent> {
        let &pos = self.chunk_positions.get(chunk_id)?;
        self.chunks.get(pos)
    }

    /// Mark an existing chunk row as `Revising…`.
    pub fn mark_revising(&mut self, chunk_id: &str) {
        if let Some(&pos) = self.chunk_positions.get(chunk_id) {
            self.chunks[pos].status = ChunkStatus::Revising;
        }
    }

    /// Apply a [`StudioEvent`] received from [`StudioController`].
    pub fn apply_event(&mut self, event: StudioEvent) {
        match event {
            StudioEvent::StateChanged(state) => {
                self.run_state = state;
            }
            StudioEvent::Progress(progress) => {
                if let Some(chunk) = progress.chunk.clone() {
                    self.upsert_chunk(chunk);
                }
                self.latest_progress = Some(progress);
            }
            StudioEvent::ChunkUpdated(chunk) => {
                self.upsert_chunk(chunk);
            }
            StudioEvent::ChunkRevising { chunk_id } => {
                self.mark_revising(&chunk_id);
            }
            StudioEvent::PlaybackRequested { chunk_id, .. } => {
                self.play_requests.push(chunk_id);
            }
            StudioEvent::Error(msg) => {
                self.last_error = Some(msg);
                self.run_state = StudioRunState::Failed;
            }
        }
    }
}

/// Optional callback invoked when the user presses Play on a synthesized chunk.
pub type PlayChunkHook = Arc<dyn Fn(&str, &AudioBuffer) + Send + Sync>;

/// Thread-safe embedded Studio controller running Voicebox synthesis directly in-process.
pub struct StudioController {
    revision_queue: RevisionQueue,
    event_rx: Mutex<Receiver<StudioEvent>>,
    event_tx: Sender<StudioEvent>,
    audio_cache: Arc<Mutex<HashMap<String, AudioBuffer>>>,
    cancel_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    play_hook: Mutex<Option<PlayChunkHook>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Default for StudioController {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioController {
    pub fn new() -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            revision_queue: RevisionQueue::new(),
            event_rx: Mutex::new(event_rx),
            event_tx,
            audio_cache: Arc::new(Mutex::new(HashMap::new())),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            pause_flag: Arc::new(AtomicBool::new(false)),
            play_hook: Mutex::new(None),
            worker: Mutex::new(None),
        }
    }

    /// Access the thread-safe [`RevisionQueue`] shared with the render worker.
    pub fn revision_queue(&self) -> RevisionQueue {
        self.revision_queue.clone()
    }

    /// Register a callback invoked whenever [`Self::play_chunk`] finds audio for a chunk.
    pub fn set_play_hook(&self, hook: PlayChunkHook) {
        *self.play_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }

    /// Build the default in-process Voicebox fixture engine (`OmniVoiceEngine::fixture`).
    pub fn fixture_engine() -> Arc<dyn TtsEngine> {
        Arc::new(OmniVoiceEngine::fixture(Arc::new(CpuBackend::new())))
    }

    /// Start a live background render using the in-process `OmniVoiceEngine::fixture` backend.
    pub fn start_fixture_render(&self, chunks: Vec<StudioChunkInput>) {
        self.start_with_engine(chunks, Self::fixture_engine(), Duration::from_millis(0));
    }

    /// Start a background render with any [`TtsEngine`] implementation (zero HTTP hop).
    pub fn start_with_engine(
        &self,
        chunks: Vec<StudioChunkInput>,
        engine: Arc<dyn TtsEngine>,
        pace_delay: Duration,
    ) {
        self.cancel();
        self.join();

        self.cancel_flag.store(false, Ordering::SeqCst);
        self.pause_flag.store(false, Ordering::SeqCst);
        let revision_queue = self.revision_queue.clone();
        let event_tx = self.event_tx.clone();
        let audio_cache = self.audio_cache.clone();
        let cancel_flag = self.cancel_flag.clone();
        let pause_flag = self.pause_flag.clone();

        let handle = thread::Builder::new()
            .name("genesis-ui-studio-worker".to_string())
            .spawn(move || {
                run_studio_worker(
                    chunks,
                    engine,
                    pace_delay,
                    revision_queue,
                    event_tx,
                    audio_cache,
                    cancel_flag,
                    pause_flag,
                );
            })
            .expect("spawn genesis-ui-studio-worker thread");
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Submit a mid-run revision request and immediately emit `ChunkRevising`.
    pub fn submit_revision(&self, req: RevisionRequest) {
        let chunk_id = req.chunk_id.clone();
        self.revision_queue.submit(req);
        let _ = self.event_tx.send(StudioEvent::ChunkRevising { chunk_id });
    }

    /// Toggle pause state for the active background render.
    pub fn set_paused(&self, paused: bool) {
        self.pause_flag.store(paused, Ordering::SeqCst);
        let _ = self.event_tx.send(StudioEvent::StateChanged(if paused {
            StudioRunState::Paused
        } else {
            StudioRunState::Running
        }));
    }

    /// Cancel the active background render.
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// Wait for the current worker thread (if any) to exit.
    pub fn join(&self) {
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }

    /// Trigger the play-chunk hook for a synthesized chunk and emit `PlaybackRequested`.
    pub fn play_chunk(&self, chunk_id: &str) -> Option<AudioBuffer> {
        let buf = self
            .audio_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chunk_id)
            .cloned()?;
        if let Some(hook) = self
            .play_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            hook(chunk_id, &buf);
        }
        let _ = self.event_tx.send(StudioEvent::PlaybackRequested {
            chunk_id: chunk_id.to_string(),
            sample_rate: buf.sample_rate,
            sample_count: buf.samples.len(),
            duration_secs: buf.duration_secs(),
        });
        Some(buf)
    }

    /// Return a copy of the cached synthesized audio buffer for `chunk_id`.
    pub fn cached_audio(&self, chunk_id: &str) -> Option<AudioBuffer> {
        self.audio_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(chunk_id)
            .cloned()
    }

    /// Non-blocking drain of pending [`StudioEvent`]s.
    pub fn drain_events(&self) -> Vec<StudioEvent> {
        let rx = self.event_rx.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        while let Ok(evt) = rx.try_recv() {
            out.push(evt);
        }
        out
    }
}

impl Drop for StudioController {
    fn drop(&mut self) {
        self.cancel();
        self.join();
    }
}

fn build_speech_request(chunk: &ChunkEvent, seed: u64) -> SpeechRequest {
    let speed = match chunk.pace.as_str() {
        "slow" => Some(0.9),
        "fast" => Some(1.12),
        _ => Some(1.0),
    };
    let instruct = if chunk.intensity > 0 {
        Some(format!("{} (intensity {})", chunk.mood, chunk.intensity))
    } else {
        Some(chunk.mood.clone())
    };
    SpeechRequest {
        text: chunk.text.clone(),
        voice: chunk.speaker.clone(),
        model: "omnivoice-fixture".to_string(),
        language: "en".to_string(),
        instruct,
        seed: Some(seed),
        speed,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_studio_worker(
    inputs: Vec<StudioChunkInput>,
    engine: Arc<dyn TtsEngine>,
    pace_delay: Duration,
    revision_queue: RevisionQueue,
    event_tx: Sender<StudioEvent>,
    audio_cache: Arc<Mutex<HashMap<String, AudioBuffer>>>,
    cancel_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = event_tx.send(StudioEvent::Error(format!(
                "failed to create studio tokio runtime: {err}"
            )));
            return;
        }
    };

    let total = inputs.len();
    let started = Instant::now();
    let mut estimator = EtaEstimator::default();
    let mut rendered_chunks: HashMap<String, ChunkEvent> = HashMap::new();
    let mut completed = 0usize;

    let _ = event_tx.send(StudioEvent::StateChanged(StudioRunState::Running));

    // Helper closure to process any queued mid-run revisions immediately.
    let process_revisions = |rt: &tokio::runtime::Runtime,
                             rendered_chunks: &mut HashMap<String, ChunkEvent>,
                             estimator: &mut EtaEstimator,
                             completed: usize| {
        for req in revision_queue.drain() {
            if cancel_flag.load(Ordering::SeqCst) {
                return;
            }
            let Some(chunk) = rendered_chunks.get_mut(&req.chunk_id) else {
                continue;
            };
            chunk.status = ChunkStatus::Revising;
            let _ = event_tx.send(StudioEvent::ChunkUpdated(chunk.clone()));

            if let Some(speaker) = req.speaker {
                chunk.speaker = speaker;
            }
            if let Some(mood) = req.mood {
                chunk.mood = mood;
            }
            if let Some(intensity) = req.intensity {
                chunk.intensity = intensity.min(2);
            }
            if let Some(pace) = req.pace {
                chunk.pace = pace;
            }
            if let Some(pause) = req.pause {
                chunk.pause_ms = pause;
            }
            if let Some(text_override) = req.text_override {
                chunk.text = text_override;
            }
            chunk.revision_count = chunk.revision_count.saturating_add(1);
            let seed = if req.reroll {
                1000 + chunk.revision_count as u64
            } else {
                chunk.index as u64 + chunk.revision_count as u64
            };
            let speech_req = build_speech_request(chunk, seed);
            match rt.block_on(engine.synthesize_batch(&[speech_req])) {
                Ok(mut buffers) => {
                    if let Some(buf) = buffers.pop() {
                        chunk.sample_rate = buf.sample_rate;
                        chunk.sample_count = buf.samples.len();
                        audio_cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(chunk.id.clone(), buf);
                    }
                    chunk.status = ChunkStatus::Verified;
                    chunk.reason = format!("revised (#{})", chunk.revision_count);
                    let elapsed_s = started.elapsed().as_secs_f64();
                    let (rate_cps, eta_s) = estimator.update(completed, total, elapsed_s);
                    let _ = event_tx.send(StudioEvent::Progress(ProgressEvent {
                        phase: ProgressPhase::Revision,
                        completed,
                        total,
                        elapsed_s,
                        eta_s,
                        rate_cps,
                        message: format!("Revised chunk {}", chunk.id),
                        chunk: Some(chunk.clone()),
                    }));
                }
                Err(err) => {
                    chunk.status = ChunkStatus::Flagged;
                    chunk.reason = err.to_string();
                    let _ = event_tx.send(StudioEvent::ChunkUpdated(chunk.clone()));
                }
            }
        }
    };

    for input in &inputs {
        while pause_flag.load(Ordering::SeqCst) {
            if cancel_flag.load(Ordering::SeqCst) {
                let _ = event_tx.send(StudioEvent::StateChanged(StudioRunState::Cancelled));
                return;
            }
            process_revisions(&rt, &mut rendered_chunks, &mut estimator, completed);
            thread::sleep(Duration::from_millis(10));
        }

        if cancel_flag.load(Ordering::SeqCst) {
            let _ = event_tx.send(StudioEvent::StateChanged(StudioRunState::Cancelled));
            return;
        }

        process_revisions(&rt, &mut rendered_chunks, &mut estimator, completed);

        let mut chunk = ChunkEvent::from_input(input, ChunkStatus::Unchecked);
        let speech_req = build_speech_request(&chunk, input.index as u64);
        match rt.block_on(engine.synthesize_batch(&[speech_req])) {
            Ok(mut buffers) => {
                if let Some(buf) = buffers.pop() {
                    chunk.sample_rate = buf.sample_rate;
                    chunk.sample_count = buf.samples.len();
                    audio_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(chunk.id.clone(), buf);
                }
                chunk.status = ChunkStatus::Verified;
                chunk.reason = "in-process synthesis verified".to_string();
            }
            Err(err) => {
                chunk.status = ChunkStatus::Flagged;
                chunk.reason = err.to_string();
                let _ = event_tx.send(StudioEvent::Error(err.to_string()));
                return;
            }
        }

        completed += 1;
        rendered_chunks.insert(chunk.id.clone(), chunk.clone());
        let elapsed_s = started.elapsed().as_secs_f64();
        let (rate_cps, eta_s) = estimator.update(completed, total, elapsed_s);
        let _ = event_tx.send(StudioEvent::Progress(ProgressEvent {
            phase: ProgressPhase::Synthesis,
            completed,
            total,
            elapsed_s,
            eta_s,
            rate_cps,
            message: format!("Synthesized chunk {completed}/{total}"),
            chunk: Some(chunk),
        }));

        if !pace_delay.is_zero() {
            thread::sleep(pace_delay);
        }
    }

    // Drain any revisions submitted while the final chunk was synthesizing.
    process_revisions(&rt, &mut rendered_chunks, &mut estimator, completed);

    let elapsed_s = started.elapsed().as_secs_f64();
    let (rate_cps, _) = estimator.update(completed, total, elapsed_s);
    let _ = event_tx.send(StudioEvent::Progress(ProgressEvent {
        phase: ProgressPhase::Mastering,
        completed,
        total,
        elapsed_s,
        eta_s: Some(0.0),
        rate_cps,
        message: "Render complete".to_string(),
        chunk: None,
    }));
    let _ = event_tx.send(StudioEvent::StateChanged(StudioRunState::Completed));
}
