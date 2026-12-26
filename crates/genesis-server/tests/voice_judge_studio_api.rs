#![deny(warnings)]

use std::fs;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_db::Library;
use genesis_server::studio_api::StudioManager;
use genesis_server::{AppState, build_router};
use genesis_studio::voice_cloning::encode_wav_pcm16_mono;
use genesis_studio::voice_judge::{
    VoiceJudgeBackend, VoiceJudgeConfig, voice_blind_pair_system_prompt, voice_judge_system_prompt,
};
use genesis_studio::{ChatMessage, StudioError};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

fn sine_samples(duration_s: f32, sample_rate: u32, peak: f32) -> Vec<f32> {
    let n = (duration_s * sample_rate as f32).round() as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / sample_rate as f32;
            (t * 2.0 * std::f32::consts::PI * 220.0).sin() * peak
        })
        .collect()
}

fn encode_stereo_wav_pcm16(mono: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (mono.len() * 4) as u32;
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
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in mono {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn setup_router(studio: StudioManager) -> (TempDir, Router) {
    let dir = tempfile::tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let state_dir = dir.path().join("state");
    fs::create_dir_all(&state_dir).expect("state dir");
    let library = Library::create(&lib_dir).await.expect("create library");
    let state = AppState::new(library, "Voice Judge Test")
        .with_state_dir(Some(state_dir))
        .with_studio_manager(Arc::new(studio));
    (dir, build_router(state))
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(val) = payload {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&val).expect("serialize payload"))
    } else {
        Body::empty()
    };
    let resp = router
        .clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("response");
    let status = resp.status();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

struct MockVoiceJudgeBackend {
    available_models: Vec<String>,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl VoiceJudgeBackend for MockVoiceJudgeBackend {
    async fn judge_json(
        &self,
        config: &VoiceJudgeConfig,
        messages: &[ChatMessage],
        _schema: &Value,
        _num_predict: u32,
    ) -> Result<String, StudioError> {
        self.calls.lock().expect("lock").push(config.judge_model.clone());
        let sys = &messages[0].content;
        if sys == &voice_blind_pair_system_prompt() {
            return Ok(json!({
                "winner": "a",
                "confidence": 0.87,
                "candidate_a_scores": {
                    "speaker_likeness": 5,
                    "emotional_range": 4,
                    "prosody_cadence": 4,
                    "pronunciation_intelligibility": 5,
                    "artifact_cleanliness": 5
                },
                "candidate_b_scores": {
                    "speaker_likeness": 3,
                    "emotional_range": 3,
                    "prosody_cadence": 4,
                    "pronunciation_intelligibility": 4,
                    "artifact_cleanliness": 4
                },
                "rationale": "Candidate A matched timbre and intelligibility more consistently."
            })
            .to_string());
        }
        assert_eq!(sys, &voice_judge_system_prompt());
        let is_gemma = config.judge_model.to_ascii_lowercase().contains("gemma");
        let sl = if is_gemma { 4 } else { 5 };
        Ok(json!({
            "scores": {
                "speaker_likeness": sl,
                "emotional_range": 4,
                "prosody_cadence": 4,
                "pronunciation_intelligibility": 5,
                "artifact_cleanliness": 4
            },
            "decision": "pass",
            "strengths": ["Clear vocal timbre"],
            "issues": [],
            "revisions": [
                {
                    "action": "adjust_fade",
                    "target": "remielle_1",
                    "rationale": "Soften trailing breath with 15 ms cosine fade.",
                    "priority": 2
                }
            ],
            "summary": format!("Mock cross-model verdict from {}", config.judge_model)
        })
        .to_string())
    }

    async fn is_model_loaded(&self, _model: &str, _ollama_url: &str) -> Result<bool, StudioError> {
        Ok(false)
    }

    async fn unload_model(&self, _model: &str, _ollama_url: &str) -> Result<(), StudioError> {
        Ok(())
    }

    async fn list_available_models(
        &self,
        _ollama_url: &str,
    ) -> Result<Option<Vec<String>>, StudioError> {
        Ok(Some(self.available_models.clone()))
    }
}

#[tokio::test]
async fn personas_endpoint_exposes_expanded_design_bundle_and_fallback() {
    let bundle_dir = tempfile::tempdir().expect("bundle dir");
    let manifest = json!({
        "voice_id": "design-omnivoice",
        "display_name": "Design",
        "engine": "omnivoice",
        "primary_reference": "samples/design_composite.wav",
        "primary_transcript": "Welcome to the library.",
        "composite_reference": "samples/design_composite.wav",
        "composite_transcript": "Composite reference line.",
        "composite_gap_ms": 200,
        "composite_duration_s": 24.4,
        "license": "CC-BY-NC-4.0",
        "upstream_repo": "tyler274/omnivoice-design",
        "style_samples": {
            "aha": {
                "id": "aha_1",
                "label": "Aha Warm",
                "path": "samples/aha_1.wav",
                "transcript": "Oh, what a splendid evening!",
                "persona": "aha",
                "duration_s": 6.2
            },
            "remielle_1": {
                "id": "remielle_1",
                "label": "Remielle Calm",
                "path": "samples/remielle_1.wav",
                "transcript": "Listen closely to the rain.",
                "persona": "remielle",
                "duration_s": 8.1
            },
            "furina_1": {
                "id": "furina_1",
                "label": "Furina Theatrical",
                "path": "samples/furina_1.wav",
                "transcript": "Behold the grand stage!",
                "persona": "furina",
                "duration_s": 11.5
            }
        },
        "personas": {
            "remielle": {
                "display_name": "Design · Remielle",
                "composite_reference": "samples/remielle_composite.wav",
                "composite_duration_s": 18.2,
                "composite_gap_ms": 200,
                "clips": [
                    {
                        "id": "remielle_2",
                        "label": "Remielle Poised",
                        "path": "samples/remielle_2.wav",
                        "transcript": "Turn the page gently.",
                        "duration_s": 9.9
                    }
                ]
            },
            "furina": {
                "display_name": "Design · Furina",
                "composite_reference": "samples/furina_composite.wav",
                "composite_duration_s": 29.1,
                "composite_gap_ms": 200
            }
        }
    });
    fs::write(
        bundle_dir.path().join("voice_bundle.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest bytes"),
    )
    .expect("write manifest");

    let studio = StudioManager::new(None).with_design_bundle_dir(bundle_dir.path().to_path_buf());
    let (_tmp, router) = setup_router(studio).await;

    let (status, body) = send_json(&router, Method::GET, "/api/studio/voice/personas", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["bundle_available"], true);
    assert_eq!(body["composite_gap_ms"], 200);
    assert_eq!(body["recommended_composite_secs"], 28.0);
    assert_eq!(body["max_composite_secs"], 30.0);

    let personas = body["personas"].as_array().expect("personas array");
    assert_eq!(personas.len(), 4);
    let keys: Vec<&str> = personas
        .iter()
        .map(|p| p["key"].as_str().expect("key"))
        .collect();
    assert_eq!(keys, vec!["composite", "aha", "remielle", "furina"]);

    let rem = personas.iter().find(|p| p["key"] == "remielle").expect("remielle");
    assert_eq!(rem["clip_count"], 2);
    assert_eq!(rem["voicebox_headroom_ok"], true);
    assert_eq!(rem["voicebox_max_ok"], true);

    let fur = personas.iter().find(|p| p["key"] == "furina").expect("furina");
    assert_eq!(fur["voicebox_headroom_ok"], false); // 29.1s > 28s recommended cap
    assert_eq!(fur["voicebox_max_ok"], true); // 29.1s <= 30s hard cap
    assert_eq!(fur["clips"][0]["omnivoice_range_ok"], false); // 11.5s > 10s optimal
}

#[tokio::test]
async fn validate_clip_endpoint_checks_omnivoice_and_voicebox_rules() {
    let (_tmp, router) = setup_router(StudioManager::new(None)).await;

    // 1. Optimal 5 s 24 kHz mono clip normalized to -1 dBFS (0.891)
    let optimal_wav = encode_wav_pcm16_mono(&sine_samples(5.0, 24_000, 0.891), 24_000);
    let (status, ok_body) = send_json(
        &router,
        Method::POST,
        "/api/studio/voice/validate-clip",
        Some(json!({
            "label": "aha_optimal",
            "audio_wav_base64": BASE64_STD.encode(&optimal_wav),
            "composite": {
                "clip_count": 2,
                "gap_ms": 200,
                "fade_in_ms": 15.0,
                "fade_out_ms": 15.0,
                "cosine_fade": true
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ok_body["omnivoice_valid"], true);
    assert_eq!(ok_body["omnivoice_optimal"], true);
    assert_eq!(ok_body["voicebox_valid"], true);
    assert_eq!(ok_body["voicebox_optimal"], true);
    assert_eq!(ok_body["overall_valid"], true);

    // 2. Stereo 48 kHz WAV fails both mono and 24 kHz checks
    let stereo_wav = encode_stereo_wav_pcm16(&sine_samples(4.0, 48_000, 0.891), 48_000);
    let (status, stereo_body) = send_json(
        &router,
        Method::POST,
        "/api/studio/voice/validate-clip",
        Some(json!({
            "audio_wav_base64": format!("data:audio/wav;base64,{}", BASE64_STD.encode(&stereo_wav))
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stereo_body["omnivoice_valid"], false);
    assert_eq!(stereo_body["voicebox_valid"], false);
    assert_eq!(stereo_body["omnivoice"]["channels"], 2);
    assert_eq!(stereo_body["omnivoice"]["sample_rate"], 48_000);

    // 3. Raw PCM clip too long + missing gap fails Voicebox rules
    let long_pcm = sine_samples(31.0, 24_000, 0.9999);
    let (status, long_body) = send_json(
        &router,
        Method::POST,
        "/api/studio/voice/validate-clip",
        Some(json!({
            "samples_f32": long_pcm,
            "sample_rate": 24_000,
            "channels": 1,
            "composite": {
                "clip_count": 3,
                "gap_ms": 0,
                "fade_in_ms": 0.0,
                "fade_out_ms": 0.0,
                "cosine_fade": false
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(long_body["overall_valid"], false);
    assert!(!long_body["voicebox"]["errors"].as_array().expect("errors").is_empty());

    // 4. Empty request returns 400
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/studio/voice/validate-clip",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn voice_judge_endpoint_supports_mock_backend_heuristic_and_validation() {
    // A. Mock VoiceJudgeBackend exercises full CrossModelVoiceJudgePanel + BlindPair path offline.
    let backend = Arc::new(MockVoiceJudgeBackend {
        available_models: vec![
            "hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K".to_string(),
            "gemma4:31b".to_string(),
        ],
        calls: Mutex::new(Vec::new()),
    });
    let studio = StudioManager::new(None).with_voice_judge_backend(backend.clone());
    let (_tmp, router) = setup_router(studio).await;

    let clean_metrics = json!({
        "speaker_cosine_similarity": 0.89,
        "whisper_wer": 0.03,
        "f0_mean_hz_delta": 6.5,
        "f0_std_hz_delta": 4.2,
        "speaking_rate_delta": 0.04,
        "pause_ratio_delta": 0.02,
        "integrated_lufs": -16.2,
        "peak_dbfs": -1.0,
        "clipped_samples": 0,
        "duration_s": 6.4,
        "utmos": 4.4
    });

    let (status, resp) = send_json(
        &router,
        Method::POST,
        "/api/studio/voice/judge",
        Some(json!({
            "performance": {
                "sample_id": "remielle_eval_01",
                "persona_id": "remielle",
                "engine": "omnivoice",
                "synthesis_model": "k2-fsa/OmniVoice",
                "target_text": "Listen closely to the rain.",
                "ref_transcript": "Quiet evening rain tapped against the window.",
                "instruct_prompt": "calm, intimate, poised",
                "metrics": clean_metrics
            },
            "blind_pair": {
                "pair_id": "ab_remielle_01",
                "persona_id": "remielle",
                "target_text": "Listen closely to the rain.",
                "candidate_a_label": "OmniVoice Composite",
                "candidate_b_label": "Qwen3-TTS 1.7B",
                "synthesis_model_a": "k2-fsa/OmniVoice",
                "synthesis_model_b": "Qwen/Qwen3-TTS-1.7B-Base",
                "metrics_a": clean_metrics,
                "metrics_b": {
                    "speaker_cosine_similarity": 0.72,
                    "whisper_wer": 0.09,
                    "integrated_lufs": -18.5,
                    "peak_dbfs": -2.0,
                    "clipped_samples": 0,
                    "duration_s": 6.8
                }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {resp}");
    assert_eq!(resp["evaluation_mode"], "backend_override");
    assert_eq!(resp["panel"]["decision"], "pass");
    assert_eq!(resp["panel"]["distinct_families"], 2);
    assert_eq!(resp["panel"]["all_cross_model"], true);
    assert_eq!(resp["panel"]["consolidated_revisions"].as_array().expect("revs").len(), 1);
    assert_eq!(resp["blind_comparison"]["winner"], "a");
    assert_eq!(resp["blind_comparison"]["candidate_a_label"], "OmniVoice Composite");
    assert_eq!(backend.calls.lock().expect("lock").len(), 3); // 2 panel judges + 1 blind pair

    // B. Offline heuristic evaluation (no backend override) flags clipping & high WER.
    let (_tmp2, h_router) = setup_router(StudioManager::new(None)).await;
    let (status, h_resp) = send_json(
        &h_router,
        Method::POST,
        "/api/studio/voice/judge",
        Some(json!({
            "performance": {
                "sample_id": "furina_bad_01",
                "persona_id": "furina",
                "engine": "qwen3_tts_1_7b",
                "synthesis_model": "Qwen/Qwen3-TTS-1.7B-Base",
                "target_text": "Behold the grand stage!",
                "ref_transcript": "Welcome everyone.",
                "metrics": {
                    "speaker_cosine_similarity": 0.55,
                    "whisper_wer": 0.34,
                    "integrated_lufs": -8.5,
                    "peak_dbfs": 0.0,
                    "clipped_samples": 42,
                    "duration_s": 31.2
                }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {h_resp}");
    assert_eq!(h_resp["evaluation_mode"], "acoustic_heuristic");
    assert_eq!(h_resp["hard_acoustic_issues"], true);
    assert_eq!(h_resp["panel"]["decision"], "reject");
    assert_eq!(h_resp["panel"]["all_cross_model"], true);
    assert!(h_resp["panel"]["distinct_families"].as_u64().expect("fams") >= 2);
    assert!(!h_resp["panel"]["consolidated_revisions"].as_array().expect("revs").is_empty());

    // C. Invalid acoustic metric returns 400.
    let (status, _) = send_json(
        &h_router,
        Method::POST,
        "/api/studio/voice/judge",
        Some(json!({
            "performance": {
                "sample_id": "invalid_01",
                "persona_id": "aha",
                "engine": "omnivoice",
                "synthesis_model": "k2-fsa/OmniVoice",
                "target_text": "Hi",
                "ref_transcript": "Hi",
                "metrics": {
                    "speaker_cosine_similarity": 1.8,
                    "peak_dbfs": -1.0,
                    "clipped_samples": 0,
                    "duration_s": 4.0
                }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
