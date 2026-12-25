#![deny(warnings)]

use std::collections::VecDeque;
use std::sync::Mutex;

use calibre_studio::{
    BlindPairRequest, BlindPairWinner, ChatMessage, CrossModelVoiceJudgePanel,
    DEEPSEEK_R1_32B_OLLAMA_TAG, DEFAULT_VOICE_JUDGE_NUM_PREDICT, GEMINI_API_KEY_ENV_VAR,
    GEMMA4_31B_OLLAMA_TAG, GeminiAudioJudgeRequest, JudgeFamily, MISTRAL_SMALL3_2_24B_OLLAMA_TAG,
    QWEN4_UNCENSORED_OLLAMA_TAG, StudioError, VOICE_WEIGHT_ARTIFACT_CLEANLINESS,
    VOICE_WEIGHT_EMOTIONAL_RANGE, VOICE_WEIGHT_PRONUNCIATION_INTELLIGIBILITY,
    VOICE_WEIGHT_PROSODY_CADENCE, VOICE_WEIGHT_SPEAKER_LIKENESS, VoiceAcousticMetrics,
    VoiceJudgeBackend, VoiceJudgeConfig, VoiceJudgeDecision, VoiceJudgePanelConfig,
    VoicePanelGatePolicy, VoicePerformanceJudgeRequest, VoicePerformanceRubricScores,
    VoicePerformanceVerdict, VoiceRevisionAction, VoiceRevisionRecommendation, evaluate_blind_pair,
    evaluate_voice_panel, evaluate_voice_performance, format_blind_pair_context,
    parse_blind_pair_comparison, parse_voice_verdict, voice_blind_pair_schema,
    voice_judge_schema, voice_judge_system_prompt,
};
use serde_json::json;
use voicebox_core::async_trait;

fn sample_metrics() -> VoiceAcousticMetrics {
    VoiceAcousticMetrics {
        speaker_cosine_similarity: Some(0.84),
        whisper_wer: Some(0.03),
        f0_mean_hz_delta: Some(4.5),
        f0_std_hz_delta: Some(-2.1),
        speaking_rate_delta: Some(0.08),
        pause_ratio_delta: Some(-0.02),
        integrated_lufs: Some(-16.2),
        peak_dbfs: -1.0,
        clipped_samples: 0,
        duration_s: 6.4,
        utmos: Some(4.15),
    }
}

fn sample_request(synthesis_model: &str) -> VoicePerformanceJudgeRequest {
    VoicePerformanceJudgeRequest {
        sample_id: "aha_eval_01".to_string(),
        persona_id: "aha".to_string(),
        engine: "omnivoice".to_string(),
        synthesis_model: synthesis_model.to_string(),
        target_text: "The stars are already singing for us tonight.".to_string(),
        ref_transcript: "Ready to embark on a grand carnival of revelry together?".to_string(),
        instruct_prompt: Some("bright, playful, theatrical".to_string()),
        metrics: sample_metrics(),
        notes: "Spliced from clean monologue window.".to_string(),
    }
}

fn valid_verdict_json(scores: VoicePerformanceRubricScores, decision: &str) -> String {
    json!({
        "scores": {
            "speaker_likeness": scores.speaker_likeness,
            "emotional_range": scores.emotional_range,
            "prosody_cadence": scores.prosody_cadence,
            "pronunciation_intelligibility": scores.pronunciation_intelligibility,
            "artifact_cleanliness": scores.artifact_cleanliness
        },
        "decision": decision,
        "strengths": ["Clear timbre match to persona reference."],
        "issues": ["Slightly brisk final clause."],
        "revisions": [
            {
                "action": "adjust_fade",
                "target": "aha_eval_01",
                "rationale": "Soften trailing 15 ms cosine fade-out.",
                "priority": 3
            }
        ],
        "summary": "Strong likeness with clean signal floor."
    })
    .to_string()
}

