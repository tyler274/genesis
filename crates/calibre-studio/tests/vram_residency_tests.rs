use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use calibre_formats::{Passage, PassageKind};
use calibre_studio::{
    AiRuntimeConfig, ChatMessage, DEFAULT_KEEP_ALIVE, DEFAULT_KEEP_ALIVE_SECS,
    DEFAULT_VRAM_BUDGET_MB, DirectionConfig, DirectorBackend, ModelFootprintMb, ModelKind,
    ModelSource, OllamaDirector, PhaseGroupedBatchPlan, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG,
    QWEN4_UNCENSORED_HF_REPO, QWEN4_UNCENSORED_OLLAMA_TAG, ResidencyAction, ResidentModel,
    SttEngineChoice, StudioError, StudioPhase, TtsEngineChoice, VramBudgetPlanner,
    VramResidencyPolicy, builtin_model_catalog, estimate_llm_vram_mb, format_keep_alive,
    system_prompt,
};
use serde_json::json;
use voicebox_core::async_trait;

#[derive(Default)]
struct RecordingBackend {
    responses: Mutex<VecDeque<String>>,
    loaded: bool,
    unloaded_models: Mutex<Vec<String>>,
    observed_keep_alive: Mutex<Vec<String>>,
    observed_system_prompts: Mutex<Vec<String>>,
    observed_user_counts: Mutex<Vec<usize>>,
}

impl RecordingBackend {
    fn new(responses: Vec<String>, loaded: bool) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            loaded,
            ..Default::default()
        }
    }
}

#[async_trait]
impl DirectorBackend for RecordingBackend {
    async fn chat_json(
        &self,
        _model: &str,
        messages: &[ChatMessage],
        _schema: &serde_json::Value,
        _num_predict: u32,
        _num_ctx: u32,
        keep_alive: &str,
    ) -> Result<String, StudioError> {
        self.observed_keep_alive
            .lock()
            .unwrap()
            .push(keep_alive.to_string());
        if let Some(sys) = messages.first() {
            self.observed_system_prompts
                .lock()
                .unwrap()
                .push(sys.content.clone());
        }
        let user_msgs = messages.iter().filter(|m| m.role == "user").count();
        self.observed_user_counts.lock().unwrap().push(user_msgs);
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| StudioError::Direction("no mock response left".into()))
    }

    async fn is_model_loaded(&self, _model: &str) -> Result<bool, StudioError> {
        Ok(self.loaded)
    }

    async fn unload_model(&self, model: &str) -> Result<(), StudioError> {
        self.unloaded_models
            .lock()
            .unwrap()
            .push(model.to_string());
        Ok(())
    }
}

fn make_passage(id: &str, scene: &str, kind: PassageKind, text: &str) -> Passage {
    Passage {
        id: id.to_string(),
        scene: scene.to_string(),
        kind,
        text: text.to_string(),
        source_start: 0,
        source_end: text.len(),
        source_utf16_start: 0,
        source_utf16_end: text.encode_utf16().count(),
        paragraph_end: true,
        turn: if kind == PassageKind::Dialogue {
            id.to_string()
        } else {
            String::new()
        },
    }
}

fn single_narration_response(id: &str, continuity: &str) -> String {
    json!({
        "cues": [
            {
                "id": id,
                "speaker": "narrator",
                "mood": "neutral",
                "intensity": 0,
                "pace": "normal",
                "pause": 0,
                "uncertain": false
            }
        ],
        "continuity": continuity
    })
    .to_string()
}

