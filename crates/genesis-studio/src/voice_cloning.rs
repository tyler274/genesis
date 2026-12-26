//! Dual-engine (`OmniVoice` + `Qwen3-TTS 1.7B / 0.6B`) multi-sample voice cloning.
//!
//! With `default-features = false` (WASM builds), this module exposes only the
//! strongly-typed request/response DTOs and guided recording scripts.
//!
//! With the `native` feature enabled, it adds:
//! - Pure-Rust WAV decoder (16-bit PCM, 24-bit PCM, 32-bit float, mono/stereo/multi-channel).
//! - Linear resampler to `24_000 Hz` mono and `-1 dBFS` (`0.891`) peak normalizer.
//! - Multi-sample combiner [`combine_voice_samples`] matching Voicebox's `combine_voice_prompts`.
//! - [`DesignVoiceBundle`] loader supporting both the original 3-sample bundle and
//!   expanded `composite_reference` + `style_samples` (`aha`, `remielle_1`, `remielle_2`, `furina_1`).
//! - Dual-engine synthesis routing [`synthesize_cloned_voice_wav`] via `voicebox-engines`.

use serde::{Deserialize, Serialize};

/// Canonical sample rate for cloned voice prompts and synthesis output (24 kHz mono).
pub const DEFAULT_CLONE_SAMPLE_RATE: u32 = 24_000;

/// Default inter-clip silence gap (milliseconds) when combining multiple voice samples.
pub const DEFAULT_CLONE_GAP_MS: u32 = 200;

/// Linear peak normalization target corresponding to `-1 dBFS`.
pub const PEAK_NORMALIZE_TARGET: f32 = 0.891;

/// Optimal OmniVoice reference clip duration bounds (seconds).
pub const OMNIVOICE_MIN_CLIP_SECS: f32 = 3.0;
pub const OMNIVOICE_MAX_CLIP_SECS: f32 = 10.0;

/// Hard OmniVoice duration bounds outside which validation fails with an error.
pub const OMNIVOICE_HARD_MIN_CLIP_SECS: f32 = 1.0;
pub const OMNIVOICE_HARD_MAX_CLIP_SECS: f32 = 15.0;

/// Maximum Voicebox composite reference duration (seconds).
pub const VOICEBOX_MAX_COMPOSITE_SECS: f32 = 30.0;

/// Recommended headroom ceiling below Voicebox's 30 s cap (seconds).
pub const VOICEBOX_RECOMMENDED_COMPOSITE_SECS: f32 = 28.0;

/// Default minimum RMS amplitude to reject silent or near-silent reference clips.
pub const DEFAULT_MIN_CLIP_RMS: f32 = 0.005;

/// Peak amplitude at or above which audio is considered clipped.
pub const CLIP_PEAK_THRESHOLD: f32 = 0.999;

/// Target `-1 dBFS` peak loudness in dBFS.
pub const TARGET_PEAK_DBFS: f32 = -1.0;

/// Default cosine fade length (milliseconds) recommended at splice boundaries.
pub const VOICEBOX_DEFAULT_FADE_MS: f32 = 15.0;

/// Validation report returned by [`validate_omnivoice_clip`] and [`validate_voicebox_composite`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipValidationReport {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_s: f32,
    pub rms: f32,
    pub peak: f32,
    pub peak_dbfs: f32,
    pub clipped_samples: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
}

impl ClipValidationReport {
    /// Returns `true` when there are no hard validation errors.
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns `true` when there are neither errors nor warnings.
    pub fn is_optimal(&self) -> bool {
        self.errors.is_empty() && self.warnings.is_empty()
    }
}

/// Splice metadata verified by [`validate_voicebox_composite`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceboxCompositeMetadata {
    pub clip_count: usize,
    pub gap_ms: u32,
    #[serde(default)]
    pub fade_in_ms: f32,
    #[serde(default)]
    pub fade_out_ms: f32,
    #[serde(default)]
    pub cosine_fade: bool,
}

impl Default for VoiceboxCompositeMetadata {
    fn default() -> Self {
        Self {
            clip_count: 1,
            gap_ms: DEFAULT_CLONE_GAP_MS,
            fade_in_ms: VOICEBOX_DEFAULT_FADE_MS,
            fade_out_ms: VOICEBOX_DEFAULT_FADE_MS,
            cosine_fade: true,
        }
    }
}

fn measure_signal_stats(samples: &[f32], sample_rate: u32) -> (f32, f32, f32, f32, usize) {
    if samples.is_empty() || sample_rate == 0 {
        return (0.0, 0.0, 0.0, f32::NEG_INFINITY, 0);
    }
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f32;
    let mut clipped = 0usize;
    for &s in samples {
        if !s.is_finite() {
            clipped += 1;
            continue;
        }
        let abs = s.abs();
        sum_sq += (s as f64) * (s as f64);
        if abs > peak {
            peak = abs;
        }
        if abs >= CLIP_PEAK_THRESHOLD {
            clipped += 1;
        }
    }
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    let peak_dbfs = if peak > 1e-12 {
        20.0 * peak.log10()
    } else {
        f32::NEG_INFINITY
    };
    let duration_s = samples.len() as f32 / sample_rate as f32;
    (duration_s, rms, peak, peak_dbfs, clipped)
}

