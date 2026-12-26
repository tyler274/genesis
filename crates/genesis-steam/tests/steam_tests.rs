#![deny(warnings)]

use std::collections::BTreeMap;

use genesis_reader::{AnchorStore, BookKey, Edition, ReadingMark};
use genesis_steam::{
    GamepadButton, GamepadInput, NavAction, RichPresence, STEAM_DECK_HEIGHT, STEAM_DECK_WIDTH,
    SnapshotSyncResult, SteamCloudSync, SteamDeckUiAdapter, SteamEnvironment, SteamError, UiView,
    sanitize_job_id,
};
use genesis_studio::{
    AiRuntimeConfig, DirectionConfig, DistributionProfile, StudioPhase, StudioSnapshot,
    TtsEngineChoice,
};
use tempfile::TempDir;

fn env_from_pairs(pairs: &[(&str, &str)]) -> SteamEnvironment {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    SteamEnvironment::from_lookup(|k| map.get(k).cloned())
}

fn sample_snapshot(job_id: &str, title: &str, phase: StudioPhase) -> StudioSnapshot {
    StudioSnapshot {
        job_id: job_id.to_string(),
        book_title: title.to_string(),
        phase,
        config: DirectionConfig {
            tts_model: "qwen3_tts_1_7b".to_string(),
            ..DirectionConfig::default()
        },
        continuity: String::new(),
        cast: BTreeMap::new(),
        pronunciations: BTreeMap::new(),
        cues: Vec::new(),
        undo_depth: 0,
        redo_depth: 0,
    }
}

#[test]
fn non_steam_fallback_and_non_deck_defaults() {
    let env = env_from_pairs(&[]);
    assert!(!env.is_steam_build);
    assert!(!env.is_steam_deck);
    assert!(!env.commercial_safe);
    assert_eq!(env.steam_app_id, None);
    assert_eq!(env.compat_data_path, None);
    assert_eq!(
        env.default_distribution_profile(),
        DistributionProfile::NonCommercial
    );
    assert_eq!(env.steam_cloud_root(), None);

    let mut cfg = AiRuntimeConfig {
        tts_engine: TtsEngineChoice::OmniVoice,
        distribution_profile: DistributionProfile::NonCommercial,
        ..AiRuntimeConfig::default()
    };
    assert!(env.enforce_ai_config(&mut cfg).is_ok());
    assert!(env
        .validate_model_download("k2-fsa/OmniVoice", "CC-BY-NC-4.0", true)
        .is_ok());
}

