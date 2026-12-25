#![deny(warnings)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use calibre_db::{Library, NewBook};
use calibre_studio::{
    AiRuntimeConfig, DEFAULT_AHA_PROFILE_ID, DEFAULT_DESIGN_VOICE_ID, DistributionProfile,
    GpuBackendChoice, Mood, Pace,
    QWEN4_UNCENSORED_HF_REPO, QWEN4_UNCENSORED_OLLAMA_TAG, RevisionRequest, StudioSession,
    SyncPositionDto, TtsEngineChoice, VramResidencyPolicy, builtin_model_catalog,
};
use calibre_tauri_lib::commands::{
    A11yPreferences, AppController, ConnectionInfo, MobileBundleStatusRequest,
    StartAudiobookJobRequest, apply_book_cover, apply_book_research, connect_remote_server,
    generate_book_cover, get_a11y_preferences, get_ai_config, get_chapters, get_glossary_entries,
    get_mobile_bundle_status, get_studio_snapshot, get_vram_policy, list_books, list_models,
    list_voices, open_local_library, parse_musical_libretto, research_book_metadata,
    resolve_hybrid_route, search_books, select_chunk_take, set_a11y_preferences, set_ai_config,
    set_vram_policy, start_audiobook_job, studio_redo, studio_undo, submit_chunk_revision,
    sync_reading_position,
};
use calibre_tauri_lib::mobile_ai::{
    BundleFileEntry, DeviceContext, ExecutionTarget, HybridInferenceRouter, MobileAiError,
    MobileBudgetProfile, ModelWorkload, NetworkState, RoutingPreference, TargetPlatform,
    ThermalState, WeightBundleManifest, WgpuTarget, compute_sha256_hex, select_wgpu_target,
    verify_bundle_dir,
};
use tempfile::TempDir;
use voicebox_core::{AudioBuffer, BackendKind, Result as VbResult, SpeechRequest, TtsEngine, async_trait};

struct FixtureTtsEngine {
    calls: Mutex<Vec<String>>,
}

impl FixtureTtsEngine {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl TtsEngine for FixtureTtsEngine {
    fn id(&self) -> &'static str {
        "fixture-tts"
    }

    fn supported_backends(&self) -> &[BackendKind] {
        &[BackendKind::Cpu, BackendKind::Wgpu]
    }

    async fn synthesize_batch(&self, reqs: &[SpeechRequest]) -> VbResult<Vec<AudioBuffer>> {
        let mut guard = self.calls.lock().expect("fixture calls mutex");
        let mut out = Vec::with_capacity(reqs.len());
        for req in reqs {
            guard.push(req.text.clone());
            // Short deterministic 24 kHz sine pulse so WAV encoding and duration calculation succeed offline.
            let samples: Vec<f32> = (0..240)
                .map(|i| ((i as f32) * 0.08).sin() * 0.25)
                .collect();
            out.push(AudioBuffer::new(samples, 24_000));
        }
        Ok(out)
    }
}

#[tokio::test]
async fn local_desktop_library_ipc_studio_and_revision_round_trip() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("library");
    let book_file = tmp.path().join("pirates_excerpt.txt");
    std::fs::write(
        &book_file,
        "Chapter 1: The Cove\n\n\
         \"Pour, oh pour the pirate sherry!\" shouted the lookout as dawn broke over the bay.\n\n\
         Frederic stepped forward quietly and examined the brass compass in his hand.\n",
    )
    .expect("write fixture book");

    let library = Library::create(&lib_dir).await.expect("create library");
    let added = library
        .add_book(NewBook {
            title: "The Pirates of Penzance (Fixture)".to_string(),
            authors: vec!["W. S. Gilbert".to_string()],
            tags: vec!["musical".to_string(), "public-domain".to_string()],
            format_files: vec![book_file],
            ..Default::default()
        })
        .await
        .expect("add book");
    let book_uuid = added.uuid.clone().unwrap_or_else(|| format!("book-{}", added.id));
    drop(library);

    let controller = AppController::new();
    let engine = Arc::new(FixtureTtsEngine::new());
    controller.set_default_tts_engine(engine).await;

    // 1. Open local SeaORM library
    let conn = open_local_library(&controller, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("open_local_library");
    match conn {
        ConnectionInfo::Local { book_count, .. } => assert_eq!(book_count, 1),
        other => panic!("expected local connection, got {other:?}"),
    }

    // 2. List & search books
    let listed = list_books(&controller).await.expect("list_books");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, added.id);

    let hits = search_books(&controller, "Pirates".to_string())
        .await
        .expect("search_books");
    assert_eq!(hits.len(), 1);
    let misses = search_books(&controller, "NonexistentTitleXYZ".to_string())
        .await
        .expect("search_books miss");
    assert!(misses.is_empty());

    // 3. Parse chapters
    let chapters = get_chapters(&controller, added.id)
        .await
        .expect("get_chapters");
    assert!(!chapters.is_empty());

    // 4. Sync reading position into calibre_reader::AnchorStore
    let sync = sync_reading_position(
        &controller,
        SyncPositionDto {
            id: None,
            user_id: None,
            book_uuid: book_uuid.clone(),
            edition: "faithful".to_string(),
            recording_sha256: "abc123def456".to_string(),
            source_anchor: "ch1.p1".to_string(),
            offset_ms: 4_200,
            updated_at: "2026-12-25T00:00:00Z".to_string(),
        },
    )
    .await
    .expect("sync_reading_position");
    assert!(sync.applied);
    assert_eq!(sync.mode, "local");

    // 5. AI runtime config persistence + fail-closed commercial gate
    let mut cfg = get_ai_config(&controller).await.expect("get_ai_config");
    cfg.gpu_backend = GpuBackendChoice::Wgpu;
    cfg.tts_engine = TtsEngineChoice::Kokoro82M;
    let saved = set_ai_config(&controller, cfg.clone())
        .await
        .expect("set_ai_config valid");
    assert_eq!(saved.gpu_backend, GpuBackendChoice::Wgpu);

    let bad_cfg = AiRuntimeConfig {
        distribution_profile: DistributionProfile::Commercial,
        tts_engine: TtsEngineChoice::OmniVoice,
        ..Default::default()
    };
    let denied = set_ai_config(&controller, bad_cfg)
        .await
        .expect_err("OmniVoice must be blocked in Commercial profile");
    assert_eq!(denied.code, "policy_denied");

    // 6. Start audiobook job with fixture TTS engine & inspect snapshot
    let job = start_audiobook_job(
        &controller,
        StartAudiobookJobRequest {
            book_id: added.id,
            config: None,
            output_dir: Some(tmp.path().join("studio_wavs").to_string_lossy().into_owned()),
            run_immediately: true,
        },
    )
    .await
    .expect("start_audiobook_job");
    assert_eq!(job.mode, "local");
    assert!(job.chunk_count >= 1);

    let snap_before = get_studio_snapshot(&controller, job.job_id.clone())
        .await
        .expect("get_studio_snapshot before");
    let first_chunk_id = snap_before.cues[0].chunk_id.clone();
    assert_eq!(snap_before.cues[0].takes.len(), 1);

    // 7. Submit chunk revision and confirm updated snapshot has take #2 with revised cue
    let mut rev = RevisionRequest::new(&first_chunk_id);
    rev.mood = Some(Mood::Joy);
    rev.pace = Some(Pace::Fast);
    rev.reroll = true;
    rev.reason = Some("test upbeat delivery".to_string());

    let rev_res = submit_chunk_revision(&controller, job.job_id.clone(), rev, Some(true))
        .await
        .expect("submit_chunk_revision");
    assert!(!rev_res.queued);
    assert!(rev_res.updated_chunk.is_some());

    let snap_after = get_studio_snapshot(&controller, job.job_id)
        .await
        .expect("get_studio_snapshot after");
    assert_eq!(snap_after.cues[0].takes.len(), 2);
    assert_eq!(snap_after.cues[0].cue.mood, Mood::Joy);
    assert_eq!(snap_after.cues[0].cue.pace, Pace::Fast);
    assert_eq!(snap_after.cues[0].active_take, 1);
}