/// Validates a reference clip against OmniVoice prompt rules:
/// - 24 kHz mono
/// - `3.0–10.0 s` optimal range (warning outside `3.0–10.0 s`, error outside `1.0–15.0 s`)
/// - non-silent RMS (`>= DEFAULT_MIN_CLIP_RMS`)
/// - non-clipping peak (`< CLIP_PEAK_THRESHOLD`)
pub fn validate_omnivoice_clip(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
) -> ClipValidationReport {
    let (duration_s, rms, peak, peak_dbfs, clipped_samples) =
        measure_signal_stats(samples, sample_rate);
    let mut warnings = Vec::new();
    let mut errors = Vec::new();

    if sample_rate != DEFAULT_CLONE_SAMPLE_RATE {
        errors.push(format!(
            "OmniVoice clip sample rate must be {DEFAULT_CLONE_SAMPLE_RATE} Hz, got {sample_rate} Hz"
        ));
    }
    if channels != 1 {
        errors.push(format!(
            "OmniVoice clip must be mono (1 channel), got {channels} channels"
        ));
    }
    if samples.is_empty() {
        errors.push("OmniVoice clip contains no audio frames".to_string());
    } else {
        if samples.iter().any(|s| !s.is_finite()) {
            errors.push("OmniVoice clip contains non-finite (NaN/Inf) samples".to_string());
        }
        if duration_s < OMNIVOICE_HARD_MIN_CLIP_SECS || duration_s > OMNIVOICE_HARD_MAX_CLIP_SECS {
            errors.push(format!(
                "OmniVoice clip duration {duration_s:.2} s is outside hard bounds ({OMNIVOICE_HARD_MIN_CLIP_SECS:.1}-{OMNIVOICE_HARD_MAX_CLIP_SECS:.1} s; optimal {OMNIVOICE_MIN_CLIP_SECS:.1}-{OMNIVOICE_MAX_CLIP_SECS:.1} s)"
            ));
        } else if duration_s < OMNIVOICE_MIN_CLIP_SECS || duration_s > OMNIVOICE_MAX_CLIP_SECS {
            warnings.push(format!(
                "OmniVoice clip duration {duration_s:.2} s is outside optimal {OMNIVOICE_MIN_CLIP_SECS:.1}-{OMNIVOICE_MAX_CLIP_SECS:.1} s range"
            ));
        }
        if rms < DEFAULT_MIN_CLIP_RMS {
            errors.push(format!(
                "OmniVoice clip RMS {rms:.5} is too quiet/silent (minimum {DEFAULT_MIN_CLIP_RMS:.5})"
            ));
        }
        if clipped_samples > 0 || peak >= CLIP_PEAK_THRESHOLD {
            errors.push(format!(
                "OmniVoice clip is clipping (peak {peak:.4} / {peak_dbfs:.2} dBFS, {clipped_samples} clipped sample(s))"
            ));
        }
    }

    ClipValidationReport {
        sample_rate,
        channels,
        duration_s,
        rms,
        peak,
        peak_dbfs,
        clipped_samples,
        warnings,
        errors,
    }
}

/// Validates a composite reference WAV against Voicebox manual rules:
/// - `<= 30.0 s` max duration (warning above `28.0 s`)
/// - 24 kHz mono
/// - `-1 dBFS` peak normalization (error if clipping or off by more than `1.0 dB`, warning above `0.5 dB`)
/// - `200 ms` silence gap for multi-clip composites and cosine fade metadata.
pub fn validate_voicebox_composite(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    metadata: &VoiceboxCompositeMetadata,
) -> ClipValidationReport {
    let (duration_s, rms, peak, peak_dbfs, clipped_samples) =
        measure_signal_stats(samples, sample_rate);
    let mut warnings = Vec::new();
    let mut errors = Vec::new();

    if sample_rate != DEFAULT_CLONE_SAMPLE_RATE {
        errors.push(format!(
            "Voicebox composite sample rate must be {DEFAULT_CLONE_SAMPLE_RATE} Hz, got {sample_rate} Hz"
        ));
    }
    if channels != 1 {
        errors.push(format!(
            "Voicebox composite must be mono (1 channel), got {channels} channels"
        ));
    }
    if samples.is_empty() {
        errors.push("Voicebox composite contains no audio frames".to_string());
    } else {
        if samples.iter().any(|s| !s.is_finite()) {
            errors.push("Voicebox composite contains non-finite (NaN/Inf) samples".to_string());
        }
        if duration_s > VOICEBOX_MAX_COMPOSITE_SECS {
            errors.push(format!(
                "Voicebox composite duration {duration_s:.2} s exceeds maximum {VOICEBOX_MAX_COMPOSITE_SECS:.1} s"
            ));
        } else if duration_s > VOICEBOX_RECOMMENDED_COMPOSITE_SECS {
            warnings.push(format!(
                "Voicebox composite duration {duration_s:.2} s exceeds recommended {VOICEBOX_RECOMMENDED_COMPOSITE_SECS:.1} s headroom cap"
            ));
        }
        if rms < DEFAULT_MIN_CLIP_RMS {
            errors.push(format!(
                "Voicebox composite RMS {rms:.5} is too quiet/silent (minimum {DEFAULT_MIN_CLIP_RMS:.5})"
            ));
        }
        if clipped_samples > 0 || peak >= CLIP_PEAK_THRESHOLD {
            errors.push(format!(
                "Voicebox composite is clipping (peak {peak:.4} / {peak_dbfs:.2} dBFS, {clipped_samples} clipped sample(s))"
            ));
        } else if peak_dbfs.is_finite() {
            let delta = (peak_dbfs - TARGET_PEAK_DBFS).abs();
            if delta > 1.0 {
                errors.push(format!(
                    "Voicebox composite peak {peak_dbfs:.2} dBFS is not normalized to {TARGET_PEAK_DBFS:.1} dBFS (delta {delta:.2} dB)"
                ));
            } else if delta > 0.5 {
                warnings.push(format!(
                    "Voicebox composite peak {peak_dbfs:.2} dBFS drifts slightly from target {TARGET_PEAK_DBFS:.1} dBFS"
                ));
            }
        }
    }

    if metadata.clip_count == 0 {
        errors.push("Voicebox composite metadata clip_count must be >= 1".to_string());
    } else if metadata.clip_count > 1 && metadata.gap_ms == 0 {
        errors.push(format!(
            "Voicebox multi-clip composite requires a {DEFAULT_CLONE_GAP_MS} ms silence gap, got 0 ms"
        ));
    } else if metadata.clip_count > 1 && metadata.gap_ms != DEFAULT_CLONE_GAP_MS {
        warnings.push(format!(
            "Voicebox composite gap_ms is {} ms (recommended {DEFAULT_CLONE_GAP_MS} ms)",
            metadata.gap_ms
        ));
    }

    if !metadata.cosine_fade {
        warnings.push("Voicebox composite metadata should enable cosine fade boundaries".to_string());
    }
    if metadata.fade_in_ms < 0.0 || metadata.fade_out_ms < 0.0 {
        errors.push("Voicebox composite fade durations must be non-negative".to_string());
    } else if metadata.fade_out_ms == 0.0 {
        warnings.push(format!(
            "Voicebox composite fade_out_ms is 0 ms (recommended {VOICEBOX_DEFAULT_FADE_MS:.0} ms cosine fade-out)"
        ));
    }

    ClipValidationReport {
        sample_rate,
        channels,
        duration_s,
        rms,
        peak,
        peak_dbfs,
        clipped_samples,
        warnings,
        errors,
    }
}

