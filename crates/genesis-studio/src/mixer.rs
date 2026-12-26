//! Native multi-track stereo mixer, pure-Rust harmonic accompaniment synthesizer,
//! soft-knee peak limiter, PCM16 stereo WAV encoder, and full musical score renderer.

use std::f32::consts::{FRAC_PI_4, TAU};

use genesis_formats::{
    ChapterMarker, ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind,
    write_ffmetadata, write_readalong_json,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use voicebox_core::{BackendKind, SpeechRequest, TtsEngine, resample_linear};

use crate::musical::{CueKind, MusicalCue, MusicalScore, NonVerbalTag};
use crate::session::StudioError;

/// Default mastered output sample rate (24 kHz stereo).
pub const MASTER_SAMPLE_RATE: u32 = 24_000;

/// Soft-knee limiter ceiling preventing clipping on summed multi-track mixes.
pub const LIMITER_CEILING: f32 = 0.95;

/// Linear limiter threshold below which samples pass through completely untouched.
const LIMITER_THRESHOLD: f32 = 0.80;

/// Converts decibels to linear amplitude gain.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Applies a C1-smooth soft-knee limiter guaranteeing `|sample| <= LIMITER_CEILING`.
#[inline]
pub fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let abs = sample.abs();
    if abs <= LIMITER_THRESHOLD {
        return sample;
    }
    let knee = LIMITER_CEILING - LIMITER_THRESHOLD;
    let compressed = LIMITER_THRESHOLD + knee * ((abs - LIMITER_THRESHOLD) / knee).tanh();
    compressed.copysign(sample).clamp(-LIMITER_CEILING, LIMITER_CEILING)
}

/// Equal-power stereo panning gains `(left, right)` for `pan` in `[-1.0, 1.0]`.
#[inline]
pub fn equal_power_gains(pan: f32) -> (f32, f32) {
    let clamped = pan.clamp(-1.0, 1.0);
    let angle = (clamped + 1.0) * FRAC_PI_4;
    (angle.cos(), angle.sin())
}

/// Interleaved-ready stereo PCM float audio buffer (`[-1.0, 1.0]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StereoAudioBuffer {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: u32,
}

impl StereoAudioBuffer {
    pub fn new(left: Vec<f32>, right: Vec<f32>, sample_rate: u32) -> Self {
        Self {
            left,
            right,
            sample_rate,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.left.len().min(self.right.len())
    }

    pub fn is_empty(&self) -> bool {
        self.frame_count() == 0
    }

    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.frame_count() as f64 / self.sample_rate as f64
    }

    pub fn duration_ms(&self) -> u64 {
        (self.duration_secs() * 1000.0).round() as u64
    }

    /// Maximum absolute amplitude across both stereo channels.
    pub fn peak(&self) -> f32 {
        self.left
            .iter()
            .chain(self.right.iter())
            .fold(0.0_f32, |acc, &s| acc.max(s.abs()))
    }

    /// Root-mean-square level of the left channel.
    pub fn rms_left(&self) -> f32 {
        rms_slice(&self.left)
    }

    /// Root-mean-square level of the right channel.
    pub fn rms_right(&self) -> f32 {
        rms_slice(&self.right)
    }

    /// Combined stereo RMS level.
    pub fn rms(&self) -> f32 {
        let frames = self.frame_count();
        if frames == 0 {
            return 0.0;
        }
        let sum_sq: f64 = self
            .left
            .iter()
            .zip(self.right.iter())
            .map(|(&l, &r)| (l as f64) * (l as f64) + (r as f64) * (r as f64))
            .sum();
        (sum_sq / (frames * 2) as f64).sqrt() as f32
    }
}

fn rms_slice(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// A mono audio stem positioned on the stereo mixer timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StemTrack {
    pub label: String,
    pub samples_mono: Vec<f32>,
    pub sample_rate: u32,
    pub start_sample: usize,
    pub gain_db: f32,
    /// Equal-power pan in `[-1.0, 1.0]` (`-1.0` hard left, `0.0` center, `+1.0` hard right).
    pub pan: f32,
}