#[tokio::test]
async fn weight_bundle_manifest_sha256_corruption_and_commercial_exclusion() {
    let tmp = TempDir::new().expect("tempdir");
    let bundle_dir = tmp.path().join("bundle");
    std::fs::create_dir_all(bundle_dir.join("kokoro-82m")).expect("mkdir kokoro");
    std::fs::create_dir_all(bundle_dir.join("omnivoice")).expect("mkdir omnivoice");

    let kokoro_path = bundle_dir.join("kokoro-82m/model.bin");
    let omni_path = bundle_dir.join("omnivoice/model.bin");
    let kokoro_bytes = b"kokoro-82m-weights-fixture";
    let omni_bytes = b"omnivoice-nc-weights-fixture";
    std::fs::write(&kokoro_path, kokoro_bytes).expect("write kokoro");
    std::fs::write(&omni_path, omni_bytes).expect("write omnivoice");

    let kokoro_sha = compute_sha256_hex(&kokoro_path).expect("sha kokoro");
    let omni_sha = compute_sha256_hex(&omni_path).expect("sha omni");

    let files = vec![
        BundleFileEntry {
            relative_path: "kokoro-82m/model.bin".to_string(),
            model_id: "kokoro-82m".to_string(),
            license: "Apache-2.0".to_string(),
            non_commercial_only: false,
            size_bytes: kokoro_bytes.len() as u64,
            sha256: kokoro_sha.clone(),
        },
        BundleFileEntry {
            relative_path: "omnivoice/model.bin".to_string(),
            model_id: "k2-fsa/OmniVoice".to_string(),
            license: "CC-BY-NC-4.0".to_string(),
            non_commercial_only: true,
            size_bytes: omni_bytes.len() as u64,
            sha256: omni_sha,
        },
    ];

    // NonCommercial manifest creation & verification pass
    let nc_manifest = WeightBundleManifest::for_profile(
        "test-mobile-bundle",
        MobileBudgetProfile::MobileFull,
        DistributionProfile::NonCommercial,
        TargetPlatform::Android,
        files.clone(),
    )
    .expect("create nc manifest");
    assert_eq!(nc_manifest.gpu_backend, WgpuTarget::Vulkan);
    assert!(nc_manifest.license_notice.contains("CC-BY-NC-4.0"));
    assert!(nc_manifest.license_notice.contains("Apache-2.0"));

    let report = verify_bundle_dir(&bundle_dir, &nc_manifest).expect("verify nc bundle");
    assert_eq!(report.verified_files, 2);
    assert_eq!(
        report.total_bytes,
        (kokoro_bytes.len() + omni_bytes.len()) as u64
    );

    // Commercial policy must reject manifest containing CC-BY-NC-4.0 asset
    let err = WeightBundleManifest::for_profile(
        "bad-commercial",
        MobileBudgetProfile::MobileFull,
        DistributionProfile::Commercial,
        TargetPlatform::Ios,
        files,
    )
    .expect_err("commercial profile must deny OmniVoice");
    assert!(matches!(err, MobileAiError::PolicyDenied { .. }));

    // Filtered commercial copy excludes OmniVoice and verifies cleanly
    let commercial_manifest = nc_manifest.commercial_filtered();
    assert_eq!(commercial_manifest.distribution_profile, DistributionProfile::Commercial);
    assert_eq!(commercial_manifest.files.len(), 1);
    assert_eq!(commercial_manifest.files[0].model_id, "kokoro-82m");
    let comm_report = verify_bundle_dir(&bundle_dir, &commercial_manifest)
        .expect("filtered commercial bundle verifies");
    assert_eq!(comm_report.verified_files, 1);

    // Path traversal must be rejected
    let mut traversal_manifest = commercial_manifest.clone();
    traversal_manifest.files[0].relative_path = "../escape.bin".to_string();
    assert!(matches!(
        verify_bundle_dir(&bundle_dir, &traversal_manifest),
        Err(MobileAiError::UnsafePath(_))
    ));

    // Corruption (same byte length, flipped byte) must fail SHA-256 verification
    let mut corrupted = kokoro_bytes.to_vec();
    corrupted[0] ^= 0xff;
    std::fs::write(&kokoro_path, &corrupted).expect("corrupt kokoro");
    let bad = verify_bundle_dir(&bundle_dir, &nc_manifest).expect_err("corrupted file must fail");
    assert!(matches!(bad, MobileAiError::ChecksumMismatch { .. }));

    // IPC command get_mobile_bundle_status reflects corruption cleanly without panicking
    let manifest_path = tmp.path().join("manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&nc_manifest).expect("serialize manifest"),
    )
    .expect("write manifest json");
    let controller = AppController::new();
    let status = get_mobile_bundle_status(
        &controller,
        MobileBundleStatusRequest {
            bundle_dir: bundle_dir.to_string_lossy().into_owned(),
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            device: None,
        },
    )
    .await
    .expect("get_mobile_bundle_status");
    assert!(!status.verified);
    assert!(status.error.as_deref().unwrap_or_default().contains("sha256 mismatch"));

    // Restore valid bytes and confirm get_mobile_bundle_status reports verified = true
    std::fs::write(&kokoro_path, kokoro_bytes).expect("restore kokoro");
    let status_ok = get_mobile_bundle_status(
        &controller,
        MobileBundleStatusRequest {
            bundle_dir: bundle_dir.to_string_lossy().into_owned(),
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            device: None,
        },
    )
    .await
    .expect("get_mobile_bundle_status ok");
    assert!(status_ok.verified);
    assert_eq!(status_ok.report.expect("report").verified_files, 2);

    // Ensure the checked-in Android asset manifest parses cleanly against our schema
    let android_manifest_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../gen/android/app/src/main/assets/models/bundle-manifest.json");
    let android_manifest =
        WeightBundleManifest::from_json_file(&android_manifest_path).expect("parse android manifest");
    assert_eq!(android_manifest.target_platform, TargetPlatform::Android);
    assert_eq!(android_manifest.gpu_backend, WgpuTarget::Vulkan);
    assert_eq!(android_manifest.budget_profile, MobileBudgetProfile::MobileCompact);
    assert!(android_manifest.license_notice.contains("CC-BY-NC-4.0"));
    assert!(android_manifest.license_notice.contains("Apache-2.0"));
    assert_eq!(select_wgpu_target(TargetPlatform::Android), WgpuTarget::Vulkan);
    assert_eq!(select_wgpu_target(TargetPlatform::Ios), WgpuTarget::Metal);
    assert_eq!(select_wgpu_target(TargetPlatform::Web), WgpuTarget::WebGpu);
}