fn make_verdict(
    judge_model: &str,
    synthesis_model: &str,
    scores: VoicePerformanceRubricScores,
    decision: VoiceJudgeDecision,
    revisions: Vec<VoiceRevisionRecommendation>,
) -> VoicePerformanceVerdict {
    VoicePerformanceVerdict {
        sample_id: "aha_eval_01".to_string(),
        persona_id: "aha".to_string(),
        engine: "omnivoice".to_string(),
        synthesis_model: synthesis_model.to_string(),
        judge_model: judge_model.to_string(),
        cross_model: true,
        scores,
        decision,
        strengths: vec!["Good timbre".to_string()],
        issues: vec![],
        revisions,
        summary: "Evaluated.".to_string(),
    }
}

struct MockVoiceJudgeBackend {
    responses: Mutex<VecDeque<String>>,
    calls: Mutex<usize>,
    captured_models: Mutex<Vec<String>>,
    captured_num_gpu: Mutex<Vec<Option<i32>>>,
    first_system_prompts: Mutex<Vec<String>>,
    unloaded: Mutex<Vec<String>>,
    available_models: Option<Vec<String>>,
}

impl MockVoiceJudgeBackend {
    fn with_available(responses: Vec<String>, available: Vec<String>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: Mutex::new(0),
            captured_models: Mutex::new(Vec::new()),
            captured_num_gpu: Mutex::new(Vec::new()),
            first_system_prompts: Mutex::new(Vec::new()),
            unloaded: Mutex::new(Vec::new()),
            available_models: Some(available),
        }
    }
}

#[async_trait]
impl VoiceJudgeBackend for MockVoiceJudgeBackend {
    async fn judge_json(
        &self,
        config: &VoiceJudgeConfig,
        messages: &[ChatMessage],
        _schema: &serde_json::Value,
        _num_predict: u32,
    ) -> Result<String, StudioError> {
        *self.calls.lock().unwrap() += 1;
        self.captured_models
            .lock()
            .unwrap()
            .push(config.judge_model.clone());
        self.captured_num_gpu.lock().unwrap().push(config.num_gpu);
        if let Some(sys) = messages.first() {
            self.first_system_prompts
                .lock()
                .unwrap()
                .push(sys.content.clone());
        }
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| StudioError::Direction("no mock voice judge response left".into()))
    }

    async fn is_model_loaded(&self, _model: &str, _ollama_url: &str) -> Result<bool, StudioError> {
        Ok(false)
    }

    async fn unload_model(&self, model: &str, _ollama_url: &str) -> Result<(), StudioError> {
        self.unloaded.lock().unwrap().push(model.to_string());
        Ok(())
    }

    async fn list_available_models(
        &self,
        _ollama_url: &str,
    ) -> Result<Option<Vec<String>>, StudioError> {
        Ok(self.available_models.clone())
    }
}

#[test]
fn acoustic_metrics_validation_and_hard_issues() {
    let ok = sample_metrics();
    ok.validate().expect("valid acoustic metrics");
    assert!(!ok.has_hard_acoustic_issues());

    let mut bad_dur = ok.clone();
    bad_dur.duration_s = 0.0;
    assert!(bad_dur.validate().is_err());

    let mut bad_sim = ok.clone();
    bad_sim.speaker_cosine_similarity = Some(1.2);
    assert!(bad_sim.validate().is_err());

    let mut bad_wer = ok.clone();
    bad_wer.whisper_wer = Some(-0.01);
    assert!(bad_wer.validate().is_err());

    let mut bad_utmos = ok.clone();
    bad_utmos.utmos = Some(5.5);
    assert!(bad_utmos.validate().is_err());

    let mut bad_nan = ok.clone();
    bad_nan.integrated_lufs = Some(f32::NAN);
    assert!(bad_nan.validate().is_err());

    let mut clipped = ok.clone();
    clipped.clipped_samples = 12;
    assert!(clipped.has_hard_acoustic_issues());

    let mut hot_peak = ok.clone();
    hot_peak.peak_dbfs = 0.0;
    assert!(hot_peak.has_hard_acoustic_issues());

    let mut high_wer = ok;
    high_wer.whisper_wer = Some(0.35);
    assert!(high_wer.has_hard_acoustic_issues());
}

