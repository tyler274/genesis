#![deny(warnings)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use genesis_studio::{
    AiRuntimeConfig, DEFAULT_AHA_PROFILE_ID, DEFAULT_DESIGN_HF_REPO, DEFAULT_DESIGN_LOCAL_DIR,
    DEFAULT_DESIGN_SAMPLE_PATH, DEFAULT_DESIGN_VOICE_ID, DEFAULT_DESIGN_VOICE_NAME,
    DirectionConfig, DistributionProfile, DownloadProgressFn, DownloadTransport, GpuBackendChoice,
    LlmDirectorChoice, ModelAssetSpec, ModelDownloadState, ModelError, ModelKind, ModelManager,
    ModelSource, QWEN3_8_27B_OLLAMA_TAG, QWEN4_OLLAMA_TAG, QWEN4_UNCENSORED_OLLAMA_TAG,
    SttEngineChoice, TtsEngineChoice, VoiceProfileDto, builtin_model_catalog,
    detect_local_design_bundle_dir, resolve_voice_or_default_aha, resolve_voice_or_default_design,
};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use voicebox_core::async_trait;

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[derive(Default)]
struct MockTransport {
    hf_payloads: BTreeMap<(String, String), Vec<u8>>,
    hf_calls: Mutex<Vec<(String, String, u64)>>,
    ollama_tags: Vec<String>,
    fail_ollama_list: bool,
    pulled_tags: Mutex<Vec<String>>,
}

#[async_trait]
impl DownloadTransport for MockTransport {
    async fn download_hf_file(
        &self,
        repo_id: &str,
        file: &str,
        part_path: &Path,
        resume_from: u64,
        on_progress: DownloadProgressFn,
    ) -> Result<u64, ModelError> {
        self.hf_calls
            .lock()
            .unwrap()
            .push((repo_id.to_string(), file.to_string(), resume_from));
        let payload = self
            .hf_payloads
            .get(&(repo_id.to_string(), file.to_string()))
            .ok_or_else(|| ModelError::Transport(format!("missing mock asset {repo_id}/{file}")))?;
        let total = payload.len() as u64;
        let start = usize::try_from(resume_from)
            .map_err(|_| ModelError::Transport("resume offset overflow".to_string()))?;
        if start > payload.len() {
            return Err(ModelError::Transport("resume offset past EOF".to_string()));
        }

        if let Some(parent) = part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?;
        }
        let mut out = if resume_from > 0 {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(part_path)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?
        } else {
            tokio::fs::File::create(part_path)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?
        };

        let remainder = &payload[start..];
        let mid = remainder.len() / 2;
        let chunks: Vec<&[u8]> = if remainder.is_empty() {
            vec![]
        } else if mid == 0 {
            vec![remainder]
        } else {
            vec![&remainder[..mid], &remainder[mid..]]
        };

        let mut written = resume_from;
        for chunk in chunks {
            out.write_all(chunk)
                .await
                .map_err(|e| ModelError::Io(e.to_string()))?;
            written += chunk.len() as u64;
            on_progress(written, Some(total));
        }
        out.flush()
            .await
            .map_err(|e| ModelError::Io(e.to_string()))?;
        Ok(written)
    }

    async fn pull_ollama_tag(
        &self,
        _ollama_url: &str,
        tag: &str,
        on_progress: DownloadProgressFn,
    ) -> Result<String, ModelError> {
        self.pulled_tags.lock().unwrap().push(tag.to_string());
        on_progress(50, Some(100));
        on_progress(100, Some(100));
        Ok(format!("ollama://{tag}"))
    }

    async fn list_ollama_tags(&self, _ollama_url: &str) -> Result<Vec<String>, ModelError> {
        if self.fail_ollama_list {
            return Err(ModelError::Transport("ollama offline".to_string()));
        }
        Ok(self.ollama_tags.clone())
    }
}