#[test]
fn hybrid_inference_router_decision_matrix() {
    let remote = Some("https://books.example.com".to_string());
    let router = HybridInferenceRouter::default();

    // 1. Offline Android -> OnDevice(Wgpu / Vulkan)
    let offline_android = DeviceContext {
        platform: TargetPlatform::Android,
        network: NetworkState::Offline,
        available_ram_mb: 4_096,
        battery_percent: 80,
        is_charging: false,
        thermal_state: ThermalState::Nominal,
        remote_server_url: remote.clone(),
        local_bundle_ready: true,
    };
    let d1 = router.decide(&offline_android, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d1.target,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            wgpu_target: WgpuTarget::Vulkan,
        }
    );

    // 2. Offline iOS -> OnDevice(Wgpu / Metal)
    let mut offline_ios = offline_android.clone();
    offline_ios.platform = TargetPlatform::Ios;
    let d2 = router.decide(&offline_ios, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d2.target,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            wgpu_target: WgpuTarget::Metal,
        }
    );

    // 3. Wi-Fi + heavy 35B Qwen4 direction -> RemoteServer
    let wifi_nominal = DeviceContext {
        platform: TargetPlatform::Android,
        network: NetworkState::WifiOrEthernet,
        available_ram_mb: 6_144,
        battery_percent: 90,
        is_charging: false,
        thermal_state: ThermalState::Nominal,
        remote_server_url: remote.clone(),
        local_bundle_ready: true,
    };
    let d3 = router.decide(&wifi_nominal, &ModelWorkload::qwen4_35b());
    assert_eq!(
        d3.target,
        ExecutionTarget::RemoteServer {
            base_url: "https://books.example.com".to_string(),
        }
    );

    // 4. Low-battery policy (not charging) -> RemoteServer even for compact TTS
    let mut low_battery = wifi_nominal.clone();
    low_battery.battery_percent = 12;
    let d4 = router.decide(&low_battery, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d4.target,
        ExecutionTarget::RemoteServer {
            base_url: "https://books.example.com".to_string(),
        }
    );

    // 5. Charging low battery with compact TTS & Wi-Fi -> OnDevice
    let mut charging_low = low_battery.clone();
    charging_low.is_charging = true;
    let d5 = router.decide(&charging_low, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d5.target,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            wgpu_target: WgpuTarget::Vulkan,
        }
    );

    // 6. PreferLocal overrides low battery and remote URL -> OnDevice
    let prefer_local = HybridInferenceRouter::default().with_preference(RoutingPreference::PreferLocal);
    let d6 = prefer_local.decide(&low_battery, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d6.target,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            wgpu_target: WgpuTarget::Vulkan,
        }
    );

    // 7. PreferRemote offloads even small models when on Wi-Fi
    let prefer_remote =
        HybridInferenceRouter::default().with_preference(RoutingPreference::PreferRemote);
    let d7 = prefer_remote.decide(&wifi_nominal, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d7.target,
        ExecutionTarget::RemoteServer {
            base_url: "https://books.example.com".to_string(),
        }
    );

    // 8. Critical thermal state offloads to RemoteServer
    let mut hot = wifi_nominal.clone();
    hot.thermal_state = ThermalState::Critical;
    let d8 = router.decide(&hot, &ModelWorkload::kokoro_82m());
    assert_eq!(
        d8.target,
        ExecutionTarget::RemoteServer {
            base_url: "https://books.example.com".to_string(),
        }
    );
}

#[derive(Clone)]
struct MockRemoteState {
    bearer_token: String,
    ai_config: Arc<tokio::sync::RwLock<AiRuntimeConfig>>,
    session: Arc<tokio::sync::RwLock<StudioSession>>,
    job_id: String,
    chunk_id: String,
}

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);
    Some((method, path, headers, body))
}

async fn write_json_response(stream: &mut tokio::net::TcpStream, status: &str, body: &serde_json::Value) {
    use tokio::io::AsyncWriteExt;

    let payload = serde_json::to_vec(body).expect("serialize mock response");
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(&payload).await;
    let _ = stream.flush().await;
}