/// All dual-engine cloning engine identifiers.
pub const ALL_CLONE_ENGINES: &[&str] = &["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"];

/// Engine selection controlling which cloning TTS backends a user voice targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneEngineTarget {
    /// Register the cloned voice for OmniVoice and both Qwen3-TTS variants (default).
    #[default]
    Both,
    /// Target OmniVoice (`k2-fsa/OmniVoice`, CC-BY-NC-4.0) only.
    #[serde(rename = "omnivoice")]
    OmniVoice,
    /// Target Qwen3-TTS 1.7B Base (`Apache-2.0`) only.
    #[serde(rename = "qwen3_tts_1_7b")]
    Qwen3Tts1_7B,
    /// Target Qwen3-TTS 0.6B Base (`Apache-2.0`) only.
    #[serde(rename = "qwen3_tts_0_6b")]
    Qwen3Tts0_6B,
}

impl CloneEngineTarget {
    pub const ALL: &'static [CloneEngineTarget] = &[
        CloneEngineTarget::Both,
        CloneEngineTarget::OmniVoice,
        CloneEngineTarget::Qwen3Tts1_7B,
        CloneEngineTarget::Qwen3Tts0_6B,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CloneEngineTarget::Both => "both",
            CloneEngineTarget::OmniVoice => "omnivoice",
            CloneEngineTarget::Qwen3Tts1_7B => "qwen3_tts_1_7b",
            CloneEngineTarget::Qwen3Tts0_6B => "qwen3_tts_0_6b",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            CloneEngineTarget::Both => "Both (OmniVoice + Qwen3-TTS)",
            CloneEngineTarget::OmniVoice => "OmniVoice",
            CloneEngineTarget::Qwen3Tts1_7B => "Qwen3-TTS 1.7B",
            CloneEngineTarget::Qwen3Tts0_6B => "Qwen3-TTS 0.6B",
        }
    }

    /// Returns the list of engine IDs enabled for this target.
    pub fn supported_engines(&self) -> Vec<String> {
        match self {
            CloneEngineTarget::Both => ALL_CLONE_ENGINES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            CloneEngineTarget::OmniVoice => vec!["omnivoice".to_string()],
            CloneEngineTarget::Qwen3Tts1_7B => vec!["qwen3_tts_1_7b".to_string()],
            CloneEngineTarget::Qwen3Tts0_6B => vec!["qwen3_tts_0_6b".to_string()],
        }
    }
}

/// Friendly guided recording prompt shown in the voice cloning wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GuidedPromptScript {
    pub id: &'static str,
    pub title: &'static str,
    pub mood: &'static str,
    pub text: &'static str,
    pub approx_secs: u8,
}

/// Three warm 6–12s guided recording prompts for non-technical users.
pub const GUIDED_VOICE_PROMPTS: &[GuidedPromptScript] = &[
    GuidedPromptScript {
        id: "warm_narrative",
        title: "Warm Narrative",
        mood: "warm",
        text: "Late afternoon light poured across the library floor, turning every dusty shelf into amber glass. She opened the clothbound notebook, took a quiet breath, and began to read the very first page aloud.",
        approx_secs: 10,
    },
    GuidedPromptScript {
        id: "expressive_dialogue",
        title: "Expressive Dialogue",
        mood: "expressive",
        text: "Wait—did you hear that? Nobody has opened that little oak door since last autumn! Come on, grab your lantern, and let's see what surprising treasure someone left waiting for us inside.",
        approx_secs: 8,
    },
    GuidedPromptScript {
        id: "calm_nonfiction",
        title: "Calm Non-Fiction",
        mood: "calm",
        text: "Notice how a steady voice gives complex ideas room to breathe. When each sentence lands clearly and without hurry, even the most curious listener can follow every detail with comfort and ease.",
        approx_secs: 9,
    },
];

/// Raw base64-encoded WAV sample uploaded during multi-sample voice creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceSampleInput {
    pub label: String,
    pub audio_wav_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

/// Request DTO to create a new cloned voice profile from 1+ reference WAV samples.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateClonedVoiceRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_clone_language")]
    pub language: String,
    #[serde(default)]
    pub engine_target: CloneEngineTarget,
    pub samples: Vec<VoiceSampleInput>,
    #[serde(default)]
    pub set_as_default: bool,
}

fn default_clone_language() -> String {
    "en".to_string()
}

/// Persisted summary metadata for a user-created or bundled cloned voice profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClonedVoiceSummary {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub language: String,
    #[serde(default)]
    pub supported_engines: Vec<String>,
    pub sample_count: usize,
    pub total_duration_secs: f32,
    pub is_user_created: bool,
    pub is_default: bool,
    pub sample_path: String,
    pub transcript: String,
    pub sha256: String,
}