#[test]
fn ai_runtime_config_json_round_trip_and_director_mapping() {
    let default_cfg = AiRuntimeConfig::default();
    assert_eq!(default_cfg.distribution_profile, DistributionProfile::NonCommercial);
    assert_eq!(default_cfg.default_voice_id, DEFAULT_DESIGN_VOICE_ID);
    assert_eq!(default_cfg.design_voice_hf_repo, DEFAULT_DESIGN_HF_REPO);
    assert!(default_cfg.validate().is_ok());

    assert_eq!(LlmDirectorChoice::default(), LlmDirectorChoice::Qwen4);
    assert_eq!(default_cfg.llm_director, LlmDirectorChoice::Qwen4);
    assert_eq!(DirectionConfig::default().model, QWEN4_UNCENSORED_OLLAMA_TAG);
    assert_eq!(
        LlmDirectorChoice::Qwen4.ollama_tag(),
        Some(QWEN4_UNCENSORED_OLLAMA_TAG)
    );
    assert_eq!(
        LlmDirectorChoice::Qwen4.display_name(),
        "Qwen4 35B-A3B Uncensored (128K, 24 GB VRAM)"
    );
    assert_eq!(
        LlmDirectorChoice::Custom(QWEN4_OLLAMA_TAG.to_string()).ollama_tag(),
        Some(QWEN4_OLLAMA_TAG)
    );
    assert_eq!(
        LlmDirectorChoice::Qwen3_8_27B.ollama_tag(),
        Some(QWEN3_8_27B_OLLAMA_TAG)
    );
    assert_eq!(LlmDirectorChoice::LocalGguf.ollama_tag(), None);
    assert_eq!(
        LlmDirectorChoice::Custom("my/model:q4".to_string()).ollama_tag(),
        Some("my/model:q4")
    );

    let cfg = AiRuntimeConfig {
        gpu_backend: GpuBackendChoice::CudaOxide,
        tts_engine: TtsEngineChoice::OmniVoice,
        stt_engine: SttEngineChoice::WhisperLargeV3Turbo,
        llm_director: LlmDirectorChoice::Qwen4,
        distribution_profile: DistributionProfile::NonCommercial,
        default_voice_id: DEFAULT_DESIGN_VOICE_ID.to_string(),
        design_voice_hf_repo: DEFAULT_DESIGN_HF_REPO.to_string(),
        ollama_url: "http://127.0.0.1:11434".to_string(),
        voicebox_data_dir: "/tmp/voicebox".to_string(),
        hybrid_offload_url: Some("http://gpu-node.local:8080".to_string()),
        vram_policy: Default::default(),
        cover_gen_backend: Default::default(),
        cover_gen_url: Some("http://127.0.0.1:7860".to_string()),
    };

    let json = serde_json::to_string_pretty(&cfg).expect("serialize AiRuntimeConfig");
    let decoded: AiRuntimeConfig = serde_json::from_str(&json).expect("deserialize AiRuntimeConfig");
    assert_eq!(decoded, cfg);
    assert!(decoded.validate().is_ok());

    let commercial_omnivoice = AiRuntimeConfig {
        distribution_profile: DistributionProfile::Commercial,
        ..cfg.clone()
    };
    assert!(
        commercial_omnivoice.validate().is_err(),
        "Commercial profile must reject OmniVoice"
    );

    let empty_design_repo = AiRuntimeConfig {
        design_voice_hf_repo: "   ".to_string(),
        ..cfg.clone()
    };
    assert!(
        empty_design_repo.validate().is_err(),
        "empty design_voice_hf_repo must fail validation"
    );

    let custom_cfg = AiRuntimeConfig {
        llm_director: LlmDirectorChoice::Custom("llama3:70b".to_string()),
        ..default_cfg
    };
    let custom_json = serde_json::to_string(&custom_cfg).unwrap();
    let custom_back: AiRuntimeConfig = serde_json::from_str(&custom_json).unwrap();
    assert_eq!(custom_back, custom_cfg);
}