async fn spawn_mock_calibre_server(state: MockRemoteState) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("mock server local addr");
    let base_url = format!("http://{addr}");

    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let Some((method, path, headers, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if path == "/api/health" {
                    write_json_response(&mut stream, "200 OK", &serde_json::json!({ "ok": true }))
                        .await;
                    return;
                }

                let expected_auth = format!("Bearer {}", state.bearer_token);
                let authorized = headers
                    .iter()
                    .any(|(k, v)| k == "authorization" && v == &expected_auth);
                if !authorized {
                    write_json_response(
                        &mut stream,
                        "401 Unauthorized",
                        &serde_json::json!({ "error": "unauthorized" }),
                    )
                    .await;
                    return;
                }

                match (method.as_str(), path.as_str()) {
                    ("GET", "/api/auth/me") => {
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({ "user": { "username": "parity-tester" } }),
                        )
                        .await;
                    }
                    ("GET", "/api/ai/config") => {
                        let cfg = state.ai_config.read().await.clone();
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::to_value(cfg).expect("cfg json"),
                        )
                        .await;
                    }
                    ("PUT", "/api/ai/config") => {
                        let cfg: AiRuntimeConfig =
                            serde_json::from_slice(&body).expect("parse put ai config");
                        if let Err(err) = cfg.validate() {
                            write_json_response(
                                &mut stream,
                                "400 Bad Request",
                                &serde_json::json!({ "error": err }),
                            )
                            .await;
                            return;
                        }
                        *state.ai_config.write().await = cfg.clone();
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::to_value(cfg).expect("cfg json"),
                        )
                        .await;
                    }
                    ("GET", "/api/ai/models") => {
                        let cfg = state.ai_config.read().await.clone();
                        let models: Vec<calibre_studio::ModelStatusDto> = builtin_model_catalog()
                            .into_iter()
                            .map(|spec| {
                                let (allowed, policy_reason) =
                                    calibre_studio::ModelManager::check_policy(
                                        &spec,
                                        cfg.distribution_profile,
                                    );
                                calibre_studio::ModelStatusDto {
                                    spec,
                                    state: calibre_studio::ModelDownloadState::NotDownloaded,
                                    allowed,
                                    policy_reason,
                                }
                            })
                            .collect();
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "distribution_profile": cfg.distribution_profile,
                                "models": models,
                            }),
                        )
                        .await;
                    }
                    ("GET", "/api/ai/voices") => {
                        // Intentionally omit Aha to prove client-side fallback guarantees it too.
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "voices": [],
                            }),
                        )
                        .await;
                    }
                    ("POST", p) if p.ends_with("/audiobook/jobs") => {
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "job_id": state.job_id,
                                "book_id": 1,
                                "chunk_count": 1,
                            }),
                        )
                        .await;
                    }
                    ("POST", p) if p.ends_with("/select-take") => {
                        let payload: serde_json::Value =
                            serde_json::from_slice(&body).expect("select-take body");
                        let take_index = payload["take_index"].as_u64().unwrap_or(0) as usize;
                        let mut session = state.session.write().await;
                        session
                            .select_take(&state.chunk_id, take_index)
                            .expect("mock select_take");
                        let node = session.cue(&state.chunk_id).expect("mock node");
                        let resp = serde_json::json!({
                            "job_id": state.job_id,
                            "undo_depth": session.undo_depth(),
                            "redo_depth": session.redo_depth(),
                            "chunk": {
                                "chunk_id": node.chunk_id,
                                "index": node.index,
                                "chapter_index": node.chapter_index,
                                "chapter_title": node.chapter_title,
                                "scene": node.scene,
                                "speaker": node.cue.speaker,
                                "mood": node.cue.mood.as_str(),
                                "intensity": node.cue.intensity,
                                "pace": node.cue.pace.as_str(),
                                "pause_ms": node.cue.pause_ms,
                                "status": "verified",
                                "text": node.text,
                                "active_take_index": node.active_take,
                                "takes": node.takes,
                            }
                        });
                        write_json_response(&mut stream, "200 OK", &resp).await;
                    }
                    ("POST", p) if p.ends_with("/undo") => {
                        let mut session = state.session.write().await;
                        let _ = session.undo();
                        let snap = session.snapshot();
                        let chunks: Vec<serde_json::Value> = snap
                            .cues
                            .iter()
                            .map(|node| {
                                serde_json::json!({
                                    "chunk_id": node.chunk_id,
                                    "index": node.index,
                                    "chapter_index": node.chapter_index,
                                    "chapter_title": node.chapter_title,
                                    "scene": node.scene,
                                    "speaker": node.cue.speaker,
                                    "mood": node.cue.mood.as_str(),
                                    "intensity": node.cue.intensity,
                                    "pace": node.cue.pace.as_str(),
                                    "pause_ms": node.cue.pause_ms,
                                    "status": "verified",
                                    "text": node.text,
                                    "active_take_index": node.active_take,
                                    "takes": node.takes,
                                })
                            })
                            .collect();
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "job_id": state.job_id,
                                "ok": true,
                                "undo_depth": snap.undo_depth,
                                "redo_depth": snap.redo_depth,
                                "chunks": chunks,
                            }),
                        )
                        .await;
                    }
                    ("POST", p) if p.ends_with("/redo") => {
                        let mut session = state.session.write().await;
                        let _ = session.redo();
                        let snap = session.snapshot();
                        let chunks: Vec<serde_json::Value> = snap
                            .cues
                            .iter()
                            .map(|node| {
                                serde_json::json!({
                                    "chunk_id": node.chunk_id,
                                    "index": node.index,
                                    "chapter_index": node.chapter_index,
                                    "chapter_title": node.chapter_title,
                                    "scene": node.scene,
                                    "speaker": node.cue.speaker,
                                    "mood": node.cue.mood.as_str(),
                                    "intensity": node.cue.intensity,
                                    "pace": node.cue.pace.as_str(),
                                    "pause_ms": node.cue.pause_ms,
                                    "status": "verified",
                                    "text": node.text,
                                    "active_take_index": node.active_take,
                                    "takes": node.takes,
                                })
                            })
                            .collect();
                        write_json_response(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({
                                "job_id": state.job_id,
                                "ok": true,
                                "undo_depth": snap.undo_depth,
                                "redo_depth": snap.redo_depth,
                                "chunks": chunks,
                            }),
                        )
                        .await;
                    }
                    _ => {
                        write_json_response(
                            &mut stream,
                            "404 Not Found",
                            &serde_json::json!({ "error": format!("unhandled {method} {path}") }),
                        )
                        .await;
                    }
                }
            });
        }
    });

    (base_url, handle)
}