#[test]
fn rubric_scores_weights_and_schemas() {
    let sum = VOICE_WEIGHT_SPEAKER_LIKENESS
        + VOICE_WEIGHT_EMOTIONAL_RANGE
        + VOICE_WEIGHT_PROSODY_CADENCE
        + VOICE_WEIGHT_PRONUNCIATION_INTELLIGIBILITY
        + VOICE_WEIGHT_ARTIFACT_CLEANLINESS;
    assert!((sum - 1.0).abs() < 1e-6);

    let scores = VoicePerformanceRubricScores {
        speaker_likeness: 5,
        emotional_range: 4,
        prosody_cadence: 4,
        pronunciation_intelligibility: 5,
        artifact_cleanliness: 3,
    };
    scores.validate().unwrap();
    let expected = 5.0 * 0.25 + 4.0 * 0.20 + 4.0 * 0.20 + 5.0 * 0.20 + 3.0 * 0.15;
    assert!((scores.weighted_overall() - expected).abs() < 1e-6);

    let mut bad = scores;
    bad.artifact_cleanliness = 0;
    assert!(bad.validate().is_err());
    bad.artifact_cleanliness = 6;
    assert!(bad.validate().is_err());

    let schema = voice_judge_schema();
    assert_eq!(schema["type"], "object");
    assert!(schema["properties"]["revisions"].is_object());

    let blind_schema = voice_blind_pair_schema();
    assert_eq!(blind_schema["properties"]["winner"]["enum"], json!(["a", "b", "tie"]));
    assert_eq!(voice_judge_system_prompt(), voice_judge_system_prompt());
}

#[test]
fn parse_voice_verdict_and_blind_pair_anonymization() {
    let req = sample_request("k2-fsa/OmniVoice");
    let raw = valid_verdict_json(
        VoicePerformanceRubricScores {
            speaker_likeness: 5,
            emotional_range: 4,
            prosody_cadence: 4,
            pronunciation_intelligibility: 5,
            artifact_cleanliness: 4,
        },
        "pass",
    );
    let verdict =
        parse_voice_verdict(&raw, &req, QWEN4_UNCENSORED_OLLAMA_TAG).expect("parse verdict");
    assert!(verdict.cross_model);
    assert_eq!(verdict.decision, VoiceJudgeDecision::Pass);
    assert_eq!(verdict.revisions.len(), 1);
    assert_eq!(verdict.revisions[0].action, VoiceRevisionAction::AdjustFade);

    let bad_summary = raw.replace("Strong likeness with clean signal floor.", "   ");
    assert!(parse_voice_verdict(&bad_summary, &req, QWEN4_UNCENSORED_OLLAMA_TAG).is_err());

    let bad_prio = raw.replace("\"priority\":3", "\"priority\":9");
    assert!(parse_voice_verdict(&bad_prio, &req, QWEN4_UNCENSORED_OLLAMA_TAG).is_err());

    let blind_req = BlindPairRequest {
        pair_id: "pair_01".to_string(),
        persona_id: "furina".to_string(),
        target_text: "Listen closely to the ocean's vow.".to_string(),
        candidate_a_label: "secret_omnivoice_v2".to_string(),
        candidate_b_label: "secret_qwen3_tts_1_7b".to_string(),
        synthesis_model_a: "k2-fsa/OmniVoice".to_string(),
        synthesis_model_b: "Qwen/Qwen3-TTS-1.7B".to_string(),
        metrics_a: sample_metrics(),
        metrics_b: VoiceAcousticMetrics {
            speaker_cosine_similarity: Some(0.76),
            whisper_wer: Some(0.09),
            ..sample_metrics()
        },
        notes: "Same text, blind prompt comparison.".to_string(),
    };
    let blind_ctx = format_blind_pair_context(&blind_req);
    assert!(!blind_ctx.contains("secret_omnivoice_v2"));
    assert!(!blind_ctx.contains("secret_qwen3_tts_1_7b"));
    assert!(!blind_ctx.contains("k2-fsa/OmniVoice"));
    assert!(blind_ctx.contains("candidate_a") && blind_ctx.contains("candidate_b"));

    let blind_raw = json!({
        "winner": "a",
        "confidence": 0.82,
        "candidate_a_scores": {
            "speaker_likeness": 5, "emotional_range": 4, "prosody_cadence": 4,
            "pronunciation_intelligibility": 5, "artifact_cleanliness": 4
        },
        "candidate_b_scores": {
            "speaker_likeness": 4, "emotional_range": 3, "prosody_cadence": 4,
            "pronunciation_intelligibility": 3, "artifact_cleanliness": 4
        },
        "rationale": "Candidate A has higher similarity and lower WER."
    })
    .to_string();
    let cmp = parse_blind_pair_comparison(&blind_raw, &blind_req, GEMMA4_31B_OLLAMA_TAG)
        .expect("parse blind comparison");
    assert_eq!(cmp.winner, BlindPairWinner::A);
    assert_eq!(cmp.winner_label(), Some("secret_omnivoice_v2"));
    assert!(cmp.cross_model);
}

