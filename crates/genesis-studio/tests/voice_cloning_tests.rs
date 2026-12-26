use std::f32::consts::PI;

use base64::Engine as _;
use genesis_studio::dto::{DEFAULT_DESIGN_VOICE_ID, TtsEngineChoice, VoiceProfileDto};
use genesis_studio::voice_cloning::{
    CloneEngineTarget, CreateClonedVoiceRequest, DEFAULT_CLONE_GAP_MS, DEFAULT_CLONE_SAMPLE_RATE,
    DecodedVoiceSample, DesignVoiceBundle, GUIDED_VOICE_PROMPTS, PEAK_NORMALIZE_TARGET,
    VoiceSampleInput, VoiceboxCompositeMetadata, combine_voice_samples, decode_voice_sample_input,
    decode_wav_mono, synthesize_cloned_voice_wav, validate_omnivoice_clip,
    validate_voicebox_composite,
};
use tempfile::TempDir;

fn make_sine(freq_hz: f32, sample_rate: u32, duration_secs: f32, amp: f32) -> Vec<f32> {
    let n = (sample_rate as f32 * duration_secs) as usize;
    (0..n)
        .map(|i| amp * (2.0 * PI * freq_hz * i as f32 / sample_rate as f32).sin())
        .collect()
}

fn encode_wav_pcm16_stereo(left: &[f32], right: &[f32], sample_rate: u32) -> Vec<u8> {
    let frames = left.len().min(right.len());
    let data_bytes = (frames * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..frames {
        let l = (left[i].clamp(-1.0, 1.0) * 32767.0).round() as i16;
        let r = (right[i].clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

fn encode_wav_pcm24_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 3) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 3).to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
        let b = v.to_le_bytes();
        out.extend_from_slice(&[b[0], b[1], b[2]]);
    }
    out
}

fn encode_wav_f32_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[test]
fn dto_and_guided_prompts_contract() {
    assert_eq!(GUIDED_VOICE_PROMPTS.len(), 3);
    for prompt in GUIDED_VOICE_PROMPTS {
        assert!(!prompt.id.is_empty());
        assert!(!prompt.title.is_empty());
        assert!(!prompt.text.is_empty());
        assert!((6..=12).contains(&prompt.approx_secs));
    }

    assert_eq!(CloneEngineTarget::default(), CloneEngineTarget::Both);
    assert_eq!(
        CloneEngineTarget::Both.supported_engines(),
        vec!["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"]
    );
    assert_eq!(
        CloneEngineTarget::OmniVoice.supported_engines(),
        vec!["omnivoice"]
    );
    assert_eq!(
        CloneEngineTarget::Qwen3Tts1_7B.supported_engines(),
        vec!["qwen3_tts_1_7b"]
    );
    assert_eq!(
        CloneEngineTarget::Qwen3Tts0_6B.supported_engines(),
        vec!["qwen3_tts_0_6b"]
    );

    let json = serde_json::to_string(&CreateClonedVoiceRequest {
        name: "My Story Voice".into(),
        description: Some("Warm bedtime reader".into()),
        language: "en".into(),
        engine_target: CloneEngineTarget::Both,
        samples: vec![VoiceSampleInput {
            label: "Warm Narrative".into(),
            audio_wav_base64: "AAAA".into(),
            transcript: Some("Hello world.".into()),
        }],
        set_as_default: true,
    })
    .unwrap();
    let roundtrip: CreateClonedVoiceRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(roundtrip.engine_target, CloneEngineTarget::Both);
    assert!(roundtrip.set_as_default);

    let design = VoiceProfileDto::default_design();
    assert_eq!(
        design.supported_engines,
        vec!["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"]
    );
    let aha = VoiceProfileDto::default_aha();
    assert_eq!(
        aha.supported_engines,
        vec!["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"]
    );
}

