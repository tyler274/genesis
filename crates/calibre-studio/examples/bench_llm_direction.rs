#![deny(warnings)]
//! Automated live LLM direction & narration benchmark and offline parity probe.
//!
//! Modes:
//! - `--parity-probe <json>`: Offline differential parity probe executing real
//!   `calibre-formats` and `calibre-studio` APIs on structured inputs from
//!   `tests/differential/diff_director_and_gui.py`.
//! - `--live` (default when Ollama is reachable; cleanly skips if offline or missing models):
//!   Benchmarks local Ollama (`127.0.0.1:11434`) on a deterministic 3-scene public-domain
//!   dialogue excerpt (~3,500 chars) comparing:
//!     1. `qwen3.8:27b` two-pass (`CAST` + `CUES`) + adaptive `num_ctx`
//!     2. `qwen3.8:27b` single-pass (`CAST_AND_CUES`) + adaptive `num_ctx`
//!     3. `MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K:latest` single-pass + adaptive `num_ctx`
//!
//!   Always evicts each model (`keep_alive: 0`) between runs and confirms via `/api/ps`.
//!   Also runs an end-to-end `StudioRunner` synthesis benchmark with fixture OmniVoice TTS
//!   and probes available `voicebox-engines` backends (CPU/CUDA/cuTile/cudarc/wgpu).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use calibre_formats::{
    Block, BlockKind, Chapter, Document, Passage, PassageKind, batches, passages, quotation_spans,
};
use calibre_studio::{
    Baseline, CastMember, ChatMessage, DEFAULT_BASE_URL, DirectionConfig, DirectorBackend,
    OllamaClient, OllamaDirector, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG, RawCastAndCues,
    RawCastResponse, RawCharacter, RawCue, RawCuesResponse, StudioError, StudioRunner,
    adaptive_num_ctx, apply_pronunciations, check_cast_and_cues, check_cues, merge_cast,
    probe_tts_backends,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use voicebox_core::{BackendKind, async_trait};
use voicebox_engines::{OmniVoiceEngine, create_backend};

const BENCH_MODELS: &[(&str, &str, bool)] = &[
    (QWEN3_8_27B_OLLAMA_TAG, "two-pass", false),
    (QWEN3_8_27B_OLLAMA_TAG, "single-pass", true),
    (QWEN4_OLLAMA_TAG, "single-pass", true),
];

/// Expected speaking characters in our deterministic 3-scene public-domain excerpt.
const EXPECTED_CAST_TOKENS: &[&str] = &[
    "bennet",
    "darcy",
    "elizabeth",
    "frederic",
    "mabel",
    "major-general",
];

// ---------------------------------------------------------------------------
// Offline parity probe (`--parity-probe <json_path>`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ParityInput {
    quote_lines: Vec<String>,
    chapters: Vec<ParityChapterInput>,
    pronunciation_cases: Vec<PronunciationCase>,
    cast_merge_cases: Vec<CastMergeCase>,
    cue_validation_cases: Vec<CueValidationCase>,
    num_ctx_cases: Vec<NumCtxCase>,
}

#[derive(Debug, Deserialize)]
struct ParityChapterInput {
    title: String,
    text: String,
    #[serde(default)]
    technical: bool,
}

#[derive(Debug, Deserialize)]
struct PronunciationCase {
    name: String,
    text: String,
    rules: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct CastMergeCase {
    name: String,
    initial_cast: BTreeMap<String, RawCastEntry>,
    characters: Vec<RawCharacter>,
}

#[derive(Debug, Deserialize)]
struct RawCastEntry {
    baseline: Baseline,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct CueValidationCase {
    name: String,
    cast: BTreeMap<String, RawCastEntry>,
    passages: Vec<ParityPassageInput>,
    cues: Vec<RawCue>,
}

#[derive(Debug, Deserialize)]
struct ParityPassageInput {
    id: String,
    scene: String,
    kind: PassageKind,
    text: String,
    #[serde(default)]
    paragraph_end: bool,
    #[serde(default)]
    turn: String,
}

#[derive(Debug, Deserialize)]
struct NumCtxCase {
    messages: Vec<ChatMessage>,
    predict: u32,
}

fn to_cast_map(raw: &BTreeMap<String, RawCastEntry>) -> BTreeMap<String, CastMember> {
    raw.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                CastMember {
                    id: k.clone(),
                    baseline: v.baseline,
                    aliases: v.aliases.clone(),
                    voice_id: None,
                    style: None,
                },
            )
        })
        .collect()
}