#[test]
fn builtin_catalog_covers_all_required_models() {
    let catalog = builtin_model_catalog();
    let ids: Vec<&str> = catalog.iter().map(|s| s.id.as_str()).collect();
    for expected in [
        "Qwen/Qwen3-TTS-12Hz-1.7B-Base",
        "Qwen/Qwen3-TTS-12Hz-0.6B-Base",
        "k2-fsa/OmniVoice",
        DEFAULT_DESIGN_HF_REPO,
        "kokoro-82m",
        "openai/whisper-base",
        "openai/whisper-large-v3-turbo",
        "openai/whisper-tiny",
        QWEN4_OLLAMA_TAG,
        QWEN3_8_27B_OLLAMA_TAG,
        "black-forest-labs/FLUX.1-schnell",
        "Tongyi-MAI/Z-Image-Turbo",
    ] {
        assert!(ids.contains(&expected), "missing catalog model: {expected}");
    }
    assert_eq!(catalog.len(), 18);
    let design = catalog
        .iter()
        .find(|s| s.id == DEFAULT_DESIGN_HF_REPO)
        .expect("Design personal voice bundle entry");
    assert_eq!(design.kind, ModelKind::Tts);
    assert!(design.non_commercial_only);
    assert!(design.license.contains("CC-BY-NC"));
    assert_eq!(design.approx_size_mb, 3350);
    let flux = catalog
        .iter()
        .find(|s| s.id == "black-forest-labs/FLUX.1-schnell")
        .expect("FLUX.1-schnell entry");
    assert_eq!(flux.kind, genesis_studio::ModelKind::ImageGen);
    assert_eq!(flux.license, "Apache-2.0");
    assert!(!flux.non_commercial_only);
    let zimg = catalog
        .iter()
        .find(|s| s.id == "Tongyi-MAI/Z-Image-Turbo")
        .expect("Z-Image-Turbo entry");
    assert_eq!(zimg.kind, genesis_studio::ModelKind::ImageGen);
    assert_eq!(zimg.license, "Apache-2.0");
    assert!(!zimg.non_commercial_only);
    assert_eq!(
        serde_json::to_string(&genesis_studio::ModelKind::ImageGen).unwrap(),
        "\"image_gen\""
    );
    let omni = catalog
        .iter()
        .find(|s| s.id == "k2-fsa/OmniVoice")
        .expect("OmniVoice entry");
    assert!(omni.non_commercial_only);
    assert!(omni.license.contains("CC-BY-NC"));
}

#[tokio::test]
async fn commercial_profile_rejects_omnivoice_while_non_commercial_allows() {
    let tmp = tempfile::tempdir().unwrap();
    let payload = b"omnivoice-weights".to_vec();
    let mut hf_payloads = BTreeMap::new();
    hf_payloads.insert(
        ("k2-fsa/OmniVoice".to_string(), "config.json".to_string()),
        b"{}".to_vec(),
    );
    hf_payloads.insert(
        (
            "k2-fsa/OmniVoice".to_string(),
            "model.safetensors".to_string(),
        ),
        payload,
    );
    let transport = Arc::new(MockTransport {
        hf_payloads,
        ..Default::default()
    });

    let manager = ModelManager::with_transport(
        tmp.path().to_path_buf(),
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::Commercial,
        builtin_model_catalog(),
        transport.clone(),
    );

    let denied_list = manager.list_models();
    let omni_status = denied_list
        .iter()
        .find(|m| m.spec.id == "k2-fsa/OmniVoice")
        .unwrap();
    assert!(!omni_status.allowed);
    assert!(omni_status.policy_reason.is_some());

    let err = manager
        .download_model("k2-fsa/OmniVoice")
        .await
        .expect_err("commercial profile must fail-closed on OmniVoice");
    assert!(matches!(err, ModelError::PolicyDenied { .. }));

    let design_status = denied_list
        .iter()
        .find(|m| m.spec.id == DEFAULT_DESIGN_HF_REPO)
        .unwrap();
    assert!(!design_status.allowed);
    assert!(design_status.policy_reason.is_some());
    let design_err = manager
        .download_model(DEFAULT_DESIGN_HF_REPO)
        .await
        .expect_err("commercial profile must fail-closed on Design personal bundle");
    assert!(matches!(design_err, ModelError::PolicyDenied { .. }));
    assert!(
        transport.hf_calls.lock().unwrap().is_empty(),
        "transport must never be invoked when policy denies download"
    );

    manager.set_distribution_profile(DistributionProfile::NonCommercial);
    let ok = manager
        .download_model("k2-fsa/OmniVoice")
        .await
        .expect("non-commercial profile must allow OmniVoice");
    assert!(ok.allowed);
    assert!(matches!(ok.state, ModelDownloadState::Downloaded { .. }));
}