#[test]
fn decode_wav_16bit_24bit_float_stereo_and_combine_determinism() {
    // 1. Stereo 16-bit PCM @ 48 kHz -> downmixes to mono & resamples to 24 kHz
    let left = make_sine(220.0, 48_000, 0.25, 0.4);
    let right = make_sine(220.0, 48_000, 0.25, 0.2);
    let stereo_wav = encode_wav_pcm16_stereo(&left, &right, 48_000);
    let (decoded_stereo, sr_s) = decode_wav_mono(&stereo_wav).expect("decode stereo 16-bit");
    assert_eq!(sr_s, 48_000);
    assert_eq!(decoded_stereo.len(), 12_000);
    let peak_s = decoded_stereo.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    assert!((peak_s - 0.3).abs() < 0.01, "expected downmix peak ~0.3, got {peak_s}");

    // 2. Mono 24-bit PCM @ 16 kHz
    let pcm24_src = make_sine(330.0, 16_000, 0.2, 0.5);
    let wav24 = encode_wav_pcm24_mono(&pcm24_src, 16_000);
    let (decoded_24, sr_24) = decode_wav_mono(&wav24).expect("decode 24-bit");
    assert_eq!(sr_24, 16_000);
    assert_eq!(decoded_24.len(), 3_200);

    // 3. Mono 32-bit IEEE float @ 24 kHz via base64 VoiceSampleInput with data URI prefix
    let f32_src = make_sine(440.0, 24_000, 0.3, 0.15);
    let wav_f32 = encode_wav_f32_mono(&f32_src, 24_000);
    let b64 = format!(
        "data:audio/wav;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&wav_f32)
    );
    let sample_f32 = decode_voice_sample_input(&VoiceSampleInput {
        label: "clip3".into(),
        audio_wav_base64: b64,
        transcript: Some(" Third clip transcript. ".into()),
    })
    .expect("decode base64 float WAV");

    let clips = vec![
        DecodedVoiceSample {
            label: "clip1".into(),
            samples: decoded_stereo,
            sample_rate: sr_s,
            transcript: Some("First clip.".into()),
        },
        DecodedVoiceSample {
            label: "clip2".into(),
            samples: decoded_24,
            sample_rate: sr_24,
            transcript: None,
        },
        sample_f32,
    ];

    let combined_a =
        combine_voice_samples(&clips, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
            .expect("combine a");
    let combined_b =
        combine_voice_samples(&clips, DEFAULT_CLONE_SAMPLE_RATE, DEFAULT_CLONE_GAP_MS)
            .expect("combine b");

    // Deterministic SHA-256 and exact sample length including two 200ms silence gaps (4800 * 2).
    assert_eq!(combined_a.sha256, combined_b.sha256);
    assert_eq!(combined_a.wav_bytes, combined_b.wav_bytes);
    assert_eq!(combined_a.sample_count, 3);
    assert_eq!(combined_a.sample_rate, 24_000);
    assert_eq!(combined_a.transcript, "First clip. Third clip transcript.");

    let expected_len = 6_000 + 4_800 + 4_800 + 4_800 + 7_200; // 0.25s + 0.2s + 0.2s + 0.2s + 0.3s
    assert_eq!(combined_a.samples.len(), expected_len);

    // Silence gap window between clip 1 and clip 2 is strictly zero.
    let gap = &combined_a.samples[6_000..10_800];
    assert!(gap.iter().all(|&s| s == 0.0), "expected silence gap");

    // Peak normalized to -1 dBFS (~0.891).
    let peak = combined_a.samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    assert!(
        (peak - PEAK_NORMALIZE_TARGET).abs() < 0.005,
        "expected peak ~{PEAK_NORMALIZE_TARGET}, got {peak}"
    );
    assert!(combined_a.wav_bytes.starts_with(b"RIFF"));
    assert_eq!(&combined_a.wav_bytes[8..12], b"WAVE");
}

#[test]
fn design_voice_bundle_original_and_expanded_style_samples() {
    let tmp = TempDir::new().unwrap();

    // Original 3-sample bundle (no composite_reference or style_samples).
    let orig_json = r#"{
        "voice_id": "design-omnivoice",
        "display_name": "Design",
        "engine": "omnivoice",
        "primary_reference": "samples/design_ref.wav",
        "primary_transcript": "The stars are already singing for us.",
        "extra_references": [
            {"id": "trick", "path": "samples/design_trick.wav", "transcript": "Close your eyes."},
            {"id": "vacation", "path": "samples/design_vacation.wav", "transcript": "One-minute break."}
        ]
    }"#;
    let orig = DesignVoiceBundle::from_json_str(tmp.path(), orig_json).expect("parse original");
    let orig_profiles = orig.voice_profiles();
    assert_eq!(orig_profiles.len(), 1);
    assert_eq!(orig_profiles[0].id, DEFAULT_DESIGN_VOICE_ID);
    assert_eq!(orig_profiles[0].name, "Design · Composite");
    assert_eq!(
        orig_profiles[0].supported_engines,
        vec!["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"]
    );

    // Expanded bundle with composite_reference + style_samples (aha, remielle_1, remielle_2, furina_1).
    let expanded_json = r#"{
        "voice_id": "design-omnivoice",
        "display_name": "Design",
        "engine": "omnivoice",
        "primary_reference": "samples/design_ref.wav",
        "primary_transcript": "Primary.",
        "composite_reference": "samples/design_composite.wav",
        "composite_transcript": "Composite transcript.",
        "style_samples": {
            "aha": {"path": "samples/aha.wav", "transcript": "Aha sample."},
            "remielle_1": {"path": "samples/remielle_1.wav", "transcript": "Remielle one."},
            "remielle_2": {"path": "samples/remielle_2.wav", "transcript": "Remielle two."},
            "furina_1": {"path": "samples/furina_1.wav", "transcript": "Furina one."}
        }
    }"#;
    let exp = DesignVoiceBundle::from_json_str(tmp.path(), expanded_json).expect("parse expanded");
    assert!(exp.composite_sample_path().ends_with("samples/design_composite.wav"));
    assert_eq!(exp.composite_transcript_text(), "Composite transcript.");
    let exp_profiles = exp.voice_profiles();
    let names: Vec<&str> = exp_profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Design · Composite",
            "Design · Aha",
            "Design · Remielle",
            "Design · Furina"
        ]
    );
    for p in &exp_profiles {
        assert_eq!(
            p.supported_engines,
            vec!["omnivoice", "qwen3_tts_1_7b", "qwen3_tts_0_6b"]
        );
    }
}

