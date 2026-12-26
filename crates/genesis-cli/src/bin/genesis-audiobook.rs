#![deny(warnings)]
//! `genesis-audiobook` — Headless in-process audiobook pipeline linking
//! `genesis-formats` + `voicebox-core` + `voicebox-engines` with zero HTTP hop.

use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use genesis_formats::{
    ChapterMarker, Passage, PassageKind, check_spans, parse_file, passages, write_ffmetadata_file,
};
use clap::{Parser, ValueEnum};
use serde::Serialize;
use serde_json::json;
use voicebox_core::{AudioBuffer, BackendKind, SpeechRequest, TtsEngine, encode_wav_pcm16};
use voicebox_engines::{OmniVoiceEngine, QwenTtsEngine, QwenTtsVariant, create_backend};

const DEFAULT_SAMPLE_RATE: u32 = 24_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum EngineChoice {
    Qwen,
    Omnivoice,
}

impl EngineChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Qwen => "qwen",
            Self::Omnivoice => "omnivoice",
        }
    }

    fn default_model(self) -> &'static str {
        match self {
            Self::Qwen => "qwen-tts-0.6B",
            Self::Omnivoice => "omnivoice",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "genesis-audiobook",
    version,
    about = "Headless audiobook generator linking voicebox-core and voicebox-engines in-process (zero HTTP hop)"
)]
struct Cli {
    /// Input e-book file (EPUB, HTML, TXT, Markdown, DOCX, PDF, AZW3/MOBI).
    input: PathBuf,
    /// Output directory for passages.json, ffmetadata.txt, and optional WAV files.
    #[arg(long = "out-dir", default_value = "audiobook-out")]
    out_dir: PathBuf,
    /// In-process TTS engine selection.
    #[arg(long, value_enum, default_value = "qwen")]
    engine: EngineChoice,
    /// Compute backend name (cpu, cuda, wgpu, cudarc, cutile).
    #[arg(long, default_value = "cpu")]
    backend: String,
    /// Synthesize deterministic fixture 24 kHz PCM WAV audio in-process.
    #[arg(long)]
    fixture: bool,
    /// Alias requesting WAV synthesis (requires --fixture for offline synthesis).
    #[arg(long)]
    synthesize: bool,
    /// Voice profile identifier passed to SpeechRequest.
    #[arg(long, default_value = "default")]
    voice: String,
    /// Language code passed to SpeechRequest.
    #[arg(long, default_value = "en")]
    language: String,
    /// Optional model identifier override.
    #[arg(long)]
    model: Option<String>,
    /// Override book title.
    #[arg(long)]
    title: Option<String>,
    /// Override book authors (split on '&').
    #[arg(long)]
    author: Option<String>,
    /// Optional cap on number of synthesized passages (useful for smoke tests).
    #[arg(long = "max-passages")]
    max_passages: Option<usize>,
    /// Write concatenated audiobook WAV alongside per-passage WAVs when synthesizing.
    #[arg(long = "emit-wav")]
    emit_wav: bool,
    /// Custom output path for the chaptered passage manifest JSON.
    #[arg(long = "passages-json")]
    passages_json: Option<PathBuf>,
    /// Custom output path for the FFMETADATA1 chapter manifest.
    #[arg(long = "ffmetadata")]
    ffmetadata_path: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct ManifestPassage {
    id: String,
    chapter_index: usize,
    chapter_title: String,
    scene: String,
    kind: PassageKind,
    text: String,
    source_start: usize,
    source_end: usize,
    source_utf16_start: usize,
    source_utf16_end: usize,
    start_frame: u64,
    end_frame: u64,
    sample_rate: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    wav_path: Option<String>,
}

#[derive(Debug, Serialize)]
struct AudiobookManifest {
    title: String,
    author: String,
    engine: String,
    backend: String,
    in_process: bool,
    http_hops: u32,
    fixture_mode: bool,
    sample_rate: u32,
    total_frames: u64,
    chapters: Vec<ChapterMarker>,
    passages: Vec<ManifestPassage>,
}

fn build_fixture_engine(choice: EngineChoice, backend_name: &str) -> Result<Arc<dyn TtsEngine>> {
    let kind = BackendKind::from_str(backend_name)?;
    let backend = create_backend(kind)?;
    let engine: Arc<dyn TtsEngine> = match choice {
        EngineChoice::Qwen => Arc::new(QwenTtsEngine::fixture(QwenTtsVariant::Base0_6B, backend)),
        EngineChoice::Omnivoice => Arc::new(OmniVoiceEngine::fixture(backend)),
    };
    Ok(engine)
}

fn chapter_index_from_passage_id(id: &str) -> usize {
    // `director_split::passages` produces IDs like `"{chapter_num}.{line_num}.{start_chars}"`.
    id.split('.')
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .unwrap_or(0)
}

fn estimate_frames(text: &str, sample_rate: u32) -> u64 {
    let secs = (text.chars().count() as f64 / 15.0).max(0.5);
    (secs * sample_rate as f64).round().max(1.0) as u64
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let do_synth = cli.fixture || cli.synthesize;
    if cli.synthesize && !cli.fixture {
        bail!(
            "real-weight synthesis requires cached model weights; pass --fixture for offline in-process WAV synthesis"
        );
    }

    let mut doc = parse_file(&cli.input, None)
        .with_context(|| format!("failed to parse '{}'", cli.input.display()))?;
    if let Some(t) = cli.title {
        doc.title = t;
    }
    if let Some(a) = cli.author {
        doc.authors = a
            .split('&')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
    }
    let author_str = if doc.authors.is_empty() {
        "Unknown".to_string()
    } else {
        doc.authors.join(" & ")
    };

    let all_passages: Vec<Passage> = passages(&doc.chapters);
    for (ch_idx, ch) in doc.chapters.iter().enumerate() {
        let ch_parts: Vec<Passage> = all_passages
            .iter()
            .filter(|p| chapter_index_from_passage_id(&p.id) == ch_idx)
            .cloned()
            .collect();
        check_spans(&ch.text, &ch_parts, &ch.title)
            .with_context(|| format!("chapter span check failed for '{}'", ch.title))?;
    }

    fs::create_dir_all(&cli.out_dir)?;
    let passages_json_path = cli
        .passages_json
        .unwrap_or_else(|| cli.out_dir.join("passages.json"));
    let ffmetadata_path = cli
        .ffmetadata_path
        .unwrap_or_else(|| cli.out_dir.join("ffmetadata.txt"));

    let active_limit = cli.max_passages.unwrap_or(all_passages.len());
    let selected: &[Passage] = &all_passages[..all_passages.len().min(active_limit)];

    let mut wav_buffers: Vec<Option<(AudioBuffer, PathBuf)>> = Vec::with_capacity(selected.len());
    let mut sample_rate = DEFAULT_SAMPLE_RATE;
    let mut wavs_written = 0usize;

    if do_synth && !selected.is_empty() {
        let engine = build_fixture_engine(cli.engine, &cli.backend)?;
        let model = cli
            .model
            .clone()
            .unwrap_or_else(|| cli.engine.default_model().to_string());
        let reqs: Vec<SpeechRequest> = selected
            .iter()
            .enumerate()
            .map(|(idx, p)| SpeechRequest {
                text: p.text.clone(),
                voice: cli.voice.clone(),
                model: model.clone(),
                language: cli.language.clone(),
                instruct: None,
                seed: Some(idx as u64 + 1),
                speed: Some(1.0),
            })
            .collect();

        let outputs = engine
            .synthesize_batch(&reqs)
            .await
            .context("in-process voicebox-engines synthesize_batch failed")?;

        if outputs.len() != selected.len() {
            bail!(
                "engine returned {} buffers for {} passages",
                outputs.len(),
                selected.len()
            );
        }

        let wav_dir = cli.out_dir.join("wav");
        fs::create_dir_all(&wav_dir)?;
        for (idx, (p, buf)) in selected.iter().zip(outputs.into_iter()).enumerate() {
            sample_rate = buf.sample_rate.max(1);
            let ch_idx = chapter_index_from_passage_id(&p.id);
            let wav_path = wav_dir.join(format!("ch{:03}_p{:04}.wav", ch_idx + 1, idx + 1));
            let wav_bytes = encode_wav_pcm16(&buf)
                .with_context(|| format!("failed to encode WAV for passage {}", p.id))?;
            fs::write(&wav_path, wav_bytes)?;
            wavs_written += 1;
            wav_buffers.push(Some((buf, wav_path)));
        }
    } else {
        wav_buffers.resize_with(selected.len(), || None);
    }

    let mut manifest_passages = Vec::with_capacity(selected.len());
    let mut chapter_ranges: Vec<(usize, String, u64, u64)> = Vec::new();
    let mut combined_samples: Vec<f32> = Vec::new();
    let mut cursor = 0u64;

    for (p, wav_opt) in selected.iter().zip(wav_buffers.into_iter()) {
        let ch_idx = chapter_index_from_passage_id(&p.id).min(doc.chapters.len().saturating_sub(1));
        let ch_title = doc
            .chapters
            .get(ch_idx)
            .map(|c| c.title.clone())
            .unwrap_or_else(|| doc.title.clone());

        let (frames, wav_path_str) = match wav_opt {
            Some((buf, path)) => {
                let len = buf.samples.len().max(1) as u64;
                if cli.emit_wav {
                    combined_samples.extend_from_slice(&buf.samples);
                }
                (len, Some(path.to_string_lossy().into_owned()))
            }
            None => (estimate_frames(&p.text, sample_rate), None),
        };

        let start = cursor;
        let end = cursor + frames;
        cursor = end;

        if let Some(last) = chapter_ranges.last_mut() {
            if last.0 == ch_idx {
                last.3 = end;
            } else {
                chapter_ranges.push((ch_idx, ch_title.clone(), start, end));
            }
        } else {
            chapter_ranges.push((ch_idx, ch_title.clone(), start, end));
        }

        manifest_passages.push(ManifestPassage {
            id: p.id.clone(),
            chapter_index: ch_idx,
            chapter_title: ch_title,
            scene: p.scene.clone(),
            kind: p.kind,
            text: p.text.clone(),
            source_start: p.source_start,
            source_end: p.source_end,
            source_utf16_start: p.source_utf16_start,
            source_utf16_end: p.source_utf16_end,
            start_frame: start,
            end_frame: end,
            sample_rate,
            wav_path: wav_path_str,
        });
    }

    let markers: Vec<ChapterMarker> = if chapter_ranges.is_empty() {
        cursor = sample_rate as u64;
        vec![ChapterMarker {
            start_frame: 0,
            end_frame: cursor,
            title: doc.title.clone(),
        }]
    } else {
        chapter_ranges
            .into_iter()
            .map(|(_, title, start_frame, end_frame)| ChapterMarker {
                start_frame,
                end_frame,
                title,
            })
            .collect()
    };

    let combined_wav_path = if do_synth && cli.emit_wav && !combined_samples.is_empty() {
        let out_wav = cli.out_dir.join("audiobook.wav");
        let combined = AudioBuffer::new(combined_samples, sample_rate);
        let bytes = encode_wav_pcm16(&combined)?;
        fs::write(&out_wav, bytes)?;
        Some(out_wav)
    } else {
        None
    };

    let manifest = AudiobookManifest {
        title: doc.title.clone(),
        author: author_str.clone(),
        engine: cli.engine.as_str().to_string(),
        backend: cli.backend.clone(),
        in_process: true,
        http_hops: 0,
        fixture_mode: do_synth,
        sample_rate,
        total_frames: cursor,
        chapters: markers.clone(),
        passages: manifest_passages,
    };

    fs::write(&passages_json_path, serde_json::to_string_pretty(&manifest)?)?;
    write_ffmetadata_file(
        &ffmetadata_path,
        &doc.title,
        &author_str,
        sample_rate,
        &markers,
        !do_synth,
    )?;

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "in_process": true,
            "http_hops": 0,
            "engine": cli.engine.as_str(),
            "backend": cli.backend,
            "fixture_mode": do_synth,
            "chapters": markers.len(),
            "passages": manifest.passages.len(),
            "wavs_written": wavs_written,
            "sample_rate": sample_rate,
            "total_frames": cursor,
            "passages_json": passages_json_path,
            "ffmetadata": ffmetadata_path,
            "audiobook_wav": combined_wav_path,
        }))?
    );

    Ok(())
}