#[test]
fn qwen4_uncensored_catalog_entries_and_existing_models_present() {
    assert_eq!(
        QWEN4_UNCENSORED_HF_REPO,
        "MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K"
    );
    assert_eq!(
        QWEN4_UNCENSORED_OLLAMA_TAG,
        "hf.co/MobiusDevelopment/Qwen4-35B-A3B-Uncensored-A8E4-128K"
    );

    let catalog = builtin_model_catalog();

    let hf = catalog
        .iter()
        .find(|m| m.id == QWEN4_UNCENSORED_HF_REPO)
        .expect("HF Qwen4 uncensored entry");
    assert_eq!(hf.kind, ModelKind::Llm);
    assert_eq!(hf.approx_size_mb, 19_500);
    assert_eq!(hf.license, "Apache-2.0");
    assert!(!hf.non_commercial_only);
    assert!(matches!(
        &hf.source,
        ModelSource::HuggingFace { repo_id, files }
            if repo_id == QWEN4_UNCENSORED_HF_REPO && !files.is_empty()
    ));

    let ollama = catalog
        .iter()
        .find(|m| m.id == QWEN4_UNCENSORED_OLLAMA_TAG)
        .expect("Ollama Qwen4 uncensored entry");
    assert_eq!(ollama.kind, ModelKind::Llm);
    assert_eq!(ollama.approx_size_mb, 19_500);
    assert_eq!(ollama.license, "Apache-2.0");
    assert!(!ollama.non_commercial_only);
    assert!(matches!(
        &ollama.source,
        ModelSource::Ollama { tag } if tag == QWEN4_UNCENSORED_OLLAMA_TAG
    ));

    // Existing catalog entries must remain intact.
    assert!(catalog.iter().any(|m| m.id == QWEN4_OLLAMA_TAG));
    assert!(catalog.iter().any(|m| m.id == QWEN3_8_27B_OLLAMA_TAG));

    // Footprint estimator recognizes uncensored Qwen4.
    assert_eq!(estimate_llm_vram_mb(Some(QWEN4_UNCENSORED_HF_REPO)), 19_500);
    assert_eq!(
        estimate_llm_vram_mb(Some(QWEN4_UNCENSORED_OLLAMA_TAG)),
        19_500
    );
}

#[test]
fn ai_runtime_config_vram_policy_round_trip_and_legacy_deserialization() {
    let default_cfg = AiRuntimeConfig::default();
    assert_eq!(
        default_cfg.vram_policy,
        VramResidencyPolicy::PhaseGrouped {
            vram_budget_mb: DEFAULT_VRAM_BUDGET_MB,
            keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
        }
    );
    assert_eq!(default_cfg.vram_policy.keep_alive_secs(), 900);
    assert_eq!(default_cfg.vram_policy.active_keep_alive(), DEFAULT_KEEP_ALIVE);
    assert_eq!(DirectionConfig::default().keep_alive, DEFAULT_KEEP_ALIVE);

    // Round-trip every policy variant.
    for policy in [
        VramResidencyPolicy::KeepWarm {
            keep_alive_secs: 1800,
        },
        VramResidencyPolicy::PhaseGrouped {
            vram_budget_mb: 22_500,
            keep_alive_secs: 900,
        },
        VramResidencyPolicy::EvictAfterPhase,
    ] {
        let cfg = AiRuntimeConfig {
            vram_policy: policy,
            ..AiRuntimeConfig::default()
        };
        let encoded = serde_json::to_string(&cfg).unwrap();
        let decoded: AiRuntimeConfig = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, cfg);
    }

    // Legacy JSON without `vram_policy` deserializes cleanly to the 24 GB PhaseGrouped default.
    let legacy_json = json!({
        "gpu_backend": "auto",
        "tts_engine": "qwen3_tts_1_7b",
        "stt_engine": "whisper_base",
        "llm_director": "qwen3_8_27b",
        "distribution_profile": "non_commercial",
        "ollama_url": "http://127.0.0.1:11434",
        "voicebox_data_dir": "/tmp/voicebox"
    })
    .to_string();
    let decoded: AiRuntimeConfig = serde_json::from_str(&legacy_json).unwrap();
    assert_eq!(decoded.vram_policy, VramResidencyPolicy::default());

    assert_eq!(format_keep_alive(0), "0");
    assert_eq!(format_keep_alive(45), "45s");
    assert_eq!(format_keep_alive(900), "15m");
    assert_eq!(format_keep_alive(3600), "1h");
}