#[tokio::test]
async fn dual_engine_synthesis_omnivoice_qwen17b_qwen06b() {
    let tmp = TempDir::new().unwrap();
    let ref_path = tmp.path().join("ref.wav");
    let ref_pcm = make_sine(260.0, 24_000, 0.4, 0.5);
    let ref_wav = encode_wav_f32_mono(&ref_pcm, 24_000);
    std::fs::write(&ref_path, &ref_wav).unwrap();

    for engine in [
        TtsEngineChoice::OmniVoice,
        TtsEngineChoice::Qwen3Tts1_7B,
        TtsEngineChoice::Qwen3Tts0_6B,
    ] {
        let wav = synthesize_cloned_voice_wav(
            "Hello from the cloned audiobook narrator.",
            &ref_path,
            Some("Reference transcript."),
            engine,
            "en",
            Some(42),
        )
        .await
        .unwrap_or_else(|e| panic!("synthesis failed for {engine:?}: {e}"));

        assert!(wav.starts_with(b"RIFF"), "{engine:?} missing RIFF");
        assert_eq!(&wav[8..12], b"WAVE", "{engine:?} missing WAVE");
        let (decoded, sr) = decode_wav_mono(&wav).expect("decode synthesized WAV");
        assert_eq!(sr, 24_000, "{engine:?} sample rate");
        assert!(!decoded.is_empty(), "{engine:?} empty samples");
    }

    // Non-cloning engine rejected cleanly.
    let err = synthesize_cloned_voice_wav(
        "Should fail.",
        &ref_path,
        None,
        TtsEngineChoice::Kokoro82M,
        "en",
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("does not support"));
}