impl StemTrack {
    pub fn new(
        label: impl Into<String>,
        samples_mono: Vec<f32>,
        sample_rate: u32,
        start_sample: usize,
        gain_db: f32,
        pan: f32,
    ) -> Self {
        Self {
            label: label.into(),
            samples_mono,
            sample_rate,
            start_sample,
            gain_db,
            pan: pan.clamp(-1.0, 1.0),
        }
    }
}

/// Pure-Rust polyphonic harmonic & arpeggio accompaniment synthesizer specification.
///
/// Generates a warm triangle-bass + sine/triangle triad bed following a I–IV–V–I cadence
/// (or i–iv–V–i in minor keys) with soft attack/release envelopes and zero clipping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccompanimentSpec {
    pub key_signature: String,
    pub tempo_bpm: u16,
    pub duration_samples: usize,
    pub sample_rate: u32,
    pub gain_db: f32,
}

impl AccompanimentSpec {
    pub fn new(
        key_signature: impl Into<String>,
        tempo_bpm: u16,
        duration_samples: usize,
        sample_rate: u32,
        gain_db: f32,
    ) -> Self {
        Self {
            key_signature: key_signature.into(),
            tempo_bpm: tempo_bpm.max(40),
            duration_samples,
            sample_rate,
            gain_db,
        }
    }

    /// Synthesizes a mono accompaniment bed matching this specification.
    pub fn synthesize_bed(&self) -> Vec<f32> {
        if self.duration_samples == 0 || self.sample_rate == 0 {
            return Vec::new();
        }
        let (root_midi, is_minor) = parse_key_signature(&self.key_signature);
        // Four-bar cadence: I - IV - V - I (minor: i - iv - V - i).
        let progression: [(i32, bool); 4] = if is_minor {
            [(0, true), (5, true), (7, false), (0, true)]
        } else {
            [(0, false), (5, false), (7, false), (0, false)]
        };

        let sr = self.sample_rate as f32;
        let bpm = self.tempo_bpm.max(40) as f32;
        let beat_secs = 60.0 / bpm;
        let bar_secs = beat_secs * 4.0;
        let eighth_secs = beat_secs * 0.5;
        let gain = db_to_linear(self.gain_db);
        let fade_in_samples = ((self.sample_rate as f32) * 0.025).round() as usize;
        let fade_out_samples = ((self.sample_rate as f32) * 0.040).round() as usize;

        let mut out = vec![0.0_f32; self.duration_samples];
        for (i, sample_slot) in out.iter_mut().enumerate() {
            let t = i as f32 / sr;
            let bar_pos = t / bar_secs;
            let bar_idx = (bar_pos.floor() as usize) % progression.len();
            let bar_frac = bar_pos.fract();
            let (semitone_offset, chord_minor) = progression[bar_idx];

            let bass_hz = midi_to_hz(root_midi - 12 + semitone_offset);
            let third = if chord_minor { 3 } else { 4 };
            let triad_hz = [
                midi_to_hz(root_midi + semitone_offset),
                midi_to_hz(root_midi + semitone_offset + third),
                midi_to_hz(root_midi + semitone_offset + 7),
            ];

            // Soft bar envelope (attack + gentle release) prevents chord-boundary clicks.
            let bar_env = if bar_frac < 0.03 {
                bar_frac / 0.03
            } else if bar_frac > 0.94 {
                (1.0 - bar_frac) / 0.06
            } else {
                1.0
            };

            // Warm triangle bass + gentle triad pad.
            let bass = 0.42 * triangle_wave(bass_hz * t);
            let pad = 0.16 * (triad_hz[0] * t * TAU).sin()
                + 0.13 * (triad_hz[1] * t * TAU).sin()
                + 0.13 * (triad_hz[2] * t * TAU).sin();

            // Subtle eighth-note arpeggio shimmer.
            let eighth_pos = t / eighth_secs;
            let arp_idx = (eighth_pos.floor() as usize) % 3;
            let arp_frac = eighth_pos.fract();
            let arp_env = (arp_frac * 20.0).min(1.0) * (-3.8 * arp_frac).exp();
            let arp_hz = triad_hz[arp_idx] * 2.0;
            let arp = 0.12 * arp_env * (0.7 * (arp_hz * t * TAU).sin() + 0.3 * triangle_wave(arp_hz * t));

            // Master fade-in / fade-out.
            let fade_in = if fade_in_samples > 0 && i < fade_in_samples {
                i as f32 / fade_in_samples as f32
            } else {
                1.0
            };
            let rem = self.duration_samples - 1 - i;
            let fade_out = if fade_out_samples > 0 && rem < fade_out_samples {
                rem as f32 / fade_out_samples as f32
            } else {
                1.0
            };

            let raw = (bass + pad + arp) * bar_env * fade_in * fade_out * gain;
            *sample_slot = soft_limit(raw);
        }
        out
    }

