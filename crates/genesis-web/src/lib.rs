#![deny(warnings)]
//! Rust WASM Leptos 0.8 SPA for `Genesis`.
//!
//! Pure formatting, URL joining, search-chip, API DTO, and WASM `genesis-studio` session
//! helpers compile on both host (for fast native unit tests) and `wasm32-unknown-unknown`.
//! UI views, reactive state, and `gloo-net`/`EventSource` networking compile on `wasm32`.

pub mod api_types;
pub mod components;
pub mod format;
pub mod sanitize;
pub mod tauri_bridge;

#[cfg(target_arch = "wasm32")]
pub mod api;
#[cfg(target_arch = "wasm32")]
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod state;
#[cfg(target_arch = "wasm32")]
pub mod views;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(app::App);
}

#[cfg(test)]
mod tests {
    use crate::api_types::{
        AiRuntimeConfig, BookRecordDto, DistributionProfile, GpuBackendChoice, ModelsApiResponse,
        StudioChunkDto, VoicesApiResponse,
    };
    use crate::format::{
        active_interval_index, build_studio_session_from_chunks, byte_progress_percent,
        discrete_intensity, format_bytes, format_duration_ms, format_duration_secs,
        format_finish_clock, format_stars, join_url, nearest_pause_ms, normalize_base_url,
        opds_url, pace_from_float, parse_tag_list, progress_percent, route_title,
        status_badge_variant, toggle_search_token,
    };

    #[test]
    fn url_normalization_and_joining() {
        assert_eq!(normalize_base_url("  https://books.local/// "), "https://books.local");
        assert_eq!(join_url("", "/api/books"), "/api/books");
        assert_eq!(join_url("", "api/books"), "/api/books");
        assert_eq!(
            join_url("https://books.local/", "/api/books"),
            "https://books.local/api/books"
        );
        assert_eq!(
            opds_url("", "http://127.0.0.1:8080", "/opds/v2"),
            "http://127.0.0.1:8080/opds/v2"
        );
        assert_eq!(
            opds_url("https://nas.home/", "http://127.0.0.1:8080", "/opds"),
            "https://nas.home/opds"
        );
    }

    #[test]
    fn duration_bytes_eta_and_stars_formatting() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");

        assert_eq!(format_duration_secs(0.0), "00:00");
        assert_eq!(format_duration_secs(75.2), "01:15");
        assert_eq!(format_duration_secs(3661.0), "01:01:01");
        assert_eq!(format_duration_ms(125_000), "02:05");
        assert_eq!(format_finish_clock(0.0, 3665.0), "01:01:05 UTC");