#[test]
fn omnivoice_clip_validator_enforces_rate_mono_duration_rms_and_peak() {
    // Optimal 5.0 s 24 kHz mono sine @ 0.5 peak.
    let good = make_sine(240.0, 24_000, 5.0, 0.5);
    let report = validate_omnivoice_clip(&good, 24_000, 1);
    assert!(report.is_valid(), "expected valid: {:?}", report.errors);
    assert!(report.is_optimal(), "expected optimal: {:?}", report.warnings);

    // Outside optimal 3-10 s but inside hard 1-15 s -> warning, still valid.
    let short_warn = make_sine(240.0, 24_000, 2.0, 0.5);
    let r_short = validate_omnivoice_clip(&short_warn, 24_000, 1);
    assert!(r_short.is_valid());
    assert!(!r_short.is_optimal());
    assert!(r_short.warnings.iter().any(|w| w.contains("3.0-10.0")));

    let long_warn = make_sine(240.0, 24_000, 12.0, 0.5);
    let r_long = validate_omnivoice_clip(&long_warn, 24_000, 1);
    assert!(r_long.is_valid());
    assert!(!r_long.is_optimal());

    // Outside hard bounds -> error.
    let too_short = make_sine(240.0, 24_000, 0.5, 0.5);
    assert!(!validate_omnivoice_clip(&too_short, 24_000, 1).is_valid());
    let too_long = make_sine(240.0, 24_000, 16.0, 0.5);
    assert!(!validate_omnivoice_clip(&too_long, 24_000, 1).is_valid());

    // Wrong sample rate or channels -> error.
    assert!(!validate_omnivoice_clip(&good, 48_000, 1).is_valid());
    assert!(!validate_omnivoice_clip(&good, 24_000, 2).is_valid());

    // Silent RMS -> error.
    let silent = vec![0.0_f32; 24_000 * 5];
    let r_silent = validate_omnivoice_clip(&silent, 24_000, 1);
    assert!(!r_silent.is_valid());
    assert!(r_silent.errors.iter().any(|e| e.contains("RMS")));

    // Clipping peak -> error.
    let clipped = make_sine(240.0, 24_000, 5.0, 1.0);
    let r_clip = validate_omnivoice_clip(&clipped, 24_000, 1);
    assert!(!r_clip.is_valid());
    assert!(r_clip.errors.iter().any(|e| e.contains("clipping")));
}

#[test]
fn voicebox_composite_validator_enforces_cap_norm_gap_and_fade() {
    let meta = VoiceboxCompositeMetadata {
        clip_count: 3,
        gap_ms: DEFAULT_CLONE_GAP_MS,
        fade_in_ms: 15.0,
        fade_out_ms: 15.0,
        cosine_fade: true,
    };

    // Valid 24 s composite normalized to -1 dBFS (0.891).
    let good = make_sine(220.0, 24_000, 24.0, PEAK_NORMALIZE_TARGET);
    let r_good = validate_voicebox_composite(&good, 24_000, 1, &meta);
    assert!(r_good.is_valid(), "expected valid: {:?}", r_good.errors);
    assert!(r_good.is_optimal(), "expected optimal: {:?}", r_good.warnings);

    // 29 s -> headroom warning (>28 s, <=30 s).
    let headroom = make_sine(220.0, 24_000, 29.0, PEAK_NORMALIZE_TARGET);
    let r_headroom = validate_voicebox_composite(&headroom, 24_000, 1, &meta);
    assert!(r_headroom.is_valid());
    assert!(!r_headroom.is_optimal());

    // 31 s -> hard error (>30 s).
    let over_cap = make_sine(220.0, 24_000, 31.0, PEAK_NORMALIZE_TARGET);
    let r_over = validate_voicebox_composite(&over_cap, 24_000, 1, &meta);
    assert!(!r_over.is_valid());
    assert!(r_over.errors.iter().any(|e| e.contains("30.0")));

    // Unnormalized quiet peak (-10 dBFS) -> error.
    let quiet = make_sine(220.0, 24_000, 10.0, 0.3);
    assert!(!validate_voicebox_composite(&quiet, 24_000, 1, &meta).is_valid());

    // Multi-clip with 0 ms silence gap -> error.
    let bad_gap = VoiceboxCompositeMetadata {
        gap_ms: 0,
        ..meta.clone()
    };
    assert!(!validate_voicebox_composite(&good, 24_000, 1, &bad_gap).is_valid());

    // Disabled cosine fade -> warning.
    let no_fade = VoiceboxCompositeMetadata {
        cosine_fade: false,
        fade_out_ms: 0.0,
        ..meta
    };
    let r_nofade = validate_voicebox_composite(&good, 24_000, 1, &no_fade);
    assert!(r_nofade.is_valid());
    assert!(r_nofade.warnings.iter().any(|w| w.contains("cosine fade")));
}