fn cast_map_to_json(cast: &BTreeMap<String, CastMember>) -> Value {
    let mut obj = serde_json::Map::new();
    for (k, v) in cast {
        obj.insert(
            k.clone(),
            json!({
                "baseline": v.baseline.as_str(),
                "aliases": v.aliases,
            }),
        );
    }
    Value::Object(obj)
}

fn run_parity_probe(path: &PathBuf) -> Result<(), String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read parity input failed: {e}"))?;
    let input: ParityInput =
        serde_json::from_str(&raw).map_err(|e| format!("parse parity input failed: {e}"))?;

    // 1. quotation_spans
    let quote_results: Vec<Value> = input
        .quote_lines
        .iter()
        .map(|line| {
            let spans = quotation_spans(line);
            let substrings: Vec<&str> = spans.iter().map(|&(a, b)| &line[a..b]).collect();
            let char_spans: Vec<[usize; 2]> = spans
                .iter()
                .map(|&(a, b)| [line[..a].chars().count(), line[..b].chars().count()])
                .collect();
            json!({
                "line": line,
                "char_spans": char_spans,
                "substrings": substrings,
            })
        })
        .collect();

    // 2. passages + batches
    let chapters: Vec<Chapter> = input
        .chapters
        .iter()
        .map(|ch| {
            let blocks = if ch.technical {
                vec![Block::new("eq", BlockKind::Equation, "eq", "E=mc^2")]
            } else {
                vec![]
            };
            Chapter {
                title: ch.title.clone(),
                text: ch.text.clone(),
                blocks,
            }
        })
        .collect();
    let parts = passages(&chapters);
    let passage_results: Vec<Value> = parts
        .iter()
        .map(|p| {
            let start_char = {
                // Find chapter index from passage id `"{chapter}.{line}.{col}"`.
                let ch_idx = p
                    .id
                    .split('.')
                    .next()
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1))
                    .unwrap_or(0);
                chapters
                    .get(ch_idx)
                    .map(|c| c.text[..p.source_start].chars().count())
                    .unwrap_or(p.source_start)
            };
            json!({
                "id": p.id,
                "scene": p.scene,
                "kind": match p.kind {
                    PassageKind::Narration => "narration",
                    PassageKind::Dialogue => "dialogue",
                    PassageKind::Attribution => "attribution",
                },
                "text": p.text,
                "start_char": start_char,
                "paragraph_end": p.paragraph_end,
                "turn": p.turn,
            })
        })
        .collect();

    let grouped = batches(&parts);
    let batch_ids: Vec<Vec<String>> = grouped
        .iter()
        .map(|g| g.iter().map(|p| p.id.clone()).collect())
        .collect();

    // 3. spoken_text / apply_pronunciations
    let pronunciation_results: Vec<Value> = input
        .pronunciation_cases
        .iter()
        .map(|case| match apply_pronunciations(&case.text, &case.rules) {
            Ok(spoken) => json!({ "name": case.name, "ok": true, "spoken": spoken }),
            Err(err) => json!({ "name": case.name, "ok": false, "error": err.to_string() }),
        })
        .collect();

    // 4. merge_cast
    let cast_results: Vec<Value> = input
        .cast_merge_cases
        .iter()
        .map(|case| {
            let initial = to_cast_map(&case.initial_cast);
            match merge_cast(&initial, &case.characters) {
                Ok(merged) => json!({
                    "name": case.name,
                    "ok": true,
                    "cast": cast_map_to_json(&merged),
                }),
                Err(err) => json!({
                    "name": case.name,
                    "ok": false,
                    "error": err.to_string(),
                }),
            }
        })
        .collect();

    // 5. check_cues (+ check_cast_and_cues spot-check on valid case)
    let cue_results: Vec<Value> = input
        .cue_validation_cases
        .iter()
        .map(|case| {
            let cast = to_cast_map(&case.cast);
            let group: Vec<Passage> = case
                .passages
                .iter()
                .map(|p| Passage {
                    id: p.id.clone(),
                    scene: p.scene.clone(),
                    kind: p.kind,
                    text: p.text.clone(),
                    source_start: 0,
                    source_end: p.text.len(),
                    source_utf16_start: 0,
                    source_utf16_end: p.text.encode_utf16().count(),
                    paragraph_end: p.paragraph_end,
                    turn: p.turn.clone(),
                })
                .collect();
            match check_cues(&cast, &group, &case.cues) {
                Ok(checked) => {
                    let cues_json: Vec<Value> = checked
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "speaker": c.speaker,
                                "mood": c.mood.as_str(),
                                "intensity": c.intensity,
                                "pace": c.pace.as_str(),
                                "pause": c.pause_ms,
                                "uncertain": c.uncertain,
                            })
                        })
                        .collect();
                    // Also confirm `check_cast_and_cues` agrees on no-op character merge.
                    let raw_both = RawCastAndCues {
                        characters: vec![],
                        cues: case.cues.clone(),
                        continuity: String::new(),
                    };
                    let cast_and_cues_ok = check_cast_and_cues(&cast, &group, &raw_both).is_ok();
                    json!({
                        "name": case.name,
                        "ok": true,
                        "cues": cues_json,
                        "cast_and_cues_ok": cast_and_cues_ok,
                    })
                }
                Err(err) => json!({
                    "name": case.name,
                    "ok": false,
                    "error": err.to_string(),
                }),
            }
        })
        .collect();

    // 6. adaptive_num_ctx
    let num_ctx_results: Vec<u32> = input
        .num_ctx_cases
        .iter()
        .map(|c| adaptive_num_ctx(&c.messages, c.predict))
        .collect();

    let out = json!({
        "quote_results": quote_results,
        "passages": passage_results,
        "batches": batch_ids,
        "pronunciation_results": pronunciation_results,
        "cast_merge_results": cast_results,
        "cue_validation_results": cue_results,
        "num_ctx_results": num_ctx_results,
    });
    println!(
        "{}",
        serde_json::to_string(&out).map_err(|e| format!("serialize parity output failed: {e}"))?
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Live Ollama benchmark
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Serialize)]
struct CallMetric {
    num_ctx: u32,
    num_predict: u32,
    wall_ms: f64,
    is_retry: bool,
    json_ok: bool,
    schema_valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct MetricsDirectorBackend {
    inner: Arc<OllamaClient>,
    metrics: Arc<Mutex<Vec<CallMetric>>>,
    unload_called: Arc<Mutex<bool>>,
}

impl MetricsDirectorBackend {
    fn new(inner: Arc<OllamaClient>) -> Self {
        Self {
            inner,
            metrics: Arc::new(Mutex::new(Vec::new())),
            unload_called: Arc::new(Mutex::new(false)),
        }
    }
}

fn validate_raw_json(content: &str, schema: &Value) -> bool {
    let props = schema.get("properties").and_then(Value::as_object);
    let has_chars = props.is_some_and(|p| p.contains_key("characters"));
    let has_cues = props.is_some_and(|p| p.contains_key("cues"));
    match (has_chars, has_cues) {
        (true, true) => serde_json::from_str::<RawCastAndCues>(content).is_ok(),
        (true, false) => serde_json::from_str::<RawCastResponse>(content).is_ok(),
        (false, true) => serde_json::from_str::<RawCuesResponse>(content).is_ok(),
        _ => serde_json::from_str::<Value>(content).is_ok(),
    }
}

#[async_trait]
impl DirectorBackend for MetricsDirectorBackend {
    async fn chat_json(
        &self,
        model: &str,
        messages: &[ChatMessage],
        schema: &Value,
        num_predict: u32,
        num_ctx: u32,
        keep_alive: &str,
    ) -> Result<String, StudioError> {
        let is_retry = messages
            .first()
            .is_some_and(|m| m.content.contains("Correct the invalid response"));
        let t0 = Instant::now();
        match self
            .inner
            .chat_json(model, messages, schema, num_predict, num_ctx, keep_alive)
            .await
        {
            Ok(content) => {
                let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let json_ok = serde_json::from_str::<Value>(&content).is_ok();
                let schema_valid = json_ok && validate_raw_json(&content, schema);
                self.metrics.lock().unwrap().push(CallMetric {
                    num_ctx,
                    num_predict,
                    wall_ms,
                    is_retry,
                    json_ok,
                    schema_valid,
                    error: None,
                });
                Ok(content)
            }
            Err(err) => {
                let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
                self.metrics.lock().unwrap().push(CallMetric {
                    num_ctx,
                    num_predict,
                    wall_ms,
                    is_retry,
                    json_ok: false,
                    schema_valid: false,
                    error: Some(err.to_string()),
                });
                Err(err)
            }
        }
    }