    /// Wraps this synthesized bed into a stereo-ready [`StemTrack`].
    pub fn into_stem_track(self, label: impl Into<String>, start_sample: usize, pan: f32) -> StemTrack {
        let sr = self.sample_rate;
        let samples = self.synthesize_bed();
        StemTrack::new(label, samples, sr, start_sample, 0.0, pan)
    }
}

#[inline]
fn triangle_wave(cycles: f32) -> f32 {
    let frac = cycles.fract();
    let p = if frac < 0.0 { frac + 1.0 } else { frac };
    4.0 * (p - 0.5).abs() - 1.0
}

#[inline]
fn midi_to_hz(midi_note: i32) -> f32 {
    440.0 * 2.0_f32.powf((midi_note - 69) as f32 / 12.0)
}

fn parse_key_signature(sig: &str) -> (i32, bool) {
    let lower = sig.trim().to_ascii_lowercase();
    let is_minor = lower.contains("min") || lower.ends_with('m') && !lower.ends_with("dim");
    let token = lower
        .split_whitespace()
        .next()
        .unwrap_or("c")
        .trim_end_matches("min")
        .trim_end_matches("maj")
        .trim_end_matches('m');
    let semitone = match token {
        "c" => 0,
        "c#" | "db" => 1,
        "d" => 2,
        "d#" | "eb" => 3,
        "e" => 4,
        "f" => 5,
        "f#" | "gb" => 6,
        "g" => 7,
        "g#" | "ab" => 8,
        "a" => 9,
        "a#" | "bb" => 10,
        "b" => 11,
        _ => 0,
    };
    (60 + semitone, is_minor) // Octave 4 root (C4 = MIDI 60)
}

/// Pure-Rust multi-track stereo mixer with equal-power panning and soft-knee peak limiting.
pub struct StudioMixer;

impl StudioMixer {
    /// Mixes mono [`StemTrack`]s onto a stereo buffer at `sample_rate` with equal-power panning
    /// and a soft-knee limiter capped at [`LIMITER_CEILING`] (`0.95`).
    pub fn mix_stereo(tracks: &[StemTrack], sample_rate: u32) -> StereoAudioBuffer {
        if tracks.is_empty() || sample_rate == 0 {
            return StereoAudioBuffer::new(Vec::new(), Vec::new(), sample_rate);
        }

        // Resample stems as needed and compute total frame length.
        let mut prepared: Vec<(usize, f32, f32, Vec<f32>)> = Vec::with_capacity(tracks.len());
        let mut total_frames = 0usize;
        for track in tracks {
            if track.samples_mono.is_empty() {
                continue;
            }
            let resampled = if track.sample_rate == sample_rate || track.sample_rate == 0 {
                track.samples_mono.clone()
            } else {
                resample_linear(&track.samples_mono, track.sample_rate, sample_rate)
            };
            let end = track.start_sample.saturating_add(resampled.len());
            if end > total_frames {
                total_frames = end;
            }
            let linear_gain = db_to_linear(track.gain_db);
            let (pan_l, pan_r) = equal_power_gains(track.pan);
            prepared.push((
                track.start_sample,
                linear_gain * pan_l,
                linear_gain * pan_r,
                resampled,
            ));
        }

        let mut left = vec![0.0_f32; total_frames];
        let mut right = vec![0.0_f32; total_frames];

        for (start, gain_l, gain_r, samples) in prepared {
            for (offset, &s) in samples.iter().enumerate() {
                let idx = start + offset;
                if idx < total_frames {
                    left[idx] += s * gain_l;
                    right[idx] += s * gain_r;
                }
            }
        }

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l = soft_limit(*l);
            *r = soft_limit(*r);
        }