#[test]
fn keep_warm_and_fitting_phase_grouped_emit_zero_evictions() {
    let qwen4_kokoro = ModelFootprintMb {
        llm_mb: 19_500,
        tts_mb: 400,
        stt_mb: 250,
        kv_cache_mb: 512,
    };
    let planner = VramBudgetPlanner::new(qwen4_kokoro);
    let llm = ResidentModel::new(QWEN4_UNCENSORED_OLLAMA_TAG, ModelKind::Llm, 20_012);
    let tts = ResidentModel::new("kokoro-82m", ModelKind::Tts, 400);
    let stt = ResidentModel::new("openai/whisper-tiny", ModelKind::Stt, 250);

    // KeepWarm never evicts across scenes, books, or phase transitions.
    let keep_warm = VramResidencyPolicy::keep_warm();
    assert_eq!(
        planner.plan_transition(keep_warm, &[], StudioPhase::Direction),
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        planner.plan_transition(keep_warm, std::slice::from_ref(&llm), StudioPhase::Direction),
        ResidencyAction::ReuseWarm
    );
    assert_eq!(
        planner.plan_transition(keep_warm, std::slice::from_ref(&llm), StudioPhase::Synthesis),
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        planner.plan_transition(
            keep_warm,
            &[llm.clone(), tts.clone(), stt.clone()],
            StudioPhase::Verification
        ),
        ResidencyAction::ReuseWarm
    );
    assert_eq!(
        planner.plan_transition(
            keep_warm,
            &[llm.clone(), tts.clone(), stt.clone()],
            StudioPhase::Revision
        ),
        ResidencyAction::ReuseWarm
    );

    // PhaseGrouped on 24 GB (22,500 MiB) with Qwen4 + compact Kokoro-82M keeps both resident (0 evictions).
    let pg24 = VramResidencyPolicy::phase_grouped_24gb();
    assert!(qwen4_kokoro.total_mb() <= DEFAULT_VRAM_BUDGET_MB);
    assert_eq!(
        planner.plan_transition(pg24, std::slice::from_ref(&llm), StudioPhase::Synthesis),
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        planner.plan_transition(
            pg24,
            &[llm.clone(), tts.clone(), stt.clone()],
            StudioPhase::Synthesis
        ),
        ResidencyAction::ReuseWarm
    );
    assert_eq!(
        planner.plan_transition(
            pg24,
            &[llm, tts, stt],
            StudioPhase::Verification
        ),
        ResidencyAction::ReuseWarm
    );

    // Also verify Qwen4 + CPU Kokoro-82M (0 MiB GPU footprint).
    let qwen4_cpu_tts = ModelFootprintMb {
        llm_mb: 19_500,
        tts_mb: 0,
        stt_mb: 0,
        kv_cache_mb: 1_024,
    };
    let cpu_planner = VramBudgetPlanner::new(qwen4_cpu_tts);
    let llm_cpu = ResidentModel::new(QWEN4_UNCENSORED_OLLAMA_TAG, ModelKind::Llm, 20_524);
    assert_eq!(
        cpu_planner.plan_transition(pg24, &[llm_cpu], StudioPhase::Synthesis),
        ResidencyAction::ReuseWarm
    );
}

#[test]
fn phase_grouped_24gb_qwen4_plus_qwen3_tts_evicts_exactly_once_at_boundary() {
    let footprint = ModelFootprintMb {
        llm_mb: 19_500,
        tts_mb: 4_600,
        stt_mb: 450,
        kv_cache_mb: 0,
    };
    let planner = VramBudgetPlanner::new(footprint);
    let policy = VramResidencyPolicy::phase_grouped_24gb();
    let llm = ResidentModel::new(QWEN4_UNCENSORED_OLLAMA_TAG, ModelKind::Llm, 19_500);

    // Multiple scenes/books in Direction reuse the warm LLM (0 evictions).
    assert_eq!(
        planner.plan_transition(policy, &[], StudioPhase::Direction),
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        planner.plan_transition(policy, std::slice::from_ref(&llm), StudioPhase::Direction),
        ResidencyAction::ReuseWarm
    );

    // Single eviction at Direction -> Synthesis because 19,500 + 4,600 + 450 > 22,500.
    let handoff = planner.plan_transition(policy, &[llm], StudioPhase::Synthesis);
    assert_eq!(
        handoff,
        ResidencyAction::EvictThenLoad(vec![QWEN4_UNCENSORED_OLLAMA_TAG.to_string()])
    );

    // After LLM eviction, TTS + STT fit together with zero further evictions.
    let tts = ResidentModel::new("Qwen/Qwen3-TTS-12Hz-1.7B-Base", ModelKind::Tts, 4_600);
    let stt = ResidentModel::new("openai/whisper-base", ModelKind::Stt, 450);
    assert_eq!(
        planner.plan_transition(policy, std::slice::from_ref(&tts), StudioPhase::Verification),
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        planner.plan_transition(policy, &[tts, stt], StudioPhase::Synthesis),
        ResidencyAction::ReuseWarm
    );
}