#[tokio::test]
async fn triplicate_desktop_web_mobile_feature_parity() {
    let libretto_title = "The Pirates of Penzance";
    let libretto_text = "\
ACT I
No. 1 — Chorus of Pirates
[Loudly, with brass accompaniment]
PIRATE KING: Pour, oh pour the pirate sherry!
CHORUS: Fill, oh fill the pirate glass!
";

    // =========================================================================
    // 1. Desktop Local Mode (SeaORM library + in-process StudioRunner & ModelManager)
    // =========================================================================
    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("desktop_library");
    let book_file = tmp.path().join("pirates_act1.txt");
    std::fs::write(&book_file, libretto_text).expect("write book");

    let library = Library::create(&lib_dir).await.expect("create desktop library");
    let added = library
        .add_book(NewBook {
            title: libretto_title.to_string(),
            authors: vec!["W. S. Gilbert".to_string()],
            tags: vec!["musical".to_string()],
            format_files: vec![book_file],
            ..Default::default()
        })
        .await
        .expect("add book");
    drop(library);

    let desktop = AppController::new();
    desktop
        .set_default_tts_engine(Arc::new(FixtureTtsEngine::new()))
        .await;
    open_local_library(&desktop, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("desktop open_local_library");

    // 1a. Musical libretto parsing
    let desktop_score = parse_musical_libretto(
        &desktop,
        libretto_title.to_string(),
        libretto_text.to_string(),
    )
    .await
    .expect("desktop parse_musical_libretto");
    assert_eq!(desktop_score.title, libretto_title);
    assert!(!desktop_score.acts.is_empty());

    // 1b. 18-model catalog incl. Design OmniVoice + Qwen4-35B-A3B-Uncensored-A8E4-128K + 4 judge panel + 2 cover-gen models + commercial gate
    let desktop_models = list_models(&desktop).await.expect("desktop list_models");
    assert_eq!(desktop_models.len(), 18);
    assert!(desktop_models.iter().any(|m| m.spec.id == QWEN4_UNCENSORED_HF_REPO));
    assert!(
        desktop_models
            .iter()
            .any(|m| m.spec.id == QWEN4_UNCENSORED_OLLAMA_TAG)
    );
    assert!(desktop_models.iter().all(|m| m.allowed));

    // Switch to Commercial profile -> OmniVoice must become disallowed
    let mut comm_cfg = get_ai_config(&desktop).await.expect("desktop get_ai_config");
    comm_cfg.distribution_profile = DistributionProfile::Commercial;
    comm_cfg.tts_engine = TtsEngineChoice::Kokoro82M;
    set_ai_config(&desktop, comm_cfg)
        .await
        .expect("desktop set commercial cfg");
    let comm_models = list_models(&desktop).await.expect("commercial list_models");
    assert_eq!(comm_models.len(), 18);
    let omni = comm_models
        .iter()
        .find(|m| m.spec.id == "k2-fsa/OmniVoice")
        .expect("omnivoice in catalog");
    assert!(!omni.allowed);

    // 1c. Guaranteed default Aha narrator clone fallback
    let desktop_voices = list_voices(&desktop).await.expect("desktop list_voices");
    assert!(
        desktop_voices
            .iter()
            .any(|v| (v.id == DEFAULT_DESIGN_VOICE_ID || v.id == DEFAULT_AHA_PROFILE_ID)
                && v.is_default_aha)
    );

    // 1d. VramResidencyPolicy persistence across library re-open
    let initial_vram = get_vram_policy(&desktop).await.expect("desktop get_vram_policy");
    assert_eq!(initial_vram, VramResidencyPolicy::default());
    let custom_vram = VramResidencyPolicy::KeepWarm {
        keep_alive_secs: 600,
    };
    let updated_cfg = set_vram_policy(&desktop, custom_vram)
        .await
        .expect("desktop set_vram_policy");
    assert_eq!(updated_cfg.vram_policy, custom_vram);

    let reloaded = AppController::new();
    open_local_library(&reloaded, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("reopen desktop library");
    assert_eq!(
        get_vram_policy(&reloaded)
            .await
            .expect("reloaded get_vram_policy"),
        custom_vram
    );

    // 1e. Local studio A/B take select + undo + redo
    let job = start_audiobook_job(
        &desktop,
        StartAudiobookJobRequest {
            book_id: added.id,
            config: None,
            output_dir: Some(tmp.path().join("desktop_wavs").to_string_lossy().into_owned()),
            run_immediately: true,
        },
    )
    .await
    .expect("desktop start_audiobook_job");
    let snap0 = get_studio_snapshot(&desktop, job.job_id.clone())
        .await
        .expect("desktop snap0");
    let chunk_id = snap0.cues[0].chunk_id.clone();

    let mut rev = RevisionRequest::new(&chunk_id);
    rev.mood = Some(Mood::Joy);
    rev.reroll = true;
    submit_chunk_revision(&desktop, job.job_id.clone(), rev, Some(true))
        .await
        .expect("desktop submit revision");

    let snap_before_sel = get_studio_snapshot(&desktop, job.job_id.clone())
        .await
        .expect("desktop snap before select");
    let base_undo = snap_before_sel.undo_depth;

    let snap_sel = select_chunk_take(&desktop, job.job_id.clone(), chunk_id.clone(), 0)
        .await
        .expect("desktop select_chunk_take");
    assert_eq!(snap_sel.cues[0].active_take, 0);
    assert_eq!(snap_sel.undo_depth, base_undo + 1);
    assert_eq!(snap_sel.redo_depth, 0);

    let snap_undo = studio_undo(&desktop, job.job_id.clone())
        .await
        .expect("desktop studio_undo");
    assert_eq!(snap_undo.cues[0].active_take, 1);
    assert_eq!(snap_undo.undo_depth, base_undo);
    assert_eq!(snap_undo.redo_depth, 1);

    let snap_redo = studio_redo(&desktop, job.job_id.clone())
        .await
        .expect("desktop studio_redo");
    assert_eq!(snap_redo.cues[0].active_take, 0);
    assert_eq!(snap_redo.undo_depth, base_undo + 1);
    assert_eq!(snap_redo.redo_depth, 0);

    // =========================================================================
    // 2. Mobile Hybrid / On-Device Mode (disconnected local router + parity APIs)
    // =========================================================================
    let mobile = AppController::new();
    let mut mobile_cfg = get_ai_config(&mobile).await.expect("mobile get_ai_config");
    mobile_cfg.hybrid_offload_url = Some("https://offload.example.com".to_string());
    set_ai_config(&mobile, mobile_cfg)
        .await
        .expect("mobile set hybrid_offload_url");

    let mobile_score = parse_musical_libretto(
        &mobile,
        libretto_title.to_string(),
        libretto_text.to_string(),
    )
    .await
    .expect("mobile parse_musical_libretto");
    assert_eq!(mobile_score, desktop_score);

    let mobile_models = list_models(&mobile).await.expect("mobile list_models");
    assert_eq!(mobile_models.len(), 18);
    assert!(mobile_models.iter().any(|m| m.spec.id == QWEN4_UNCENSORED_HF_REPO));

    let mobile_voices = list_voices(&mobile).await.expect("mobile list_voices");
    assert!(
        mobile_voices
            .iter()
            .any(|v| (v.id == DEFAULT_DESIGN_VOICE_ID || v.id == DEFAULT_AHA_PROFILE_ID)
                && v.is_default_aha)
    );

    set_vram_policy(&mobile, VramResidencyPolicy::EvictAfterPhase)
        .await
        .expect("mobile set_vram_policy");
    assert_eq!(
        get_vram_policy(&mobile).await.expect("mobile get_vram_policy"),
        VramResidencyPolicy::EvictAfterPhase
    );

    let r_offline = resolve_hybrid_route(
        &mobile,
        MobileBudgetProfile::MobileCompact,
        false,
        85,
        320,
        RoutingPreference::AutoHybrid,
    )
    .await
    .expect("route offline compact");
    assert!(matches!(
        r_offline,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            ..
        }
    ));

    let r_heavy_online = resolve_hybrid_route(
        &mobile,
        MobileBudgetProfile::MobileCompact,
        true,
        85,
        22_000,
        RoutingPreference::AutoHybrid,
    )
    .await
    .expect("route heavy online");
    assert_eq!(
        r_heavy_online,
        ExecutionTarget::RemoteServer {
            base_url: "https://offload.example.com".to_string()
        }
    );

    let r_low_batt = resolve_hybrid_route(
        &mobile,
        MobileBudgetProfile::MobileCompact,
        true,
        10,
        320,
        RoutingPreference::AutoHybrid,
    )
    .await
    .expect("route low battery");
    assert!(matches!(r_low_batt, ExecutionTarget::RemoteServer { .. }));

    let r_prefer_local = resolve_hybrid_route(
        &mobile,
        MobileBudgetProfile::MobileCompact,
        true,
        10,
        320,
        RoutingPreference::PreferLocal,
    )
    .await
    .expect("route prefer local");
    assert!(matches!(
        r_prefer_local,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            ..
        }
    ));

    let r_desktop_rtx = resolve_hybrid_route(
        &mobile,
        MobileBudgetProfile::DesktopRtx,
        true,
        100,
        22_000,
        RoutingPreference::AutoHybrid,
    )
    .await
    .expect("route desktop rtx");
    assert!(matches!(
        r_desktop_rtx,
        ExecutionTarget::OnDevice {
            gpu_backend: GpuBackendChoice::Wgpu,
            ..
        }
    ));

    // =========================================================================
    // 3. Remote Authenticated Mode (Bearer JWT against mock calibre-server-rs)
    // =========================================================================
    let mut remote_session = StudioSession::with_cues(
        libretto_title,
        calibre_studio::DirectionConfig::default(),
        vec![snap_undo.cues[0].clone()],
    )
    .expect("remote session");
    remote_session.cue_mut(&chunk_id).expect("cue mut").active_take = 1;

    let remote_job_id = "remote-job-parity-1".to_string();
    let mock_state = MockRemoteState {
        bearer_token: "test-jwt-parity".to_string(),
        ai_config: Arc::new(tokio::sync::RwLock::new(AiRuntimeConfig::default())),
        session: Arc::new(tokio::sync::RwLock::new(remote_session)),
        job_id: remote_job_id.clone(),
        chunk_id: chunk_id.clone(),
    };
    let (base_url, server_handle) = spawn_mock_calibre_server(mock_state).await;

    let remote = AppController::new();
    let conn = connect_remote_server(&remote, base_url.clone(), Some("test-jwt-parity".to_string()))
        .await
        .expect("connect_remote_server");
    match conn {
        ConnectionInfo::Remote {
            has_token,
            username,
            ..
        } => {
            assert!(has_token);
            assert_eq!(username.as_deref(), Some("parity-tester"));
        }
        other => panic!("expected Remote connection, got {other:?}"),
    }

    let remote_score = parse_musical_libretto(
        &remote,
        libretto_title.to_string(),
        libretto_text.to_string(),
    )
    .await
    .expect("remote parse_musical_libretto");
    assert_eq!(remote_score, desktop_score);

    let remote_models = list_models(&remote).await.expect("remote list_models");
    assert_eq!(remote_models.len(), 18);
    assert!(remote_models.iter().any(|m| m.spec.id == QWEN4_UNCENSORED_HF_REPO));

    let remote_voices = list_voices(&remote).await.expect("remote list_voices");
    assert!(
        remote_voices
            .iter()
            .any(|v| (v.id == DEFAULT_DESIGN_VOICE_ID || v.id == DEFAULT_AHA_PROFILE_ID)
                && v.is_default_aha)
    );

    let remote_policy = VramResidencyPolicy::PhaseGrouped {
        vram_budget_mb: 16_000,
        keep_alive_secs: 300,
    };
    set_vram_policy(&remote, remote_policy)
        .await
        .expect("remote set_vram_policy");
    assert_eq!(
        get_vram_policy(&remote).await.expect("remote get_vram_policy"),
        remote_policy
    );

    let remote_job = start_audiobook_job(
        &remote,
        StartAudiobookJobRequest {
            book_id: 1,
            config: None,
            output_dir: None,
            run_immediately: false,
        },
    )
    .await
    .expect("remote start_audiobook_job");
    assert_eq!(remote_job.mode, "remote");
    assert_eq!(remote_job.job_id, remote_job_id);

    let r_sel = select_chunk_take(&remote, remote_job_id.clone(), chunk_id.clone(), 0)
        .await
        .expect("remote select_chunk_take");
    assert_eq!(r_sel.cues[0].active_take, snap_sel.cues[0].active_take);
    assert_eq!(r_sel.undo_depth, snap_sel.undo_depth - base_undo);
    assert_eq!(r_sel.redo_depth, snap_sel.redo_depth);

    let r_undo = studio_undo(&remote, remote_job_id.clone())
        .await
        .expect("remote studio_undo");
    assert_eq!(r_undo.cues[0].active_take, snap_undo.cues[0].active_take);
    assert_eq!(r_undo.undo_depth, snap_undo.undo_depth - base_undo);
    assert_eq!(r_undo.redo_depth, snap_undo.redo_depth);

    let r_redo = studio_redo(&remote, remote_job_id)
        .await
        .expect("remote studio_redo");
    assert_eq!(r_redo.cues[0].active_take, snap_redo.cues[0].active_take);
    assert_eq!(r_redo.undo_depth, snap_redo.undo_depth - base_undo);
    assert_eq!(r_redo.redo_depth, snap_redo.redo_depth);

    let r_route = resolve_hybrid_route(
        &remote,
        MobileBudgetProfile::MobileCompact,
        true,
        90,
        22_000,
        RoutingPreference::PreferRemote,
    )
    .await
    .expect("remote resolve_hybrid_route");
    assert_eq!(
        r_route,
        ExecutionTarget::RemoteServer { base_url }
    );

    server_handle.abort();
}