        assert_eq!(format_stars(None), "☆☆☆☆☆");
        assert_eq!(format_stars(Some(8)), "★★★★☆");
        assert_eq!(format_stars(Some(10)), "★★★★★");
    }

    #[test]
    fn search_chips_tags_and_routing() {
        let q = toggle_search_token("author:Tolkien", "rating:>=8");
        assert_eq!(q, "author:Tolkien rating:>=8");
        assert_eq!(toggle_search_token(&q, "rating:>=8"), "author:Tolkien");

        assert_eq!(
            parse_tag_list(" scifi, Fantasy, scifi , , classic "),
            vec!["scifi", "Fantasy", "classic"]
        );

        assert_eq!(route_title("/"), "Library");
        assert_eq!(route_title("/library"), "Library");
        assert_eq!(route_title("/read/42"), "Whispersync Reader");
        assert_eq!(route_title("/studio/42"), "Audiobook & Voicebox Studio");
        assert_eq!(route_title("/settings"), "Settings & OPDS");
        assert_eq!(route_title("/login"), "Sign In");
    }

    #[test]
    fn interval_lookup_badges_and_progress() {
        let ends = vec![1000, 2500, 5000];
        assert_eq!(active_interval_index(&[], 100), None);
        assert_eq!(active_interval_index(&ends, 0), Some(0));
        assert_eq!(active_interval_index(&ends, 1000), Some(1));
        assert_eq!(active_interval_index(&ends, 4999), Some(2));
        assert_eq!(active_interval_index(&ends, 9999), Some(2));

        assert_eq!(status_badge_variant("completed"), "ok");
        assert_eq!(status_badge_variant("synthesizing"), "info");
        assert_eq!(status_badge_variant("revising"), "info");
        assert_eq!(status_badge_variant("pending"), "warn");
        assert_eq!(status_badge_variant("failed"), "danger");

        assert!((progress_percent(3, 6) - 50.0).abs() < 0.01);
        assert_eq!(progress_percent(0, 0), 0.0);
        assert!((byte_progress_percent(250, Some(1000)) - 25.0).abs() < 0.01);
        assert_eq!(byte_progress_percent(250, None), 0.0);
    }

    #[test]
    fn studio_session_from_chunks_supports_ab_takes_and_undo_redo() {
        let chunks = vec![StudioChunkDto {
            chunk_id: "chunk-0001".to_string(),
            index: 0,
            speaker: "Kim".to_string(),
            mood: "relief".to_string(),
            intensity: 1,
            pace: "fast".to_string(),
            pause_ms: 250,
            status: "completed".to_string(),
            text: "We found the ledger.".to_string(),
            take_count: 2,
            active_take_index: 1,
            audio_url: "/api/books/1/audiobook/jobs/j1/chunks/chunk-0001/audio".to_string(),
        }];

        let mut session = build_studio_session_from_chunks("Test Book", "j1", &chunks, 1_700_000_000_000);
        assert_eq!(session.cues.len(), 1);
        assert_eq!(session.cues[0].takes.len(), 2);
        assert_eq!(session.cues[0].active_take, 1);
        assert_eq!(session.cues[0].cue.pace, pace_from_float(1.14));
        assert_eq!(session.cues[0].cue.intensity, discrete_intensity(1.0));
        assert_eq!(session.cues[0].cue.pause_ms, nearest_pause_ms(0.25));

        session.select_take("chunk-0001", 0).expect("select take 0");
        assert_eq!(session.cues[0].active_take, 0);
        assert_eq!(session.undo_depth(), 1);

        session.undo().expect("undo");
        assert_eq!(session.cues[0].active_take, 1);
        assert_eq!(session.redo_depth(), 1);

        session.redo().expect("redo");
        assert_eq!(session.cues[0].active_take, 0);
        session.validate_invariants().expect("invariants valid");
    }

    #[test]
    fn api_dto_compatibility_for_ai_models_and_voices() {
        let cfg = AiRuntimeConfig {
            gpu_backend: GpuBackendChoice::CuTile,
            distribution_profile: DistributionProfile::NonCommercial,
            design_voice_hf_repo: genesis_studio::DEFAULT_DESIGN_HF_REPO.to_string(),
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());

        let wrapped_models: ModelsApiResponse = serde_json::from_str(r#"{"models":[]}"#).unwrap();
        assert!(wrapped_models.into_vec().is_empty());

        let list_models: ModelsApiResponse = serde_json::from_str("[]").unwrap();
        assert!(list_models.into_vec().is_empty());

        let wrapped_voices: VoicesApiResponse = serde_json::from_str(r#"{"voices":[]}"#).unwrap();
        assert!(wrapped_voices.into_vec().is_empty());

        let book: BookRecordDto = serde_json::from_str(
            r#"{"id":7,"title":"Dune","authors":["Frank Herbert"],"formats":[{"format":"M4B","name":"Dune","uncompressed_size":1024}]}"#,
        )
        .unwrap();
        assert_eq!(book.sync_uuid(), "book-7");
        assert_eq!(book.audio_format().unwrap().format, "M4B");

        // Verify live `genesis-server::studio_api` contract parity for chunks, revisions, and cast
        let server_chunk: StudioChunkDto = serde_json::from_str(
            r#"{"chunk_id":"chunk-0001","index":0,"speaker":"narrator","mood":"neutral","intensity":1,"pace":"fast","pause_ms":250,"status":"completed","text":"Hello.","take_count":2,"active_take_index":0,"audio_url":"/audio"}"#,
        )
        .unwrap();
        assert_eq!(server_chunk.pace, "fast");
        assert_eq!(server_chunk.pause_ms, 250);
        assert_eq!(server_chunk.intensity, 1);

        let nullable_cast: crate::api_types::CastMemberDto =
            serde_json::from_str(r#"{"speaker":"Mabel","voice_id":null,"style":"soprano"}"#)
                .unwrap();
        assert!(nullable_cast.voice_id.is_none());

        let rev = crate::api_types::SubmitRevisionPayload {
            chunk_id: "chunk-0001".to_string(),
            speaker: Some("Mabel".to_string()),
            mood: Some("joy".to_string()),
            intensity: Some(2),
            pace: Some("fast".to_string()),
            pause_ms: Some(120),
            text_override: None,
            reroll: true,
        };
        let rev_parsed: genesis_studio::RevisionRequest =
            serde_json::from_value(serde_json::to_value(&rev).unwrap()).unwrap();
        assert_eq!(rev_parsed.intensity, Some(2));
        assert_eq!(rev_parsed.pace, Some(genesis_studio::Pace::Fast));
        assert_eq!(rev_parsed.pause_ms, Some(120));
    }

    #[test]
    fn musical_libretto_sample_parses_and_imports_with_ab_takes_and_undo_redo() {
        use crate::format::{
            PIRATES_SAMPLE_LIBRETTO, PIRATES_SAMPLE_TITLE, cue_kind_badge_variant, cue_kind_label,
            import_musical_score_to_session, is_network_error, summarize_musical_score,
        };

        let score = genesis_studio::parse_libretto(PIRATES_SAMPLE_TITLE, PIRATES_SAMPLE_LIBRETTO);
        let summary = summarize_musical_score(&score);
        assert_eq!(summary.acts, 2);
        assert!(summary.solos >= 2);
        assert!(summary.duets >= 1);
        assert!(summary.choruses >= 2);
        assert!(summary.stage_directions >= 2);
        assert!(summary.non_verbal_tags >= 3);
        assert!(summary.cast_count >= 4);

        assert_eq!(cue_kind_label(genesis_studio::CueKind::SongSolo), "Solo");
        assert_eq!(cue_kind_badge_variant(genesis_studio::CueKind::Chorus), "ok");
        assert!(is_network_error("Network error: Failed to fetch"));
        assert!(!is_network_error("HTTP 401: invalid credentials"));

        let (mut session, chunks) =
            import_musical_score_to_session(&score, 1_700_000_000_000).expect("import score");
        assert_eq!(session.cues.len(), chunks.len());
        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].take_count, 2);

        let cid = chunks[0].chunk_id.clone();
        session.select_take(&cid, 1).expect("select take B");
        assert_eq!(session.cues[0].active_take, 1);
        assert_eq!(session.undo_depth(), 1);
        session.undo().expect("undo take switch");
        assert_eq!(session.cues[0].active_take, 0);
        session.redo().expect("redo take switch");
        assert_eq!(session.cues[0].active_take, 1);
        session.validate_invariants().expect("invariants hold");
    }

    #[test]
    fn vram_residency_policy_hybrid_mode_and_tauri_bridge_contracts() {
        use crate::api_types::{
            DEFAULT_KEEP_ALIVE_SECS, DEFAULT_VRAM_BUDGET_MB, HybridExecutionMode,
            LlmDirectorChoice, QWEN4_UNCENSORED_OLLAMA_TAG, VramResidencyPolicy,
            apply_qwen4_uncensored_4090_preset, is_qwen4_uncensored_selected,
            vram_policy_mode_key, vram_policy_summary,
        };
        use crate::tauri_bridge::{
            CMD_GET_AI_CONFIG, CMD_GET_VRAM_POLICY, CMD_LIST_MODELS, CMD_LIST_VOICES,
            CMD_PARSE_MUSICAL_LIBRETTO, CMD_RESOLVE_HYBRID_ROUTE, CMD_SELECT_CHUNK_TAKE,
            CMD_SET_AI_CONFIG, CMD_SET_VRAM_POLICY, CMD_STUDIO_REDO, CMD_STUDIO_UNDO,
            RuntimeTransport, TAURI_INTERNALS_GLOBAL, format_ipc_error, select_transport,
        };

        // Default director is Qwen4-35B-A3B-Uncensored-A8E4-128K; preset also sets 22.5 GB RTX 4090 PhaseGrouped budget.
        let mut cfg = AiRuntimeConfig::default();
        assert_eq!(cfg.llm_director, LlmDirectorChoice::Qwen4);
        assert!(is_qwen4_uncensored_selected(&cfg.llm_director));
        assert_eq!(
            cfg.llm_director.ollama_tag(),
            Some(QWEN4_UNCENSORED_OLLAMA_TAG)
        );
        apply_qwen4_uncensored_4090_preset(&mut cfg);
        assert!(cfg.validate().is_ok());
        assert!(is_qwen4_uncensored_selected(&cfg.llm_director));
        assert_eq!(
            cfg.llm_director.ollama_tag(),
            Some(QWEN4_UNCENSORED_OLLAMA_TAG)
        );
        assert_eq!(
            cfg.vram_policy,
            VramResidencyPolicy::PhaseGrouped {
                vram_budget_mb: DEFAULT_VRAM_BUDGET_MB,
                keep_alive_secs: DEFAULT_KEEP_ALIVE_SECS,
            }
        );
        assert_eq!(vram_policy_mode_key(cfg.vram_policy), "phase_grouped");
        assert!(vram_policy_summary(cfg.vram_policy).contains("22.5 GB"));

        // JSON round-trip for all 3 VramResidencyPolicy variants.
        for policy in [
            VramResidencyPolicy::PhaseGrouped {
                vram_budget_mb: 22_500,
                keep_alive_secs: 900,
            },
            VramResidencyPolicy::KeepWarm {
                keep_alive_secs: 1_800,
            },
            VramResidencyPolicy::EvictAfterPhase,
        ] {
            let json = serde_json::to_string(&policy).expect("serialize policy");
            let back: VramResidencyPolicy =
                serde_json::from_str(&json).expect("deserialize policy");
            assert_eq!(back, policy);
        }
        assert_eq!(
            vram_policy_mode_key(VramResidencyPolicy::KeepWarm {
                keep_alive_secs: 600
            }),
            "keep_warm"
        );
        assert_eq!(
            vram_policy_mode_key(VramResidencyPolicy::EvictAfterPhase),
            "evict_after_phase"
        );

        // Hybrid Execution Mode round-trip & parsing.
        assert_eq!(HybridExecutionMode::default(), HybridExecutionMode::AutoHybrid);
        for mode in HybridExecutionMode::ALL {
            let parsed: HybridExecutionMode = mode.as_str().parse().expect("parse mode");
            assert_eq!(parsed, *mode);
            let json = serde_json::to_string(mode).expect("serialize mode");
            let back: HybridExecutionMode = serde_json::from_str(&json).expect("deserialize mode");
            assert_eq!(back, *mode);
        }
        assert!("invalid_mode".parse::<HybridExecutionMode>().is_err());

        // Tauri bridge selection & IPC command constants.
        assert_eq!(TAURI_INTERNALS_GLOBAL, "__TAURI_INTERNALS__");
        assert_eq!(select_transport(true), RuntimeTransport::TauriIpc);
        assert_eq!(select_transport(false), RuntimeTransport::HttpGlooNet);
        assert_eq!(RuntimeTransport::TauriIpc.display_name(), "Tauri Native IPC");
        assert_eq!(
            RuntimeTransport::HttpGlooNet.display_name(),
            "HTTP (gloo-net)"
        );
        assert!(format_ipc_error(CMD_GET_AI_CONFIG, "boom").contains("get_ai_config"));
        for cmd in [
            CMD_GET_AI_CONFIG,
            CMD_SET_AI_CONFIG,
            CMD_SELECT_CHUNK_TAKE,
            CMD_STUDIO_UNDO,
            CMD_STUDIO_REDO,
            CMD_LIST_MODELS,
            CMD_LIST_VOICES,
            CMD_GET_VRAM_POLICY,
            CMD_SET_VRAM_POLICY,
            CMD_PARSE_MUSICAL_LIBRETTO,
            CMD_RESOLVE_HYBRID_ROUTE,
        ] {
            assert!(!cmd.is_empty());
        }
    }

    #[test]
    fn pro_ereader_prefs_telemetry_pagination_and_dtos() {
        use crate::api_types::{
            AnnotationDto, BookSearchResponseDto, FictionaryResponseDto, ReaderFont,
            ReaderLayoutMode, ReaderMeasure, ReaderPrefs, ReaderTheme,
        };
        use crate::format::{
            PLAYBACK_SPEEDS, annotation_kind_label, compute_reading_telemetry, count_words,
            format_reading_time, format_sleep_countdown, format_speed, normalize_annotation_color,
            total_pages_for_passages,
        };

        // Prefs sanitization clamps bounds & survives JSON round-trip.
        let messy = ReaderPrefs {
            font: ReaderFont::DyslexicFriendly,
            font_size_px: 99,
            line_height: 4.5,
            measure: ReaderMeasure::Wide,
            theme: ReaderTheme::AmoledBlack,
            layout: ReaderLayoutMode::Paged,
            wpm: 10,
            playback_rate: 9.0,
        }
        .sanitized();
        assert_eq!(messy.font_size_px, 32);
        assert!((messy.line_height - 2.2).abs() < 0.01);
        assert_eq!(messy.wpm, 80);
        assert!((messy.playback_rate - 3.0).abs() < 0.01);
        let roundtrip: ReaderPrefs =
            serde_json::from_str(&serde_json::to_string(&messy).unwrap()).unwrap();
        assert_eq!(roundtrip, messy);
        assert_eq!(ReaderTheme::ALL.len(), 4);
        assert_eq!(ReaderFont::ALL.len(), 4);
        assert_eq!(ReaderMeasure::ALL.len(), 3);
        assert_eq!(PLAYBACK_SPEEDS, &[0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0]);

        // Reading progress telemetry & time formatting.
        assert_eq!(count_words("  hello   world  rust  "), 3);
        assert_eq!(format_reading_time(0, 240), "0m");
        assert_eq!(format_reading_time(40, 240), "< 1m");
        assert_eq!(format_reading_time(2400, 240), "10m");
        assert_eq!(format_reading_time(19200, 240), "1h 20m");
        let t = compute_reading_telemetry(1000, 250, 120, 240);
        assert!((t.percent_complete - 25.0).abs() < 0.01);
        assert_eq!(t.book_words_left, 750);
        assert_eq!(t.chapter_eta, "1m");
        assert_eq!(t.book_eta, "4m");

        // Sleep timer & speed labels & pagination & annotation normalization.
        assert_eq!(format_sleep_countdown(899), "14:59");
        assert_eq!(format_speed(1.0), "1×");
        assert_eq!(format_speed(1.25), "1.25×");
        assert_eq!(format_speed(0.5), "0.5×");
        assert_eq!(total_pages_for_passages(0, 8), 1);
        assert_eq!(total_pages_for_passages(17, 8), 3);
        assert_eq!(normalize_annotation_color("PINK"), "pink");
        assert_eq!(normalize_annotation_color("unknown"), "yellow");
        assert_eq!(annotation_kind_label("bookmark"), "Bookmark");

        // DTO parity with genesis-server annotations/search/fictionary JSON.
        let ann: AnnotationDto = serde_json::from_str(
            r#"{"id":1,"user_id":1,"book_uuid":"u1","chapter_index":0,"start_offset":0,"end_offset":10,"color":"yellow","kind":"highlight","quote":"hi","note":"n"}"#,
        )
        .unwrap();
        assert_eq!(ann.color, "yellow");

        let sr: BookSearchResponseDto = serde_json::from_str(
            r#"{"book_id":1,"query":"citadel","total":1,"results":[{"chapter_index":0,"chapter_title":"Ch 1","offset":5,"end_offset":12,"match_text":"Citadel","snippet":"the Citadel at dawn","snippet_before":"the ","snippet_match":"Citadel","snippet_after":" at dawn"}]}"#,
        )
        .unwrap();
        assert_eq!(sr.total, 1);
        assert_eq!(sr.results[0].snippet_match, "Citadel");

        let fr: FictionaryResponseDto = serde_json::from_str(
            r#"{"book_id":1,"query":"Marcus","max_chapter":1,"total":1,"entries":[{"name":"Marcus","role":"cast","aliases":["envoy"],"first_seen_chapter":1,"occurrence_count":1,"occurrences":[{"chapter_index":1,"chapter_title":"Ch 2","offset":0,"snippet":"Marcus arrived","snippet_before":"","snippet_match":"Marcus","snippet_after":" arrived"}]}]}"#,
        )
        .unwrap();
        assert_eq!(fr.max_chapter, 1);
        assert_eq!(fr.entries[0].first_seen_chapter, 1);
    }

    #[test]
    fn wave_c_wav_encoder_base64_i18n_and_cover_alt_helpers() {
        use crate::api_types::{
            CloneEngineTarget, CoverGenBackendChoice, DEFAULT_DESIGN_HF_REPO,
            DEFAULT_GEMINI_TRANSLATION_MODEL, GUIDED_VOICE_PROMPTS, ModelKind,
            RECOMMENDED_GEMINI_MODELS, base64_encode_bytes, book_has_metadata_gap,
            encode_pcm_f32_to_wav_i16, format_book_cover_alt,
        };

        // Pure-Rust WAV encoder emits valid RIFF/WAVE header & expected byte length.
        let wav = encode_pcm_f32_to_wav_i16(&[0.0, 0.5, -0.5, 1.0], 24_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 8);
        assert_eq!(base64_encode_bytes(b"RIFF"), "UklGRg==");

        // Guided prompts & dual-engine cloning defaults.
        assert_eq!(GUIDED_VOICE_PROMPTS.len(), 3);
        assert_eq!(CloneEngineTarget::Both.supported_engines().len(), 3);
        assert_eq!(DEFAULT_DESIGN_HF_REPO, "tyler274/omnivoice-design");
        assert_eq!(CoverGenBackendChoice::default(), CoverGenBackendChoice::Auto);
        assert_eq!(ModelKind::ImageGen.as_str(), "image_gen");

        // Gemini translation defaults pinned to gemini-4-neon + gemini-4-helium.
        assert_eq!(DEFAULT_GEMINI_TRANSLATION_MODEL, "gemini-4-neon");
        assert_eq!(RECOMMENDED_GEMINI_MODELS, &["gemini-4-neon", "gemini-4-helium"]);
        assert_eq!(genesis_i18n::WORLD_LANGUAGES.len(), 150);
        assert!(genesis_i18n::global_population_coverage_pct() >= 99.0);
        assert_eq!(
            genesis_i18n::flatten_ruby_for_tts("日本語《にほんご》の本《ほん》"),
            "にほんごのほん"
        );

        // Rich cover alt text & gap detection.
        let gap_book: BookRecordDto = serde_json::from_str(
            r#"{"id":1,"title":"Dune","authors":["Frank Herbert"],"has_cover":false}"#,
        )
        .unwrap();
        assert!(book_has_metadata_gap(&gap_book));
        assert!(format_book_cover_alt(&gap_book).contains("No cover image yet"));

        let complete_book: BookRecordDto = serde_json::from_str(
            r#"{"id":2,"title":"Dune","authors":["Frank Herbert"],"has_cover":true,"comments":"A desert epic.","tags":["scifi"],"publisher":"Chilton"}"#,
        )
        .unwrap();
        assert!(!book_has_metadata_gap(&complete_book));
        assert!(format_book_cover_alt(&complete_book).contains("Cover art for Dune"));
    }

    #[test]
    fn legacy_local_storage_key_fallback() {
        use std::collections::HashMap;
        use crate::format::{legacy_storage_key, load_storage_with_fallback};

        assert_eq!(
            legacy_storage_key("genesis_last_opened_book_id").as_deref(),
            Some("calibre_web_last_opened_book_id")
        );
        assert_eq!(
            legacy_storage_key("genesis_reader_book_prefs_42").as_deref(),
            Some("calibre_web_reader_book_prefs_42")
        );
        assert_eq!(legacy_storage_key("genesis_"), None);
        assert_eq!(legacy_storage_key("other_key"), None);

        let mut store = HashMap::from([
            ("calibre_web_theme".to_string(), "light".to_string()),
            ("calibre_web_last_opened_book_id".to_string(), "7".to_string()),
            ("genesis_theme".to_string(), "dark".to_string()),
        ]);
        // New key wins over legacy key.
        assert_eq!(
            load_storage_with_fallback("genesis_theme", |k| store.get(k).cloned()).as_deref(),
            Some("dark")
        );
        // Legacy key is read cleanly when new key is missing.
        assert_eq!(
            load_storage_with_fallback("genesis_last_opened_book_id", |k| store.get(k).cloned())
                .as_deref(),
            Some("7")
        );
        // Removing legacy key causes fallback to return None.
        store.remove("calibre_web_last_opened_book_id");
        assert_eq!(
            load_storage_with_fallback("genesis_last_opened_book_id", |k| store.get(k).cloned()),
            None
        );
    }
}