        StereoAudioBuffer::new(left, right, sample_rate)
    }

    /// Encodes a [`StereoAudioBuffer`] as a standard 16-bit signed little-endian PCM stereo WAV.
    pub fn encode_stereo_wav_pcm16(buf: &StereoAudioBuffer) -> Result<Vec<u8>, StudioError> {
        encode_stereo_wav_pcm16(buf)
    }
}

/// Encodes a [`StereoAudioBuffer`] as a standard 16-bit signed little-endian PCM stereo WAV.
pub fn encode_stereo_wav_pcm16(buf: &StereoAudioBuffer) -> Result<Vec<u8>, StudioError> {
    if buf.sample_rate == 0 {
        return Err(StudioError::Synthesis(
            "cannot encode stereo WAV with sample_rate = 0".into(),
        ));
    }
    if buf.left.len() != buf.right.len() {
        return Err(StudioError::Synthesis(format!(
            "stereo channel length mismatch: left={}, right={}",
            buf.left.len(),
            buf.right.len()
        )));
    }
    let frames = buf.left.len();
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let byte_rate: u32 = buf.sample_rate * u32::from(block_align);
    let data_bytes = u32::try_from(frames * usize::from(block_align))
        .map_err(|_| StudioError::Synthesis("stereo WAV exceeds 4 GiB RIFF limit".into()))?;
    let riff_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| StudioError::Synthesis("stereo WAV header size overflow".into()))?;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&buf.sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for (&l, &r) in buf.left.iter().zip(buf.right.iter()) {
        let li = (l.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        let ri = (r.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&li.to_le_bytes());
        out.extend_from_slice(&ri.to_le_bytes());
    }
    Ok(out)
}

/// Mastered multi-track musical output bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedMusical {
    pub title: String,
    pub sample_rate: u32,
    pub stereo_wav_bytes: Vec<u8>,
    pub ffmetadata: String,
    pub read_along_json: String,
    pub chapter_markers: Vec<ChapterMarker>,
    pub read_along: ReadAlongBundle,
    pub duration_ms: u64,
    pub peak: f32,
}

fn format_musical_instruct(score: &MusicalScore, cue: &MusicalCue, backend: BackendKind) -> String {
    let mut parts = Vec::with_capacity(5);
    if let Some(style) = score
        .cast
        .get(&cue.speaker)
        .and_then(|m| m.style.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        parts.push(style.trim().to_string());
    }
    parts.push(cue.meta.kind.as_str().replace('_', " "));
    if let Some(bpm) = cue.meta.tempo_bpm {
        parts.push(format!("{bpm} bpm"));
    }
    if let Some(ref key) = cue.meta.key_signature {
        parts.push(key.clone());
    }
    parts.push(format!("backend={backend}"));
    parts.join(", ")
}