#[test]
fn steam_deck_detection_defaults_non_commercial_for_free_release() {
    let env = env_from_pairs(&[
        ("SteamAppId", "123456"),
        ("SteamDeck", "1"),
        (
            "STEAM_COMPAT_DATA_PATH",
            "/home/deck/.local/share/Steam/steamapps/compatdata/123456",
        ),
        ("XDG_DATA_HOME", "/home/deck/.local/share"),
    ]);

    assert!(env.is_steam_build);
    assert!(env.is_steam_deck);
    assert!(!env.commercial_safe);
    assert_eq!(env.steam_app_id, Some(123456));
    assert_eq!(
        env.compat_data_path.as_deref().and_then(|p| p.to_str()),
        Some("/home/deck/.local/share/Steam/steamapps/compatdata/123456")
    );
    assert_eq!(
        env.default_distribution_profile(),
        DistributionProfile::NonCommercial
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    assert_eq!(
        env.steam_cloud_root().as_deref().and_then(|p| p.to_str()),
        Some("/home/deck/.local/share/genesis/steam-cloud")
    );
}

#[test]
fn steam_free_default_allows_omnivoice_with_attribution() {
    let env = SteamEnvironment::steam_build(480, true);
    assert!(env.is_steam_build);
    assert!(!env.commercial_safe);
    let default_cfg = env.default_ai_config();
    assert_eq!(
        default_cfg.distribution_profile,
        DistributionProfile::NonCommercial
    );
    assert!(env.validate_ai_config(&default_cfg).is_ok());

    let mut omni_cfg = AiRuntimeConfig {
        distribution_profile: DistributionProfile::NonCommercial,
        tts_engine: TtsEngineChoice::OmniVoice,
        ..AiRuntimeConfig::default()
    };
    assert!(env.validate_ai_config(&omni_cfg).is_ok());
    assert!(env.enforce_ai_config(&mut omni_cfg).is_ok());
    assert_eq!(
        omni_cfg.distribution_profile,
        DistributionProfile::NonCommercial
    );
    assert!(env
        .validate_model_download("k2-fsa/OmniVoice", "CC-BY-NC-4.0", true)
        .is_ok());
}

#[test]
fn steam_opt_in_commercial_safe_blocks_omnivoice_fail_closed() {
    // Env-driven opt-in via GENESIS_DISTRIBUTION_PROFILE=commercial
    let env_profile = env_from_pairs(&[
        ("SteamAppId", "480"),
        ("SteamDeck", "1"),
        ("GENESIS_DISTRIBUTION_PROFILE", "commercial"),
    ]);
    assert!(env_profile.commercial_safe);
    assert_eq!(
        env_profile.default_distribution_profile(),
        DistributionProfile::Commercial
    );

    // Env-driven opt-in via GENESIS_COMMERCIAL_SAFE=1
    let env_flag = env_from_pairs(&[("SteamAppId", "480"), ("GENESIS_COMMERCIAL_SAFE", "1")]);
    assert!(env_flag.commercial_safe);

    // Legacy env var fallback remains accepted
    let env_legacy = env_from_pairs(&[
        ("SteamAppId", "480"),
        ("CALIBRE_RS_DISTRIBUTION_PROFILE", "commercial"),
    ]);
    assert!(env_legacy.commercial_safe);

    // Explicit constructor
    let env = SteamEnvironment::steam_commercial(480, true);
    let default_cfg = env.default_ai_config();
    assert_eq!(
        default_cfg.distribution_profile,
        DistributionProfile::Commercial
    );
    assert!(env.validate_ai_config(&default_cfg).is_ok());

    // Strict validation rejects NonCommercial profile under commercial-safe mode.
    let nc_cfg = AiRuntimeConfig {
        distribution_profile: DistributionProfile::NonCommercial,
        tts_engine: TtsEngineChoice::Qwen3Tts1_7B,
        ..AiRuntimeConfig::default()
    };
    assert!(matches!(
        env.validate_ai_config(&nc_cfg),
        Err(SteamError::PolicyViolation(_))
    ));

    // Enforcing profile flips to Commercial and rejects OmniVoice fail-closed.
    let mut omni_cfg = AiRuntimeConfig {
        distribution_profile: DistributionProfile::NonCommercial,
        tts_engine: TtsEngineChoice::OmniVoice,
        ..AiRuntimeConfig::default()
    };
    let err = env.enforce_ai_config(&mut omni_cfg).unwrap_err();
    assert!(matches!(err, SteamError::PolicyViolation(_)));
    assert_eq!(
        omni_cfg.distribution_profile,
        DistributionProfile::Commercial
    );

    // Model download gate: blocks CC-BY-NC / OmniVoice, allows Apache-2.0 / MIT.
    assert!(env
        .validate_model_download("k2-fsa/OmniVoice", "CC-BY-NC-4.0", true)
        .is_err());
    assert!(env
        .validate_model_download("custom/omnivoice-fork", "Apache-2.0", false)
        .is_err());
    assert!(env
        .validate_model_download("custom/other-tts", "CC-BY-NC-4.0", false)
        .is_err());
    assert!(env
        .validate_model_download("Qwen/Qwen3-TTS-12Hz-1.7B-Base", "Apache-2.0", false)
        .is_ok());
    assert!(env
        .validate_model_download("hexgrad/Kokoro-82M", "Apache-2.0", false)
        .is_ok());
    assert!(env
        .validate_model_download("openai/whisper-base", "MIT", false)
        .is_ok());
    assert!(env
        .validate_model_download("MobiusDevelopment/Qwen4-35B-A3B-A8E4-128K", "Apache-2.0", false)
        .is_ok());
}

#[test]
fn steam_cloud_anchor_sync_is_monotonic_and_checksum_verified() {
    let tmp = TempDir::new().unwrap();
    let cloud_dir = tmp.path().join("steam-cloud");
    let sync = SteamCloudSync::new(&cloud_dir);

    let book_a = BookKey::new("lib-1", "book-a");
    let book_b = BookKey::new("lib-1", "book-b");

    // Device 1 (desktop): newer on book_a (t=2000), older on book_b (t=1000).
    let mut desktop = AnchorStore::open(tmp.path().join("desktop-anchors.json")).unwrap();
    desktop
        .record_mark(ReadingMark::new(
            &book_a,
            Edition::Faithful,
            "sha-a",
            "ch1#p5",
            55_000,
            2_000,
        ))
        .unwrap();
    desktop
        .record_mark(ReadingMark::new(
            &book_b,
            Edition::Study,
            "sha-b",
            "ch1#p1",
            10_000,
            1_000,
        ))
        .unwrap();

    let r1 = sync.sync_anchor_store(&mut desktop).unwrap();
    assert_eq!(r1.uploaded, 2);
    assert_eq!(r1.downloaded, 0);
    assert_eq!(r1.total_marks, 2);

    // Device 2 (Steam Deck): stale on book_a (t=1500), newer on book_b (t=3000).
    let mut deck = AnchorStore::open(tmp.path().join("deck-anchors.json")).unwrap();
    deck.record_mark(ReadingMark::new(
        &book_a,
        Edition::Faithful,
        "sha-a",
        "ch1#p5",
        40_000,
        1_500,
    ))
    .unwrap();
    deck.record_mark(ReadingMark::new(
        &book_b,
        Edition::Study,
        "sha-b",
        "ch1#p1",
        90_000,
        3_000,
    ))
    .unwrap();

    let r2 = sync.sync_anchor_store(&mut deck).unwrap();
    assert_eq!(r2.uploaded, 1); // only book_b newer
    assert_eq!(r2.downloaded, 1); // pulled book_a newer
    assert_eq!(r2.total_marks, 2);

    // Desktop syncs again and receives book_b=90_000 without losing book_a=55_000.
    let r3 = sync.sync_anchor_store(&mut desktop).unwrap();
    assert_eq!(r3.downloaded, 1);
    assert_eq!(r3.uploaded, 0);

    // Reopen all three stores from disk to verify SHA-256 envelope checksums pass.
    for path in [
        sync.anchor_store_path(),
        desktop.path().to_path_buf(),
        deck.path().to_path_buf(),
    ] {
        let reopened = AnchorStore::open(&path).unwrap();
        let latest_a = reopened.latest_for_book("lib-1", "book-a").unwrap();
        assert_eq!(latest_a.offset_ms, 55_000);
        assert_eq!(latest_a.updated_at_ms, 2_000);

        let latest_b = reopened.latest_for_book("lib-1", "book-b").unwrap();
        assert_eq!(latest_b.offset_ms, 90_000);
        assert_eq!(latest_b.updated_at_ms, 3_000);
    }
}

#[test]
fn steam_cloud_studio_snapshot_sync_monotonic_and_path_safe() {
    let tmp = TempDir::new().unwrap();
    let sync = SteamCloudSync::new(tmp.path().join("steam-cloud"));

    // Reject traversal attempts in job_id.
    assert!(sanitize_job_id("../secret").is_err());
    assert!(sanitize_job_id("a/b").is_err());
    assert!(sanitize_job_id("   ").is_err());

    let snap_v1 = sample_snapshot("job-42", "Pride and Prejudice", StudioPhase::Direction);
    let snap_v2 = sample_snapshot("job-42", "Pride and Prejudice", StudioPhase::Synthesis);
    let snap_stale = sample_snapshot("job-42", "Pride and Prejudice", StudioPhase::Direction);

    // Initial upload.
    assert!(matches!(
        sync.sync_studio_snapshot(&snap_v1, 1000, "desktop").unwrap(),
        SnapshotSyncResult::Uploaded(_)
    ));

    // Identical timestamp + content is unchanged.
    assert!(matches!(
        sync.sync_studio_snapshot(&snap_v1, 1000, "desktop").unwrap(),
        SnapshotSyncResult::Unchanged(_)
    ));

    // Newer timestamp advances cloud snapshot.
    assert!(matches!(
        sync.sync_studio_snapshot(&snap_v2, 2000, "steam-deck")
            .unwrap(),
        SnapshotSyncResult::Uploaded(_)
    ));

    // Older timestamp NEVER clobbers newer cloud snapshot.
    let stale_res = sync
        .sync_studio_snapshot(&snap_stale, 1500, "desktop")
        .unwrap();
    match stale_res {
        SnapshotSyncResult::KeptCloudNewer(kept) => {
            assert_eq!(kept.updated_at_ms, 2000);
            assert_eq!(kept.device_id, "steam-deck");
            assert_eq!(kept.snapshot.phase, StudioPhase::Synthesis);
        }
        other => panic!("expected KeptCloudNewer, got {other:?}"),
    }

    let listed = sync.list_studio_snapshots().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].snapshot.job_id, "job-42");
}

