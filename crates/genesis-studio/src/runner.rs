//! Async narration studio runner integrating `genesis_formats::Document`,
//! [`StudioSession`], `voicebox_core`/`voicebox_engines`, thread-safe coalescing
//! [`RevisionQueue`], rolling EMA ETA/throughput tracking, and `broadcast` events.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use genesis_formats::{Document, PassageKind, passages};
use chrono::Utc;
use tokio::sync::{RwLock, broadcast};
use voicebox_core::{DeviceInfo, SpeechRequest, TtsEngine, encode_wav_pcm16};
use voicebox_engines::probe_available_backends;

/// Probes compute backends available to `voicebox-engines` on the current host.
pub fn probe_tts_backends() -> Vec<DeviceInfo> {
    probe_available_backends()
        .into_iter()
        .map(|backend| backend.device_info())
        .collect()
}

use crate::dto::{
    ChunkStatus, ChunkSummary, CueNode, CueSpec, DirectionConfig, RevisionRequest, StudioPhase,
    StudioProgressEvent, StudioSnapshot, TakeVersion,
};
use crate::ollama::{DirectorBackend, OllamaDirector};
use crate::session::{StudioError, StudioSession};

/// Thread-safe coalescing queue for live mid-run chunk revisions.
///
/// Rapid updates targeting the same `chunk_id` merge in-place (preserving `reroll |= newer.reroll`
/// and any fields set by earlier pending revisions) while retaining FIFO order of first enqueue.
#[derive(Debug, Default)]
pub struct RevisionQueue {
    inner: Mutex<RevisionQueueInner>,
}

#[derive(Debug, Default)]
struct RevisionQueueInner {
    order: VecDeque<String>,
    pending: HashMap<String, RevisionRequest>,
}