fn speaker_dialogue_pan(speaker: &str) -> f32 {
    if speaker == "narrator" {
        return 0.0;
    }
    let hash = speaker
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)));
    // Mild stereo spread in [-0.24, +0.24] for radio-drama clarity.
    let slot = (hash % 5) as f32 - 2.0; // -2..=2
    slot * 0.12
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Synthesizes every cue in `score` via `engine` (`voicebox_core::TtsEngine`), layering panned
/// harmony/chorus stems for `Duet` and `Chorus` cues plus a continuous pure-Rust harmonic
/// accompaniment bed for musical numbers, and masters a stereo 24 kHz WAV alongside `FFMETADATA1`
/// chapter markers and a checksum-sealed [`ReadAlongBundle`] JSON manifest.
pub async fn render_musical_score(
    score: &MusicalScore,
    engine: &dyn TtsEngine,
    backend: BackendKind,
) -> Result<RenderedMusical, StudioError> {
    if score.acts.is_empty() || score.cue_count() == 0 {
        return Err(StudioError::Synthesis(
            "musical score has no cues to render".into(),
        ));
    }

    let sample_rate = MASTER_SAMPLE_RATE;
    let supports_nonverbal = engine.id().to_ascii_lowercase().contains("omnivoice");
    let mut tracks: Vec<StemTrack> = Vec::new();
    let mut chapter_markers: Vec<ChapterMarker> = Vec::new();
    let mut intervals: Vec<ReadAlongInterval> = Vec::new();
    let mut cursor_frame = 0usize;
    let mut cue_counter = 0u64;

    for act in &score.acts {
        for number in &act.numbers {
            if number.cues.is_empty() {
                continue;
            }
            let number_start_frame = cursor_frame;

            for cue in &number.cues {
                cue_counter += 1;
                let spoken = if supports_nonverbal {
                    cue.text.clone()
                } else {
                    NonVerbalTag::strip_for_fallback(&cue.text)
                };
                let effective_text = if spoken.is_empty() {
                    cue.text.clone()
                } else {
                    spoken
                };
                let base_instruct = format_musical_instruct(score, cue, backend);
                let speed = Some(cue.pace.speed_multiplier());
                let voice_for = |speaker: &str| {
                    score
                        .cast
                        .get(speaker)
                        .and_then(|m| m.voice_id.clone())
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| speaker.to_string())
                };

                // Build layer list: (label, voice, pan, gain_db, start_offset_frames, seed).
                let layers: Vec<(String, String, f32, f32, usize, u64)> = match cue.meta.kind {
                    CueKind::Duet => {
                        let partners: Vec<String> = if cue.meta.harmony_voices.len() >= 2 {
                            cue.meta.harmony_voices.clone()
                        } else {
                            vec![cue.speaker.clone(), format!("{} Harmony", cue.speaker)]
                        };
                        let n = partners.len();
                        partners
                            .into_iter()
                            .enumerate()
                            .map(|(idx, voice_name)| {
                                let pan = if n == 1 {
                                    0.0
                                } else {
                                    -0.4 + 0.8 * (idx as f32 / (n - 1) as f32)
                                };
                                let offset = idx * (sample_rate as usize / 80); // ~12.5ms width
                                let v = voice_for(&voice_name);
                                (voice_name, v, pan, -1.5, offset, cue_counter * 100 + idx as u64)
                            })
                            .collect()
                    }
                    CueKind::Chorus => {
                        let voices: Vec<String> = if !cue.meta.harmony_voices.is_empty() {
                            cue.meta.harmony_voices.clone()
                        } else {
                            vec![
                                format!("{} Tenor", cue.speaker),
                                format!("{} Baritone", cue.speaker),
                                format!("{} Bass", cue.speaker),
                            ]
                        };
                        let n = voices.len();
                        voices
                            .into_iter()
                            .enumerate()
                            .map(|(idx, voice_name)| {
                                let pan = if n == 1 {
                                    0.0
                                } else {
                                    -0.68 + 1.36 * (idx as f32 / (n - 1) as f32)
                                };
                                let offset = idx * (sample_rate as usize / 65); // ~15ms ensemble spread
                                let gain = if n >= 3 { -4.5 } else { -3.0 };
                                let v = voice_for(&voice_name);
                                (voice_name, v, pan, gain, offset, cue_counter * 100 + idx as u64)
                            })
                            .collect()
                    }
                    CueKind::SongSolo => vec![(
                        cue.speaker.clone(),
                        voice_for(&cue.speaker),
                        0.0,
                        0.0,
                        0,
                        cue_counter * 100,
                    )],
                    CueKind::Dialogue => vec![(
                        cue.speaker.clone(),
                        voice_for(&cue.speaker),
                        speaker_dialogue_pan(&cue.speaker),
                        0.0,
                        0,
                        cue_counter * 100,
                    )],
                    CueKind::StageDirection => vec![(
                        cue.speaker.clone(),
                        voice_for(&cue.speaker),
                        0.0,
                        -2.0,
                        0,
                        cue_counter * 100,
                    )],
                    CueKind::Narration => vec![(
                        cue.speaker.clone(),
                        voice_for(&cue.speaker),
                        0.0,
                        0.0,
                        0,
                        cue_counter * 100,
                    )],
                };

                let requests: Vec<SpeechRequest> = layers
                    .iter()
                    .map(|(label, voice, _, _, _, seed)| SpeechRequest {
                        text: effective_text.clone(),
                        voice: voice.clone(),
                        model: engine.id().to_string(),
                        language: "en".to_string(),
                        instruct: Some(format!("{base_instruct}, part={label}")),
                        seed: Some(*seed),
                        speed,
                    })
                    .collect();

                let buffers = engine
                    .synthesize_batch(&requests)
                    .await
                    .map_err(|e| StudioError::Synthesis(e.to_string()))?;

                if buffers.len() != layers.len() {
                    return Err(StudioError::Synthesis(format!(
                        "TTS engine returned {} buffers for {} layers on cue '{}'",
                        buffers.len(),
                        layers.len(),
                        cue.id
                    )));
                }

                let mut cue_max_frames = 0usize;
                for ((label, _, pan, gain_db, offset_frames, _), buf) in
                    layers.into_iter().zip(buffers)
                {
                    let resampled = if buf.sample_rate == sample_rate {
                        buf.samples
                    } else {
                        resample_linear(&buf.samples, buf.sample_rate, sample_rate)
                    };
                    let layer_end = offset_frames.saturating_add(resampled.len());
                    if layer_end > cue_max_frames {
                        cue_max_frames = layer_end;
                    }
                    tracks.push(StemTrack::new(
                        format!("{}:{label}", cue.id),
                        resampled,
                        sample_rate,
                        cursor_frame + offset_frames,
                        gain_db,
                        pan,
                    ));
                }

                let pause_frames =
                    ((cue.pause_ms as u64) * (sample_rate as u64) / 1000) as usize;
                let cue_total_frames = cue_max_frames.saturating_add(pause_frames).max(1);
                let cue_ms = ((cue_total_frames as f64) * 1000.0 / sample_rate as f64)
                    .round()
                    .max(1.0) as u64;

                intervals.push(ReadAlongInterval {
                    ms: cue_ms,
                    passage: ReadAlongPassage {
                        keys: vec![cue.id.clone()],
                        chapter: act.title.clone(),
                        text: cue.text.clone(),
                        kind: ReadAlongPassageKind::Source,
                        source_start: Some(cue.source_start),
                        source_end: Some(cue.source_end),
                        source_utf16_start: Some(cue.source_utf16_start),
                        source_utf16_end: Some(cue.source_utf16_end),
                    },
                });

                cursor_frame += cue_total_frames;
            }

            let number_end_frame = cursor_frame.max(number_start_frame + 1);
            if number.kind.is_musical() {
                let key = number
                    .key_signature
                    .as_deref()
                    .unwrap_or("G major");
                let tempo = number.tempo_bpm.unwrap_or(112);
                let bed = AccompanimentSpec::new(
                    key,
                    tempo,
                    number_end_frame - number_start_frame,
                    sample_rate,
                    -14.0,
                );
                tracks.push(bed.into_stem_track(
                    format!("accompaniment:{}", number.id),
                    number_start_frame,
                    0.0,
                ));
            }

            chapter_markers.push(ChapterMarker {
                start_frame: number_start_frame as u64,
                end_frame: number_end_frame as u64,
                title: format!("{} — {}", act.title, number.title),
            });
        }
    }

    if chapter_markers.is_empty() {
        return Err(StudioError::Synthesis(
            "musical score produced zero chapter markers".into(),
        ));
    }
    // Ensure the first chapter marker anchors at frame 0 (FFMETADATA1 contract).
    chapter_markers[0].start_frame = 0;

    let mixed = StudioMixer::mix_stereo(&tracks, sample_rate);
    let peak = mixed.peak();
    let duration_ms = mixed.duration_ms();
    let stereo_wav_bytes = encode_stereo_wav_pcm16(&mixed)?;
    let wav_digest = sha256_hex(&stereo_wav_bytes);

    let ffmetadata = write_ffmetadata(
        &score.title,
        "Calibre Musicals Studio",
        sample_rate,
        &chapter_markers,
        false,
    )
    .map_err(|e| StudioError::Serialization(e.to_string()))?;

    let read_along = ReadAlongBundle::build("musical", wav_digest, intervals)
        .map_err(|e| StudioError::Serialization(e.to_string()))?;
    let read_along_json = write_readalong_json(&read_along)
        .map_err(|e| StudioError::Serialization(e.to_string()))?;

    Ok(RenderedMusical {
        title: score.title.clone(),
        sample_rate,
        stereo_wav_bytes,
        ffmetadata,
        read_along_json,
        chapter_markers,
        read_along,
        duration_ms,
        peak,
    })
}