struct MockTauriResearcher;

#[voicebox_core::async_trait]
impl calibre_studio::BookResearchBackend for MockTauriResearcher {
    async fn research(
        &self,
        _snapshot: &calibre_studio::BookMetadataSnapshot,
        _external_facts: Option<&calibre_studio::ExternalBookFacts>,
    ) -> Result<calibre_studio::BookResearchResult, calibre_studio::StudioError> {
        Ok(calibre_studio::BookResearchResult {
            title: None,
            authors: Vec::new(),
            series: Some("Starlight Trilogy".into()),
            series_index: Some(1.0),
            pub_year: Some(2025),
            publisher: Some("Aurelia Press".into()),
            isbn_candidates: vec!["9780143127796".into()],
            language: Some("eng".into()),
            synopsis: Some(
                "A spoiler-free interstellar tale exploring memory, light, and distant observatories."
                    .into(),
            ),
            tags: vec!["scifi".into(), "observatory".into()],
            genres: vec!["Sci-Fi".into()],
            themes: vec!["wonder".into()],
            key_characters: Vec::new(),
            literary_context: Some("Modern literary science fiction.".into()),
            related_books: Vec::new(),
            cover_art_brief: calibre_studio::CoverArtBrief::default(),
            confidence: Default::default(),
            provenance: Default::default(),
            model_used: calibre_studio::QWEN4_UNCENSORED_OLLAMA_TAG.into(),
        })
    }
}