#[tokio::test]
async fn resumable_download_emits_progress_events_and_verifies_sha256() {
    let tmp = tempfile::tempdir().unwrap();
    let full_bytes = b"0123456789abcdef-qwen3-tts-weights-payload".to_vec();
    let expected_sha = sha256_hex(&full_bytes);
    let prefix_len = 10usize;

    let mut manifest = BTreeMap::new();
    manifest.insert("model.safetensors".to_string(), expected_sha.clone());

    let spec = ModelAssetSpec {
        id: "test/qwen3-resume".to_string(),
        display_name: "Test Qwen3 Resume".to_string(),
        kind: ModelKind::Tts,
        source: ModelSource::HuggingFace {
            repo_id: "test/qwen3-resume".to_string(),
            files: vec!["model.safetensors".to_string()],
        },
        license: "Apache-2.0".to_string(),
        non_commercial_only: false,
        approx_size_mb: 1,
        sha256_manifest: manifest,
    };

    let mut hf_payloads = BTreeMap::new();
    hf_payloads.insert(
        (
            "test/qwen3-resume".to_string(),
            "model.safetensors".to_string(),
        ),
        full_bytes.clone(),
    );
    let transport = Arc::new(MockTransport {
        hf_payloads,
        ..Default::default()
    });

    let manager = ModelManager::with_transport(
        tmp.path().to_path_buf(),
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::Commercial,
        vec![spec],
        transport.clone(),
    );

    // Pre-seed a partial `.part` file to verify resume offset handling.
    let target_dir = manager
        .hf_repo_dir("test/qwen3-resume")
        .join("snapshots")
        .join("main");
    std::fs::create_dir_all(&target_dir).unwrap();
    let part_path = target_dir.join("model.safetensors.part");
    std::fs::write(&part_path, &full_bytes[..prefix_len]).unwrap();

    let mut rx = manager.subscribe();
    let status = manager
        .download_model("test/qwen3-resume")
        .await
        .expect("resumed download succeeds");

    assert!(matches!(status.state, ModelDownloadState::Downloaded { .. }));
    let calls = transport.hf_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, prefix_len as u64);

    let final_path = target_dir.join("model.safetensors");
    assert!(final_path.is_file());
    assert!(!part_path.exists());
    assert_eq!(std::fs::read(&final_path).unwrap(), full_bytes);

    let mut saw_downloading = false;
    let mut saw_downloaded = false;
    while let Ok(evt) = rx.try_recv() {
        match evt.state {
            ModelDownloadState::Downloading { .. } => saw_downloading = true,
            ModelDownloadState::Downloaded { .. } => saw_downloaded = true,
            _ => {}
        }
    }
    assert!(saw_downloading, "expected Downloading progress event");
    assert!(saw_downloaded, "expected Downloaded completion event");
}