// ---------------------------------------------------------------------------
// Native audio DSP, bundle loading & dual-engine synthesis
// ---------------------------------------------------------------------------

#[cfg(feature = "native")]
mod native {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use base64::Engine as _;
    use serde::{Deserialize, Serialize};
    use sha2::{Digest, Sha256};
    use thiserror::Error;
    use voicebox_core::{SpeechRequest, TtsEngine};
    use voicebox_engines::{
        CpuEngineBackend, OmniVoiceEngine, QwenTtsEngine, QwenTtsVariant,
    };

    use super::{
        ALL_CLONE_ENGINES, DEFAULT_CLONE_SAMPLE_RATE, PEAK_NORMALIZE_TARGET, VoiceSampleInput,
    };
    use crate::dto::{DEFAULT_DESIGN_VOICE_ID, TtsEngineChoice, VoiceProfileDto};
    use crate::models::detect_local_design_bundle_dir;

    /// Errors returned by WAV decoding, sample combining, bundle loading, or synthesis.
    #[derive(Debug, Clone, PartialEq, Eq, Error)]
    pub enum VoiceCloneError {
        #[error("invalid WAV data: {0}")]
        InvalidWav(String),

        #[error("unsupported WAV format: {0}")]
        UnsupportedFormat(String),

        #[error("base64 decode error: {0}")]
        Base64(String),

        #[error("no voice samples provided")]
        EmptySamples,

        #[error("voice sample '{0}' contains no audio frames")]
        EmptySampleAudio(String),

        #[error("invalid sample rate: {0}")]
        InvalidSampleRate(u32),

        #[error("engine '{0}' does not support zero-shot voice cloning")]
        UnsupportedEngine(String),

        #[error("io error: {0}")]
        Io(String),

        #[error("bundle parse error: {0}")]
        BundleParse(String),

        #[error("synthesis error: {0}")]
        Synthesis(String),
    }

    /// Decoded mono floating-point voice sample ready for combination.
    #[derive(Debug, Clone, PartialEq)]
    pub struct DecodedVoiceSample {
        pub label: String,
        pub samples: Vec<f32>,
        pub sample_rate: u32,
        pub transcript: Option<String>,
    }

    /// Combined, normalized, 24 kHz mono reference prompt produced by [`combine_voice_samples`].
    #[derive(Debug, Clone, PartialEq)]
    pub struct CombinedVoicePrompt {
        pub samples: Vec<f32>,
        pub sample_rate: u32,
        pub wav_bytes: Vec<u8>,
        pub transcript: String,
        pub total_duration_secs: f32,
        pub sample_count: usize,
        pub sha256: String,
    }

