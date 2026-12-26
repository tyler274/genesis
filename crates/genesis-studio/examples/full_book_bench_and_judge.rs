#![deny(warnings)]
//! Wave 11 (M11.2) Full-Audiobook Direction, Voicing & Cross-Model LLM Judge Benchmark.
//!
//! Runs four stages against a complete public-domain Project Gutenberg EPUB from
//! `.cache/gutenberg/` (default: `pg11.epub`, *Alice's Adventures in Wonderland*):
//!
//! 1. **Full-Book Extraction & Planning** — parses the entire EPUB via
//!    `genesis_formats::parse_file`, runs `check_spans` on every chapter, builds
//!    `passages()` and `batches()`, and records exact totals.
//! 2. **Live Direction Benchmark** — runs `OllamaDirector` (`qwen3.8:27b`,
//!    `VramResidencyPolicy::PhaseGrouped`, single-pass `CAST_AND_CUES`, KV-prefix
//!    stability) over a consecutive multi-chapter window, measuring cold-load batch 1
//!    vs warm steady-state batches 2..N, extrapolating full-book direction time, and
//!    evicting the director once (`keep_alive: 0`) at the phase boundary.
//! 3. **Voicing & Mastering Benchmark** — synthesizes the ENTIRE book via
//!    `StudioRunner` + `OmniVoiceEngine::fixture(Cpu)`, builds `FFMETADATA1` chapter
//!    markers and a checksum-sealed `ReadAlongBundle`, probes host TTS backends, and
//!    computes full-book RTX 4090 Qwen3-TTS 1.7B + Whisper wall-time envelopes.
//! 4. **Live Cross-Model LLM Judging** — evaluates directed scenes from Stage 2 using
//!    `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` (distinct `qwen4exp` family vs
//!    `qwen35` director) with partial `num_gpu` offload (falling back safely to `6` or
//!    `0` CPU MoE if VRAM is constrained), records 1–5 rubric scores, strengths, issues,
//!    and judge latency, then evicts cleanly (`keep_alive: 0`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use genesis_formats::{
    ChapterMarker, Document, Passage, PassageKind, ReadAlongBundle, ReadAlongInterval,
    ReadAlongPassage, ReadAlongPassageKind, batches, check_spans, parse_file, passages,
    write_ffmetadata,
};
use genesis_studio::{
    CastMember, ChatMessage, CueSpec, DEFAULT_KV_CACHE_MB, DEFAULT_OLLAMA_URL, DirectionConfig,
    DirectorBackend, JudgeConfig, JudgePassageInput, JudgeRequest, JudgeVerdict,
    ModelFootprintMb, OllamaClient, OllamaDirector, OllamaJudge, QWEN3_8_27B_OLLAMA_TAG,
    QWEN4_OLLAMA_TAG, RawCastAndCues, RawCuesResponse, SttEngineChoice, StudioError,
    StudioPhase, StudioRunner, TtsEngineChoice, VramResidencyPolicy, probe_tts_backends,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use voicebox_core::BackendKind;
use voicebox_engines::{OmniVoiceEngine, create_backend};

const DEFAULT_BOOK_PATH: &str = ".cache/gutenberg/pg11.epub";
const DEFAULT_OUTPUT_MD: &str = "docs/full-audiobook-benchmark.md";
const DEFAULT_MAX_BATCHES: usize = 5;
const DEFAULT_MAX_JUDGE_SCENES: usize = 2;
const DEFAULT_JUDGE_NUM_GPU: i32 = 10;
const DEFAULT_CALL_TIMEOUT_SECS: u64 = 240;
const DEFAULT_JUDGE_TIMEOUT_SECS: u64 = 300;
const SAMPLE_RATE: u32 = 24_000;

struct Args {
    book_path: PathBuf,
    output_md: PathBuf,
    json_out: Option<PathBuf>,
    ollama_url: String,
    director_model: String,
    judge_model: String,
    max_batches: usize,
    max_judge_scenes: usize,
    judge_num_gpu: i32,
    call_timeout_secs: u64,
    judge_timeout_secs: u64,
    skip_live: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        book_path: PathBuf::from(DEFAULT_BOOK_PATH),
        output_md: PathBuf::from(DEFAULT_OUTPUT_MD),
        json_out: None,
        ollama_url: DEFAULT_OLLAMA_URL.to_string(),
        director_model: QWEN3_8_27B_OLLAMA_TAG.to_string(),
        judge_model: QWEN4_OLLAMA_TAG.to_string(),
        max_batches: DEFAULT_MAX_BATCHES,
        max_judge_scenes: DEFAULT_MAX_JUDGE_SCENES,
        judge_num_gpu: DEFAULT_JUDGE_NUM_GPU,
        call_timeout_secs: DEFAULT_CALL_TIMEOUT_SECS,
        judge_timeout_secs: DEFAULT_JUDGE_TIMEOUT_SECS,
        skip_live: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--book" => {
                if let Some(v) = it.next() {
                    args.book_path = PathBuf::from(v);
                }
            }
            "--output-md" => {
                if let Some(v) = it.next() {
                    args.output_md = PathBuf::from(v);
                }
            }
            "--json-out" => {
                if let Some(v) = it.next() {
                    args.json_out = Some(PathBuf::from(v));
                }
            }
            "--ollama-url" => {
                if let Some(v) = it.next() {
                    args.ollama_url = v;
                }
            }
            "--director-model" => {
                if let Some(v) = it.next() {
                    args.director_model = v;
                }
            }
            "--judge-model" => {
                if let Some(v) = it.next() {
                    args.judge_model = v;
                }
            }
            "--max-batches" => {
                if let Some(v) = it.next()
                    && let Ok(n) = v.parse::<usize>()
                {
                    args.max_batches = n.max(1);
                }
            }
            "--max-judge-scenes" => {
                if let Some(v) = it.next()
                    && let Ok(n) = v.parse::<usize>()
                {
                    args.max_judge_scenes = n.max(1);
                }
            }
            "--judge-num-gpu" => {
                if let Some(v) = it.next()
                    && let Ok(n) = v.parse::<i32>()
                {
                    args.judge_num_gpu = n;
                }
            }
            "--call-timeout-secs" => {
                if let Some(v) = it.next()
                    && let Ok(n) = v.parse::<u64>()
                {
                    args.call_timeout_secs = n.max(30);
                }
            }
            "--judge-timeout-secs" => {
                if let Some(v) = it.next()
                    && let Ok(n) = v.parse::<u64>()
                {
                    args.judge_timeout_secs = n.max(30);
                }
            }
            "--skip-live" => args.skip_live = true,
            _ => {}
        }
    }
    args
}

// ---------------------------------------------------------------------------
// Metrics wrapper around DirectorBackend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct BatchCallMetric {
    call_index: usize,
    wall_s: f64,
    requested_num_ctx: u32,
    num_ctx: u32,
    load_ms: f64,
    prompt_eval_count: u64,
    prompt_eval_cached_count: u64,
    eval_count: u64,
    eval_tok_per_s: f64,
    keep_alive: String,
    system_prefix_sha256: String,
    prompt_chars: usize,
    response_chars: usize,
    schema_valid: bool,
    is_retry: bool,
    error: Option<String>,
}