#[tokio::test]
async fn sha256_mismatch_rejects_and_removes_corrupt_part_file() {
    let tmp = tempfile::tempdir().unwrap();
    let mut manifest = BTreeMap::new();
    manifest.insert("model.safetensors".to_string(), "0".repeat(64));

    let spec = ModelAssetSpec {
        id: "test/bad-sha".to_string(),
        display_name: "Bad SHA Model".to_string(),
        kind: ModelKind::Tts,
        source: ModelSource::HuggingFace {
            repo_id: "test/bad-sha".to_string(),
            files: vec!["model.safetensors".to_string()],
        },
        license: "Apache-2.0".to_string(),
        non_commercial_only: false,
        approx_size_mb: 1,
        sha256_manifest: manifest,
    };

    let mut hf_payloads = BTreeMap::new();
    hf_payloads.insert(
        ("test/bad-sha".to_string(), "model.safetensors".to_string()),
        b"corrupted-bytes".to_vec(),
    );
    let transport = Arc::new(MockTransport {
        hf_payloads,
        ..Default::default()
    });

    let manager = ModelManager::with_transport(
        tmp.path().to_path_buf(),
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::NonCommercial,
        vec![spec],
        transport,
    );

    let err = manager
        .download_model("test/bad-sha")
        .await
        .expect_err("checksum mismatch must fail");
    assert!(matches!(err, ModelError::ChecksumMismatch { .. }));

    let target_dir = manager
        .hf_repo_dir("test/bad-sha")
        .join("snapshots")
        .join("main");
    assert!(!target_dir.join("model.safetensors").exists());
    assert!(!target_dir.join("model.safetensors.part").exists());

    let status = manager.get_model("test/bad-sha").unwrap();
    assert!(matches!(status.state, ModelDownloadState::Failed { .. }));
}

#[tokio::test]
async fn scan_local_detects_hf_cache_and_ollama_tags_and_pulls_ollama() {
    let tmp = tempfile::tempdir().unwrap();
    let transport = Arc::new(MockTransport {
        ollama_tags: vec![QWEN3_8_27B_OLLAMA_TAG.to_string()],
        ..Default::default()
    });

    let manager = ModelManager::with_transport(
        tmp.path().to_path_buf(),
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::NonCommercial,
        builtin_model_catalog(),
        transport.clone(),
    );

    let whisper_snap = manager
        .hf_repo_dir("openai/whisper-tiny")
        .join("snapshots")
        .join("abc123");
    std::fs::create_dir_all(&whisper_snap).unwrap();
    for file in ["config.json", "model.safetensors", "tokenizer.json"] {
        std::fs::write(whisper_snap.join(file), b"ok").unwrap();
    }

    let statuses = manager.scan_local().await;
    let whisper = statuses
        .iter()
        .find(|s| s.spec.id == "openai/whisper-tiny")
        .unwrap();
    assert!(matches!(whisper.state, ModelDownloadState::Downloaded { .. }));

    let qwen38 = statuses
        .iter()
        .find(|s| s.spec.id == QWEN3_8_27B_OLLAMA_TAG)
        .unwrap();
    assert!(matches!(qwen38.state, ModelDownloadState::Downloaded { .. }));

    let qwen4 = statuses
        .iter()
        .find(|s| s.spec.id == QWEN4_OLLAMA_TAG)
        .unwrap();
    assert!(matches!(qwen4.state, ModelDownloadState::NotDownloaded));

    let pulled = manager.download_model(QWEN4_OLLAMA_TAG).await.unwrap();
    assert!(matches!(
        pulled.state,
        ModelDownloadState::Downloaded { ref path } if path == &format!("ollama://{QWEN4_OLLAMA_TAG}")
    ));
    assert_eq!(
        *transport.pulled_tags.lock().unwrap(),
        vec![QWEN4_OLLAMA_TAG.to_string()]
    );
}