#[test]
fn rich_presence_formats_all_four_activities() {
    let reading = RichPresence::reading("Moby-Dick", Some("Chapter 1".into()), Some(140));
    assert_eq!(reading.display_token(), "#Status_Reading");
    let tokens = reading.to_steam_tokens();
    assert_eq!(
        tokens.get("steam_display").map(String::as_str),
        Some("#Status_Reading")
    );
    assert_eq!(tokens.get("progress").map(String::as_str), Some("100%"));
    assert!(reading.fallback_summary().contains("Reading Moby-Dick"));

    let listening = RichPresence::listening("Jane Eyre", Edition::Study, Some(42));
    assert_eq!(listening.display_token(), "#Status_Listening");
    let tokens = listening.to_steam_tokens();
    assert_eq!(tokens.get("edition").map(String::as_str), Some("study"));

    let directing =
        RichPresence::directing_audiobook("Frankenstein", StudioPhase::Synthesis, 7, 12);
    assert_eq!(directing.display_token(), "#Status_DirectingAudiobook");
    let tokens = directing.to_steam_tokens();
    assert_eq!(tokens.get("phase").map(String::as_str), Some("synthesis"));
    assert_eq!(tokens.get("progress").map(String::as_str), Some("7/12"));

    let musical =
        RichPresence::performing_musical("Pirates of Penzance", Some("Act I".into()), Some(3));
    assert_eq!(musical.display_token(), "#Status_PerformingMusical");
    let tokens = musical.to_steam_tokens();
    assert_eq!(tokens.get("act").map(String::as_str), Some("Act I"));
    assert_eq!(tokens.get("cue").map(String::as_str), Some("3"));
}