#[test]
fn phase_grouped_batch_plan_groups_three_books_into_two_waves() {
    let books = vec![
        "book-1".to_string(),
        "book-2".to_string(),
        "book-3".to_string(),
    ];

    // Case A: Over-budget on 24 GB (Qwen4 Uncensored + Qwen3-TTS 1.7B + Whisper Base)
    let heavy_fp = ModelFootprintMb::estimate(
        Some(QWEN4_UNCENSORED_OLLAMA_TAG),
        TtsEngineChoice::Qwen3Tts1_7B,
        SttEngineChoice::WhisperBase,
        0,
    );
    assert_eq!(heavy_fp.llm_mb, 19_500);
    assert_eq!(heavy_fp.tts_mb, 4_600);
    assert_eq!(heavy_fp.stt_mb, 450);

    let heavy_plan = PhaseGroupedBatchPlan::build(
        &books,
        VramResidencyPolicy::phase_grouped_24gb(),
        heavy_fp,
        QWEN4_UNCENSORED_OLLAMA_TAG,
        TtsEngineChoice::Qwen3Tts1_7B.model_id(),
        SttEngineChoice::WhisperBase.model_id(),
    );
    assert_eq!(heavy_plan.direction_wave.len(), 3);
    assert_eq!(heavy_plan.synthesis_wave.len(), 3);
    assert_eq!(heavy_plan.llm_loads, 1);
    assert_eq!(heavy_plan.audio_loads, 1);
    assert_eq!(heavy_plan.total_evictions, 1);
    assert_eq!(
        heavy_plan.phase_handoff,
        ResidencyAction::EvictThenLoad(vec![QWEN4_UNCENSORED_OLLAMA_TAG.to_string()])
    );
    assert_eq!(
        heavy_plan.direction_wave[0].action,
        ResidencyAction::KeepAllResident
    );
    assert_eq!(
        heavy_plan.direction_wave[1].action,
        ResidencyAction::ReuseWarm
    );
    assert_eq!(
        heavy_plan.direction_wave[2].action,
        ResidencyAction::ReuseWarm
    );
    for step in &heavy_plan.synthesis_wave {
        assert_eq!(step.phase, StudioPhase::Synthesis);
        assert_eq!(step.action, ResidencyAction::ReuseWarm);
    }

    // Case B: Fits in budget (Qwen4 Uncensored + Kokoro-82M + Whisper Tiny) -> 0 evictions.
    let compact_fp = ModelFootprintMb::estimate(
        Some(QWEN4_UNCENSORED_OLLAMA_TAG),
        TtsEngineChoice::Kokoro82M,
        SttEngineChoice::WhisperTiny,
        512,
    );
    let compact_plan = PhaseGroupedBatchPlan::build(
        &books,
        VramResidencyPolicy::phase_grouped_24gb(),
        compact_fp,
        QWEN4_UNCENSORED_OLLAMA_TAG,
        TtsEngineChoice::Kokoro82M.model_id(),
        SttEngineChoice::WhisperTiny.model_id(),
    );
    assert_eq!(compact_plan.total_evictions, 0);
    assert_eq!(compact_plan.llm_loads, 1);
    assert_eq!(compact_plan.audio_loads, 1);
    assert_eq!(compact_plan.phase_handoff, ResidencyAction::KeepAllResident);

    // Case C: EvictAfterPhase (<= 12 GB strict mode) evicts LLM at handoff even if small.
    let strict_plan = PhaseGroupedBatchPlan::build(
        &books,
        VramResidencyPolicy::EvictAfterPhase,
        compact_fp,
        QWEN4_UNCENSORED_OLLAMA_TAG,
        TtsEngineChoice::Kokoro82M.model_id(),
        SttEngineChoice::WhisperTiny.model_id(),
    );
    assert_eq!(strict_plan.total_evictions, 1);
    assert!(strict_plan.phase_handoff.requires_eviction());
}