#[tokio::test]
async fn tauri_research_cover_and_a11y_ipc_round_trip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let lib_dir = tmp.path().join("lib");
    let src_dir = tmp.path().join("src");
    std::fs::create_dir_all(&src_dir).expect("src dir");

    let library = calibre_db::Library::create(&lib_dir)
        .await
        .expect("create library");
    let epub_path = src_dir.join("observatory.epub");
    let doc = calibre_formats::Document::new(
        "Glass Observatory",
        "epub",
        vec![calibre_formats::Chapter::from_blocks(
            "Chapter 1",
            vec![calibre_formats::Block::new(
                "b1",
                calibre_formats::BlockKind::Paragraph,
                "ch1.xhtml#0",
                "Stars arched above the quiet dome.",
            )],
        )],
    );
    calibre_formats::write_epub_file(&doc, &epub_path).expect("write epub");
    let added = library
        .add_book(calibre_db::NewBook {
            title: "Glass Observatory".into(),
            authors: vec!["Elena Vance".into()],
            tags: vec!["astronomy".into()],
            format_files: vec![epub_path],
            ..Default::default()
        })
        .await
        .expect("add book");
    drop(library);

    let ctrl = AppController::new();
    ctrl.set_research_backend(Arc::new(MockTauriResearcher))
        .await;
    open_local_library(&ctrl, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("open library");

    // 1. Research + apply with polish
    let res = research_book_metadata(&ctrl, added.id, None)
        .await
        .expect("research_book_metadata");
    assert_eq!(res.research.publisher.as_deref(), Some("Aurelia Press"));
    let updated = apply_book_research(
        &ctrl,
        added.id,
        res.research,
        calibre_studio::ResearchApplySelection {
            overwrite_existing: false,
            polish_epub: true,
            ..Default::default()
        },
    )
    .await
    .expect("apply_book_research");
    assert_eq!(updated.publisher.as_deref(), Some("Aurelia Press"));

    // 2. Generate cover (procedural) + verify alt_text + apply with polish
    let cands = generate_book_cover(
        &ctrl,
        added.id,
        Some(calibre_studio::CoverStylePreset::ArtDeco),
        Some(calibre_studio::CoverGenBackendChoice::Procedural),
        Some(1),
        Some(123),
        None,
    )
    .await
    .expect("generate_book_cover");
    assert_eq!(cands.len(), 1);
    assert!(cands[0].alt_text.contains("Glass Observatory"));
    assert!(cands[0].alt_text.contains("Art Deco"));

    let with_cover = apply_book_cover(
        &ctrl,
        added.id,
        Some(cands[0].candidate_id.clone()),
        None,
        None,
        Some(true),
    )
    .await
    .expect("apply_book_cover");
    assert!(with_cover.has_cover);

    // 3. A11y preferences persistence across reopen
    let default_a11y = get_a11y_preferences(&ctrl)
        .await
        .expect("get_a11y_preferences");
    assert!(!default_a11y.high_contrast);
    let custom_a11y = A11yPreferences {
        simple_mode: true,
        high_contrast: true,
        reduced_motion: true,
        large_targets: true,
        dyslexia_font: true,
        ui_scale_pct: 130,
        blind_first_voice: true,
        speech_rate: 1.35,
    };
    let saved_a11y = set_a11y_preferences(&ctrl, custom_a11y.clone())
        .await
        .expect("set_a11y_preferences");
    assert_eq!(saved_a11y, custom_a11y);

    let reloaded = AppController::new();
    open_local_library(&reloaded, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("reopen library");
    assert_eq!(
        get_a11y_preferences(&reloaded)
            .await
            .expect("reloaded a11y"),
        custom_a11y
    );

    // 4. Glossary entries
    let glossary = get_glossary_entries(&ctrl, added.id, Some(0))
        .await
        .expect("get_glossary_entries");
    assert!(glossary.iter().any(|e| e.term == "astronomy" && e.spoiler_safe));
}

#[tokio::test]
async fn wave_c_ipc_voice_cloning_media_servers_i18n_and_parity() {
    use base64::Engine as _;
    use calibre_tauri_lib::commands::{
        SaveMediaServerIpcRequest, add_voice_sample, check_library_health, create_cloned_voice,
        delete_cloned_voice, export_library_catalog, get_tag_browser_tree, list_media_servers,
        list_world_languages, preview_cloned_voice, save_media_server, set_ui_language,
    };

    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("lib");
    let lib = Library::create(&lib_dir).await.expect("create lib");
    let mut nb = NewBook::new("Tauri Parity Book");
    nb.authors = vec!["Ada".into()];
    nb.tags = vec!["Science".into()];
    lib.add_book(nb).await.expect("add book");

    let ctrl = AppController::new();
    open_local_library(&ctrl, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("open lib");

    // 1. Voice cloning (create -> add sample -> preview Qwen3-TTS & OmniVoice -> delete)
    let pcm: Vec<f32> = (0..12_000)
        .map(|i| ((i as f32 / 24_000.0) * 2.0 * std::f32::consts::PI * 260.0).sin() * 0.4)
        .collect();
    let wav = calibre_studio::voice_cloning::encode_wav_pcm16_mono(&pcm, 24_000);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&wav);

    let created = create_cloned_voice(
        &ctrl,
        calibre_studio::voice_cloning::CreateClonedVoiceRequest {
            name: "Tauri Voice".into(),
            description: Some("Test".into()),
            language: "en".into(),
            engine_target: calibre_studio::voice_cloning::CloneEngineTarget::Both,
            samples: vec![calibre_studio::voice_cloning::VoiceSampleInput {
                label: "Warm".into(),
                audio_wav_base64: b64.clone(),
                transcript: Some("Hello world.".into()),
            }],
            set_as_default: false,
        },
    )
    .await
    .expect("create_cloned_voice");
    assert_eq!(created.sample_count, 1);

    let updated = add_voice_sample(
        &ctrl,
        created.id.clone(),
        calibre_studio::voice_cloning::VoiceSampleInput {
            label: "Calm".into(),
            audio_wav_base64: b64,
            transcript: Some("Second take.".into()),
        },
    )
    .await
    .expect("add_voice_sample");
    assert_eq!(updated.sample_count, 2);

    for eng in ["qwen3_tts_1_7b", "omnivoice"] {
        let preview_b64 = preview_cloned_voice(
            &ctrl,
            created.id.clone(),
            Some("Preview text.".into()),
            Some(eng.into()),
            Some("en".into()),
        )
        .await
        .expect("preview_cloned_voice");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(preview_b64)
            .expect("decode preview wav");
        assert_eq!(&decoded[..4], b"RIFF");
    }
    assert!(delete_cloned_voice(&ctrl, created.id).await.expect("delete"));

    // 2. Media servers (masked token)
    let secret = "abs_super_secret_token_7777";
    let saved = save_media_server(
        &ctrl,
        SaveMediaServerIpcRequest {
            name: "Home ABS".into(),
            kind: "audiobookshelf".into(),
            base_url: "http://127.0.0.1:13378".into(),
            api_token: secret.into(),
            user_id: None,
            sync_direction: calibre_devices::SyncDirection::TwoWay,
        },
    )
    .await
    .expect("save_media_server");
    assert!(saved.has_token);
    assert!(saved.api_token_preview.ends_with("7777"));
    let list = list_media_servers(&ctrl).await.expect("list_media_servers");
    assert_eq!(list.len(), 1);
    assert!(!serde_json::to_string(&list).unwrap().contains(secret));

    // 3. Languages & UI locale switch
    let langs = list_world_languages(&ctrl).await.expect("list_world_languages");
    assert!(langs.len() >= 150);
    let ui_he = set_ui_language(&ctrl, "he".into()).await.expect("set_ui_language");
    assert_eq!(ui_he.direction, "rtl");

    // 4. Calibre parity commands
    let tb = get_tag_browser_tree(&ctrl).await.expect("get_tag_browser_tree");
    assert!(tb.len() >= 9);
    let cat = export_library_catalog(&ctrl, "csv".into())
        .await
        .expect("export_library_catalog");
    assert!(cat.byte_len > 0);
    let health = check_library_health(&ctrl).await.expect("check_library_health");
    assert_eq!(health.pragma_integrity, "ok");

    // 5. Python Calibre discovery & single-file .calibre-backup.db create/restore IPC
    use calibre_tauri_lib::commands::{
        create_full_db_backup, discover_python_calibre_libraries, restore_full_db_backup,
    };
    let fake_home = tmp.path().join("fake_home");
    let fake_cfg = fake_home.join(".config").join("calibre");
    std::fs::create_dir_all(&fake_cfg).expect("cfg dir");
    std::fs::write(
        fake_cfg.join("global.py.json"),
        serde_json::json!({ "library_path": lib_dir }).to_string(),
    )
    .expect("write global.py.json");
    let discovered = discover_python_calibre_libraries(
        &ctrl,
        Some(fake_home.to_string_lossy().into_owned()),
        None,
    )
    .await
    .expect("discover_python_calibre_libraries");
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].book_count, 1);

    let bkp_path = tmp.path().join("tauri_backup.calibre-backup.db");
    let bkp = create_full_db_backup(
        &ctrl,
        bkp_path.to_string_lossy().into_owned(),
        Some(true),
        Some(true),
        Some("Tauri parity test".into()),
    )
    .await
    .expect("create_full_db_backup");
    assert_eq!(bkp.summary.book_count, 1);
    assert!(bkp_path.is_file());

    let restored_dir = tmp.path().join("tauri_restored_lib");
    let restored = restore_full_db_backup(
        &ctrl,
        bkp_path.to_string_lossy().into_owned(),
        restored_dir.to_string_lossy().into_owned(),
        None,
        Some(false),
    )
    .await
    .expect("restore_full_db_backup");
    assert_eq!(restored.verified_book_count, 1);
    assert!(restored_dir.join("metadata.db").is_file());
}