#[test]
fn design_voice_bundle_loads_expanded_personas_and_multi_clips() {
    let tmp = TempDir::new().unwrap();
    let json = r#"{
        "voice_id": "design-omnivoice",
        "display_name": "Design",
        "engine": "omnivoice",
        "primary_reference": "samples/design_ref.wav",
        "primary_transcript": "Primary.",
        "composite_reference": "samples/design_composite.wav",
        "composite_transcript": "All personas composite.",
        "composite_gap_ms": 200,
        "composite_duration_s": 26.4,
        "style_samples": [
            {"id": "aha_1", "persona": "aha", "path": "samples/aha_1.wav", "duration_s": 6.2},
            {"id": "aha_2", "persona": "aha", "path": "samples/aha_2.wav", "duration_s": 5.8},
            {"id": "remielle_1", "path": "samples/remielle_1.wav", "duration_s": 7.1},
            {"id": "furina_1", "path": "samples/furina_1.wav", "duration_s": 8.0}
        ],
        "personas": {
            "aha": {
                "display_name": "Aha",
                "composite_reference": "samples/design_aha_composite.wav",
                "composite_duration_s": 21.5,
                "composite_gap_ms": 200,
                "clips": [
                    {"id": "aha_1", "path": "samples/aha_1.wav", "duration_s": 6.2}
                ]
            },
            "remielle": {
                "display_name": "Remielle",
                "composite_reference": "samples/design_remielle_composite.wav",
                "composite_duration_s": 24.0,
                "composite_gap_ms": 200
            },
            "furina": {
                "display_name": "Furina",
                "composite_reference": "samples/design_furina_composite.wav",
                "composite_duration_s": 23.2,
                "composite_gap_ms": 200
            },
            "composite": {
                "display_name": "Composite",
                "composite_reference": "samples/design_composite.wav",
                "composite_duration_s": 26.4,
                "composite_gap_ms": 200
            }
        }
    }"#;

    let bundle = DesignVoiceBundle::from_json_str(tmp.path(), json).expect("parse personas bundle");
    assert_eq!(bundle.composite_gap_ms, Some(200));
    assert_eq!(bundle.composite_duration_s, Some(26.4));
    assert_eq!(bundle.persona_samples("aha").len(), 2);
    assert_eq!(bundle.persona_samples("remielle").len(), 1);
    assert_eq!(bundle.persona_samples("furina").len(), 1);
    assert!(
        bundle
            .persona_composite_path("aha")
            .unwrap()
            .ends_with("samples/design_aha_composite.wav")
    );
    assert!(
        bundle
            .persona_composite_path("remielle")
            .unwrap()
            .ends_with("samples/design_remielle_composite.wav")
    );
    assert!(
        bundle
            .persona_composite_path("furina")
            .unwrap()
            .ends_with("samples/design_furina_composite.wav")
    );
    assert!(
        bundle
            .persona_composite_path("composite")
            .unwrap()
            .ends_with("samples/design_composite.wav")
    );
    let profiles = bundle.voice_profiles();
    assert_eq!(profiles.len(), 4);
    assert!(profiles[1].sample_path.as_deref().unwrap().ends_with("samples/design_aha_composite.wav"));
}