impl RevisionQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, req: RevisionRequest) {
        let mut guard = self.inner.lock().expect("revision queue poisoned");
        if let Some(existing) = guard.pending.get_mut(&req.chunk_id) {
            existing.coalesce(req);
        } else {
            let id = req.chunk_id.clone();
            guard.order.push_back(id.clone());
            guard.pending.insert(id, req);
        }
    }

    pub fn pop(&self) -> Option<RevisionRequest> {
        let mut guard = self.inner.lock().expect("revision queue poisoned");
        while let Some(id) = guard.order.pop_front() {
            if let Some(req) = guard.pending.remove(&id) {
                return Some(req);
            }
        }
        None
    }

    pub fn drain_all(&self) -> Vec<RevisionRequest> {
        let mut guard = self.inner.lock().expect("revision queue poisoned");
        let mut out = Vec::with_capacity(guard.order.len());
        while let Some(id) = guard.order.pop_front() {
            if let Some(req) = guard.pending.remove(&id) {
                out.push(req);
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.inner.lock().expect("revision queue poisoned").pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Rolling exponential-moving-average (EMA) throughput and ETA estimator.
#[derive(Debug, Clone)]
pub struct ProgressTracker {
    started_at: Instant,
    last_tick: Instant,
    alpha: f64,
    ema_cps: Option<f64>,
    session_chars: usize,
    total_chars: usize,
}

impl ProgressTracker {
    pub fn new(total_chars: usize, alpha: f64) -> Self {
        let now = Instant::now();
        Self {
            started_at: now,
            last_tick: now,
            alpha: alpha.clamp(0.05, 1.0),
            ema_cps: None,
            session_chars: 0,
            total_chars,
        }
    }

    pub fn record_chars(&mut self, chars: usize) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        self.session_chars = self.session_chars.saturating_add(chars);
        if chars > 0 && dt > 0.0 {
            let inst_cps = chars as f64 / dt;
            self.ema_cps = Some(match self.ema_cps {
                Some(prev) => self.alpha * inst_cps + (1.0 - self.alpha) * prev,
                None => inst_cps,
            });
        }
    }

    pub fn elapsed_s(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    pub fn rate_cps(&self) -> f64 {
        if let Some(ema) = self.ema_cps {
            return ema;
        }
        let elapsed = self.elapsed_s();
        if elapsed > 0.0 && self.session_chars > 0 {
            self.session_chars as f64 / elapsed
        } else {
            0.0
        }
    }

    pub fn eta_s(&self, completed: usize, total: usize) -> Option<f64> {
        if completed >= total && total > 0 {
            return Some(0.0);
        }
        let rate = self.rate_cps();
        if rate > 0.0 {
            let remaining = self.total_chars.saturating_sub(self.session_chars);
            Some(remaining as f64 / rate)
        } else {
            None
        }
    }
}

/// Builder for [`StudioRunner`].
pub struct StudioRunnerBuilder {
    doc: Document,
    config: DirectionConfig,
    engine: Option<Arc<dyn TtsEngine>>,
    director: Option<Arc<dyn DirectorBackend>>,
    output_dir: Option<PathBuf>,
    broadcast_capacity: usize,
    job_id: String,
    ema_alpha: f64,
    pronunciations: Option<std::collections::BTreeMap<String, String>>,
}

impl StudioRunnerBuilder {
    pub fn new(doc: Document) -> Self {
        Self {
            doc,
            config: DirectionConfig::default(),
            engine: None,
            director: None,
            output_dir: None,
            broadcast_capacity: 128,
            job_id: "studio-job".to_string(),
            ema_alpha: 0.3,
            pronunciations: None,
        }
    }

    pub fn config(mut self, config: DirectionConfig) -> Self {
        self.config = config;
        self
    }

    pub fn engine(mut self, engine: Arc<dyn TtsEngine>) -> Self {
        self.engine = Some(engine);
        self
    }

    pub fn with_director(mut self, director: Arc<dyn DirectorBackend>) -> Self {
        self.director = Some(director);
        self
    }

    pub fn output_dir(mut self, dir: PathBuf) -> Self {
        self.output_dir = Some(dir);
        self
    }

    pub fn broadcast_capacity(mut self, capacity: usize) -> Self {
        self.broadcast_capacity = capacity.max(8);
        self
    }

    pub fn job_id(mut self, job_id: impl Into<String>) -> Self {
        self.job_id = job_id.into();
        self
    }

    pub fn ema_alpha(mut self, alpha: f64) -> Self {
        self.ema_alpha = alpha;
        self
    }

    pub fn pronunciations(
        mut self,
        pronunciations: std::collections::BTreeMap<String, String>,
    ) -> Self {
        self.pronunciations = Some(pronunciations);
        self
    }

    pub fn build(self) -> Result<StudioRunner, StudioError> {
        let parts = passages(&self.doc.chapters);
        let mut cues = Vec::with_capacity(parts.len());

        for (index, p) in parts.iter().enumerate() {
            let chapter_num: usize = p
                .id
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
            let chapter_index = chapter_num.saturating_sub(1);
            let chapter_title = self
                .doc
                .chapters
                .get(chapter_index)
                .map(|c| c.title.clone())
                .unwrap_or_default();

            cues.push(CueNode {
                chunk_id: p.id.clone(),
                chapter_index,
                chapter_title,
                scene: p.scene.clone(),
                index,
                is_dialogue: p.kind == PassageKind::Dialogue,
                turn: p.turn.clone(),
                text: p.text.clone(),
                source_start: p.source_start,
                source_end: p.source_end,
                source_utf16_start: p.source_utf16_start,
                source_utf16_end: p.source_utf16_end,
                cue: CueSpec::neutral(&p.id, &p.scene),
                status: ChunkStatus::Pending,
                reason: String::new(),
                takes: Vec::new(),
                active_take: 0,
                user_override: false,
            });
        }

        let mut session = StudioSession::with_cues(&self.doc.title, self.config.clone(), cues)?;
        session.job_id = self.job_id.clone();
        if let Some(rules) = self.pronunciations {
            session.pronunciations = rules;
            session.validate_invariants()?;
        }

        let (tx, _rx) = broadcast::channel(self.broadcast_capacity);
        Ok(StudioRunner {
            job_id: self.job_id,
            parts,
            config: self.config,
            engine: self.engine,
            director: self.director,
            output_dir: self.output_dir,
            session: Arc::new(RwLock::new(session)),
            revision_queue: Arc::new(RevisionQueue::new()),
            audio_store: Arc::new(RwLock::new(HashMap::new())),
            tx,
            ema_alpha: self.ema_alpha,
        })
    }
}

/// Orchestrates direction, TTS synthesis, live coalesced revisions, and broadcast progress events.
pub struct StudioRunner {
    job_id: String,
    parts: Vec<genesis_formats::Passage>,
    config: DirectionConfig,
    engine: Option<Arc<dyn TtsEngine>>,
    director: Option<Arc<dyn DirectorBackend>>,
    output_dir: Option<PathBuf>,
    session: Arc<RwLock<StudioSession>>,
    revision_queue: Arc<RevisionQueue>,
    audio_store: Arc<RwLock<HashMap<String, Vec<u8>>>>,
    tx: broadcast::Sender<StudioProgressEvent>,
    ema_alpha: f64,
}

impl StudioRunner {
    pub fn builder(doc: Document) -> StudioRunnerBuilder {
        StudioRunnerBuilder::new(doc)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StudioProgressEvent> {
        self.tx.subscribe()
    }

    pub fn session(&self) -> Arc<RwLock<StudioSession>> {
        Arc::clone(&self.session)
    }

    pub fn revision_queue(&self) -> Arc<RevisionQueue> {
        Arc::clone(&self.revision_queue)
    }

    pub fn enqueue_revision(&self, req: RevisionRequest) {
        self.revision_queue.push(req);
    }

    pub async fn get_audio_bytes(&self, audio_ref: &str) -> Option<Vec<u8>> {
        self.audio_store.read().await.get(audio_ref).cloned()
    }

    fn emit(&self, event: StudioProgressEvent) {
        let _ = self.tx.send(event);
    }

    /// Runs the configured [`DirectorBackend`] to populate cast, cues, and continuity,
    /// ensuring VRAM eviction (`keep_alive: 0`) completes before synthesis begins.
    pub async fn run_direction(&self) -> Result<StudioSnapshot, StudioError> {
        let Some(ref backend) = self.director else {
            return Ok(self.session.read().await.snapshot());
        };
        let total = self.parts.len();
        let initial_cast = {
            let mut s = self.session.write().await;
            s.phase = StudioPhase::Direction;
            s.cast.clone()
        };
        let tracker = ProgressTracker::new(
            self.parts.iter().map(|p| p.text.chars().count()).sum(),
            self.ema_alpha,
        );
        self.emit(StudioProgressEvent {
            job_id: self.job_id.clone(),
            phase: StudioPhase::Direction,
            completed: 0,
            total,
            elapsed_s: tracker.elapsed_s(),
            eta_s: None,
            rate_cps: 0.0,
            message: "Directing narration script…".to_string(),
            chunk: None,
        });

        let director = OllamaDirector::new(Arc::clone(backend), self.config.clone());
        let output = director.direct_passages(&self.parts, &initial_cast).await?;

        let snapshot = {
            let mut s = self.session.write().await;
            s.cast = output.cast;
            s.continuity = output.continuity;
            for node in &mut s.cues {
                if !node.user_override
                    && let Some(cue) = output.cues.get(&node.chunk_id)
                {
                    node.cue = cue.clone();
                }
            }
            s.validate_invariants()?;
            s.snapshot()
        };

        self.emit(StudioProgressEvent {
            job_id: self.job_id.clone(),
            phase: StudioPhase::Direction,
            completed: total,
            total,
            elapsed_s: tracker.elapsed_s(),
            eta_s: Some(0.0),
            rate_cps: tracker.rate_cps(),
            message: if output.unloaded_model {
                "Direction complete; director model evicted from VRAM.".to_string()
            } else {
                "Direction complete.".to_string()
            },
            chunk: None,
        });

        Ok(snapshot)
    }

    async fn synthesize_one(
        &self,
        chunk_id: &str,
        reason: &str,
        seed_override: Option<u64>,
    ) -> Result<ChunkSummary, StudioError> {
        let engine = self
            .engine
            .as_ref()
            .ok_or_else(|| StudioError::Synthesis("no TTS engine configured".into()))?;

        let (req, cue_snapshot, spoken_text, next_take_num) = {
            let mut s = self.session.write().await;
            let spoken = s.spoken_text_for_chunk(chunk_id)?;
            let node = s
                .cue(chunk_id)
                .ok_or_else(|| StudioError::UnknownChunk(chunk_id.to_string()))?;
            let voice = s.resolve_voice(&node.cue.speaker);
            let cast_style = s
                .cast
                .get(&node.cue.speaker)
                .and_then(|m| m.style.as_deref());
            let instruct = node.cue.to_instruct(cast_style);
            let take_num = node.takes.len() as u32 + 1;
            let seed = seed_override.or(Some(take_num as u64));
            let speech_req = SpeechRequest {
                text: spoken.clone(),
                voice,
                model: s.config.tts_model.clone(),
                language: s.config.language.clone(),
                instruct: if instruct.is_empty() {
                    None
                } else {
                    Some(instruct)
                },
                seed,
                speed: Some(node.cue.pace.speed_multiplier()),
            };
            let cue_snap = node.cue.clone();
            if let Some(m) = s.cue_mut(chunk_id) {
                m.status = if take_num == 1 {
                    ChunkStatus::Synthesizing
                } else {
                    ChunkStatus::Revising
                };
            }
            (speech_req, cue_snap, spoken, take_num)
        };

        let mut bufs = engine
            .synthesize_batch(std::slice::from_ref(&req))
            .await
            .map_err(|e| StudioError::Synthesis(e.to_string()))?;
        let audio = bufs
            .pop()
            .ok_or_else(|| StudioError::Synthesis("engine returned empty audio batch".into()))?;
        let duration_ms = (audio.duration_secs() * 1000.0).round() as u64;
        let sample_rate = audio.sample_rate;
        let wav_bytes =
            encode_wav_pcm16(&audio).map_err(|e| StudioError::Synthesis(e.to_string()))?;

        let audio_ref = if let Some(ref dir) = self.output_dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| StudioError::Io(format!("create output dir failed: {e}")))?;
            let safe_id = chunk_id.replace(['/', '\\', ' '], "_");
            let path = dir.join(format!("{safe_id}_take_{next_take_num}.wav"));
            std::fs::write(&path, &wav_bytes)
                .map_err(|e| StudioError::Io(format!("write WAV failed: {e}")))?;
            path.to_string_lossy().into_owned()
        } else {
            format!("mem://{chunk_id}/take-{next_take_num}.wav")
        };

        self.audio_store
            .write()
            .await
            .insert(audio_ref.clone(), wav_bytes);

        let take = TakeVersion {
            take_number: next_take_num,
            created_at: Utc::now(),
            audio_ref,
            duration_ms,
            sample_rate,
            seed: req.seed,
            cue: cue_snapshot,
            spoken_text,
            reason: reason.to_string(),
            is_verified: true,
        };

        let mut s = self.session.write().await;
        s.record_take(chunk_id, take)?;
        if let Some(m) = s.cue_mut(chunk_id) {
            m.status = ChunkStatus::Verified;
            m.reason = reason.to_string();
        }
        s.chunk_summary(chunk_id)
            .ok_or_else(|| StudioError::UnknownChunk(chunk_id.to_string()))
    }

    /// Synthesizes all chunks in order, servicing any coalesced live revisions after each chunk.
    pub async fn run_synthesis(&self) -> Result<StudioSnapshot, StudioError> {
        let chunk_ids: Vec<(String, usize)> = {
            let mut s = self.session.write().await;
            s.phase = StudioPhase::Synthesis;
            s.cues
                .iter()
                .map(|c| (c.chunk_id.clone(), c.text.chars().count()))
                .collect()
        };
        let total = chunk_ids.len();
        let total_chars: usize = chunk_ids.iter().map(|(_, n)| *n).sum();
        let mut tracker = ProgressTracker::new(total_chars, self.ema_alpha);

        for (i, (chunk_id, char_count)) in chunk_ids.iter().enumerate() {
            let summary = self.synthesize_one(chunk_id, "initial", None).await?;
            tracker.record_chars(*char_count);
            self.emit(StudioProgressEvent {
                job_id: self.job_id.clone(),
                phase: StudioPhase::Synthesis,
                completed: i + 1,
                total,
                elapsed_s: tracker.elapsed_s(),
                eta_s: tracker.eta_s(i + 1, total),
                rate_cps: tracker.rate_cps(),
                message: format!("Synthesized chunk {}/{total}", i + 1),
                chunk: Some(summary),
            });

            // Service live revisions mid-run so takes are recorded immediately without blocking the queue.
            if !self.revision_queue.is_empty() {
                let _ = self.process_pending_revisions().await?;
            }
        }

        // Final drain in case a revision arrived during the last chunk.
        if !self.revision_queue.is_empty() {
            let _ = self.process_pending_revisions().await?;
        }

        let snapshot = {
            let mut s = self.session.write().await;
            s.phase = StudioPhase::Complete;
            s.snapshot()
        };

        self.emit(StudioProgressEvent {
            job_id: self.job_id.clone(),
            phase: StudioPhase::Complete,
            completed: total,
            total,
            elapsed_s: tracker.elapsed_s(),
            eta_s: Some(0.0),
            rate_cps: tracker.rate_cps(),
            message: "Narration complete.".to_string(),
            chunk: None,
        });

        Ok(snapshot)
    }

    /// Drains all coalesced pending revisions from [`RevisionQueue`], applies cue edits,
    /// synthesizes new take versions (preserving prior takes for A/B comparison), and emits
    /// [`StudioPhase::Revision`] progress events.
    pub async fn process_pending_revisions(&self) -> Result<Vec<ChunkSummary>, StudioError> {
        let requests = self.revision_queue.drain_all();
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let total = requests.len();
        let mut tracker = ProgressTracker::new(
            requests.len(),
            self.ema_alpha,
        );
        let mut summaries = Vec::with_capacity(total);

        for (idx, req) in requests.into_iter().enumerate() {
            let reason = req.reason.clone().unwrap_or_else(|| {
                if req.reroll {
                    "revision: reroll".to_string()
                } else {
                    "revision".to_string()
                }
            });
            let seed_override = if req.reroll {
                let s = self.session.read().await;
                s.cue(&req.chunk_id)
                    .map(|n| 10_000 + n.takes.len() as u64)
            } else {
                None
            };
            {
                let mut s = self.session.write().await;
                s.phase = StudioPhase::Revision;
                s.apply_revision_cue(&req)?;
            }
            let summary = self
                .synthesize_one(&req.chunk_id, &reason, seed_override)
                .await?;
            tracker.record_chars(summary.spoken_text.chars().count());
            self.emit(StudioProgressEvent {
                job_id: self.job_id.clone(),
                phase: StudioPhase::Revision,
                completed: idx + 1,
                total,
                elapsed_s: tracker.elapsed_s(),
                eta_s: tracker.eta_s(idx + 1, total),
                rate_cps: tracker.rate_cps(),
                message: format!("Revised chunk '{}'", req.chunk_id),
                chunk: Some(summary.clone()),
            });
            summaries.push(summary);
        }

        Ok(summaries)
    }

    /// Runs full studio pipeline: direction (with VRAM unload) -> synthesis -> live revisions.
    pub async fn run(&self) -> Result<StudioSnapshot, StudioError> {
        self.run_direction().await?;
        self.run_synthesis().await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use genesis_formats::{Block, BlockKind, Chapter};
    use serde_json::json;
    use voicebox_core::{AudioBuffer, BackendKind, async_trait};

    use super::*;
    use crate::dto::{Mood, Pace};
    use crate::ollama::ChatMessage;

    type ChunkHook = Box<dyn Fn(&SpeechRequest, usize) + Send + Sync>;

    struct FixtureTtsEngine {
        on_chunk: Option<ChunkHook>,
        call_count: Mutex<usize>,
        seen_texts: Mutex<Vec<String>>,
    }

    impl FixtureTtsEngine {
        fn new(on_chunk: Option<ChunkHook>) -> Self {
            Self {
                on_chunk,
                call_count: Mutex::new(0),
                seen_texts: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl TtsEngine for FixtureTtsEngine {
        fn id(&self) -> &'static str {
            "fixture"
        }

        fn supported_backends(&self) -> &[BackendKind] {
            &[BackendKind::Cpu]
        }

        async fn synthesize_batch(
            &self,
            reqs: &[SpeechRequest],
        ) -> voicebox_core::Result<Vec<AudioBuffer>> {
            let mut out = Vec::with_capacity(reqs.len());
            for req in reqs {
                let n = {
                    let mut c = self.call_count.lock().unwrap();
                    *c += 1;
                    *c
                };
                self.seen_texts.lock().unwrap().push(req.text.clone());
                if let Some(ref hook) = self.on_chunk {
                    hook(req, n);
                }
                let samples = vec![0.1f32; 2400]; // 100ms @ 24kHz
                out.push(AudioBuffer::new(samples, 24_000));
            }
            Ok(out)
        }
    }

    struct StubDirector;

    #[async_trait]
    impl DirectorBackend for StubDirector {
        async fn chat_json(
            &self,
            _model: &str,
            _messages: &[ChatMessage],
            _schema: &serde_json::Value,
            _num_predict: u32,
            _num_ctx: u32,
            _keep_alive: &str,
        ) -> Result<String, StudioError> {
            Ok(json!({
                "characters": [
                    { "id": "Mira", "aliases": [], "baseline": "measured" }
                ],
                "cues": [
                    { "id": "1.1.0", "speaker": "narrator", "mood": "neutral", "intensity": 0, "pace": "normal", "pause": 0, "uncertain": false },
                    { "id": "1.1.11", "speaker": "Mira", "mood": "relief", "intensity": 1, "pace": "normal", "pause": 120, "uncertain": false }
                ],
                "continuity": "Mira arrives."
            })
            .to_string())
        }

        async fn is_model_loaded(&self, _model: &str) -> Result<bool, StudioError> {
            Ok(false)
        }

        async fn unload_model(&self, _model: &str) -> Result<(), StudioError> {
            Ok(())
        }
    }

    #[test]
    fn revision_queue_coalesces_duplicate_chunks_fifo() {
        let q = RevisionQueue::new();
        let mut r1 = RevisionRequest::new("1.1.0");
        r1.mood = Some(Mood::Fear);
        r1.pace = Some(Pace::Slow);
        let mut r2 = RevisionRequest::new("1.2.0");
        r2.reroll = true;
        let mut r3 = RevisionRequest::new("1.1.0");
        r3.mood = Some(Mood::Anger);
        r3.reroll = true;

        q.push(r1);
        q.push(r2);
        q.push(r3);

        assert_eq!(q.len(), 2);
        let first = q.pop().unwrap();
        assert_eq!(first.chunk_id, "1.1.0");
        assert_eq!(first.mood, Some(Mood::Anger));
        assert_eq!(first.pace, Some(Pace::Slow)); // retained from r1
        assert!(first.reroll);

        let second = q.pop().unwrap();
        assert_eq!(second.chunk_id, "1.2.0");
        assert!(q.is_empty());
    }

    #[tokio::test]
    async fn runner_mid_run_revision_produces_take_two_and_preserves_ab_history() {
        let ch = Chapter::from_blocks(
            "One",
            vec![Block::new(
                "b1",
                BlockKind::Paragraph,
                "ch1.xhtml:1",
                "Mira said, “Hello Soren.”",
            )],
        );
        let doc = Document::new("Demo Book", "epub", vec![ch]);

        let mut pronunciations = BTreeMap::new();
        pronunciations.insert("Soren".to_string(), "Soh-ren".to_string());

        let tmp = tempfile::tempdir().unwrap();
        let queue_slot: Arc<Mutex<Option<Arc<RevisionQueue>>>> = Arc::new(Mutex::new(None));
        let queue_for_hook = Arc::clone(&queue_slot);

        let engine = Arc::new(FixtureTtsEngine::new(Some(Box::new(move |_req, call_num| {
            // During the very first chunk synthesis, submit two rapid revisions to the first chunk.
            if call_num == 1
                && let Some(ref q) = *queue_for_hook.lock().unwrap()
            {
                let mut rev1 = RevisionRequest::new("1.1.0");
                rev1.mood = Some(Mood::Suspicion);
                rev1.pace = Some(Pace::Slow);
                let mut rev2 = RevisionRequest::new("1.1.0");
                rev2.mood = Some(Mood::Anger);
                rev2.intensity = Some(2);
                rev2.reroll = true;
                rev2.reason = Some("director note".to_string());
                q.push(rev1);
                q.push(rev2);
            }
        }))));

        let runner = StudioRunner::builder(doc)
            .job_id("job-test")
            .engine(engine.clone())
            .with_director(Arc::new(StubDirector))
            .pronunciations(pronunciations)
            .output_dir(tmp.path().to_path_buf())
            .build()
            .unwrap();

        *queue_slot.lock().unwrap() = Some(runner.revision_queue());

        let mut rx = runner.subscribe();
        let snapshot = runner.run().await.unwrap();
        assert_eq!(snapshot.phase, StudioPhase::Complete);

        let session_arc = runner.session();
        let session = session_arc.read().await;
        let first_id = session.cues[0].chunk_id.clone();
        let first = session.cue(&first_id).unwrap();
        assert_eq!(first.takes.len(), 2, "mid-run revision should produce take #2");
        assert_eq!(first.takes[0].take_number, 1);
        assert_eq!(first.takes[0].cue.mood, Mood::Neutral);
        assert_eq!(first.takes[1].take_number, 2);
        assert_eq!(first.takes[1].cue.mood, Mood::Anger);
        assert_eq!(first.takes[1].cue.intensity, 2);
        assert_eq!(first.takes[1].cue.pace, Pace::Slow); // coalesced!
        assert_eq!(first.active_take, 1);
        assert!(std::path::Path::new(&first.takes[0].audio_ref).exists());
        assert!(std::path::Path::new(&first.takes[1].audio_ref).exists());

        // Direction populated cast & second cue cleanly.
        assert!(session.cast.contains_key("Mira"));
        assert_eq!(session.cues[1].cue.speaker, "Mira");
        assert_eq!(session.cues[1].cue.mood, Mood::Relief);
        assert_eq!(session.continuity, "Mira arrives.");

        // Pronunciation applied during synthesis without altering source text.
        let seen = engine.seen_texts.lock().unwrap().clone();
        assert!(seen.iter().any(|t| t.contains("Soh-ren")));
        assert!(session.cues.iter().any(|c| c.text.contains("Soren")));

        // Verify broadcast channel emitted direction, synthesis, revision, and complete events.
        let mut phases = Vec::new();
        while let Ok(evt) = rx.try_recv() {
            phases.push(evt.phase);
        }
        assert!(phases.contains(&StudioPhase::Direction));
        assert!(phases.contains(&StudioPhase::Synthesis));
        assert!(phases.contains(&StudioPhase::Revision));
        assert!(phases.contains(&StudioPhase::Complete));
    }
}