#[test]
fn cross_model_panel_gating_disagreement_and_self_judge_rejection() {
    let policy = VoicePanelGatePolicy::default();

    // 1. Same model as judge MUST be rejected when require_cross_model is true.
    let self_v = vec![make_verdict(
        "qwen3.8:27b",
        "qwen3.8:27b:latest",
        VoicePerformanceRubricScores {
            speaker_likeness: 5,
            emotional_range: 5,
            prosody_cadence: 5,
            pronunciation_intelligibility: 5,
            artifact_cleanliness: 5,
        },
        VoiceJudgeDecision::Pass,
        vec![],
    )];
    let err = CrossModelVoiceJudgePanel::from_verdicts(self_v, "qwen3.8:27b:latest", &policy)
        .unwrap_err();
    assert!(err.to_string().contains("cross-model"));

    // 2. Consensus pass across distinct families + deduped revisions sorted by priority.
    let rev_low = VoiceRevisionRecommendation {
        action: VoiceRevisionAction::AdjustFade,
        target: "aha_01".to_string(),
        rationale: "Minor fade".to_string(),
        priority: 3,
    };
    let rev_high = VoiceRevisionRecommendation {
        action: VoiceRevisionAction::TrimSilence,
        target: "aha_01".to_string(),
        rationale: "Tighten head".to_string(),
        priority: 1,
    };
    let pass_panel = CrossModelVoiceJudgePanel::from_verdicts(
        vec![
            make_verdict(
                QWEN4_UNCENSORED_OLLAMA_TAG,
                "k2-fsa/OmniVoice",
                VoicePerformanceRubricScores {
                    speaker_likeness: 4,
                    emotional_range: 4,
                    prosody_cadence: 4,
                    pronunciation_intelligibility: 5,
                    artifact_cleanliness: 4,
                },
                VoiceJudgeDecision::Pass,
                vec![rev_low.clone()],
            ),
            make_verdict(
                GEMMA4_31B_OLLAMA_TAG,
                "k2-fsa/OmniVoice",
                VoicePerformanceRubricScores {
                    speaker_likeness: 5,
                    emotional_range: 4,
                    prosody_cadence: 4,
                    pronunciation_intelligibility: 4,
                    artifact_cleanliness: 4,
                },
                VoiceJudgeDecision::Pass,
                vec![rev_low, rev_high],
            ),
        ],
        "k2-fsa/OmniVoice",
        &policy,
    )
    .expect("pass panel");
    assert_eq!(pass_panel.decision, VoiceJudgeDecision::Pass);
    assert!(pass_panel.cross_family_verified);
    assert!(pass_panel.all_cross_model);
    assert!(!pass_panel.disagreement_detected);
    assert_eq!(pass_panel.distinct_families, 2);
    assert_eq!(pass_panel.consolidated_revisions.len(), 2);
    assert_eq!(
        pass_panel.consolidated_revisions[0].action,
        VoiceRevisionAction::TrimSilence
    );

    // 3. Disagreement gates Pass -> NeedsRevision.
    let disagree = CrossModelVoiceJudgePanel::from_verdicts(
        vec![
            make_verdict(
                QWEN4_UNCENSORED_OLLAMA_TAG,
                "k2-fsa/OmniVoice",
                VoicePerformanceRubricScores {
                    speaker_likeness: 5,
                    emotional_range: 5,
                    prosody_cadence: 5,
                    pronunciation_intelligibility: 5,
                    artifact_cleanliness: 5,
                },
                VoiceJudgeDecision::Pass,
                vec![],
            ),
            make_verdict(
                MISTRAL_SMALL3_2_24B_OLLAMA_TAG,
                "k2-fsa/OmniVoice",
                VoicePerformanceRubricScores {
                    speaker_likeness: 3,
                    emotional_range: 3,
                    prosody_cadence: 4,
                    pronunciation_intelligibility: 3,
                    artifact_cleanliness: 3,
                },
                VoiceJudgeDecision::Pass,
                vec![],
            ),
        ],
        "k2-fsa/OmniVoice",
        &policy,
    )
    .expect("disagree panel");
    assert!(disagree.disagreement_detected);
    assert_eq!(disagree.decision, VoiceJudgeDecision::NeedsRevision);

    // 4. Low scores gate -> Reject.
    let reject = CrossModelVoiceJudgePanel::from_verdicts(
        vec![make_verdict(
            DEEPSEEK_R1_32B_OLLAMA_TAG,
            "k2-fsa/OmniVoice",
            VoicePerformanceRubricScores {
                speaker_likeness: 2,
                emotional_range: 2,
                prosody_cadence: 2,
                pronunciation_intelligibility: 1,
                artifact_cleanliness: 2,
            },
            VoiceJudgeDecision::Reject,
            vec![],
        )],
        "k2-fsa/OmniVoice",
        &policy,
    )
    .expect("reject panel");
    assert_eq!(reject.decision, VoiceJudgeDecision::Reject);
}

