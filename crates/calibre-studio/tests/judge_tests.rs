#![deny(warnings)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use calibre_studio::{
    Baseline, CastMember, ChatMessage, CueSpec, DEEPSEEK_R1_32B_OLLAMA_TAG,
    DEFAULT_JUDGE_NUM_PREDICT, GEMMA4_31B_OLLAMA_TAG, JudgeBackend, JudgeConfig, JudgeFamily,
    JudgePanelConfig, JudgePassageInput, JudgeRequest, JudgeRubricScores, JudgeVerdict,
    MISTRAL_SMALL3_2_24B_OLLAMA_TAG, Mood, PHI4_14B_OLLAMA_TAG, Pace, QWEN3_8_27B_OLLAMA_TAG,
    QWEN4_OLLAMA_TAG, QWEN4_UNCENSORED_OLLAMA_TAG, StudioError, VramResidencyPolicy,
    evaluate_panel, evaluate_scene, is_cross_model, judge_schema, parse_judge_verdict,
};
use serde_json::json;
use voicebox_core::async_trait;

fn sample_request(director_model: &str) -> JudgeRequest {
    let mut cast = BTreeMap::new();
    cast.insert(
        "Alice".to_string(),
        CastMember {
            id: "Alice".to_string(),
            baseline: Baseline::Bright,
            aliases: vec![],
            voice_id: None,
            style: None,
        },
    );
    JudgeRequest {
        scene_id: "1.1".to_string(),
        director_model: director_model.to_string(),
        passages: vec![
            JudgePassageInput {
                id: "1.1.0".to_string(),
                kind: "dialogue".to_string(),
                text: "\"Well!\" thought Alice to herself.".to_string(),
            },
            JudgePassageInput {
                id: "1.2.0".to_string(),
                kind: "narration".to_string(),
                text: "She tumbled down the rabbit-hole.".to_string(),
            },
        ],
        cast,
        cues: vec![
            CueSpec {
                id: "1.1.0".to_string(),
                scene: "1.1".to_string(),
                speaker: "Alice".to_string(),
                mood: Mood::Joy,
                intensity: 1,
                pace: Pace::Normal,
                pause_ms: 120,
                uncertain: false,
                text_override: None,
            },
            CueSpec::neutral("1.2.0", "1.1"),
        ],
        continuity: "Alice falls into the rabbit-hole.".to_string(),
    }
}

fn valid_payload_json(scores: JudgeRubricScores) -> String {
    json!({
        "scores": {
            "speaker_attribution": scores.speaker_attribution,
            "emotional_coherence": scores.emotional_coherence,
            "pacing_and_pauses": scores.pacing_and_pauses,
            "dialogue_separation": scores.dialogue_separation,
            "transcript_fidelity": scores.transcript_fidelity,
        },
        "strengths": ["Accurate attribution of Alice's line."],
        "issues": ["Mildly brisk pause before narration."],
        "summary": "Solid direction with clean dialogue separation."
    })
    .to_string()
}

struct MockJudgeBackend {
    responses: Mutex<VecDeque<String>>,
    calls: Mutex<usize>,
    captured_models: Mutex<Vec<String>>,
    captured_num_gpu: Mutex<Vec<Option<i32>>>,
    first_system_prompts: Mutex<Vec<String>>,
    unloaded: Mutex<Vec<String>>,
    available_models: Option<Vec<String>>,
}

impl MockJudgeBackend {
    fn new(responses: Vec<String>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: Mutex::new(0),
            captured_models: Mutex::new(Vec::new()),
            captured_num_gpu: Mutex::new(Vec::new()),
            first_system_prompts: Mutex::new(Vec::new()),
            unloaded: Mutex::new(Vec::new()),
            available_models: None,
        }
    }

    fn with_available(responses: Vec<String>, available: Vec<String>) -> Self {
        Self {
            available_models: Some(available),
            ..Self::new(responses)
        }
    }
}