#[tokio::test]
async fn ollama_director_honors_residency_policy_keep_alive_and_static_system_prefix() {
    let book1_parts = vec![
        make_passage("1.1.0", "1.1", PassageKind::Narration, "The harbor was quiet."),
        make_passage("2.1.0", "2.1", PassageKind::Narration, "A bell tolled twice."),
    ];

    // First response is intentionally invalid JSON to verify retries keep `messages[0]` identical!
    let backend = Arc::new(RecordingBackend::new(
        vec![
            "not valid json".to_string(),
            single_narration_response("1.1.0", "Harbor opens."),
            single_narration_response("2.1.0", "Bell tolls."),
        ],
        false,
    ));
    let config = DirectionConfig {
        model: QWEN4_UNCENSORED_OLLAMA_TAG.to_string(),
        single_pass: true,
        concurrency: 1,
        ..DirectionConfig::default()
    };

    // KeepWarm policy: 0 evictions, keeps 15m keep_alive, static system prompt across batches & retries.
    let keep_warm_director = OllamaDirector::with_vram_policy(
        backend.clone(),
        config.clone(),
        VramResidencyPolicy::KeepWarm {
            keep_alive_secs: 900,
        },
        ModelFootprintMb::estimate(
            Some(QWEN4_UNCENSORED_OLLAMA_TAG),
            TtsEngineChoice::Qwen3Tts1_7B,
            SttEngineChoice::WhisperBase,
            0,
        ),
    );
    let out = keep_warm_director
        .analyze(&book1_parts, &BTreeMap::new())
        .await
        .unwrap();
    assert!(!out.unloaded_model);
    assert!(backend.unloaded_models.lock().unwrap().is_empty());

    let keep_alives = backend.observed_keep_alive.lock().unwrap().clone();
    assert_eq!(keep_alives, vec!["15m", "15m", "15m"]);

    let expected_sys = system_prompt(calibre_studio::CUES_TASK);
    let sys_prompts = backend.observed_system_prompts.lock().unwrap().clone();
    assert_eq!(sys_prompts.len(), 3);
    assert!(
        sys_prompts.iter().all(|s| s == &expected_sys),
        "system prompt must remain byte-for-byte identical across retries and scene batches"
    );
    // Retry appended a second user message rather than mutating the system prompt.
    let user_counts = backend.observed_user_counts.lock().unwrap().clone();
    assert_eq!(user_counts, vec![1, 2, 1]);

    // PhaseGrouped over 24 GB with Qwen4 Uncensored + Qwen3-TTS 1.7B:
    // 0 evictions while staying in Direction wave, exactly 1 eviction at Synthesis boundary.
    let wave_backend = Arc::new(RecordingBackend::new(
        vec![
            single_narration_response("1.1.0", "Book 1."),
            single_narration_response("2.1.0", "Book 2."),
        ],
        false,
    ));
    let heavy_fp = ModelFootprintMb::estimate(
        Some(QWEN4_UNCENSORED_OLLAMA_TAG),
        TtsEngineChoice::Qwen3Tts1_7B,
        SttEngineChoice::WhisperBase,
        0,
    );
    let wave_director = OllamaDirector::with_vram_policy(
        wave_backend.clone(),
        config.clone(),
        VramResidencyPolicy::phase_grouped_24gb(),
        heavy_fp,
    )
    .with_next_phase(StudioPhase::Direction);

    let out1 = wave_director
        .direct_passages(&book1_parts[..1], &BTreeMap::new())
        .await
        .unwrap();
    assert!(!out1.unloaded_model);
    assert!(wave_backend.unloaded_models.lock().unwrap().is_empty());

    let out2 = wave_director
        .direct_passages_for_phase(&book1_parts[1..], &BTreeMap::new(), StudioPhase::Synthesis)
        .await
        .unwrap();
    assert!(out2.unloaded_model);
    assert_eq!(
        wave_backend.unloaded_models.lock().unwrap().as_slice(),
        &[QWEN4_UNCENSORED_OLLAMA_TAG]
    );

    // PhaseGrouped with Qwen4 Uncensored + compact Kokoro-82M: 0 evictions even at Synthesis.
    let compact_backend = Arc::new(RecordingBackend::new(
        vec![single_narration_response("1.1.0", "Fits.")],
        false,
    ));
    let compact_director = OllamaDirector::with_vram_policy(
        compact_backend.clone(),
        config,
        VramResidencyPolicy::phase_grouped_24gb(),
        ModelFootprintMb::estimate(
            Some(QWEN4_UNCENSORED_OLLAMA_TAG),
            TtsEngineChoice::Kokoro82M,
            SttEngineChoice::WhisperTiny,
            512,
        ),
    );
    let out_compact = compact_director
        .analyze(&book1_parts[..1], &BTreeMap::new())
        .await
        .unwrap();
    assert!(!out_compact.unloaded_model);
    assert!(compact_backend.unloaded_models.lock().unwrap().is_empty());
}