#[test]
fn resolve_voice_or_default_design_and_legacy_aliases() {
    let custom = VoiceProfileDto {
        id: "custom-voice-1".to_string(),
        name: "Custom Narrator".to_string(),
        engine: "qwen3_tts_1_7b".to_string(),
        is_default_aha: false,
        sample_path: Some("/tmp/custom.wav".to_string()),
        is_cloned: true,
        supported_engines: VoiceProfileDto::default_dual_engines(),
    };

    let aha_entry = VoiceProfileDto {
        id: DEFAULT_AHA_PROFILE_ID.to_string(),
        name: "Aha Legacy Label".to_string(),
        engine: "qwen3_tts_1_7b".to_string(),
        is_default_aha: true,
        sample_path: Some("/tmp/aha.wav".to_string()),
        is_cloned: true,
        supported_engines: VoiceProfileDto::default_dual_engines(),
    };

    // Empty catalog + None -> synthesized default Design profile.
    let fallback = resolve_voice_or_default_design(None, &[]);
    assert_eq!(fallback.id, DEFAULT_DESIGN_VOICE_ID);
    assert_eq!(fallback.name, DEFAULT_DESIGN_VOICE_NAME);
    assert_eq!(fallback.engine, "omnivoice");
    assert!(fallback.is_default_aha);
    assert!(fallback.is_cloned);
    assert_eq!(
        fallback.sample_path.as_deref(),
        Some(DEFAULT_DESIGN_SAMPLE_PATH)
    );

    // Requested None, empty, whitespace, design-omnivoice, aha-default, or legacy AHA ID -> Design.
    let profiles = vec![custom.clone(), aha_entry];
    for req in [
        None,
        Some(""),
        Some("   "),
        Some(DEFAULT_DESIGN_VOICE_ID),
        Some("aha-default"),
        Some(DEFAULT_AHA_PROFILE_ID),
        Some("missing-id"),
    ] {
        let resolved = resolve_voice_or_default_design(req, &profiles);
        assert_eq!(resolved.id, DEFAULT_DESIGN_VOICE_ID, "request={req:?}");
        let alias = resolve_voice_or_default_aha(req, &profiles);
        assert_eq!(alias.id, DEFAULT_DESIGN_VOICE_ID, "alias request={req:?}");
    }

    // Customized Design entry in profiles list is preferred when present.
    let design_entry = VoiceProfileDto {
        id: DEFAULT_DESIGN_VOICE_ID.to_string(),
        name: "Design Custom Override".to_string(),
        engine: "omnivoice".to_string(),
        is_default_aha: true,
        sample_path: Some(DEFAULT_DESIGN_SAMPLE_PATH.to_string()),
        is_cloned: true,
        supported_engines: VoiceProfileDto::default_dual_engines(),
    };
    let with_design = vec![custom.clone(), design_entry.clone()];
    assert_eq!(
        resolve_voice_or_default_design(Some("aha-default"), &with_design),
        design_entry
    );

    // Exact match returns requested custom profile.
    assert_eq!(
        resolve_voice_or_default_design(Some("custom-voice-1"), &profiles),
        custom
    );
}

#[tokio::test]
async fn scan_local_detects_packaged_design_bundle_dir() {
    let expected_local = Path::new(DEFAULT_DESIGN_LOCAL_DIR);
    if !expected_local.join("voice_bundle.json").is_file() {
        // Only present on local workstations with the private Design voice bundle installed.
        assert_eq!(detect_local_design_bundle_dir(), None);
        return;
    }
    let detected = detect_local_design_bundle_dir().expect("local Design bundle detected");
    assert_eq!(detected, expected_local);

    let tmp = tempfile::tempdir().unwrap();
    let transport = Arc::new(MockTransport::default());
    let manager = ModelManager::with_transport(
        tmp.path().to_path_buf(),
        "http://127.0.0.1:11434".to_string(),
        DistributionProfile::NonCommercial,
        builtin_model_catalog(),
        transport,
    );
    let statuses = manager.scan_local().await;
    let design = statuses
        .iter()
        .find(|s| s.spec.id == DEFAULT_DESIGN_HF_REPO)
        .expect("Design catalog entry");
    assert!(matches!(
        design.state,
        ModelDownloadState::Downloaded { ref path } if path == DEFAULT_DESIGN_LOCAL_DIR
    ));
}