#[async_trait]
impl JudgeBackend for MockJudgeBackend {
    async fn judge_json(
        &self,
        config: &JudgeConfig,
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
            .ok_or_else(|| StudioError::Direction("no mock judge response left".into()))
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
fn rubric_bounds_enforce_one_through_five() {
    let min_ok = JudgeRubricScores {
        speaker_attribution: 1,
        emotional_coherence: 1,
        pacing_and_pauses: 1,
        dialogue_separation: 1,
        transcript_fidelity: 1,
    };
    assert!(min_ok.validate().is_ok());

    let max_ok = JudgeRubricScores {
        speaker_attribution: 5,
        emotional_coherence: 5,
        pacing_and_pauses: 5,
        dialogue_separation: 5,
        transcript_fidelity: 5,
    };
    assert!(max_ok.validate().is_ok());

    let bad_cases = [
        JudgeRubricScores { speaker_attribution: 0, ..min_ok },
        JudgeRubricScores { emotional_coherence: 0, ..min_ok },
        JudgeRubricScores { pacing_and_pauses: 0, ..min_ok },
        JudgeRubricScores { dialogue_separation: 0, ..min_ok },
        JudgeRubricScores { transcript_fidelity: 0, ..min_ok },
        JudgeRubricScores { speaker_attribution: 6, ..max_ok },
        JudgeRubricScores { emotional_coherence: 6, ..max_ok },
        JudgeRubricScores { pacing_and_pauses: 6, ..max_ok },
        JudgeRubricScores { dialogue_separation: 6, ..max_ok },
        JudgeRubricScores { transcript_fidelity: 6, ..max_ok },
    ];
    for scores in bad_cases {
        assert!(scores.validate().is_err(), "expected error for {scores:?}");
    }
}

#[test]
fn weighted_overall_computes_exact_weighted_average() {
    let min_scores = JudgeRubricScores {
        speaker_attribution: 1,
        emotional_coherence: 1,
        pacing_and_pauses: 1,
        dialogue_separation: 1,
        transcript_fidelity: 1,
    };
    assert!((min_scores.weighted_overall() - 1.0).abs() < 1e-6);

    let max_scores = JudgeRubricScores {
        speaker_attribution: 5,
        emotional_coherence: 5,
        pacing_and_pauses: 5,
        dialogue_separation: 5,
        transcript_fidelity: 5,
    };
    assert!((max_scores.weighted_overall() - 5.0).abs() < 1e-6);

    let mixed = JudgeRubricScores {
        speaker_attribution: 5, // * 0.25 = 1.25
        emotional_coherence: 4, // * 0.20 = 0.80
        pacing_and_pauses: 3,   // * 0.15 = 0.45
        dialogue_separation: 4, // * 0.20 = 0.80
        transcript_fidelity: 5, // * 0.20 = 1.00
    };
    assert!((mixed.weighted_overall() - 4.30).abs() < 1e-5);
}

#[test]
fn cross_model_flag_distinguishes_models_and_normalizes_latest() {
    assert!(is_cross_model(QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG));
    assert!(!is_cross_model("qwen3.8:27b", "qwen3.8:27b"));
    assert!(!is_cross_model("Qwen3.8:27B", " qwen3.8:27b:latest "));
    assert!(!is_cross_model(
        "MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K",
        QWEN4_OLLAMA_TAG
    ));
}

#[test]
fn judge_config_serializes_num_gpu_option_correctly() {
    let partial = JudgeConfig {
        num_gpu: Some(12),
        ..JudgeConfig::default()
    };
    let opts_partial = partial.ollama_options(512);
    assert_eq!(opts_partial["num_gpu"], json!(12));
    assert_eq!(opts_partial["num_ctx"], json!(4096));
    assert_eq!(opts_partial["num_predict"], json!(512));
    assert_eq!(opts_partial["temperature"], json!(0));

    let cpu_only = JudgeConfig {
        num_gpu: Some(0),
        ..JudgeConfig::default()
    };
    assert_eq!(cpu_only.ollama_options(512)["num_gpu"], json!(0));

    let auto_gpu = JudgeConfig {
        num_gpu: None,
        ..JudgeConfig::default()
    };
    let opts_auto = auto_gpu.ollama_options(512);
    assert!(opts_auto.get("num_gpu").is_none());

    let serialized = serde_json::to_value(&auto_gpu).expect("serialize JudgeConfig");
    assert!(serialized.get("num_gpu").is_none());

    let body = partial.build_chat_body(&[json!({"role": "user", "content": "hi"})], &judge_schema(), 256);
    assert_eq!(body["options"]["num_gpu"], json!(12));
    assert_eq!(body["think"], json!(false));
    assert_eq!(body["stream"], json!(false));
}

#[tokio::test]
async fn mock_judge_retries_on_invalid_json_and_out_of_range_score() {
    let good = JudgeRubricScores {
        speaker_attribution: 5,
        emotional_coherence: 4,
        pacing_and_pauses: 4,
        dialogue_separation: 5,
        transcript_fidelity: 5,
    };
    let backend = MockJudgeBackend::new(vec![
        "{not valid json".to_string(),
        valid_payload_json(good),
    ]);
    let cfg = JudgeConfig {
        num_gpu: Some(10),
        ..JudgeConfig::default()
    };
    let req = sample_request(QWEN3_8_27B_OLLAMA_TAG);

    let verdict = evaluate_scene(&backend, &cfg, &req, DEFAULT_JUDGE_NUM_PREDICT)
        .await
        .expect("should recover on second attempt");

    assert_eq!(*backend.calls.lock().unwrap(), 2);
    assert_eq!(*backend.captured_num_gpu.lock().unwrap(), vec![Some(10), Some(10)]);
    {
        let sys_prompts = backend.first_system_prompts.lock().unwrap();
        assert_eq!(sys_prompts[0], sys_prompts[1], "KV-prefix system prompt must stay identical");
    }
    assert!(verdict.cross_model);
    assert_eq!(verdict.director_model, QWEN3_8_27B_OLLAMA_TAG);
    assert_eq!(verdict.judge_model, QWEN4_UNCENSORED_OLLAMA_TAG);
    assert_eq!(JudgeConfig::default().judge_model, QWEN4_UNCENSORED_OLLAMA_TAG);
    assert_eq!(verdict.scene_id, "1.1");
    assert_eq!(verdict.scores, good);
    assert!((verdict.weighted_overall() - 4.65).abs() < 1e-5);

    // Out-of-range score triggers retry and fails after 2 bad responses.
    let bad_score = JudgeRubricScores {
        speaker_attribution: 9,
        ..good
    };
    let bad_backend = MockJudgeBackend::new(vec![
        valid_payload_json(bad_score),
        valid_payload_json(bad_score),
    ]);
    let err = evaluate_scene(&bad_backend, &cfg, &req, DEFAULT_JUDGE_NUM_PREDICT)
        .await
        .expect_err("must fail when both attempts have out-of-range scores");
    assert!(err.to_string().contains("failed after 2 attempts"));
    assert_eq!(*bad_backend.calls.lock().unwrap(), 2);
}

#[test]
fn judge_verdict_roundtrips_json_and_marks_same_model() {
    let req = sample_request(QWEN3_8_27B_OLLAMA_TAG);
    let raw = valid_payload_json(JudgeRubricScores {
        speaker_attribution: 4,
        emotional_coherence: 4,
        pacing_and_pauses: 4,
        dialogue_separation: 4,
        transcript_fidelity: 4,
    });
    let verdict = parse_judge_verdict(&raw, &req, QWEN3_8_27B_OLLAMA_TAG).unwrap();
    assert!(!verdict.cross_model);
    assert!((verdict.weighted_overall() - 4.0).abs() < 1e-6);

    let encoded = serde_json::to_string(&verdict).unwrap();
    let decoded: JudgeVerdict = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, verdict);
}

#[test]
fn default_24gb_panel_lists_five_distinct_families() {
    let panel = JudgePanelConfig::default_24gb_panel();
    assert_eq!(panel.members.len(), 5);
    assert!(!panel.strict);
    assert_eq!(panel.members[0].model, QWEN4_UNCENSORED_OLLAMA_TAG);
    assert_eq!(panel.members[0].family, JudgeFamily::Qwen);
    assert_eq!(panel.members[1].model, GEMMA4_31B_OLLAMA_TAG);
    assert_eq!(panel.members[1].family, JudgeFamily::Gemma);
    assert_eq!(panel.members[2].model, MISTRAL_SMALL3_2_24B_OLLAMA_TAG);
    assert_eq!(panel.members[2].family, JudgeFamily::Mistral);
    assert_eq!(panel.members[3].model, DEEPSEEK_R1_32B_OLLAMA_TAG);
    assert_eq!(panel.members[3].family, JudgeFamily::DeepSeek);
    assert_eq!(panel.members[4].model, PHI4_14B_OLLAMA_TAG);
    assert_eq!(panel.members[4].family, JudgeFamily::Phi);

    // JSON round-trip works cleanly (WASM-safe DTO).
    let encoded = serde_json::to_string(&panel).unwrap();
    let decoded: JudgePanelConfig = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, panel);
}