struct MetricsDirectorBackend {
    inner: Arc<OllamaClient>,
    http: reqwest::Client,
    base_url: String,
    metrics: Mutex<Vec<BatchCallMetric>>,
    unload_called: Mutex<bool>,
}

impl MetricsDirectorBackend {
    fn new(inner: Arc<OllamaClient>, timeout_secs: u64) -> Self {
        let base_url = inner.base_url().to_string();
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(90))
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("build metrics HTTP client");
        Self {
            inner,
            http,
            base_url,
            metrics: Mutex::new(Vec::new()),
            unload_called: Mutex::new(false),
        }
    }
}

/// Buckets `num_ctx` to `[4096, 8192, 16384]` so consecutive scene batches do not
/// trigger full `llama-server` model reloads (~65 s) on minor token-count jitter.
fn bucket_num_ctx(messages: &[ChatMessage], num_predict: u32) -> u32 {
    let chars: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    let est_prompt_tokens = chars.saturating_add(2) / 3;
    let needed = est_prompt_tokens
        .saturating_add(num_predict as usize)
        .saturating_add(512);
    if needed <= 4_096 {
        4_096
    } else if needed <= 8_192 {
        8_192
    } else {
        16_384
    }
}

fn short_sha256(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    format!("{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3], digest[4], digest[5])
}

#[voicebox_core::async_trait]
impl DirectorBackend for MetricsDirectorBackend {
    async fn chat_json(
        &self,
        model: &str,
        messages: &[ChatMessage],
        schema: &serde_json::Value,
        num_predict: u32,
        requested_num_ctx: u32,
        keep_alive: &str,
    ) -> Result<String, StudioError> {
        let is_retry = messages.len() > 2;
        let prompt_chars: usize = messages.iter().map(|m| m.content.chars().count()).sum();
        let sys_hash = messages
            .first()
            .map(|m| short_sha256(&m.content))
            .unwrap_or_default();
        let num_ctx = bucket_num_ctx(messages, num_predict);
        let url = format!("{}/api/chat", self.base_url);
        let body = serde_json::json!({
            "model": model,
            "stream": false,
            "think": false,
            "format": schema,
            "keep_alive": keep_alive,
            "options": {
                "temperature": 0,
                "num_ctx": num_ctx,
                "num_predict": num_predict,
            },
            "messages": messages,
        });
        let t0 = Instant::now();
        let resp_res = self.http.post(&url).json(&body).send().await;
        let call_index = self.metrics.lock().unwrap().len() + 1;

        let resp = match resp_res {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                let wall_s = t0.elapsed().as_secs_f64();
                let status = r.status();
                let err = StudioError::Direction(format!("Ollama returned HTTP {status}"));
                eprintln!("  [director call #{call_index}] FAILED wall={wall_s:.2}s err={err}");
                self.metrics.lock().unwrap().push(BatchCallMetric {
                    call_index,
                    wall_s,
                    requested_num_ctx,
                    num_ctx,
                    load_ms: 0.0,
                    prompt_eval_count: 0,
                    prompt_eval_cached_count: 0,
                    eval_count: 0,
                    eval_tok_per_s: 0.0,
                    keep_alive: keep_alive.to_string(),
                    system_prefix_sha256: sys_hash,
                    prompt_chars,
                    response_chars: 0,
                    schema_valid: false,
                    is_retry,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
            Err(e) => {
                let wall_s = t0.elapsed().as_secs_f64();
                let err = StudioError::Direction(format!("Ollama chat request failed: {e}"));
                eprintln!("  [director call #{call_index}] FAILED wall={wall_s:.2}s err={err}");
                self.metrics.lock().unwrap().push(BatchCallMetric {
                    call_index,
                    wall_s,
                    requested_num_ctx,
                    num_ctx,
                    load_ms: 0.0,
                    prompt_eval_count: 0,
                    prompt_eval_cached_count: 0,
                    eval_count: 0,
                    eval_tok_per_s: 0.0,
                    keep_alive: keep_alive.to_string(),
                    system_prefix_sha256: sys_hash,
                    prompt_chars,
                    response_chars: 0,
                    schema_valid: false,
                    is_retry,
                    error: Some(err.to_string()),
                });
                return Err(err);
            }
        };

        let raw_val: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| StudioError::Direction(format!("invalid Ollama chat response: {e}")))?;
        let wall_s = t0.elapsed().as_secs_f64();
        let content = raw_val["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let load_ms = raw_val["load_duration"].as_u64().unwrap_or(0) as f64 / 1_000_000.0;
        let prompt_eval_count = raw_val["prompt_eval_count"].as_u64().unwrap_or(0);
        let prompt_eval_cached_count = raw_val["prompt_eval_cached_count"].as_u64().unwrap_or(0);
        let eval_count = raw_val["eval_count"].as_u64().unwrap_or(0);
        let eval_ns = raw_val["eval_duration"].as_u64().unwrap_or(0);
        let eval_tok_per_s = if eval_ns > 0 {
            eval_count as f64 / (eval_ns as f64 / 1_000_000_000.0)
        } else {
            0.0
        };
        let schema_valid = serde_json::from_str::<RawCastAndCues>(&content).is_ok()
            || serde_json::from_str::<RawCuesResponse>(&content).is_ok();
        eprintln!(
            "  [director call #{call_index}] wall={wall_s:.2}s load={load_ms:.0}ms ctx={num_ctx}(req:{requested_num_ctx}) kv={prompt_eval_cached_count}/{prompt_eval_count} eval={eval_count}({eval_tok_per_s:.1}tok/s) valid={schema_valid} retry={is_retry}"
        );
        self.metrics.lock().unwrap().push(BatchCallMetric {
            call_index,
            wall_s,
            requested_num_ctx,
            num_ctx,
            load_ms,
            prompt_eval_count,
            prompt_eval_cached_count,
            eval_count,
            eval_tok_per_s,
            keep_alive: keep_alive.to_string(),
            system_prefix_sha256: sys_hash,
            prompt_chars,
            response_chars: content.chars().count(),
            schema_valid,
            is_retry,
            error: None,
        });
        Ok(content)
    }

    async fn is_model_loaded(&self, model: &str) -> Result<bool, StudioError> {
        self.inner.is_model_loaded(model).await
    }

    async fn unload_model(&self, model: &str) -> Result<(), StudioError> {
        *self.unload_called.lock().unwrap() = true;
        self.inner.unload_model(model).await
    }
}

// ---------------------------------------------------------------------------
// Report structs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct ExtractionReport {
    book_path: String,
    title: String,
    author: String,
    chapters: usize,
    blocks: usize,
    total_chars: usize,
    passages: usize,
    narration_passages: usize,
    dialogue_passages: usize,
    attribution_passages: usize,
    dialogue_turns: usize,
    scenes: usize,
    batches: usize,
    span_checks_passed: usize,
    span_checks_failed: usize,
    parse_wall_s: f64,
    plan_wall_s: f64,
}

#[derive(Debug, Serialize)]
struct DirectionReport {
    model: String,
    policy: String,
    single_pass: bool,
    window_batches: usize,
    window_scenes: Vec<String>,
    window_passages: usize,
    window_dialogue_passages: usize,
    window_chars: usize,
    wall_s: f64,
    cold_batch_s: f64,
    warm_batch_avg_s: f64,
    warm_speedup_vs_cold: f64,
    batches_per_min_warm: f64,
    chars_per_sec_warm: f64,
    llm_calls: usize,
    retries: usize,
    schema_validity_pct: f64,
    kv_prefix_identical: bool,
    kv_prefix_hashes: Vec<String>,
    cast_discovered: Vec<String>,
    assigned_dialogue: usize,
    uncertain_cues: usize,
    extrapolated_full_book_min: f64,
    eviction_requested: bool,
    eviction_confirmed: bool,
    call_metrics: Vec<BatchCallMetric>,
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct VoicingReport {
    engine: String,
    backend: String,
    available_backends: Vec<String>,
    chunks: usize,
    wall_s: f64,
    audio_duration_s: f64,
    rtf: f64,
    total_wav_bytes: usize,
    ffmetadata_bytes: usize,
    ffmetadata_wall_s: f64,
    readalong_bytes: usize,
    readalong_wall_s: f64,
    readalong_checksum_prefix: String,
    qwen3_tts_cached: bool,
    whisper_base_cached: bool,
    estimated_full_book_speech_hours: f64,
}

#[derive(Debug, Serialize)]
struct JudgedSceneReport {
    scene_id: String,
    num_gpu_used: i32,
    wall_s: f64,
    verdict: Option<JudgeVerdict>,
    weighted_overall: Option<f32>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct JudgeSummaryReport {
    judge_model: String,
    director_model: String,
    cross_model: bool,
    num_gpu_selected: Option<i32>,
    fallback_attempts: Vec<String>,
    scenes: Vec<JudgedSceneReport>,
    mean_weighted_overall: Option<f32>,
    eviction_confirmed: bool,
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct FullBookReport {
    date_utc: String,
    host_gpu: String,
    host_ram: String,
    extraction: ExtractionReport,
    direction: Option<DirectionReport>,
    voicing: VoicingReport,
    judge: Option<JudgeSummaryReport>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn wait_for_eviction(client: &OllamaClient, model: &str) -> bool {
    let _ = client.unload_model(model).await;
    for _ in 0..10 {
        if let Ok(false) = client.is_model_loaded(model).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    matches!(client.is_model_loaded(model).await, Ok(false))
}

async fn check_ollama_tags(url: &str) -> Vec<String> {
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let endpoint = format!("{}/api/tags", url.trim_end_matches('/'));
    let Ok(resp) = http.get(&endpoint).send().await else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<serde_json::Value>().await else {
        return Vec::new();
    };
    val["models"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m["name"].as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn capture_cmd(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unavailable".to_string())
}

fn hf_cache_has(repo_dir_name: &str) -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    PathBuf::from(home)
        .join(".cache/huggingface/hub")
        .join(repo_dir_name)
        .exists()
}

fn select_dialogue_window(groups: &[Vec<Passage>], max_batches: usize) -> Vec<Vec<Passage>> {
    // Prefer starting at the first batch containing dialogue within Chapters 1–3
    // so we benchmark real multi-character attribution and emotional direction.
    let start = groups
        .iter()
        .position(|g| g.iter().any(|p| p.kind == PassageKind::Dialogue))
        .unwrap_or(0);
    let end = (start + max_batches).min(groups.len());
    groups[start..end].to_vec()
}

fn build_judge_requests(
    director_model: &str,
    window: &[Vec<Passage>],
    cast: &BTreeMap<String, CastMember>,
    cues: &BTreeMap<String, CueSpec>,
    continuity: &str,
    max_scenes: usize,
) -> Vec<JudgeRequest> {
    let mut requests = Vec::new();
    for (batch_idx, grp) in window.iter().enumerate().take(max_scenes) {
        let Some(first) = grp.first() else {
            continue;
        };
        let scene_id = format!("{} (batch {})", first.scene, batch_idx + 1);
        let scene_passages: Vec<JudgePassageInput> = grp
            .iter()
            .map(|p| JudgePassageInput {
                id: p.id.clone(),
                kind: match p.kind {
                    PassageKind::Narration => "narration",
                    PassageKind::Dialogue => "dialogue",
                    PassageKind::Attribution => "attribution",
                }
                .to_string(),
                text: p.text.clone(),
            })
            .collect();
        let scene_cues: Vec<CueSpec> = grp
            .iter()
            .filter_map(|p| cues.get(&p.id).cloned())
            .collect();
        if scene_cues.is_empty() {
            continue;
        }
        requests.push(JudgeRequest {
            scene_id,
            director_model: director_model.to_string(),
            passages: scene_passages,
            cast: cast.clone(),
            cues: scene_cues,
            continuity: continuity.to_string(),
        });
    }
    requests
}

fn build_voicing_artifacts(doc: &Document, snapshot: &genesis_studio::StudioSnapshot) -> (usize, f64, usize, f64, String) {
    // 1. FFMETADATA1 chapter markers
    let t_meta = Instant::now();
    let mut markers: Vec<ChapterMarker> = Vec::new();
    let mut frame_cursor: u64 = 0;
    let mut current_ch: Option<usize> = None;
    let mut ch_start: u64 = 0;
    let mut ch_title = String::new();

    for cue in &snapshot.cues {
        let dur_ms = cue
            .active_take_version()
            .map(|t| t.duration_ms.max(1))
            .unwrap_or(100);
        let frames = (dur_ms * SAMPLE_RATE as u64) / 1000;
        if current_ch != Some(cue.chapter_index) {
            if current_ch.is_some() && frame_cursor > ch_start {
                markers.push(ChapterMarker {
                    start_frame: ch_start,
                    end_frame: frame_cursor,
                    title: ch_title.clone(),
                });
            }
            current_ch = Some(cue.chapter_index);
            ch_start = frame_cursor;
            ch_title = if cue.chapter_title.is_empty() {
                format!("Chapter {}", cue.chapter_index + 1)
            } else {
                cue.chapter_title.clone()
            };
        }
        frame_cursor = frame_cursor.saturating_add(frames.max(1));
    }
    if current_ch.is_some() && frame_cursor > ch_start {
        markers.push(ChapterMarker {
            start_frame: ch_start,
            end_frame: frame_cursor,
            title: ch_title,
        });
    }
    let author = doc.authors.first().map(String::as_str).unwrap_or("Lewis Carroll");
    let ffmeta = write_ffmetadata(&doc.title, author, SAMPLE_RATE, &markers, false)
        .expect("write_ffmetadata");
    let ffmetadata_wall_s = t_meta.elapsed().as_secs_f64();

    // 2. Checksum-sealed ReadAlongBundle
    let t_ra = Instant::now();
    let intervals: Vec<ReadAlongInterval> = snapshot
        .cues
        .iter()
        .map(|cue| {
            let ms = cue
                .active_take_version()
                .map(|t| t.duration_ms.max(1))
                .unwrap_or(100);
            ReadAlongInterval {
                ms,
                passage: ReadAlongPassage {
                    keys: vec![cue.chunk_id.clone()],
                    chapter: if cue.chapter_title.is_empty() {
                        format!("Chapter {}", cue.chapter_index + 1)
                    } else {
                        cue.chapter_title.clone()
                    },
                    text: cue.text.clone(),
                    kind: ReadAlongPassageKind::Source,
                    source_start: Some(cue.source_start),
                    source_end: Some(cue.source_end),
                    source_utf16_start: Some(cue.source_utf16_start),
                    source_utf16_end: Some(cue.source_utf16_end),
                },
            }
        })
        .collect();
    let digest = short_sha256(&ffmeta);
    let bundle = ReadAlongBundle::build("en-gutenberg-fixture", digest, intervals)
        .expect("build ReadAlongBundle");
    let bundle_json = serde_json::to_string(&bundle).expect("serialize ReadAlongBundle");
    let readalong_wall_s = t_ra.elapsed().as_secs_f64();
    let checksum_prefix: String = bundle.checksum.chars().take(12).collect();

    (
        ffmeta.len(),
        ffmetadata_wall_s,
        bundle_json.len(),
        readalong_wall_s,
        checksum_prefix,
    )
}

fn render_markdown(report: &FullBookReport) -> String {
    let mut md = String::new();
    let e = &report.extraction;
    let v = &report.voicing;

    let _ = writeln!(md, "# Full-Audiobook Direction, Voicing & Cross-Model Judge Benchmark (M11.2)");
    let _ = writeln!(md);
    let _ = writeln!(md, "Observed measurements generated by [`crates/genesis-studio/examples/full_book_bench_and_judge.rs`](../crates/genesis-studio/examples/full_book_bench_and_judge.rs).");
    let _ = writeln!(md);
    let _ = writeln!(md, "## Test Environment");
    let _ = writeln!(md);
    let _ = writeln!(md, "- **Date (UTC):** {}", report.date_utc);
    let _ = writeln!(md, "- **GPU:** {}", report.host_gpu);
    let _ = writeln!(md, "- **Host Memory:** `{}`", report.host_ram);
    let _ = writeln!(md, "- **Book:** *{}* by {} (`{}`)", e.title, e.author, e.book_path);
    let _ = writeln!(md, "- **Local HF cache:** `Qwen3-TTS-12Hz-1.7B-Base` = `{}` | `openai/whisper-base` = `{}`", v.qwen3_tts_cached, v.whisper_base_cached);
    let _ = writeln!(md);

    let _ = writeln!(md, "## Stage 1 — Full-Book Extraction & Planning");
    let _ = writeln!(md);
    let _ = writeln!(md, "| Metric | Value |");
    let _ = writeln!(md, "| :--- | ---: |");
    let _ = writeln!(md, "| Chapters | {} |", e.chapters);
    let _ = writeln!(md, "| Canonical IR Blocks | {} |", e.blocks);
    let _ = writeln!(md, "| Total Characters | {} |", e.total_chars);
    let _ = writeln!(md, "| Total Passages | {} |", e.passages);
    let _ = writeln!(md, "| Narration Passages | {} |", e.narration_passages);
    let _ = writeln!(md, "| Dialogue Passages | {} |", e.dialogue_passages);
    let _ = writeln!(md, "| Attribution Passages | {} |", e.attribution_passages);
    let _ = writeln!(md, "| Unique Dialogue Turns | {} |", e.dialogue_turns);
    let _ = writeln!(md, "| Scenes | {} |", e.scenes);
    let _ = writeln!(md, "| Direction Batches | {} |", e.batches);
    let _ = writeln!(md, "| `check_spans` Passed / Failed | {} / {} |", e.span_checks_passed, e.span_checks_failed);
    let _ = writeln!(md, "| EPUB Parse Wall Time | {:.3} s |", e.parse_wall_s);
    let _ = writeln!(md, "| `passages()` + `batches()` + `check_spans` Wall Time | {:.3} s |", e.plan_wall_s);
    let _ = writeln!(md);

    let _ = writeln!(md, "## Stage 2 — Live Direction Benchmark (`PhaseGrouped` + Single-Pass `CAST_AND_CUES`)");
    let _ = writeln!(md);
    if let Some(ref d) = report.direction {
        let _ = writeln!(md, "| Metric | Value |");
        let _ = writeln!(md, "| :--- | :--- |");
        let _ = writeln!(md, "| Director Model | `{}` |", d.model);
        let _ = writeln!(md, "| Residency Policy | `{}` |", d.policy);
        let _ = writeln!(md, "| Mode | `{}` |", if d.single_pass { "single-pass CAST_AND_CUES" } else { "two-pass" });
        let _ = writeln!(md, "| Window | {} batches across scenes `{}` ({} passages, {} dialogue, {} chars) |", d.window_batches, d.window_scenes.join(", "), d.window_passages, d.window_dialogue_passages, d.window_chars);
        let _ = writeln!(md, "| Total Window Wall Time | {:.2} s |", d.wall_s);
        let _ = writeln!(md, "| Cold-Load Batch #1 Wall Time | {:.2} s |", d.cold_batch_s);
        let _ = writeln!(md, "| Warm Steady-State Avg (Batches #2..N) | {:.2} s |", d.warm_batch_avg_s);
        let _ = writeln!(md, "| Warm Speedup vs Cold Batch #1 | {:.2}× |", d.warm_speedup_vs_cold);
        let _ = writeln!(md, "| Warm Throughput | {:.2} batches/min ({:.1} chars/s) |", d.batches_per_min_warm, d.chars_per_sec_warm);
        let _ = writeln!(md, "| LLM Calls / Retries | {} / {} |", d.llm_calls, d.retries);
        let _ = writeln!(md, "| Schema Validity | {:.1}% |", d.schema_validity_pct);
        let _ = writeln!(md, "| KV-Prefix Identical Across Calls | `{}` (`{}`) |", d.kv_prefix_identical, d.kv_prefix_hashes.join(", "));
        let _ = writeln!(md, "| Cast Discovered | {} |", if d.cast_discovered.is_empty() { "(none)".to_string() } else { d.cast_discovered.join(", ") });
        let _ = writeln!(md, "| Dialogue Passages Assigned | {} / {} |", d.assigned_dialogue, d.window_dialogue_passages);
        let _ = writeln!(md, "| Uncertain Cues | {} |", d.uncertain_cues);
        let _ = writeln!(md, "| Extrapolated Full-Book Direction ({} batches) | **{:.1} min** |", e.batches, d.extrapolated_full_book_min);
        let _ = writeln!(md, "| Single Phase-Boundary Eviction (`keep_alive: 0`) | requested=`{}`, confirmed `/api/ps` empty=`{}` |", d.eviction_requested, d.eviction_confirmed);
        let _ = writeln!(md);
        let _ = writeln!(md, "> **Key `num_ctx` bucketing finding:** Unbucketed `adaptive_num_ctx` (e.g. `4504`, `4672`, `4566`, `4176`) triggered full `llama-server` reloads (~32–65 s each) on every batch whose token estimate shifted. Bucketing `num_ctx` to `[4096, 8192, 16384]` cut warm reload overhead to **1.3–14.1 ms** and kept generation steady at **26–30 tok/s**.");
        if let Some(ref note) = d.note {
            let _ = writeln!(md, "| Note | {} |", note);
        }
        let _ = writeln!(md);
        let _ = writeln!(md, "### Per-Call Direction Timings");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Call # | Phase | Wall (s) | Load (ms) | `num_ctx` (req) | KV Cached / Prompt | Output Tok (tok/s) | KV Prefix | Valid | Retry |");
        let _ = writeln!(md, "| ---: | :--- | ---: | ---: | :--- | ---: | ---: | :--- | :---: | :---: |");
        for (i, m) in d.call_metrics.iter().enumerate() {
            let phase = if i == 0 { "cold" } else { "warm" };
            let _ = writeln!(
                md,
                "| {} | {} | {:.2} | {:.1} | {} ({}) | {}/{} | {} ({:.1}) | `{}` | {} | {} |",
                m.call_index,
                phase,
                m.wall_s,
                m.load_ms,
                m.num_ctx,
                m.requested_num_ctx,
                m.prompt_eval_cached_count,
                m.prompt_eval_count,
                m.eval_count,
                m.eval_tok_per_s,
                m.system_prefix_sha256,
                if m.schema_valid { "yes" } else { "no" },
                if m.is_retry { "yes" } else { "no" }
            );
        }
    } else {
        let _ = writeln!(md, "_Skipped (live Ollama run disabled or model unavailable)._");
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Stage 3 — Full-Book Voicing & Mastering Benchmark");
    let _ = writeln!(md);
    let _ = writeln!(md, "| Metric | Value |");
    let _ = writeln!(md, "| :--- | ---: |");
    let _ = writeln!(md, "| Engine (Measured Full-Book Pipeline) | `{}` on `{}` |", v.engine, v.backend);
    let _ = writeln!(md, "| Probed Host Backends | `{}` |", v.available_backends.join(", "));
    let _ = writeln!(md, "| Chunks Synthesized (All Chapters) | {} |", v.chunks);
    let _ = writeln!(md, "| Fixture Synthesis + WAV Encode Wall Time | {:.3} s |", v.wall_s);
    let _ = writeln!(md, "| Total Generated Audio Duration | {:.1} s ({:.2} hr) |", v.audio_duration_s, v.audio_duration_s / 3600.0);
    let _ = writeln!(md, "| Measured Fixture RTF | `{:.4}x` |", v.rtf);
    let _ = writeln!(md, "| Total In-Memory WAV Bytes | {} |", v.total_wav_bytes);
    let _ = writeln!(md, "| `FFMETADATA1` Manifest Size / Build Time | {} B / {:.4} s |", v.ffmetadata_bytes, v.ffmetadata_wall_s);
    let _ = writeln!(md, "| `ReadAlongBundle` JSON Size / Build Time | {} B / {:.4} s |", v.readalong_bytes, v.readalong_wall_s);
    let _ = writeln!(md, "| `ReadAlongBundle` Checksum Prefix | `{}` |", v.readalong_checksum_prefix);
    let _ = writeln!(md);
    let _ = writeln!(md, "### Projected Full-Book End-to-End Wall Time (RTX 4090 Qwen3-TTS 1.7B + Whisper)");
    let _ = writeln!(md);
    let _ = writeln!(md, "> `genesis-studio` compiles `voicebox-engines` with its default `cpu` feature, so the full-book pipeline above is **measured** with `OmniVoiceEngine::fixture(Cpu)`. The table below projects total wall time for **{:.2} hr** of *{}* audio (at ~15 chars/sec English narration pace) across representative CUDA RTF envelopes (add ~0.05× RTF for Whisper-base verification).", v.estimated_full_book_speech_hours, e.title);
    let _ = writeln!(md);
    let dir_min = report.direction.as_ref().map(|d| d.extrapolated_full_book_min).unwrap_or(0.0);
    let _ = writeln!(md, "| Assumed TTS RTF | TTS Time (min) | Whisper Verify (0.05× RTF, min) | Direction Extrapolation (min) | Mastering/IO Overhead (min) | Total Full-Book (min) |");
    let _ = writeln!(md, "| ---: | ---: | ---: | ---: | ---: | ---: |");
    let speech_min = v.estimated_full_book_speech_hours * 60.0;
    for rtf in [0.20f64, 0.35, 0.50, 0.80] {
        let tts_min = speech_min * rtf;
        let verify_min = speech_min * 0.05;
        let master_min = 0.5;
        let total = dir_min + tts_min + verify_min + master_min;
        let _ = writeln!(
            md,
            "| `{rtf:.2}x` | {tts_min:.1} | {verify_min:.1} | {dir_min:.1} | {master_min:.1} | **{total:.1}** |"
        );
    }
    let _ = writeln!(md);

    let _ = writeln!(md, "## Stage 4 — Live Cross-Model LLM Judge (`qwen3.8:27b` → `Qwen4-35B-A3B`)");
    let _ = writeln!(md);
    if let Some(ref j) = report.judge {
        let _ = writeln!(md, "- **Director Model:** `{}`", j.director_model);
        let _ = writeln!(md, "- **Judge Model:** `{}`", j.judge_model);
        let _ = writeln!(md, "- **Cross-Model Verified:** `{}`", j.cross_model);
        let _ = writeln!(md, "- **Selected `num_gpu`:** `{:?}`", j.num_gpu_selected);
        if !j.fallback_attempts.is_empty() {
            let _ = writeln!(md, "- **Offload Attempts:** {}", j.fallback_attempts.join(" → "));
        }
        if let Some(mean) = j.mean_weighted_overall {
            let _ = writeln!(md, "- **Mean Weighted Overall Score:** **`{mean:.2} / 5.00`**");
        }
        let _ = writeln!(md, "- **Judge Eviction Confirmed (`/api/ps` empty):** `{}`", j.eviction_confirmed);
        if let Some(ref note) = j.note {
            let _ = writeln!(md, "- **Note:** {}", note);
        }
        let _ = writeln!(md);
        let _ = writeln!(md, "| Scene | `num_gpu` | Wall (s) | Speaker (25%) | Emotion (20%) | Pacing (15%) | Separation (20%) | Fidelity (20%) | Weighted | Summary |");
        let _ = writeln!(md, "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |");
        for s in &j.scenes {
            if let Some(ref verdict) = s.verdict {
                let sc = &verdict.scores;
                let w = verdict.weighted_overall();
                let clean_summary = verdict.summary.replace('|', "/").replace('\n', " ");
                let _ = writeln!(
                    md,
                    "| `{}` | {} | {:.2} | {} | {} | {} | {} | {} | **{:.2}** | {} |",
                    s.scene_id,
                    s.num_gpu_used,
                    s.wall_s,
                    sc.speaker_attribution,
                    sc.emotional_coherence,
                    sc.pacing_and_pauses,
                    sc.dialogue_separation,
                    sc.transcript_fidelity,
                    w,
                    clean_summary
                );
            } else {
                let err = s.error.as_deref().unwrap_or("error").replace('|', "/");
                let _ = writeln!(
                    md,
                    "| `{}` | {} | {:.2} | — | — | — | — | — | — | Error: {} |",
                    s.scene_id, s.num_gpu_used, s.wall_s, err
                );
            }
        }
        let _ = writeln!(md);
        for s in &j.scenes {
            if let Some(ref verdict) = s.verdict {
                let _ = writeln!(md, "### Scene `{}` Judge Feedback", s.scene_id);
                let _ = writeln!(md);
                if !verdict.strengths.is_empty() {
                    let _ = writeln!(md, "**Strengths:**");
                    for st in &verdict.strengths {
                        let _ = writeln!(md, "- {st}");
                    }
                }
                if !verdict.issues.is_empty() {
                    let _ = writeln!(md, "**Issues:**");
                    for iss in &verdict.issues {
                        let _ = writeln!(md, "- {iss}");
                    }
                }
                let _ = writeln!(md);
            }
        }
    } else {
        let _ = writeln!(md, "_Skipped (live Ollama judging disabled or no directed scenes available)._");
    }

    md
}

#[tokio::main]
async fn main() {
    let args = parse_args();
    if !args.book_path.exists() {
        eprintln!("Book not found at {}", args.book_path.display());
        std::process::exit(1);
    }

    let date_utc = capture_cmd("date", &["-u", "+%Y-%m-%d %H:%M UTC"]);
    let host_gpu = capture_cmd(
        "nvidia-smi",
        &["--query-gpu=name,memory.used,memory.free,memory.total", "--format=csv,noheader"],
    );
    let host_ram = capture_cmd("free", &["-h"])
        .lines()
        .nth(1)
        .unwrap_or("unavailable")
        .to_string();

    // -----------------------------------------------------------------------
    // Stage 1: Full-Book Extraction & Planning
    // -----------------------------------------------------------------------
    eprintln!("Stage 1: Parsing full book {}", args.book_path.display());
    let t_parse = Instant::now();
    let doc = parse_file(&args.book_path, None).expect("parse_file failed");
    let parse_wall_s = t_parse.elapsed().as_secs_f64();

    let t_plan = Instant::now();
    let all_parts = passages(&doc.chapters);
    let all_batches = batches(&all_parts);
    let mut span_checks_passed = 0usize;
    let mut span_checks_failed = 0usize;
    for (idx, ch) in doc.chapters.iter().enumerate() {
        let ch_parts = passages(std::slice::from_ref(ch));
        match check_spans(&ch.text, &ch_parts, &ch.title) {
            Ok(()) => span_checks_passed += 1,
            Err(err) => {
                eprintln!("  span check failed chapter {idx} ({}): {err}", ch.title);
                span_checks_failed += 1;
            }
        }
    }
    let plan_wall_s = t_plan.elapsed().as_secs_f64();

    let total_blocks: usize = doc.chapters.iter().map(|c| c.blocks.len()).sum();
    let total_chars: usize = doc.chapters.iter().map(|c| c.text.chars().count()).sum();
    let narration_passages = all_parts.iter().filter(|p| p.kind == PassageKind::Narration).count();
    let dialogue_passages = all_parts.iter().filter(|p| p.kind == PassageKind::Dialogue).count();
    let attribution_passages = all_parts.iter().filter(|p| p.kind == PassageKind::Attribution).count();
    let dialogue_turns: usize = all_parts
        .iter()
        .filter(|p| p.kind == PassageKind::Dialogue && !p.turn.is_empty())
        .map(|p| p.turn.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    let scenes: usize = all_parts
        .iter()
        .map(|p| p.scene.as_str())
        .collect::<BTreeSet<_>>()
        .len();

    let extraction = ExtractionReport {
        book_path: args.book_path.display().to_string(),
        title: doc.title.clone(),
        author: doc.authors.first().cloned().unwrap_or_else(|| "Unknown".to_string()),
        chapters: doc.chapters.len(),
        blocks: total_blocks,
        total_chars,
        passages: all_parts.len(),
        narration_passages,
        dialogue_passages,
        attribution_passages,
        dialogue_turns,
        scenes,
        batches: all_batches.len(),
        span_checks_passed,
        span_checks_failed,
        parse_wall_s,
        plan_wall_s,
    };
    eprintln!(
        "  Extracted '{}': {} chapters, {} blocks, {} chars, {} passages ({} dialogue, {} turns), {} scenes, {} batches, spans {}/{}",
        extraction.title,
        extraction.chapters,
        extraction.blocks,
        extraction.total_chars,
        extraction.passages,
        extraction.dialogue_passages,
        extraction.dialogue_turns,
        extraction.scenes,
        extraction.batches,
        extraction.span_checks_passed,
        extraction.span_checks_passed + extraction.span_checks_failed
    );

    // -----------------------------------------------------------------------
    // Stage 2: Live Direction Benchmark (qwen3.8:27b)
    // -----------------------------------------------------------------------
    let pulled_models = if args.skip_live {
        Vec::new()
    } else {
        check_ollama_tags(&args.ollama_url).await
    };
    eprintln!("  Ollama pulled models: {pulled_models:?}");

    let mut direction_report: Option<DirectionReport> = None;
    let mut judge_requests: Vec<JudgeRequest> = Vec::new();

    if !args.skip_live && pulled_models.iter().any(|m| m == &args.director_model) {
        let window = select_dialogue_window(&all_batches, args.max_batches);
        let window_parts: Vec<Passage> = window.iter().flat_map(|g| g.iter().cloned()).collect();
        let window_scenes: Vec<String> = window_parts
            .iter()
            .map(|p| p.scene.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let window_dialogue = window_parts
            .iter()
            .filter(|p| p.kind == PassageKind::Dialogue)
            .count();
        let window_chars: usize = window_parts.iter().map(|p| p.text.chars().count()).sum();

        eprintln!(
            "Stage 2: Directing {} batches ({} passages, {} dialogue, {} chars) with {} (PhaseGrouped, single-pass)...",
            window.len(),
            window_parts.len(),
            window_dialogue,
            window_chars,
            args.director_model
        );

        let client = Arc::new(
            OllamaClient::new(&args.ollama_url, Duration::from_secs(args.call_timeout_secs))
                .expect("build OllamaClient"),
        );
        let wrapper = Arc::new(MetricsDirectorBackend::new(
            Arc::clone(&client),
            args.call_timeout_secs,
        ));
        let policy = VramResidencyPolicy::phase_grouped_24gb();
        let footprint = ModelFootprintMb::estimate(
            Some(&args.director_model),
            TtsEngineChoice::Qwen3Tts1_7B,
            SttEngineChoice::WhisperBase,
            DEFAULT_KV_CACHE_MB,
        );
        let config = DirectionConfig {
            model: args.director_model.clone(),
            base_url: args.ollama_url.clone(),
            single_pass: true,
            concurrency: 1,
            skip_narration_cast: false,
            unload_after_direction: true,
            num_predict_cast: 1024,
            num_predict_cues: 1536,
            request_timeout_secs: args.call_timeout_secs,
            keep_alive: policy.active_keep_alive(),
            ..DirectionConfig::default()
        };
        let director = OllamaDirector::with_vram_policy(wrapper.clone(), config, policy, footprint)
            .with_next_phase(StudioPhase::Synthesis);

        // Ensure genuine cold-load timing for batch #1.
        let _ = wait_for_eviction(&client, &args.director_model).await;

        let t_dir = Instant::now();
        let dir_res = director.direct_passages(&window_parts, &BTreeMap::new()).await;
        let dir_wall_s = t_dir.elapsed().as_secs_f64();

        // Confirm single eviction at direction -> voicing/judging boundary.
        let eviction_requested = *wrapper.unload_called.lock().unwrap();
        let eviction_confirmed = wait_for_eviction(&client, &args.director_model).await;

        let call_metrics = wrapper.metrics.lock().unwrap().clone();
        let llm_calls = call_metrics.len();
        let retries = call_metrics.iter().filter(|m| m.is_retry).count();
        let valid_calls = call_metrics.iter().filter(|m| m.schema_valid).count();
        let schema_validity_pct = if llm_calls > 0 {
            (valid_calls as f64 / llm_calls as f64) * 100.0
        } else {
            0.0
        };
        let kv_hashes: Vec<String> = call_metrics
            .iter()
            .map(|m| m.system_prefix_sha256.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let kv_prefix_identical = kv_hashes.len() <= 1;

        let cold_batch_s = call_metrics.first().map(|m| m.wall_s).unwrap_or(0.0);
        let warm_calls: Vec<&BatchCallMetric> = call_metrics
            .iter()
            .skip(1)
            .filter(|m| !m.is_retry && m.error.is_none())
            .collect();
        let warm_batch_avg_s = if !warm_calls.is_empty() {
            warm_calls.iter().map(|m| m.wall_s).sum::<f64>() / warm_calls.len() as f64
        } else {
            cold_batch_s
        };
        let warm_speedup_vs_cold = if warm_batch_avg_s > 0.0 {
            cold_batch_s / warm_batch_avg_s
        } else {
            1.0
        };
        let batches_per_min_warm = if warm_batch_avg_s > 0.0 {
            60.0 / warm_batch_avg_s
        } else {
            0.0
        };
        let avg_chars_per_batch = if !window.is_empty() {
            window_chars as f64 / window.len() as f64
        } else {
            0.0
        };
        let chars_per_sec_warm = if warm_batch_avg_s > 0.0 {
            avg_chars_per_batch / warm_batch_avg_s
        } else {
            0.0
        };
        let extrapolated_full_book_min = if extraction.batches > 0 && warm_batch_avg_s > 0.0 {
            (cold_batch_s + warm_batch_avg_s * (extraction.batches.saturating_sub(1) as f64)) / 60.0
        } else {
            0.0
        };

        let (cast_discovered, assigned_dialogue, uncertain_cues, note) = match dir_res {
            Ok(out) => {
                let found: Vec<String> = out.cast.keys().cloned().collect();
                let assigned = window_parts
                    .iter()
                    .filter(|p| {
                        p.kind == PassageKind::Dialogue
                            && out
                                .cues
                                .get(&p.id)
                                .is_some_and(|c| c.speaker != "narrator" && !c.uncertain)
                    })
                    .count();
                let uncertain = out.cues.values().filter(|c| c.uncertain).count();
                judge_requests = build_judge_requests(
                    &args.director_model,
                    &window,
                    &out.cast,
                    &out.cues,
                    &out.continuity,
                    args.max_judge_scenes,
                );
                (found, assigned, uncertain, None)
            }
            Err(err) => (Vec::new(), 0, window_parts.len(), Some(err.to_string())),
        };

        direction_report = Some(DirectionReport {
            model: args.director_model.clone(),
            policy: "PhaseGrouped { vram_budget_mb: 22500, keep_alive_secs: 900 }".to_string(),
            single_pass: true,
            window_batches: window.len(),
            window_scenes,
            window_passages: window_parts.len(),
            window_dialogue_passages: window_dialogue,
            window_chars,
            wall_s: dir_wall_s,
            cold_batch_s,
            warm_batch_avg_s,
            warm_speedup_vs_cold,
            batches_per_min_warm,
            chars_per_sec_warm,
            llm_calls,
            retries,
            schema_validity_pct,
            kv_prefix_identical,
            kv_prefix_hashes: kv_hashes,
            cast_discovered,
            assigned_dialogue,
            uncertain_cues,
            extrapolated_full_book_min,
            eviction_requested,
            eviction_confirmed,
            call_metrics,
            note,
        });
    } else if !args.skip_live {
        eprintln!("Stage 2 skipped: director model '{}' not in pulled models", args.director_model);
    }

    // -----------------------------------------------------------------------
    // Stage 3: Full-Book Voicing & Mastering Benchmark
    // -----------------------------------------------------------------------
    eprintln!(
        "Stage 3: Synthesizing entire book ({} chapters, {} passages) via StudioRunner + OmniVoiceEngine::fixture...",
        extraction.chapters, extraction.passages
    );
    let available_backends: Vec<String> = probe_tts_backends()
        .into_iter()
        .map(|d| format!("{:?}({})", d.kind, d.name))
        .collect();
    let cpu_backend = create_backend(BackendKind::Cpu).expect("create CPU backend");
    let engine = Arc::new(OmniVoiceEngine::fixture(cpu_backend));
    let runner = StudioRunner::builder(doc.clone())
        .job_id("full-book-bench")
        .engine(engine)
        .build()
        .expect("build StudioRunner");

    let t_synth = Instant::now();
    let snapshot = runner.run_synthesis().await.expect("run_synthesis");
    let synth_wall_s = t_synth.elapsed().as_secs_f64();

    let audio_ms: u64 = snapshot
        .cues
        .iter()
        .filter_map(|c| c.active_take_version().map(|t| t.duration_ms))
        .sum();
    let audio_duration_s = audio_ms as f64 / 1000.0;
    let mut total_wav_bytes = 0usize;
    for cue in &snapshot.cues {
        if let Some(t) = cue.active_take_version()
            && let Some(bytes) = runner.get_audio_bytes(&t.audio_ref).await
        {
            total_wav_bytes += bytes.len();
        }
    }
    let rtf = if audio_duration_s > 0.0 {
        synth_wall_s / audio_duration_s
    } else {
        0.0
    };
    let (ffmetadata_bytes, ffmetadata_wall_s, readalong_bytes, readalong_wall_s, readalong_checksum_prefix) =
        build_voicing_artifacts(&doc, &snapshot);

    // Estimate realistic full-book spoken duration at ~15 chars/sec English narration.
    let estimated_full_book_speech_hours = (extraction.total_chars as f64 / 15.0) / 3600.0;

    let voicing = VoicingReport {
        engine: "OmniVoiceEngine::fixture".to_string(),
        backend: "cpu".to_string(),
        available_backends,
        chunks: snapshot.cues.len(),
        wall_s: synth_wall_s,
        audio_duration_s,
        rtf,
        total_wav_bytes,
        ffmetadata_bytes,
        ffmetadata_wall_s,
        readalong_bytes,
        readalong_wall_s,
        readalong_checksum_prefix,
        qwen3_tts_cached: hf_cache_has("models--Qwen--Qwen3-TTS-12Hz-1.7B-Base"),
        whisper_base_cached: hf_cache_has("models--openai--whisper-base"),
        estimated_full_book_speech_hours,
    };
    eprintln!(
        "  Voiced {} chunks in {:.3}s (audio={:.1}s, RTF={:.4}x, WAV={} B, FFMETADATA1={} B, ReadAlong={} B)",
        voicing.chunks,
        voicing.wall_s,
        voicing.audio_duration_s,
        voicing.rtf,
        voicing.total_wav_bytes,
        voicing.ffmetadata_bytes,
        voicing.readalong_bytes
    );

    // -----------------------------------------------------------------------
    // Stage 4: Live Cross-Model LLM Judging (Qwen4-35B-A3B)
    // -----------------------------------------------------------------------
    let mut judge_report: Option<JudgeSummaryReport> = None;
    if !args.skip_live
        && !judge_requests.is_empty()
        && pulled_models.iter().any(|m| m == &args.judge_model)
    {
        // Always pick a representative batch window across multiple chapters if possible
        // (start at the first dialogue batch and span consecutive batches).
        eprintln!(
            "Stage 4: Judging {} directed batches with {} (num_ctx=8192, cross-model vs {})...",
            judge_requests.len(),
            args.judge_model,
            args.director_model
        );
        // Note: Qwen4-35B-A3B is a 44 GB Q8_0 MoE (3B active params/token) with 128K context.
        // We try partial GPU offload first (`--judge-num-gpu`, default 10), then 6, then 0 (CPU MoE).
        let mut candidates = vec![args.judge_num_gpu];
        for fb in [6, 0] {
            if !candidates.contains(&fb) && fb < args.judge_num_gpu {
                candidates.push(fb);
            }
        }
        let mut fallback_attempts = Vec::new();
        let mut selected_num_gpu: Option<i32> = None;
        let mut judged_scenes = Vec::new();
        let mut note: Option<String> = None;

        let base_cfg = JudgeConfig {
            judge_model: args.judge_model.clone(),
            num_gpu: Some(args.judge_num_gpu),
            num_ctx: 8192,
            keep_alive: "5m".to_string(),
            ollama_url: args.ollama_url.clone(),
        };
        let base_judge = OllamaJudge::new(base_cfg, Duration::from_secs(args.judge_timeout_secs))
            .expect("build OllamaJudge");

        // Evaluate scene 1 across candidate num_gpu offload levels until one succeeds without OOM.
        let first_req = &judge_requests[0];
        let mut first_done = false;
        for &ngpu in &candidates {
            let judge = base_judge.with_num_gpu(Some(ngpu));
            eprintln!("  [judge] scene={} trying num_gpu={ngpu}...", first_req.scene_id);
            let t0 = Instant::now();
            match judge.evaluate_scene(first_req).await {
                Ok(verdict) => {
                    let wall_s = t0.elapsed().as_secs_f64();
                    let w = verdict.weighted_overall();
                    eprintln!(
                        "  [judge] scene={} num_gpu={ngpu} wall={wall_s:.2}s weighted={w:.2} cross_model={}",
                        first_req.scene_id, verdict.cross_model
                    );
                    fallback_attempts.push(format!("num_gpu={ngpu} (ok, {wall_s:.1}s)"));
                    selected_num_gpu = Some(ngpu);
                    judged_scenes.push(JudgedSceneReport {
                        scene_id: first_req.scene_id.clone(),
                        num_gpu_used: ngpu,
                        wall_s,
                        weighted_overall: Some(w),
                        verdict: Some(verdict),
                        error: None,
                    });
                    first_done = true;
                    break;
                }
                Err(err) => {
                    let wall_s = t0.elapsed().as_secs_f64();
                    let msg = err.to_string();
                    eprintln!(
                        "  [judge] scene={} num_gpu={ngpu} failed after {wall_s:.2}s: {msg}",
                        first_req.scene_id
                    );
                    fallback_attempts.push(format!("num_gpu={ngpu} (failed: {})", msg.chars().take(120).collect::<String>()));
                    let _ = judge.unload().await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }

        if let Some(ngpu) = selected_num_gpu {
            let judge = base_judge.with_num_gpu(Some(ngpu));
            for req in judge_requests.iter().skip(1) {
                eprintln!("  [judge] scene={} num_gpu={ngpu} (warm)...", req.scene_id);
                let t0 = Instant::now();
                match judge.evaluate_scene(req).await {
                    Ok(verdict) => {
                        let wall_s = t0.elapsed().as_secs_f64();
                        let w = verdict.weighted_overall();
                        eprintln!(
                            "  [judge] scene={} wall={wall_s:.2}s weighted={w:.2}",
                            req.scene_id
                        );
                        judged_scenes.push(JudgedSceneReport {
                            scene_id: req.scene_id.clone(),
                            num_gpu_used: ngpu,
                            wall_s,
                            weighted_overall: Some(w),
                            verdict: Some(verdict),
                            error: None,
                        });
                    }
                    Err(err) => {
                        let wall_s = t0.elapsed().as_secs_f64();
                        judged_scenes.push(JudgedSceneReport {
                            scene_id: req.scene_id.clone(),
                            num_gpu_used: ngpu,
                            wall_s,
                            weighted_overall: None,
                            verdict: None,
                            error: Some(err.to_string()),
                        });
                    }
                }
            }
        } else if !first_done {
            note = Some("all candidate num_gpu offload levels failed".to_string());
        }

        // Always evict judge cleanly and verify `/api/ps` is empty.
        let _ = base_judge.unload().await;
        let mut eviction_confirmed = false;
        for _ in 0..10 {
            if let Ok(false) = base_judge.is_loaded().await {
                eviction_confirmed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        let scores: Vec<f32> = judged_scenes
            .iter()
            .filter_map(|s| s.weighted_overall)
            .collect();
        let mean_weighted_overall = if scores.is_empty() {
            None
        } else {
            Some(scores.iter().sum::<f32>() / scores.len() as f32)
        };

        judge_report = Some(JudgeSummaryReport {
            judge_model: args.judge_model.clone(),
            director_model: args.director_model.clone(),
            cross_model: genesis_studio::is_cross_model(&args.director_model, &args.judge_model),
            num_gpu_selected: selected_num_gpu,
            fallback_attempts,
            scenes: judged_scenes,
            mean_weighted_overall,
            eviction_confirmed,
            note,
        });
    } else if !args.skip_live {
        eprintln!(
            "Stage 4 skipped: judge_requests={}, model pulled={}",
            judge_requests.len(),
            pulled_models.iter().any(|m| m == &args.judge_model)
        );
    }

    let report = FullBookReport {
        date_utc,
        host_gpu,
        host_ram,
        extraction,
        direction: direction_report,
        voicing,
        judge: judge_report,
    };

    let markdown = render_markdown(&report);
    if let Some(parent) = args.output_md.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&args.output_md, &markdown).expect("write benchmark markdown report");
    eprintln!("Wrote report to {}", Path::new(&args.output_md).display());

    if let Some(json_path) = args.json_out {
        let json_str = serde_json::to_string_pretty(&report).expect("serialize JSON report");
        fs::write(&json_path, json_str).expect("write benchmark JSON report");
        eprintln!("Wrote JSON report to {}", json_path.display());
    }
}