#[test]
fn gemini_audio_judge_helper_builds_secret_free_payloads() {
    let req = sample_request("k2-fsa/OmniVoice");
    let gem = GeminiAudioJudgeRequest::for_performance(&req, None, None);
    assert_eq!(gem.api_key_env_var, GEMINI_API_KEY_ENV_VAR);
    assert_eq!(gem.audio_mime_type, "audio/wav");

    let body = gem.build_generate_content_body(&["UklGRg=="]);
    assert_eq!(
        body["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert!(body["generationConfig"]["responseSchema"].is_object());
    assert_eq!(body["contents"][0]["parts"][1]["inline_data"]["data"], "UklGRg==");
    assert!(!body.to_string().contains("AIza"));

    let blind_req = BlindPairRequest {
        pair_id: "pair_g".to_string(),
        persona_id: "remielle".to_string(),
        target_text: "Melancholy doesn't suit us.".to_string(),
        candidate_a_label: "hidden_a".to_string(),
        candidate_b_label: "hidden_b".to_string(),
        synthesis_model_a: "k2-fsa/OmniVoice".to_string(),
        synthesis_model_b: "Qwen/Qwen3-TTS-1.7B".to_string(),
        metrics_a: sample_metrics(),
        metrics_b: sample_metrics(),
        notes: String::new(),
    };
    let gem_blind = GeminiAudioJudgeRequest::for_blind_pair(&blind_req, Some("gemini-2.5-flash"), None);
    assert_eq!(gem_blind.model, "gemini-2.5-flash");
    let blind_body = gem_blind.build_generate_content_body(&["AAA=", "BBB="]);
    assert_eq!(blind_body["contents"][0]["parts"].as_array().unwrap().len(), 3);
    assert!(!blind_body.to_string().contains("hidden_a"));
}

#[tokio::test]
async fn async_evaluate_retry_blind_pair_and_panel_vram_eviction() {
    let req = sample_request("k2-fsa/OmniVoice");
    let cfg = VoiceJudgeConfig::default();
    assert_eq!(cfg.judge_model, QWEN4_UNCENSORED_OLLAMA_TAG);

    // Retry on malformed JSON preserves identical system prompt prefix.
    let valid_json = valid_verdict_json(
        VoicePerformanceRubricScores {
            speaker_likeness: 4,
            emotional_range: 4,
            prosody_cadence: 4,
            pronunciation_intelligibility: 5,
            artifact_cleanliness: 4,
        },
        "pass",
    );
    let backend = MockVoiceJudgeBackend::with_available(
        vec!["{not valid json".to_string(), valid_json.clone()],
        vec![QWEN4_UNCENSORED_OLLAMA_TAG.to_string()],
    );
    let v = evaluate_voice_performance(&backend, &cfg, &req, DEFAULT_VOICE_JUDGE_NUM_PREDICT)
        .await
        .expect("retry succeeds");
    assert_eq!(v.decision, VoiceJudgeDecision::Pass);
    assert_eq!(*backend.calls.lock().unwrap(), 2);
    {
        let sys_prompts = backend.first_system_prompts.lock().unwrap();
        assert_eq!(sys_prompts[0], sys_prompts[1]);
    }

    // Panel skips unavailable models, evicts sequentially between loaded peers, and reaches Pass.
    let panel = VoiceJudgePanelConfig::default_24gb_panel();
    assert_eq!(panel.members[0].family, JudgeFamily::Qwen);
    let panel_backend = MockVoiceJudgeBackend::with_available(
        vec![valid_json.clone(), valid_json],
        vec![
            QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            GEMMA4_31B_OLLAMA_TAG.to_string(),
        ],
    );
    let consensus = evaluate_voice_panel(&panel_backend, &panel, &req, DEFAULT_VOICE_JUDGE_NUM_PREDICT)
        .await
        .expect("panel consensus");
    assert_eq!(consensus.decision, VoiceJudgeDecision::Pass);
    assert_eq!(consensus.distinct_families, 2);
    assert_eq!(
        *panel_backend.unloaded.lock().unwrap(),
        vec![
            QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            GEMMA4_31B_OLLAMA_TAG.to_string()
        ]
    );

    // Blind pair async helper.
    let blind_req = BlindPairRequest {
        pair_id: "p2".to_string(),
        persona_id: "aha".to_string(),
        target_text: "Ready?".to_string(),
        candidate_a_label: "v1".to_string(),
        candidate_b_label: "v2".to_string(),
        synthesis_model_a: "omnivoice".to_string(),
        synthesis_model_b: "qwen3_tts".to_string(),
        metrics_a: sample_metrics(),
        metrics_b: sample_metrics(),
        notes: String::new(),
    };
    let blind_json = json!({
        "winner": "tie",
        "confidence": 0.55,
        "candidate_a_scores": {
            "speaker_likeness": 4, "emotional_range": 4, "prosody_cadence": 4,
            "pronunciation_intelligibility": 4, "artifact_cleanliness": 4
        },
        "candidate_b_scores": {
            "speaker_likeness": 4, "emotional_range": 4, "prosody_cadence": 4,
            "pronunciation_intelligibility": 4, "artifact_cleanliness": 4
        },
        "rationale": "Equally strong."
    })
    .to_string();
    let blind_backend = MockVoiceJudgeBackend::with_available(vec![blind_json], vec![]);
    let cmp = evaluate_blind_pair(&blind_backend, &cfg, &blind_req, DEFAULT_VOICE_JUDGE_NUM_PREDICT)
        .await
        .expect("blind pair ok");
    assert_eq!(cmp.winner, BlindPairWinner::Tie);
    assert_eq!(cmp.winner_label(), None);
}