#[test]
fn gamepad_mapping_and_steam_deck_virtual_keyboard() {
    let deck_env = SteamEnvironment::steam_build(480, true);
    let mut adapter = SteamDeckUiAdapter::from_env(&deck_env);
    assert_eq!(adapter.viewport_width, STEAM_DECK_WIDTH);
    assert_eq!(adapter.viewport_height, STEAM_DECK_HEIGHT);
    assert!(adapter.is_compact_deck_viewport());
    assert!(!adapter.needs_virtual_keyboard());

    // Release events emit None.
    assert_eq!(
        adapter.handle_input(GamepadInput::release(GamepadButton::South)),
        NavAction::None
    );

    // Library mappings.
    assert_eq!(adapter.active_view, UiView::Library);
    assert_eq!(
        adapter.map_button(GamepadButton::DpadUp),
        NavAction::MoveFocusUp
    );
    assert_eq!(
        adapter.map_button(GamepadButton::DpadDown),
        NavAction::MoveFocusDown
    );
    assert_eq!(
        adapter.map_button(GamepadButton::DpadLeft),
        NavAction::MoveFocusLeft
    );
    assert_eq!(
        adapter.map_button(GamepadButton::DpadRight),
        NavAction::MoveFocusRight
    );
    assert_eq!(adapter.map_button(GamepadButton::A), NavAction::Confirm);
    assert_eq!(
        adapter.map_button(GamepadButton::X),
        NavAction::OpenActionMenu
    );
    assert_eq!(
        adapter.map_button(GamepadButton::Start),
        NavAction::ToggleMenu
    );
    assert_eq!(
        adapter.map_button(GamepadButton::Select),
        NavAction::ToggleStatusOverlay
    );

    // Pressing Y/North opens search and triggers virtual keyboard on Steam Deck.
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::Y)),
        NavAction::OpenSearch
    );
    assert!(adapter.needs_virtual_keyboard());

    // Pressing B/East dismisses search and clears virtual keyboard demand.
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::B)),
        NavAction::Back
    );
    assert!(!adapter.needs_virtual_keyboard());

    // Modal close overrides Back.
    adapter.modal_open = true;
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::East)),
        NavAction::CloseModal
    );
    assert!(!adapter.modal_open);

    // R1 -> Reader view.
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::R1)),
        NavAction::CycleViewNext
    );
    assert_eq!(adapter.active_view, UiView::Reader);
    assert_eq!(adapter.map_button(GamepadButton::South), NavAction::PlayPause);
    assert_eq!(
        adapter.map_button(GamepadButton::West),
        NavAction::ToggleEdition
    );
    assert_eq!(
        adapter.map_button(GamepadButton::DpadLeft),
        NavAction::SeekBackward
    );
    assert_eq!(
        adapter.map_button(GamepadButton::DpadRight),
        NavAction::SeekForward
    );

    // R1 -> Studio view.
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::R1)),
        NavAction::CycleViewNext
    );
    assert_eq!(adapter.active_view, UiView::Studio);
    assert_eq!(
        adapter.map_button(GamepadButton::South),
        NavAction::AuditionCue
    );
    assert_eq!(
        adapter.map_button(GamepadButton::North),
        NavAction::ToggleLibrettoMode
    );
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::West)),
        NavAction::EditCueText
    );
    assert!(adapter.needs_virtual_keyboard());

    // L1 cycles back to Reader.
    assert_eq!(
        adapter.handle_input(GamepadInput::press(GamepadButton::L1)),
        NavAction::CycleViewPrev
    );
    assert_eq!(adapter.active_view, UiView::Reader);

    // Non-Deck desktop never requests Steam Deck virtual keyboard even with text focus.
    let mut desktop_adapter = SteamDeckUiAdapter::new(false);
    desktop_adapter.set_text_input_focus(Some("search"));
    assert!(!desktop_adapter.needs_virtual_keyboard());
}