#[tokio::test]
async fn evaluate_panel_skips_unpulled_evicts_sequentially_and_computes_consensus() {
    let qwen_scores = JudgeRubricScores {
        speaker_attribution: 5,
        emotional_coherence: 5,
        pacing_and_pauses: 5,
        dialogue_separation: 5,
        transcript_fidelity: 5,
    }; // overall = 5.0
    let gemma_scores = JudgeRubricScores {
        speaker_attribution: 3,
        emotional_coherence: 3,
        pacing_and_pauses: 3,
        dialogue_separation: 3,
        transcript_fidelity: 3,
    }; // overall = 3.0
    let phi_scores = JudgeRubricScores {
        speaker_attribution: 4,
        emotional_coherence: 4,
        pacing_and_pauses: 4,
        dialogue_separation: 4,
        transcript_fidelity: 4,
    }; // overall = 4.0

    let backend = MockJudgeBackend::with_available(
        vec![
            valid_payload_json(qwen_scores),
            valid_payload_json(gemma_scores),
            valid_payload_json(phi_scores),
        ],
        vec![
            QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            GEMMA4_31B_OLLAMA_TAG.to_string(),
            format!("{PHI4_14B_OLLAMA_TAG}:latest"),
        ],
    );
    let panel = JudgePanelConfig::default_24gb_panel();
    let req = sample_request(QWEN3_8_27B_OLLAMA_TAG);

    let consensus = evaluate_panel(&backend, &panel, &req, DEFAULT_JUDGE_NUM_PREDICT)
        .await
        .expect("non-strict panel skips unpulled mistral/deepseek");

    assert_eq!(consensus.verdicts.len(), 3);
    assert_eq!(consensus.distinct_families, 3);
    assert!(consensus.cross_family_verified);
    assert!((consensus.overall_mean - 4.0).abs() < 1e-5);
    assert!((consensus.max_spread - 2.0).abs() < 1e-5);
    assert!((consensus.mean_scores.speaker_attribution - 4.0).abs() < 1e-5);
    assert!((consensus.mean_scores.emotional_coherence - 4.0).abs() < 1e-5);

    // Ran sequentially and evicted every model cleanly to avoid 24 GB OOM.
    assert_eq!(
        *backend.captured_models.lock().unwrap(),
        vec![
            QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            GEMMA4_31B_OLLAMA_TAG.to_string(),
            PHI4_14B_OLLAMA_TAG.to_string(),
        ]
    );
    assert_eq!(
        *backend.unloaded.lock().unwrap(),
        vec![
            QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
            GEMMA4_31B_OLLAMA_TAG.to_string(),
            PHI4_14B_OLLAMA_TAG.to_string(),
        ]
    );
}