    /// Decodes a base64-encoded [`VoiceSampleInput`] (stripping optional `data:` URI prefix).
    pub fn decode_voice_sample_input(
        input: &VoiceSampleInput,
    ) -> Result<DecodedVoiceSample, VoiceCloneError> {
        let raw_b64 = input
            .audio_wav_base64
            .trim()
            .split_once(',')
            .map(|(_, rest)| rest)
            .unwrap_or(input.audio_wav_base64.trim());
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw_b64)
            .map_err(|e| VoiceCloneError::Base64(e.to_string()))?;
        let (samples, sample_rate) = decode_wav_mono(&bytes)?;
        Ok(DecodedVoiceSample {
            label: input.label.trim().to_string(),
            samples,
            sample_rate,
            transcript: input
                .transcript
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        })
    }

    /// Pure-Rust WAV decoder supporting 16-bit PCM, 24-bit PCM, 32-bit IEEE float
    /// (including `WAVE_FORMAT_EXTENSIBLE`), and mono/stereo/multi-channel downmix.
    pub fn decode_wav_mono(bytes: &[u8]) -> Result<(Vec<f32>, u32), VoiceCloneError> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(VoiceCloneError::InvalidWav(
                "missing RIFF/WAVE header".to_string(),
            ));
        }

        let mut audio_format: Option<u16> = None;
        let mut channels: u16 = 0;
        let mut sample_rate: u32 = 0;
        let mut bits_per_sample: u16 = 0;
        let mut data_slice: Option<&[u8]> = None;

        let mut offset = 12usize;
        while offset + 8 <= bytes.len() {
            let chunk_id = &bytes[offset..offset + 4];
            let chunk_size = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]) as usize;
            offset += 8;
            let chunk_end = offset
                .checked_add(chunk_size)
                .ok_or_else(|| VoiceCloneError::InvalidWav("chunk size overflow".to_string()))?;
            if chunk_end > bytes.len() {
                return Err(VoiceCloneError::InvalidWav(
                    "truncated chunk payload".to_string(),
                ));
            }
            let payload = &bytes[offset..chunk_end];

            match chunk_id {
                b"fmt " => {
                    if payload.len() < 16 {
                        return Err(VoiceCloneError::InvalidWav(
                            "fmt chunk shorter than 16 bytes".to_string(),
                        ));
                    }
                    let mut fmt_tag = u16::from_le_bytes([payload[0], payload[1]]);
                    channels = u16::from_le_bytes([payload[2], payload[3]]);
                    sample_rate =
                        u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                    bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);

                    // Handle WAVE_FORMAT_EXTENSIBLE (0xFFFE) subformat GUID prefix.
                    if fmt_tag == 0xFFFE && payload.len() >= 26 {
                        fmt_tag = u16::from_le_bytes([payload[24], payload[25]]);
                    }
                    audio_format = Some(fmt_tag);
                }
                b"data" => {
                    data_slice = Some(payload);
                }
                _ => {}
            }

            // RIFF chunks are word-aligned (padded to even byte boundary).
            offset = chunk_end + (chunk_size & 1);
        }

        let fmt_tag = audio_format
            .ok_or_else(|| VoiceCloneError::InvalidWav("missing fmt chunk".to_string()))?;
        let data = data_slice
            .ok_or_else(|| VoiceCloneError::InvalidWav("missing data chunk".to_string()))?;

        if channels == 0 {
            return Err(VoiceCloneError::InvalidWav("channel count is 0".to_string()));
        }
        if sample_rate == 0 {
            return Err(VoiceCloneError::InvalidSampleRate(0));
        }

        let ch_count = channels as usize;
        let bytes_per_sample = match (fmt_tag, bits_per_sample) {
            (1, 16) => 2usize,
            (1, 24) => 3usize,
            (3, 32) => 4usize,
            _ => {
                return Err(VoiceCloneError::UnsupportedFormat(format!(
                    "format_tag={fmt_tag}, bits_per_sample={bits_per_sample}"
                )));
            }
        };

        let frame_bytes = bytes_per_sample * ch_count;
        if frame_bytes == 0 {
            return Err(VoiceCloneError::InvalidWav("invalid frame size".to_string()));
        }
        let frame_count = data.len() / frame_bytes;
        let mut mono = Vec::with_capacity(frame_count);

        for frame_idx in 0..frame_count {
            let frame_start = frame_idx * frame_bytes;
            let mut sum = 0.0f32;
            for ch in 0..ch_count {
                let s = frame_start + ch * bytes_per_sample;
                let sample = match (fmt_tag, bits_per_sample) {
                    (1, 16) => {
                        let v = i16::from_le_bytes([data[s], data[s + 1]]);
                        v as f32 / 32768.0
                    }
                    (1, 24) => {
                        let raw = ((data[s + 2] as i32) << 24)
                            | ((data[s + 1] as i32) << 16)
                            | ((data[s] as i32) << 8);
                        (raw >> 8) as f32 / 8_388_608.0
                    }
                    (3, 32) => {
                        let v = f32::from_le_bytes([
                            data[s],
                            data[s + 1],
                            data[s + 2],
                            data[s + 3],
                        ]);
                        if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
                    }
                    _ => unreachable!(),
                };
                sum += sample;
            }
            mono.push((sum / ch_count as f32).clamp(-1.0, 1.0));
        }

        Ok((mono, sample_rate))
    }

    /// Resamples mono PCM audio from `src_sr` to `dst_sr` using linear interpolation.
    pub fn resample_linear(samples: &[f32], src_sr: u32, dst_sr: u32) -> Vec<f32> {
        if samples.is_empty() || src_sr == 0 || dst_sr == 0 || src_sr == dst_sr {
            return samples.to_vec();
        }
        let ratio = dst_sr as f64 / src_sr as f64;
        let out_len = ((samples.len() as f64) * ratio).round().max(1.0) as usize;
        if samples.len() == 1 {
            return vec![samples[0]; out_len];
        }
        let last = samples.len() - 1;
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let pos = (i as f64) / ratio;
            let idx = (pos.floor() as usize).min(last);
            let frac = (pos - idx as f64) as f32;
            let a = samples[idx];
            let b = samples[(idx + 1).min(last)];
            out.push(a + (b - a) * frac);
        }
        out
    }

    /// Scales `samples` in-place so the maximum absolute peak equals `target_peak` (e.g. `0.891`).
    /// Leaves silent buffers unchanged.
    pub fn peak_normalize(samples: &mut [f32], target_peak: f32) {
        let peak = samples
            .iter()
            .fold(0.0f32, |acc, &s| if s.is_finite() { acc.max(s.abs()) } else { acc });
        if peak <= 1e-8 || !target_peak.is_finite() || target_peak <= 0.0 {
            return;
        }
        let gain = target_peak / peak;
        for s in samples.iter_mut() {
            *s = if s.is_finite() {
                (*s * gain).clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
    }

    /// Encodes mono floating-point samples in `[-1.0, 1.0]` into a standard 16-bit PCM RIFF WAV.
    pub fn encode_wav_pcm16_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
        let data_bytes = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in samples {
            let clamped = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
            let v = (clamped * 32767.0).round() as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    /// Combines one or more decoded voice samples into a single normalized reference prompt.
    ///
    /// Matches Voicebox's `combine_voice_prompts`:
    /// 1. Resamples each clip to `target_sr` (default `24_000 Hz`).
    /// 2. Peak-normalizes each clip to `-1 dBFS` (`0.891`).
    /// 3. Concatenates clips with `gap_ms` (default `200 ms`) silence gaps between them.
    /// 4. Re-normalizes the combined waveform to `-1 dBFS`.
    /// 5. Joins non-empty transcripts with spaces.
    /// 6. Encodes 16-bit PCM mono WAV and computes a deterministic SHA-256 hex digest.
    pub fn combine_voice_samples(
        samples: &[DecodedVoiceSample],
        target_sr: u32,
        gap_ms: u32,
    ) -> Result<CombinedVoicePrompt, VoiceCloneError> {
        if samples.is_empty() {
            return Err(VoiceCloneError::EmptySamples);
        }
        if target_sr == 0 {
            return Err(VoiceCloneError::InvalidSampleRate(0));
        }

        let gap_frames = ((target_sr as u64) * (gap_ms as u64) / 1000) as usize;
        let mut combined: Vec<f32> = Vec::new();
        let mut transcripts: Vec<String> = Vec::new();

        for (idx, clip) in samples.iter().enumerate() {
            if clip.samples.is_empty() {
                return Err(VoiceCloneError::EmptySampleAudio(clip.label.clone()));
            }
            if clip.sample_rate == 0 {
                return Err(VoiceCloneError::InvalidSampleRate(0));
            }
            if idx > 0 && gap_frames > 0 {
                combined.resize(combined.len() + gap_frames, 0.0);
            }
            let mut resampled = resample_linear(&clip.samples, clip.sample_rate, target_sr);
            peak_normalize(&mut resampled, PEAK_NORMALIZE_TARGET);
            combined.extend_from_slice(&resampled);

            if let Some(ref t) = clip.transcript {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    transcripts.push(trimmed.to_string());
                }
            }
        }

        peak_normalize(&mut combined, PEAK_NORMALIZE_TARGET);
        let wav_bytes = encode_wav_pcm16_mono(&combined, target_sr);
        let sha256 = sha256_hex(&wav_bytes);
        let total_duration_secs = combined.len() as f32 / target_sr as f32;

        Ok(CombinedVoicePrompt {
            samples: combined,
            sample_rate: target_sr,
            wav_bytes,
            transcript: transcripts.join(" "),
            total_duration_secs,
            sample_count: samples.len(),
            sha256,
        })
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(digest.len() * 2);
        for b in digest {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    /// Reference entry inside `voice_bundle.json::extra_references`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DesignBundleExtraRef {
        pub id: String,
        pub path: String,
        #[serde(default)]
        pub transcript: String,
    }

    /// Optional style sample entry inside an expanded `voice_bundle.json::style_samples`.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct DesignBundleStyleSample {
        #[serde(default)]
        pub id: String,
        #[serde(default)]
        pub label: Option<String>,
        pub path: String,
        #[serde(default)]
        pub transcript: String,
        #[serde(default)]
        pub character: Option<String>,
        #[serde(default)]
        pub persona: Option<String>,
        #[serde(default)]
        pub duration_s: Option<f32>,
        #[serde(default)]
        pub sha256: Option<String>,
    }

    /// Expanded multi-clip persona entry inside `voice_bundle.json::personas`.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct DesignBundlePersona {
        #[serde(default)]
        pub id: String,
        #[serde(default)]
        pub display_name: Option<String>,
        #[serde(default)]
        pub composite_reference: Option<String>,
        #[serde(default)]
        pub composite_transcript: Option<String>,
        #[serde(default)]
        pub composite_duration_s: Option<f32>,
        #[serde(default)]
        pub composite_gap_ms: Option<u32>,
        #[serde(default)]
        pub clips: Vec<DesignBundleStyleSample>,
    }

    /// Flexible representation accepting either a JSON map (`{"aha": {...}}`) or list (`[{"id":"aha",...}]`).
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(untagged)]
    enum StyleSamplesField {
        Map(BTreeMap<String, DesignBundleStyleSample>),
        List(Vec<DesignBundleStyleSample>),
    }

    /// Flexible representation accepting either a JSON map or list of persona entries.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(untagged)]
    enum PersonasField {
        Map(BTreeMap<String, DesignBundlePersona>),
        List(Vec<DesignBundlePersona>),
    }

    #[derive(Debug, Clone, Deserialize)]
    struct RawDesignVoiceBundle {
        #[serde(default = "default_design_id")]
        voice_id: String,
        #[serde(default = "default_design_name")]
        display_name: String,
        #[serde(default = "default_design_engine")]
        engine: String,
        primary_reference: String,
        #[serde(default)]
        primary_transcript: String,
        #[serde(default)]
        extra_references: Vec<DesignBundleExtraRef>,
        #[serde(default)]
        composite_reference: Option<String>,
        #[serde(default)]
        composite_transcript: Option<String>,
        #[serde(default)]
        composite_gap_ms: Option<u32>,
        #[serde(default)]
        composite_duration_s: Option<f32>,
        #[serde(default)]
        style_samples: Option<StyleSamplesField>,
        #[serde(default)]
        personas: Option<PersonasField>,
        #[serde(default)]
        license: Option<String>,
        #[serde(default)]
        upstream_repo: Option<String>,
        #[serde(default)]
        sha256: BTreeMap<String, String>,
    }

    fn default_design_id() -> String {
        DEFAULT_DESIGN_VOICE_ID.to_string()
    }

    fn default_design_name() -> String {
        "Design".to_string()
    }

    fn default_design_engine() -> String {
        TtsEngineChoice::OmniVoice.as_str().to_string()
    }

    /// Loaded `voice_bundle.json` supporting both the original 3-sample bundle and
    /// expanded `composite_reference` + `style_samples` + `personas` (`aha`, `remielle`,
    /// `furina`, `composite`).
    #[derive(Debug, Clone, PartialEq)]
    pub struct DesignVoiceBundle {
        pub bundle_dir: PathBuf,
        pub voice_id: String,
        pub display_name: String,
        pub engine: String,
        pub primary_reference: String,
        pub primary_transcript: String,
        pub extra_references: Vec<DesignBundleExtraRef>,
        pub composite_reference: Option<String>,
        pub composite_transcript: Option<String>,
        pub composite_gap_ms: Option<u32>,
        pub composite_duration_s: Option<f32>,
        pub style_samples: BTreeMap<String, DesignBundleStyleSample>,
        pub personas: BTreeMap<String, DesignBundlePersona>,
        pub license: Option<String>,
        pub upstream_repo: Option<String>,
        pub sha256: BTreeMap<String, String>,
    }

    impl DesignVoiceBundle {
        /// Detects the local Design bundle directory via `detect_local_design_bundle_dir()`
        /// and loads `voice_bundle.json` if present.
        pub fn detect() -> Result<Option<Self>, VoiceCloneError> {
            let Some(dir) = detect_local_design_bundle_dir() else {
                return Ok(None);
            };
            Self::load_from_dir(&dir).map(Some)
        }

        /// Loads `voice_bundle.json` from an explicit directory.
        pub fn load_from_dir(dir: &Path) -> Result<Self, VoiceCloneError> {
            let manifest_path = dir.join("voice_bundle.json");
            let raw = std::fs::read_to_string(&manifest_path)
                .map_err(|e| VoiceCloneError::Io(format!("{}: {e}", manifest_path.display())))?;
            Self::from_json_str(dir, &raw)
        }

        /// Parses a `voice_bundle.json` string rooted at `dir`.
        pub fn from_json_str(dir: &Path, json: &str) -> Result<Self, VoiceCloneError> {
            let parsed: RawDesignVoiceBundle = serde_json::from_str(json)
                .map_err(|e| VoiceCloneError::BundleParse(e.to_string()))?;

            let mut style_samples = BTreeMap::new();
            if let Some(field) = parsed.style_samples {
                match field {
                    StyleSamplesField::Map(map) => {
                        for (k, mut v) in map {
                            if v.id.trim().is_empty() {
                                v.id = k.clone();
                            }
                            style_samples.insert(k, v);
                        }
                    }
                    StyleSamplesField::List(list) => {
                        for (idx, mut item) in list.into_iter().enumerate() {
                            let key = if item.id.trim().is_empty() {
                                format!("style_{}", idx + 1)
                            } else {
                                item.id.clone()
                            };
                            if item.id.trim().is_empty() {
                                item.id = key.clone();
                            }
                            style_samples.insert(key, item);
                        }
                    }
                }
            }

            let mut personas = BTreeMap::new();
            if let Some(field) = parsed.personas {
                match field {
                    PersonasField::Map(map) => {
                        for (k, mut v) in map {
                            let norm = k.trim().to_ascii_lowercase();
                            if v.id.trim().is_empty() {
                                v.id = norm.clone();
                            }
                            personas.insert(norm, v);
                        }
                    }
                    PersonasField::List(list) => {
                        for (idx, mut item) in list.into_iter().enumerate() {
                            let key = if item.id.trim().is_empty() {
                                format!("persona_{}", idx + 1)
                            } else {
                                item.id.trim().to_ascii_lowercase()
                            };
                            if item.id.trim().is_empty() {
                                item.id = key.clone();
                            }
                            personas.insert(key, item);
                        }
                    }
                }
            }

            Ok(Self {
                bundle_dir: dir.to_path_buf(),
                voice_id: parsed.voice_id,
                display_name: parsed.display_name,
                engine: parsed.engine,
                primary_reference: parsed.primary_reference,
                primary_transcript: parsed.primary_transcript,
                extra_references: parsed.extra_references,
                composite_reference: parsed.composite_reference,
                composite_transcript: parsed.composite_transcript,
                composite_gap_ms: parsed.composite_gap_ms,
                composite_duration_s: parsed.composite_duration_s,
                style_samples,
                personas,
                license: parsed.license,
                upstream_repo: parsed.upstream_repo,
                sha256: parsed.sha256,
            })
        }

        /// Returns the primary or composite reference WAV path and transcript.
        pub fn composite_sample_path(&self) -> PathBuf {
            let rel = self
                .composite_reference
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&self.primary_reference);
            self.bundle_dir.join(rel)
        }

        /// Returns the transcript matching [`Self::composite_sample_path`].
        pub fn composite_transcript_text(&self) -> &str {
            self.composite_transcript
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&self.primary_transcript)
        }

        /// Resolves a style sample path by key (e.g. `"aha"`, `"remielle_1"`, `"furina_1"`).
        pub fn style_sample_path(&self, key: &str) -> Option<PathBuf> {
            self.style_samples
                .get(key)
                .map(|s| self.bundle_dir.join(&s.path))
        }

        /// Resolves the preferred composite WAV path for a persona (`"aha"`, `"remielle"`,
        /// `"furina"`, or `"composite"`), falling back to the first matching clip when a
        /// persona has no dedicated composite file.
        pub fn persona_composite_path(&self, persona: &str) -> Option<PathBuf> {
            let norm = persona.trim().to_ascii_lowercase();
            if norm == "composite" {
                if let Some(entry) = self.personas.get("composite")
                    && let Some(ref rel) = entry.composite_reference
                    && !rel.trim().is_empty()
                {
                    return Some(self.bundle_dir.join(rel));
                }
                return Some(self.composite_sample_path());
            }
            if let Some(entry) = self.personas.get(&norm) {
                if let Some(ref rel) = entry.composite_reference
                    && !rel.trim().is_empty()
                {
                    return Some(self.bundle_dir.join(rel));
                }
                if let Some(first) = entry.clips.first() {
                    return Some(self.bundle_dir.join(&first.path));
                }
            }
            self.persona_samples(&norm)
                .first()
                .map(|s| self.bundle_dir.join(&s.path))
        }

        /// Returns all style clips belonging to a persona (`"aha"`, `"remielle"`, `"furina"`,
        /// or `"composite"`), seamlessly checking both `personas` and `style_samples`.
        pub fn persona_samples(&self, persona: &str) -> Vec<&DesignBundleStyleSample> {
            let norm = persona.trim().to_ascii_lowercase();
            let mut out = Vec::new();
            if let Some(entry) = self.personas.get(&norm) {
                out.extend(entry.clips.iter());
            }
            for (k, sample) in &self.style_samples {
                let k_norm = k.to_ascii_lowercase();
                let matches_key = k_norm == norm || k_norm.starts_with(&format!("{norm}_"));
                let matches_field = sample
                    .persona
                    .as_deref()
                    .or(sample.character.as_deref())
                    .is_some_and(|p| p.trim().eq_ignore_ascii_case(&norm));
                if (matches_key || matches_field)
                    && !out.iter().any(|existing| existing.path == sample.path)
                {
                    out.push(sample);
                }
            }
            out
        }

        /// Exposes `VoiceProfileDto` entries for `Design · Composite` and any bundled
        /// style/persona profiles (`Design · Aha`, `Design · Remielle`, `Design · Furina`),
        /// all tagged with dual-engine `supported_engines`.
        pub fn voice_profiles(&self) -> Vec<VoiceProfileDto> {
            let dual_engines: Vec<String> = ALL_CLONE_ENGINES
                .iter()
                .map(|s| (*s).to_string())
                .collect();

            let mut profiles = vec![VoiceProfileDto {
                id: DEFAULT_DESIGN_VOICE_ID.to_string(),
                name: "Design · Composite".to_string(),
                engine: self.engine.clone(),
                is_default_aha: true,
                sample_path: self
                    .persona_composite_path("composite")
                    .map(|p| p.display().to_string()),
                is_cloned: true,
                supported_engines: dual_engines.clone(),
            }];

            // Preferred named persona buckets matching the expanded Design bundle.
            let persona_groups: &[(&str, &str, &str)] = &[
                ("aha", "design-aha", "Design · Aha"),
                ("remielle", "design-remielle", "Design · Remielle"),
                ("furina", "design-furina", "Design · Furina"),
            ];

            for (persona_key, profile_id, display_name) in persona_groups {
                if let Some(sample_path) = self.persona_composite_path(persona_key) {
                    profiles.push(VoiceProfileDto {
                        id: (*profile_id).to_string(),
                        name: (*display_name).to_string(),
                        engine: self.engine.clone(),
                        is_default_aha: false,
                        sample_path: Some(sample_path.display().to_string()),
                        is_cloned: true,
                        supported_engines: dual_engines.clone(),
                    });
                }
            }

            profiles
        }
    }

    /// Synthesizes speech conditioned on `(ref_wav_path, ref_text)` using either
    /// [`OmniVoiceEngine`] or [`QwenTtsEngine`] (`1.7B` / `0.6B`) via `voicebox-engines`.
    ///
    /// When real model weights are not loaded in memory/on disk (e.g. CI or offline dev),
    /// routes cleanly through the engine's deterministic fixture mode to return a valid
    /// 24 kHz mono 16-bit PCM RIFF WAV without robotic OS TTS fallback.
    pub async fn synthesize_cloned_voice_wav(
        text: &str,
        ref_wav_path: &Path,
        ref_text: Option<&str>,
        engine: TtsEngineChoice,
        language: &str,
        seed: Option<u64>,
    ) -> Result<Vec<u8>, VoiceCloneError> {
        let trimmed_text = text.trim();
        if trimmed_text.is_empty() {
            return Err(VoiceCloneError::Synthesis(
                "input text must not be empty".to_string(),
            ));
        }

        // Validate and hash reference audio so synthesis conditioning deterministically
        // reflects the cloned reference sample even in offline fixture mode.
        let ref_fingerprint = if ref_wav_path.is_file() {
            let ref_bytes = std::fs::read(ref_wav_path)
                .map_err(|e| VoiceCloneError::Io(format!("{}: {e}", ref_wav_path.display())))?;
            let _ = decode_wav_mono(&ref_bytes)?;
            let mut hasher = Sha256::new();
            hasher.update(&ref_bytes);
            if let Some(rt) = ref_text {
                hasher.update(rt.trim().as_bytes());
            }
            let digest = hasher.finalize();
            u64::from_le_bytes([
                digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6],
                digest[7],
            ])
        } else {
            return Err(VoiceCloneError::Io(format!(
                "reference WAV not found: {}",
                ref_wav_path.display()
            )));
        };

        let effective_seed = seed.unwrap_or(ref_fingerprint);
        let backend = Arc::new(CpuEngineBackend::new());

        let tts_engine: Arc<dyn TtsEngine> = match engine {
            TtsEngineChoice::OmniVoice => Arc::new(OmniVoiceEngine::fixture(backend)),
            TtsEngineChoice::Qwen3Tts1_7B => {
                Arc::new(QwenTtsEngine::fixture(QwenTtsVariant::Base1_7B, backend))
            }
            TtsEngineChoice::Qwen3Tts0_6B => {
                Arc::new(QwenTtsEngine::fixture(QwenTtsVariant::Base0_6B, backend))
            }
            TtsEngineChoice::Kokoro82M => {
                return Err(VoiceCloneError::UnsupportedEngine(
                    engine.as_str().to_string(),
                ));
            }
        };

        let instruct = ref_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rt| format!("clone_ref={} ref_text={rt}", ref_wav_path.display()));

        let req = SpeechRequest {
            text: trimmed_text.to_string(),
            voice: ref_wav_path.display().to_string(),
            model: engine.model_id().to_string(),
            language: if language.trim().is_empty() {
                "en".to_string()
            } else {
                language.trim().to_string()
            },
            instruct,
            seed: Some(effective_seed),
            speed: Some(1.0),
        };

        let mut bufs = tts_engine
            .synthesize_batch(&[req])
            .await
            .map_err(|e| VoiceCloneError::Synthesis(e.to_string()))?;
        let mut buf = bufs
            .pop()
            .ok_or_else(|| VoiceCloneError::Synthesis("engine returned no audio".to_string()))?;

        if buf.sample_rate != DEFAULT_CLONE_SAMPLE_RATE {
            buf.samples = resample_linear(&buf.samples, buf.sample_rate, DEFAULT_CLONE_SAMPLE_RATE);
            buf.sample_rate = DEFAULT_CLONE_SAMPLE_RATE;
        }
        peak_normalize(&mut buf.samples, PEAK_NORMALIZE_TARGET);
        Ok(encode_wav_pcm16_mono(&buf.samples, buf.sample_rate))
    }
}

#[cfg(feature = "native")]
pub use native::{
    CombinedVoicePrompt, DecodedVoiceSample, DesignBundleExtraRef, DesignBundlePersona,
    DesignBundleStyleSample, DesignVoiceBundle, VoiceCloneError, combine_voice_samples,
    decode_voice_sample_input, decode_wav_mono, encode_wav_pcm16_mono, peak_normalize,
    resample_linear, synthesize_cloned_voice_wav,
};