    async fn is_model_loaded(&self, model: &str) -> Result<bool, StudioError> {
        self.inner.is_model_loaded(model).await
    }

    async fn unload_model(&self, model: &str) -> Result<(), StudioError> {
        *self.unload_called.lock().unwrap() = true;
        self.inner.unload_model(model).await
    }
}

#[derive(Debug, Clone, Serialize)]
struct DirectionRunReport {
    model: String,
    mode: String,
    status: String,
    scenes: usize,
    batches: usize,
    wall_time_s: f64,
    batches_per_min: f64,
    llm_calls: usize,
    retries: usize,
    schema_validity_pct: f64,
    cast_found: Vec<String>,
    cast_recall_pct: f64,
    adaptive_num_ctx_min: u32,
    adaptive_num_ctx_max: u32,
    adaptive_num_ctx_values: Vec<u32>,
    dialogue_cues: usize,
    assigned_dialogue_cues: usize,
    uncertain_cues: usize,
    eviction_requested: bool,
    eviction_confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct TtsBenchReport {
    engine: String,
    backend_used: String,
    available_backends: Vec<String>,
    chunks: usize,
    wall_time_s: f64,
    audio_duration_s: f64,
    rtf: f64,
    total_wav_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
struct FullBenchReport {
    base_url: String,
    excerpt_chars: usize,
    excerpt_scenes: usize,
    excerpt_passages: usize,
    excerpt_batches: usize,
    pulled_models: Vec<String>,
    direction_runs: Vec<DirectionRunReport>,
    tts_synthesis: Option<TtsBenchReport>,
}

/// Deterministic public-domain 3-scene excerpt (~3,500 chars total):
/// Scene 1 & 2 from Jane Austen's *Pride and Prejudice* (1813);
/// Scene 3 from W. S. Gilbert's *The Pirates of Penzance* (1879).
fn build_public_domain_document(max_scenes: usize) -> Document {
    let scene1 = "It is a truth universally acknowledged, that a single man in possession of a good fortune, must be in want of a wife.\n\
“My dear Mr. Bennet,” said his lady to him one day, “have you heard that Netherfield Park is let at last?”\n\
Mr. Bennet replied that he had not.\n\
“But it is,” returned she; “for Mrs. Long has just been here, and she told me all about it.”\n\
Mr. Bennet made no answer.\n\
“Do you not want to know who has taken it?” cried his wife impatiently.\n\
“You want to tell me, and I have no objection to hearing it.”\n\
This was invitation enough.\n\
“Why, my dear, you must know, Mrs. Long says that Netherfield is taken by a young man of large fortune from the north of England; that he came down on Monday in a chaise and four to see the place, and was so much delighted with it that he agreed with Mr. Morris immediately.”\n\
“What is his name?” asked Mr. Bennet.\n\
“Bingley. Is he married or single? Oh! single, my dear, to be sure! A single man of large fortune; four or five thousand a year. What a fine thing for our girls!”";

    let scene2 = "Elizabeth Bennet stood near the tall window at Longbourn as Mr. Darcy entered the quiet drawing room, his manner reserved yet unmistakably attentive.\n\
“In vain have I struggled,” Mr. Darcy began softly. “It will not do. My feelings will not be repressed. You must allow me to tell you how ardently I admire and love you.”\n\
Elizabeth's astonishment was beyond expression. She stared, coloured, doubted, and was silent.\n\
“I am sorry to have caused pain to anyone,” Elizabeth replied calmly. “It has been most unconsciously done, however, and I hope will be of short duration.”\n\
“Could you expect me to rejoice in the inferiority of your connections?” Darcy demanded.\n\
“You are mistaken, Mr. Darcy, if you suppose that the mode of your declaration affected me in any other way than as it spared me the concern which I might have felt in refusing you, had you behaved in a more gentlemanlike manner.”\n\
Mr. Darcy started, and seemed to hear her words with no less resentment than surprise.";

    let scene3 = "On the rocky Cornish coast below the ruined chapel of Penzance, Mabel hurried across the shingle while Frederic paused beside the lantern.\n\
“Oh, sisters, deaf to pity's name, for shame! It is not right to turn away a solitary youth,” Mabel cried earnestly.\n\
“Alas, Mabel, I must be faithful to my indentures,” Frederic sighed, glancing toward the tide. “I am a slave to duty, though I was apprenticed by mistake.”\n\
“Then I will wait for you until your twenty-first birthday arrives,” Mabel promised quietly.\n\
Major-General Stanley stepped forward from the shadow of the archway, adjusting his spectacles with brisk authority.\n\
“Hold, young man! I am the very model of a modern Major-General,” Major-General Stanley declared. “I have information vegetable, animal, and mineral, and I insist upon hearing the full particulars of this extraordinary arrangement.”\n\
“Sir,” answered Frederic firmly, “I have told you nothing but the plain truth, and I will keep my word even if the calendar itself conspires against us.”";

    let mut all_scenes = vec![scene1, scene2, scene3];
    all_scenes.truncate(max_scenes.clamp(1, 3));
    let combined = all_scenes.join("\n\n\n");

    let ch = Chapter::from_blocks(
        "Public Domain Benchmark Excerpt",
        vec![Block::new("b1", BlockKind::Paragraph, "ch1#0", combined)],
    );
    Document::new("LLM Direction Benchmark (Pride & Prejudice + Pirates of Penzance)", "txt", vec![ch])
}

async fn fetch_pulled_models(base_url: &str) -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("http client build failed: {e}"))?;
    let resp = client
        .get(format!("{base_url}/api/tags"))
        .send()
        .await
        .map_err(|e| format!("Ollama /api/tags unreachable: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama /api/tags HTTP {}", resp.status()));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Ollama /api/tags invalid JSON: {e}"))?;
    let models = val
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok(models)
}

async fn wait_for_eviction(client: &OllamaClient, model: &str) -> bool {
    let _ = client.unload_model(model).await;
    for _ in 0..10 {
        if !client.is_model_loaded(model).await.unwrap_or(false) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    !client.is_model_loaded(model).await.unwrap_or(true)
}

fn compute_cast_recall(found: &BTreeMap<String, CastMember>, max_scenes: usize) -> f64 {
    let expected: Vec<&str> = match max_scenes {
        1 => vec!["bennet"],
        2 => vec!["bennet", "darcy", "elizabeth"],
        _ => EXPECTED_CAST_TOKENS.to_vec(),
    };
    let mut haystack = BTreeSet::new();
    for (id, member) in found {
        haystack.insert(id.to_lowercase());
        for a in &member.aliases {
            haystack.insert(a.to_lowercase());
        }
    }
    let hits = expected
        .iter()
        .filter(|tok| haystack.iter().any(|h| h.contains(*tok)))
        .count();
    (hits as f64 / expected.len() as f64) * 100.0
}

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn render_markdown_summary(report: &FullBenchReport) -> String {
    let mut md = String::new();
    md.push_str(&format!(
        "Excerpt: {} chars, {} scenes, {} passages, {} batches\n\n",
        report.excerpt_chars, report.excerpt_scenes, report.excerpt_passages, report.excerpt_batches
    ));
    md.push_str(
        "| Model | Mode | Status | Wall (s) | Batches/min | Calls | Retries | Schema Valid (%) | Cast Recall (%) | Adaptive `num_ctx` | Assigned Dialogue | Evicted |\n",
    );
    md.push_str(
        "| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- | ---: | :---: |\n",
    );
    for r in &report.direction_runs {
        let ctx = if r.adaptive_num_ctx_values.is_empty() {
            "—".to_string()
        } else if r.adaptive_num_ctx_min == r.adaptive_num_ctx_max {
            format!("{}", r.adaptive_num_ctx_min)
        } else {
            format!("{}–{}", r.adaptive_num_ctx_min, r.adaptive_num_ctx_max)
        };
        let evicted = if r.eviction_confirmed {
            "yes"
        } else if r.status == "skipped" {
            "—"
        } else {
            "no"
        };
        md.push_str(&format!(
            "| `{}` | {} | {} | {:.2} | {:.2} | {} | {} | {:.1}% | {:.1}% | {} | {}/{} | {} |\n",
            r.model,
            r.mode,
            r.status,
            r.wall_time_s,
            r.batches_per_min,
            r.llm_calls,
            r.retries,
            r.schema_validity_pct,
            r.cast_recall_pct,
            ctx,
            r.assigned_dialogue_cues,
            r.dialogue_cues,
            evicted
        ));
    }
    if let Some(ref tts) = report.tts_synthesis {
        md.push_str(&format!(
            "\nTTS (`StudioRunner` + `{}` on `{}`): {} chunks, wall `{:.3}s`, audio `{:.3}s`, RTF `{:.4}x`, WAV bytes `{}` (available host backends: `{}`)\n",
            tts.engine,
            tts.backend_used,
            tts.chunks,
            tts.wall_time_s,
            tts.audio_duration_s,
            tts.rtf,
            tts.total_wav_bytes,
            tts.available_backends.join(", ")
        ));
    }
    md
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();

    if let Some(probe_path) = parse_arg(&args, "--parity-probe") {
        if let Err(err) = run_parity_probe(&PathBuf::from(probe_path)) {
            eprintln!("parity-probe error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let base_url = parse_arg(&args, "--base-url")
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
        .trim_end_matches('/')
        .to_string();
    let max_scenes: usize = parse_arg(&args, "--max-scenes")
        .and_then(|s| s.parse().ok())
        .unwrap_or(3)
        .clamp(1, 3);
    let timeout_secs: u64 = parse_arg(&args, "--timeout-secs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(180);
    let json_out = parse_arg(&args, "--json-out").map(PathBuf::from);
    let skip_35b = args.iter().any(|a| a == "--skip-35b");
    let skip_llm = args.iter().any(|a| a == "--skip-llm");

    let doc = build_public_domain_document(max_scenes);
    let parts = passages(&doc.chapters);
    let grouped = batches(&parts);
    let excerpt_chars: usize = parts.iter().map(|p| p.text.chars().count()).sum();
    let excerpt_scenes: usize = parts
        .iter()
        .map(|p| p.scene.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    let num_batches = grouped.len();

    let pulled_models = if skip_llm {
        Vec::new()
    } else {
        match fetch_pulled_models(&base_url).await {
            Ok(models) => models,
            Err(err) => {
                eprintln!("note: skipping live Ollama benchmark ({err})");
                Vec::new()
            }
        }
    };

    let mut direction_runs = Vec::new();
    let client = Arc::new(
        OllamaClient::new(&base_url, Duration::from_secs(timeout_secs))
            .expect("build OllamaClient"),
    );

    if !skip_llm && !pulled_models.is_empty() {
        for &(model, mode, single_pass) in BENCH_MODELS {
            if skip_35b && model == QWEN4_OLLAMA_TAG {
                direction_runs.push(DirectionRunReport {
                    model: model.to_string(),
                    mode: mode.to_string(),
                    status: "skipped".to_string(),
                    scenes: excerpt_scenes,
                    batches: num_batches,
                    wall_time_s: 0.0,
                    batches_per_min: 0.0,
                    llm_calls: 0,
                    retries: 0,
                    schema_validity_pct: 0.0,
                    cast_found: Vec::new(),
                    cast_recall_pct: 0.0,
                    adaptive_num_ctx_min: 0,
                    adaptive_num_ctx_max: 0,
                    adaptive_num_ctx_values: Vec::new(),
                    dialogue_cues: 0,
                    assigned_dialogue_cues: 0,
                    uncertain_cues: 0,
                    eviction_requested: false,
                    eviction_confirmed: false,
                    note: Some("skipped via --skip-35b".to_string()),
                });
                continue;
            }
            if !pulled_models.iter().any(|m| m == model) {
                eprintln!("skipping {model} ({mode}): not present in /api/tags");
                direction_runs.push(DirectionRunReport {
                    model: model.to_string(),
                    mode: mode.to_string(),
                    status: "skipped".to_string(),
                    scenes: excerpt_scenes,
                    batches: num_batches,
                    wall_time_s: 0.0,
                    batches_per_min: 0.0,
                    llm_calls: 0,
                    retries: 0,
                    schema_validity_pct: 0.0,
                    cast_found: Vec::new(),
                    cast_recall_pct: 0.0,
                    adaptive_num_ctx_min: 0,
                    adaptive_num_ctx_max: 0,
                    adaptive_num_ctx_values: Vec::new(),
                    dialogue_cues: 0,
                    assigned_dialogue_cues: 0,
                    uncertain_cues: 0,
                    eviction_requested: false,
                    eviction_confirmed: false,
                    note: Some("model not pulled locally".to_string()),
                });
                continue;
            }

            eprintln!("Running benchmark: model={model} mode={mode} scenes={excerpt_scenes} batches={num_batches}...");
            let wrapper = Arc::new(MetricsDirectorBackend::new(Arc::clone(&client)));
            let config = DirectionConfig {
                model: model.to_string(),
                base_url: base_url.clone(),
                single_pass,
                concurrency: 1,
                skip_narration_cast: false,
                unload_after_direction: true,
                num_predict_cast: 1024,
                num_predict_cues: 2048,
                request_timeout_secs: timeout_secs,
                keep_alive: "2m".to_string(),
                ..DirectionConfig::default()
            };
            let director = OllamaDirector::new(wrapper.clone(), config);
            let t0 = Instant::now();
            let dir_result = tokio::time::timeout(
                Duration::from_secs(timeout_secs.saturating_mul(2).max(240)),
                director.direct_passages(&parts, &BTreeMap::new()),
            )
            .await;
            let wall_time_s = t0.elapsed().as_secs_f64();

            // Always evict between runs so RTX 4090 24 GB VRAM never thrashes.
            let eviction_confirmed = wait_for_eviction(&client, model).await;
            let eviction_requested = *wrapper.unload_called.lock().unwrap();
            let call_metrics = wrapper.metrics.lock().unwrap().clone();

            let llm_calls = call_metrics.len();
            let retries = call_metrics.iter().filter(|m| m.is_retry).count();
            let valid_calls = call_metrics.iter().filter(|m| m.schema_valid).count();
            let schema_validity_pct = if llm_calls > 0 {
                (valid_calls as f64 / llm_calls as f64) * 100.0
            } else {
                0.0
            };
            let ctx_vals: Vec<u32> = call_metrics.iter().map(|m| m.num_ctx).collect();
            let ctx_min = ctx_vals.iter().copied().min().unwrap_or(0);
            let ctx_max = ctx_vals.iter().copied().max().unwrap_or(0);
            let batches_per_min = if wall_time_s > 0.0 {
                (num_batches as f64 / wall_time_s) * 60.0
            } else {
                0.0
            };

            let (status, cast_found, cast_recall_pct, dialogue_cues, assigned_dialogue_cues, uncertain_cues, note) =
                match dir_result {
                    Ok(Ok(out)) => {
                        let found_keys: Vec<String> = out.cast.keys().cloned().collect();
                        let recall = compute_cast_recall(&out.cast, excerpt_scenes);
                        let dlg_total = parts
                            .iter()
                            .filter(|p| p.kind == PassageKind::Dialogue)
                            .count();
                        let dlg_assigned = parts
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
                        ("ok".to_string(), found_keys, recall, dlg_total, dlg_assigned, uncertain, None)
                    }
                    Ok(Err(err)) => (
                        "error".to_string(),
                        Vec::new(),
                        0.0,
                        0,
                        0,
                        0,
                        Some(err.to_string()),
                    ),
                    Err(_) => (
                        "timeout".to_string(),
                        Vec::new(),
                        0.0,
                        0,
                        0,
                        0,
                        Some("overall run timeout exceeded".to_string()),
                    ),
                };

            direction_runs.push(DirectionRunReport {
                model: model.to_string(),
                mode: mode.to_string(),
                status,
                scenes: excerpt_scenes,
                batches: num_batches,
                wall_time_s,
                batches_per_min,
                llm_calls,
                retries,
                schema_validity_pct,
                cast_found,
                cast_recall_pct,
                adaptive_num_ctx_min: ctx_min,
                adaptive_num_ctx_max: ctx_max,
                adaptive_num_ctx_values: ctx_vals,
                dialogue_cues,
                assigned_dialogue_cues,
                uncertain_cues,
                eviction_requested,
                eviction_confirmed,
                note,
            });
        }
    }

    // End-to-end `StudioRunner` synthesis benchmark using OmniVoice fixture + host backend probe.
    let available_backends: Vec<String> = probe_tts_backends()
        .into_iter()
        .map(|d| format!("{:?}({})", d.kind, d.name))
        .collect();
    let tts_synthesis = match create_backend(BackendKind::Cpu) {
        Ok(backend) => {
            let engine = Arc::new(OmniVoiceEngine::fixture(backend));
            let runner = StudioRunner::builder(doc.clone())
                .job_id("bench-tts")
                .engine(engine)
                .build()
                .expect("build StudioRunner");
            let t0 = Instant::now();
            let snapshot = runner.run_synthesis().await.expect("run fixture synthesis");
            let wall_time_s = t0.elapsed().as_secs_f64();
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
                wall_time_s / audio_duration_s
            } else {
                0.0
            };
            Some(TtsBenchReport {
                engine: "OmniVoiceEngine::fixture".to_string(),
                backend_used: "cpu".to_string(),
                available_backends,
                chunks: snapshot.cues.len(),
                wall_time_s,
                audio_duration_s,
                rtf,
                total_wav_bytes,
            })
        }
        Err(err) => {
            eprintln!("note: skipping TTS benchmark ({err})");
            None
        }
    };

    let report = FullBenchReport {
        base_url,
        excerpt_chars,
        excerpt_scenes,
        excerpt_passages: parts.len(),
        excerpt_batches: num_batches,
        pulled_models,
        direction_runs,
        tts_synthesis,
    };

    print!("{}", render_markdown_summary(&report));
    if let Some(path) = json_out {
        let json_str = serde_json::to_string_pretty(&report).expect("serialize report");
        fs::write(&path, json_str).expect("write json report");
    }
}