#[tokio::test]
async fn evaluate_panel_single_same_family_not_cross_family_verified_and_strict_fails() {
    // Only Qwen4 pulled evaluating a Qwen3.8 director -> same family -> not cross-family verified.
    let scores = JudgeRubricScores {
        speaker_attribution: 4,
        emotional_coherence: 4,
        pacing_and_pauses: 4,
        dialogue_separation: 4,
        transcript_fidelity: 4,
    };
    let backend = MockJudgeBackend::with_available(
        vec![valid_payload_json(scores)],
        vec![QWEN4_UNCENSORED_OLLAMA_TAG.to_string()],
    );
    let panel = JudgePanelConfig {
        vram_policy: VramResidencyPolicy::EvictAfterPhase,
        ..JudgePanelConfig::default_24gb_panel()
    };
    let req = sample_request(QWEN3_8_27B_OLLAMA_TAG);
    let consensus = evaluate_panel(&backend, &panel, &req, DEFAULT_JUDGE_NUM_PREDICT)
        .await
        .expect("single available member succeeds in non-strict mode");
    assert_eq!(consensus.verdicts.len(), 1);
    assert_eq!(consensus.distinct_families, 1);
    assert!(!consensus.cross_family_verified);
    assert!((consensus.max_spread - 0.0).abs() < 1e-6);

    // Strict mode fails when any member is missing locally.
    let strict_backend = MockJudgeBackend::with_available(
        vec![valid_payload_json(scores)],
        vec![QWEN4_UNCENSORED_OLLAMA_TAG.to_string()],
    );
    let strict_panel = JudgePanelConfig {
        strict: true,
        ..JudgePanelConfig::default_24gb_panel()
    };
    let err = evaluate_panel(&strict_backend, &strict_panel, &req, DEFAULT_JUDGE_NUM_PREDICT)
        .await
        .expect_err("strict panel must fail when gemma4:31b is missing");
    assert!(err.to_string().contains(GEMMA4_31B_OLLAMA_TAG));
}