#[tokio::test]
async fn tier2_trash_restore_bulk_edit_convert_and_polish_ipc() {
    use calibre_db::BulkMetadataPatch;
    use calibre_formats::{ConvertOptions, PolishOptions};
    use calibre_tauri_lib::commands::{
        bulk_edit_books, convert_book_format, list_trash, move_book_to_trash, polish_book_epub,
        restore_book_from_trash,
    };

    let tmp = TempDir::new().expect("tempdir");
    let lib_dir = tmp.path().join("library");
    let txt_a = tmp.path().join("book_a.txt");
    let txt_b = tmp.path().join("book_b.txt");
    std::fs::write(
        &txt_a,
        "Chapter 1\n\n\"Hello -- world...\" said Alice in the sunlit study.\n",
    )
    .expect("write book_a");
    std::fs::write(&txt_b, "Chapter 1\n\nBob opened the dusty brass ledger.\n")
        .expect("write book_b");

    let library = Library::create(&lib_dir).await.expect("create library");
    let book_a = library
        .add_book(NewBook {
            title: "Alpha Chronicle".to_string(),
            authors: vec!["Alice Author".to_string()],
            tags: vec!["draft".to_string()],
            format_files: vec![txt_a],
            ..Default::default()
        })
        .await
        .expect("add book_a");
    let book_b = library
        .add_book(NewBook {
            title: "Beta Ledger".to_string(),
            authors: vec!["Bob Writer".to_string()],
            tags: vec!["draft".to_string()],
            format_files: vec![txt_b],
            ..Default::default()
        })
        .await
        .expect("add book_b");
    drop(library);

    let ctrl = AppController::new();
    open_local_library(&ctrl, lib_dir.to_string_lossy().into_owned())
        .await
        .expect("open_local_library");

    // 1. Bulk edit across both books
    let bulk_res = bulk_edit_books(
        &ctrl,
        vec![book_a.id, book_b.id],
        BulkMetadataPatch {
            add_tags: vec!["reviewed".to_string()],
            remove_tags: vec!["draft".to_string()],
            publisher: Some(Some("Genesis Press".to_string())),
            rating: Some(Some(8)),
            ..Default::default()
        },
    )
    .await
    .expect("bulk_edit_books");
    assert_eq!(bulk_res.updated, 2);
    for b in &bulk_res.books {
        assert!(b.tags.iter().any(|t| t == "reviewed"));
        assert!(!b.tags.iter().any(|t| t == "draft"));
        assert_eq!(b.publisher.as_deref(), Some("Genesis Press"));
        assert_eq!(b.rating, Some(8));
    }

    // 2. Convert TXT -> EPUB and TXT -> MD
    let conv_epub = convert_book_format(
        &ctrl,
        book_a.id,
        Some("TXT".to_string()),
        "EPUB".to_string(),
        Some(ConvertOptions {
            smarten_punctuation: true,
            heuristic_cleanup: true,
            generate_toc: true,
            ..Default::default()
        }),
        Some(true),
    )
    .await
    .expect("convert TXT -> EPUB");
    assert_eq!(conv_epub.source_format, "TXT");
    assert_eq!(conv_epub.target_format, "EPUB");
    assert!(conv_epub.size_bytes > 0);

    let conv_md = convert_book_format(
        &ctrl,
        book_a.id,
        Some("TXT".to_string()),
        "MD".to_string(),
        None,
        Some(true),
    )
    .await
    .expect("convert TXT -> MD");
    assert_eq!(conv_md.target_format, "MD");
    assert!(conv_md.size_bytes > 0);

    // 3. Polish generated EPUB with expanded options
    let polished = polish_book_epub(
        &ctrl,
        book_a.id,
        PolishOptions {
            smarten_punctuation: true,
            remove_unused_css: true,
            remove_unused_images: true,
            insert_jacket: true,
            add_soft_hyphens: true,
            upgrade_epub3: true,
            ..Default::default()
        },
    )
    .await
    .expect("polish_book_epub");
    assert_eq!(polished.book_id, book_a.id);
    assert!(polished.size_bytes > 0);
    assert!(polished.report.jacket_inserted);

    // Second polish pass removes jacket & soft hyphens
    let unpolished = polish_book_epub(
        &ctrl,
        book_a.id,
        PolishOptions {
            remove_jacket: true,
            remove_soft_hyphens: true,
            ..Default::default()
        },
    )
    .await
    .expect("polish_book_epub remove pass");
    assert!(unpolished.report.jacket_removed);

    // 4. Soft-delete to trash, list trash, and restore
    let trashed = move_book_to_trash(&ctrl, book_b.id)
        .await
        .expect("move_book_to_trash");
    assert_eq!(trashed.id, book_b.id);
    assert_eq!(trashed.title, "Beta Ledger");

    let trash_list = list_trash(&ctrl).await.expect("list_trash");
    assert_eq!(trash_list.len(), 1);
    assert_eq!(trash_list[0].id, book_b.id);

    let after_delete = list_books(&ctrl).await.expect("list_books after delete");
    assert_eq!(after_delete.len(), 1);

    let restored = restore_book_from_trash(&ctrl, book_b.id)
        .await
        .expect("restore_book_from_trash");
    assert_eq!(restored.id, book_b.id);
    assert_eq!(restored.title, "Beta Ledger");
    assert!(restored.tags.iter().any(|t| t == "reviewed"));

    let trash_after = list_trash(&ctrl).await.expect("list_trash after restore");
    assert!(trash_after.is_empty());

    let after_restore = list_books(&ctrl).await.expect("list_books after restore");
    assert_eq!(after_restore.len(), 2);
}
