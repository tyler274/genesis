//! Unified Audiobook & Voicebox Studio:
//! - Live SSE progress bar, elapsed time, rolling ETA & wall-clock finish time
//! - Interactive Cast & Pronunciation Lexicon editor (validated via `calibre-studio`)
//! - Live Completed Chunks table with inline `<audio>` auditioning, A/B take switcher,
//!   WASM `calibre_studio::StudioSession` Undo / Redo, and non-blocking Revise / Reroll drawer
//! - Voicebox Voice Cloning & Default Aha Narrator selector
//! - GPU Backend (`cuTile`/`cuda-oxide`/`cuda`/`wgpu`/`cpu`) & Automated Model Download Manager

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use calibre_studio::{MusicalScore, StudioSession, parse_libretto, validate_pronunciation_token};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::use_params_map;
use wasm_bindgen::JsCast;
use web_sys::KeyboardEvent;

use crate::api::StudioEventStream;
use crate::api_types::{
    AiRuntimeConfig, BookRecordDto, CastConfigDto, CastMemberDto, DEFAULT_AHA_PROFILE_ID,
    DEFAULT_AHA_PROFILE_NAME, DEFAULT_KEEP_ALIVE_SECS, DEFAULT_VRAM_BUDGET_MB,
    DistributionProfile, GpuBackendChoice, HybridExecutionMode, LlmDirectorChoice,
    ModelDownloadState, ModelStatusDto, PronunciationEntryDto, PronunciationsConfigDto,
    QWEN4_OLLAMA_TAG, StartStudioJobRequest, SttEngineChoice, StudioChunkDto,
    StudioEventDto, SubmitRevisionPayload, TtsEngineChoice, VoiceProfileDto, VramResidencyPolicy,
    apply_qwen4_uncensored_4090_preset, format_keep_alive, is_qwen4_uncensored_selected,
    vram_policy_mode_key, vram_policy_summary,
};
use crate::components::a11y::{A11yPreferences, LiveAnnouncer, use_focus_trap};
use crate::components::{ErrorBanner, HelpTip, ProgressBar, StatusBadge};
use crate::format::{
    PIRATES_SAMPLE_LIBRETTO, PIRATES_SAMPLE_TITLE, build_studio_session_from_chunks,
    byte_progress_percent, cue_kind_badge_variant, cue_kind_label, format_bytes,
    format_duration_secs, format_finish_clock, import_musical_score_to_session, is_network_error,
    progress_percent, summarize_musical_score,
};
use crate::state::{AppState, ToastKind};
use crate::tauri_bridge;

const STUDIO_TABS: &[(&str, &str)] = &[
    ("narration", "Narration"),
    ("voices", "Voices & Cloning"),
    ("judge", "Quality Judge"),
    ("models", "Models & GPU"),
];

const KEY_STUDIO_ULTRAWIDE_ALL: &str = "calibre_web_studio_ultrawide_all";

fn dedup_voice_profiles(list: Vec<VoiceProfileDto>) -> Vec<VoiceProfileDto> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(list.len());
    for v in list {
        if seen.insert(v.id.trim().to_ascii_lowercase()) {
            out.push(v);
        }
    }
    out
}

fn friendly_studio_error(err: &str) -> String {
    // Preserve actual HTTP error responses (e.g. 502 HuggingFace transport failures) instead of
    // misreporting them as an unreachable library server when their message contains reqwest text.
    if !err.starts_with("HTTP ") && is_network_error(err) {
        "Unable to reach your library server. Make sure it is running and click Retry.".to_string()
    } else {
        err.to_string()
    }
}

fn focus_studio_tab(key: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(&format!("studio-tab-{key}")))
        && let Ok(f) = js_sys::Reflect::get(el.as_ref(), &wasm_bindgen::JsValue::from_str("focus"))
            .and_then(|v| v.dyn_into::<js_sys::Function>())
    {
        let _ = f.call0(el.as_ref());
    }
}

fn health_pill_class(status: &str) -> &'static str {
    match status {
        "ok" => "health-pill ok",
        "warn" => "health-pill warn",
        "err" => "health-pill err",
        _ => "health-pill",
    }
}

fn intensity_description(val: f32) -> &'static str {
    if val < 0.25 {
        "subtle"
    } else if val < 0.75 {
        "mild"
    } else if val < 1.25 {
        "moderate"
    } else if val < 1.75 {
        "strong"
    } else {
        "intense"
    }
}

#[component]
pub fn StudioView() -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let a11y_prefs = expect_context::<RwSignal<A11yPreferences>>();
    let is_simple = move || a11y_prefs.get().simple_mode;
    let params = use_params_map();

    let initial_book_id = params
        .read_untracked()
        .get("id")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(1);

    let books = RwSignal::new(Vec::<BookRecordDto>::new());
    let selected_book_id = RwSignal::new(initial_book_id);
    let max_chunks = RwSignal::new(6usize);

    // Top-level studio tabs: "narration" | "voices" | "judge" | "models"
    let active_tab = RwSignal::new("narration".to_string());
    let initial_ultrawide_all = crate::state::load_storage(KEY_STUDIO_ULTRAWIDE_ALL)
        .map(|v| v != "false" && v != "0")
        .unwrap_or(true);
    let ultrawide_all_in_one = RwSignal::new(initial_ultrawide_all);
    let show_all_ultrawide =
        Signal::derive(move || state.is_ultrawide() && ultrawide_all_in_one.get());
    // Sub-mode inside Narration tab: "pipeline" (live SSE) or "libretto" (Musical Score parser)
    let narration_mode = RwSignal::new("pipeline".to_string());
    let libretto_title = RwSignal::new(PIRATES_SAMPLE_TITLE.to_string());
    let libretto_text = RwSignal::new(String::new());
    let parsed_score = RwSignal::new(None::<MusicalScore>);

    // Live health status pills
    let server_health = RwSignal::new("checking");
    let server_label = RwSignal::new("Checking…".to_string());
    let tts_health = RwSignal::new("checking");
    let tts_label = RwSignal::new("Checking…".to_string());
    let ollama_health = RwSignal::new("checking");
    let ollama_label = RwSignal::new("Checking…".to_string());
    let probing_health = RwSignal::new(false);

    // Live job + SSE state
    let active_job_id = RwSignal::new(None::<String>);
    let phase = RwSignal::new("idle".to_string());
    let last_announced_phase = StoredValue::new_local("idle".to_string());
    let completed = RwSignal::new(0usize);
    let total = RwSignal::new(0usize);
    let elapsed_s = RwSignal::new(0.0f64);
    let eta_s = RwSignal::new(None::<f64>);
    let rate_cps = RwSignal::new(0.0f64);
    let chunks = RwSignal::new(Vec::<StudioChunkDto>::new());
    let sse_notice = RwSignal::new(None::<String>);
    let error_msg = RwSignal::new(None::<String>);
    let load_warning = RwSignal::new(None::<String>);

    // WASM-compiled `calibre_studio::StudioSession` for A/B takes & Undo/Redo!
    let session_ref: StoredValue<Rc<RefCell<StudioSession>>, LocalStorage> =
        StoredValue::new_local(Rc::new(RefCell::new(StudioSession::new(
            "Studio Session",
            Default::default(),
        ))));
    let undo_depth = RwSignal::new(0usize);
    let redo_depth = RwSignal::new(0usize);

    let sse_handle: StoredValue<Option<StudioEventStream>, LocalStorage> =
        StoredValue::new_local(None);
    let alive: StoredValue<Arc<AtomicBool>> = StoredValue::new(Arc::new(AtomicBool::new(true)));
    on_cleanup(move || {
        alive.get_value().store(false, Ordering::Release);
        sse_handle.update_value(|slot| {
            if let Some(es) = slot.take() {
                es.close();
            }
        });
    });

    // Cast & Pronunciation editors
    let cast = RwSignal::new(Vec::<CastMemberDto>::new());
    let new_speaker = RwSignal::new(String::new());
    let new_speaker_voice = RwSignal::new(DEFAULT_AHA_PROFILE_ID.to_string());
    let new_speaker_style = RwSignal::new(String::new());

    let pronunciations = RwSignal::new(Vec::<PronunciationEntryDto>::new());
    let new_term = RwSignal::new(String::new());
    let new_phonetic = RwSignal::new(String::new());

    // Non-blocking Revise / Reroll drawer
    let revising_chunk = RwSignal::new(None::<StudioChunkDto>);
    let rev_speaker = RwSignal::new(String::new());
    let rev_mood = RwSignal::new("neutral".to_string());
    let rev_intensity = RwSignal::new(0.5f32);
    let rev_pace = RwSignal::new(1.0f32);
    let rev_pause = RwSignal::new(0.25f32);
    let rev_text = RwSignal::new(String::new());
    let rev_reroll = RwSignal::new(true);

    // Voicebox Voices, AI Backend Config & Model Download Manager
    let ai_cfg = RwSignal::new(AiRuntimeConfig::default());
    let models = RwSignal::new(Vec::<ModelStatusDto>::new());
    let voices = RwSignal::new(vec![VoiceProfileDto::default_aha()]);
    let downloading_id = RwSignal::new(None::<String>);
    let selected_persona = RwSignal::new("composite".to_string());

    let sync_depths = move || {
        let s = session_ref.get_value();
        let guard = s.borrow();
        undo_depth.set(guard.undo_depth());
        redo_depth.set(guard.redo_depth());
    };

    let rebuild_session = move |job_id: &str, list: &[StudioChunkDto]| {
        let now_ms = js_sys::Date::now() as i64;
        let title = books
            .get_untracked()
            .into_iter()
            .find(|b| b.id == selected_book_id.get_untracked())
            .map(|b| b.title)
            .unwrap_or_else(|| format!("Book #{}", selected_book_id.get_untracked()));
        let built = build_studio_session_from_chunks(&title, job_id, list, now_ms);
        let s = session_ref.get_value();
        *s.borrow_mut() = built;
        sync_depths();
    };

    // Trap focus inside the Revise drawer and restore trigger focus on close/unmount
    use_focus_trap(
        Signal::derive(move || revising_chunk.get().is_some()),
        "studio-revise-drawer",
    );

    let set_error = move |msg: String| {
        announcer.announce_assertive(&msg);
        error_msg.set(Some(msg));
    };

    let refresh_studio_data = move |announce_result: bool| {
        let client = state.client();
        probing_health.set(true);
        load_warning.set(None);
        server_health.set("checking");
        server_label.set("Checking…".to_string());
        tts_health.set("checking");
        tts_label.set("Checking…".to_string());
        ollama_health.set("checking");
        ollama_label.set("Checking…".to_string());

        spawn_local(async move {
            let mut warnings = Vec::new();
            let mut srv_ok = false;

            match client.health().await {
                Ok(h) => {
                    srv_ok = true;
                    state.mark_online();
                    server_health.set("ok");
                    server_label.set(if h.status.is_empty() {
                        "Online".to_string()
                    } else {
                        format!("Online ({})", h.status)
                    });
                }
                Err(err) => {
                    server_health.set("err");
                    server_label.set("Offline".to_string());
                    if is_network_error(&err) {
                        state.mark_offline(err.clone());
                    }
                    warnings.push(friendly_studio_error(&err));
                }
            }

            match client.list_books(None).await {
                Ok(resp) => {
                    if !srv_ok {
                        srv_ok = true;
                        state.mark_online();
                        server_health.set("ok");
                        server_label.set("Online".to_string());
                    }
                    if !resp.books.is_empty()
                        && !resp.books.iter().any(|b| b.id == selected_book_id.get_untracked())
                    {
                        selected_book_id.set(resp.books[0].id);
                    }
                    books.set(resp.books);
                }
                Err(err) => {
                    if is_network_error(&err) {
                        state.mark_offline(err.clone());
                    }
                    warnings.push(format!("Could not load books: {}", friendly_studio_error(&err)));
                }
            }

            match client.get_ai_config().await {
                Ok(cfg) => ai_cfg.set(cfg),
                Err(err) => {
                    if !is_network_error(&err) {
                        warnings.push(format!("Could not load voice settings: {err}"));
                    }
                }
            }

            match client.list_ai_models().await {
                Ok(list) => {
                    let has_downloaded_tts = list.iter().any(|m| {
                        let id = m.spec.id.to_ascii_lowercase();
                        (id.contains("tts") || id.contains("omnivoice") || id.contains("qwen3"))
                            && matches!(m.state, ModelDownloadState::Downloaded { .. })
                    });
                    let has_ollama_downloaded = list.iter().any(|m| {
                        let id = m.spec.id.to_ascii_lowercase();
                        (id.contains("ollama") || id.contains("qwen4") || id.contains("qwen3.8"))
                            && matches!(m.state, ModelDownloadState::Downloaded { .. })
                    });
                    if has_ollama_downloaded {
                        ollama_health.set("ok");
                        ollama_label.set("Ready".to_string());
                    } else if srv_ok {
                        ollama_health.set("warn");
                        ollama_label.set("Not downloaded".to_string());
                    } else {
                        ollama_health.set("err");
                        ollama_label.set("Offline".to_string());
                    }
                    if has_downloaded_tts {
                        tts_health.set("ok");
                        tts_label.set("Ready".to_string());
                    }
                    models.set(list);
                }
                Err(err) => {
                    ollama_health.set("err");
                    ollama_label.set(if srv_ok { "Unavailable".to_string() } else { "Offline".to_string() });
                    if !is_network_error(&err) {
                        warnings.push(format!("Could not load model catalog: {err}"));
                    }
                }
            }

            match client.list_ai_voices().await {
                Ok(v) => {
                    let deduped = dedup_voice_profiles(v);
                    if !deduped.is_empty() {
                        let current_sel = new_speaker_voice.get_untracked();
                        if current_sel.trim().is_empty()
                            || !deduped.iter().any(|vp| vp.id == current_sel)
                        {
                            new_speaker_voice.set(deduped[0].id.clone());
                        }
                        voices.set(deduped);
                        if tts_health.get_untracked() != "ok" {
                            tts_health.set("ok");
                            tts_label.set("Voices ready".to_string());
                        }
                    } else if tts_health.get_untracked() == "checking" {
                        tts_health.set("warn");
                        tts_label.set("No voices".to_string());
                    }
                }
                Err(err) => {
                    if tts_health.get_untracked() == "checking" {
                        tts_health.set("err");
                        tts_label.set(if srv_ok { "Unavailable".to_string() } else { "Offline".to_string() });
                    }
                    if !is_network_error(&err) {
                        warnings.push(format!("Could not load voices: {err}"));
                    }
                }
            }

            warnings.dedup();
            if !warnings.is_empty() {
                let combined = warnings.join(" · ");
                load_warning.set(Some(combined.clone()));
                if announce_result {
                    announcer.announce_assertive(&combined);
                }
            } else if announce_result {
                announcer.announce_polite("Studio connection and models refreshed.");
            }
            probing_health.set(false);
        });
    };

    // Load books, AI config, models, and voices on mount
    Effect::new(move |_| {
        refresh_studio_data(false);
    });

    // Reload Cast & Pronunciations when selected book changes
    Effect::new(move |_| {
        let bid = selected_book_id.get();
        let client = state.client();
        spawn_local(async move {
            match client.get_cast(bid).await {
                Ok(c) => cast.set(c.cast),
                Err(err) => {
                    if !is_network_error(&err) {
                        let msg = format!("Could not load cast assignments: {err}");
                        announcer.announce_assertive(&msg);
                        load_warning.set(Some(msg));
                    }
                }
            }
            match client.get_pronunciations(bid).await {
                Ok(p) => pronunciations.set(p.pronunciations),
                Err(err) => {
                    if !is_network_error(&err) {
                        let msg = format!("Could not load pronunciation rules: {err}");
                        announcer.announce_assertive(&msg);
                        load_warning.set(Some(msg));
                    }
                }
            }
        });
    });

    // Keep route param synced when navigating to /studio/:id
    Effect::new(move |_| {
        if let Some(id) = params.read().get("id").and_then(|s| s.parse::<i64>().ok()) {
            selected_book_id.set(id);
        }
    });

    let apply_sse_event = move |ev: StudioEventDto| {
        let prev_phase = last_announced_phase.get_value();
        let next_phase = ev.phase.clone();
        phase.set(next_phase.clone());
        completed.set(ev.completed);
        total.set(ev.total);
        elapsed_s.set(ev.elapsed_s);
        eta_s.set(ev.eta_s);
        rate_cps.set(ev.rate_cps);
        sse_notice.set(None);

        if next_phase != prev_phase {
            last_announced_phase.set_value(next_phase.clone());
            announcer.announce_polite(&format!("Narration status: {next_phase}"));
        }

        if let Some(chunk) = ev.chunk {
            let chunk_id_ann = chunk.chunk_id.clone();
            let chunk_status = chunk.status.clone();
            let has_local_edits = undo_depth.get_untracked() > 0 || redo_depth.get_untracked() > 0;
            let mut newly_completed = false;
            chunks.update(|list| {
                if let Some(existing) = list.iter_mut().find(|c| c.chunk_id == chunk.chunk_id) {
                    if existing.status != "completed" && chunk_status == "completed" {
                        newly_completed = true;
                    }
                    let mut incoming = chunk.clone();
                    if has_local_edits && incoming.take_count <= existing.take_count {
                        incoming.active_take_index = existing.active_take_index;
                    }
                    *existing = incoming;
                } else {
                    if chunk_status == "completed" {
                        newly_completed = true;
                    }
                    list.push(chunk.clone());
                    list.sort_by_key(|c| c.index);
                }
            });
            if newly_completed {
                announcer.announce_polite(&format!(
                    "Chunk {chunk_id_ann} completed ({} of {})",
                    ev.completed, ev.total
                ));
            }
            if !has_local_edits {
                rebuild_session(&ev.job_id, &chunks.get_untracked());
            } else {
                // Keep existing undo/redo stacks and active take selections intact while
                // reflecting newly completed server takes.
                let s = session_ref.get_value();
                {
                    let mut guard = s.borrow_mut();
                    if let Some(node) = guard.cue_mut(&chunk.chunk_id) {
                        while node.takes.len() < chunk.take_count.max(1) {
                            let take_num = (node.takes.len() + 1) as u32;
                            node.takes.push(calibre_studio::dto::TakeVersion {
                                take_number: take_num,
                                created_at: chrono::DateTime::from_timestamp_millis(
                                    js_sys::Date::now() as i64,
                                )
                                .unwrap_or(chrono::DateTime::UNIX_EPOCH),
                                audio_ref: chunk.audio_url.clone(),
                                duration_ms: 0,
                                sample_rate: 24_000,
                                seed: None,
                                cue: node.cue.clone(),
                                spoken_text: chunk.text.clone(),
                                reason: "server_update".to_string(),
                                is_verified: chunk.status == "completed"
                                    || chunk.status == "verified",
                            });
                        }
                        if chunk.status == "completed" || chunk.status == "verified" {
                            node.status = calibre_studio::dto::ChunkStatus::Verified;
                        }
                    }
                }
                sync_depths();
            }
        }
    };

    let sync_chunks_from_server = move |client: crate::api::ApiClient, bid: i64, jid: String| {
        let alive_check = alive.get_value();
        spawn_local(async move {
            if !alive_check.load(Ordering::Acquire) {
                return;
            }
            if active_job_id.get_untracked().as_deref() != Some(jid.as_str()) {
                return;
            }
            if let Ok(snap) = client.get_studio_chunks(bid, &jid).await {
                if !alive_check.load(Ordering::Acquire)
                    || active_job_id.get_untracked().as_deref() != Some(jid.as_str())
                {
                    return;
                }
                let has_local_edits =
                    undo_depth.get_untracked() > 0 || redo_depth.get_untracked() > 0;
                let server_total = snap.chunks.len();
                let server_done = snap
                    .chunks
                    .iter()
                    .filter(|c| c.status == "completed" || c.status == "verified")
                    .count();
                if server_total > 0 {
                    chunks.update(|list| {
                        for incoming in snap.chunks.clone() {
                            if let Some(existing) =
                                list.iter_mut().find(|c| c.chunk_id == incoming.chunk_id)
                            {
                                let mut merged = incoming;
                                if has_local_edits && merged.take_count <= existing.take_count {
                                    merged.active_take_index = existing.active_take_index;
                                }
                                *existing = merged;
                            } else {
                                list.push(incoming);
                            }
                        }
                        list.sort_by_key(|c| c.index);
                    });
                    if !has_local_edits {
                        rebuild_session(&jid, &chunks.get_untracked());
                    }
                    total.set(server_total.max(total.get_untracked()));
                    completed.set(server_done.max(completed.get_untracked()));
                }
                if !snap.status.is_empty() {
                    let cur_phase = phase.get_untracked();
                    let status_done =
                        snap.status == "completed" || snap.status == "complete";
                    if status_done
                        || cur_phase == "starting"
                        || cur_phase == "idle"
                    {
                        phase.set(snap.status.clone());
                        last_announced_phase.set_value(snap.status.clone());
                        if status_done {
                            sse_notice.set(None);
                            eta_s.set(Some(0.0));
                        }
                    }
                }
            }
        });
    };

    let on_start_job = move |_| {
        let bid = selected_book_id.get_untracked();
        let client = state.client();
        let req = StartStudioJobRequest {
            max_chunks: Some(max_chunks.get_untracked()),
            step_delay_ms: Some(120),
        };
        error_msg.set(None);
        chunks.set(Vec::new());
        completed.set(0);
        total.set(0);
        phase.set("starting".to_string());
        last_announced_phase.set_value("starting".to_string());
        announcer.announce_polite("Starting narration job");
        let alive_task = alive.get_value();
        spawn_local(async move {
            match client.start_studio_job(bid, &req).await {
                Ok(resp) => {
                    let jid = resp.job_id.clone();
                    active_job_id.set(Some(jid.clone()));
                    let msg = format!("Studio job started ({jid})");
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    let err_client = client.clone();
                    let err_jid = jid.clone();
                    match StudioEventStream::open(
                        &client,
                        bid,
                        &jid,
                        apply_sse_event,
                        move |msg| {
                            announcer.announce_polite(&msg);
                            sse_notice.set(Some(msg));
                            sync_chunks_from_server(err_client.clone(), bid, err_jid.clone());
                        },
                    ) {
                        Ok(stream) => {
                            sse_handle.update_value(|slot| {
                                if let Some(prev) = slot.replace(stream) {
                                    prev.close();
                                }
                            });
                        }
                        Err(e) => {
                            set_error(e);
                            sync_chunks_from_server(client.clone(), bid, jid.clone());
                        }
                    }

                    // Fallback polls guard against fast jobs finishing before EventSource attaches.
                    let poll_client = client.clone();
                    let poll_jid = jid.clone();
                    let alive_poll = Arc::clone(&alive_task);
                    spawn_local(async move {
                        TimeoutFuture::new(350).await;
                        if !alive_poll.load(Ordering::Acquire)
                            || active_job_id.get_untracked().as_deref() != Some(poll_jid.as_str())
                        {
                            return;
                        }
                        sync_chunks_from_server(poll_client.clone(), bid, poll_jid.clone());
                        TimeoutFuture::new(900).await;
                        if !alive_poll.load(Ordering::Acquire)
                            || active_job_id.get_untracked().as_deref() != Some(poll_jid.as_str())
                        {
                            return;
                        }
                        let cur_phase = phase.get_untracked();
                        if chunks.get_untracked().is_empty()
                            || (cur_phase != "completed"
                                && cur_phase != "complete"
                                && cur_phase != "error"
                                && cur_phase != "failed")
                        {
                            sync_chunks_from_server(poll_client, bid, poll_jid);
                        }
                    });
                }
                Err(e) => {
                    phase.set("error".to_string());
                    last_announced_phase.set_value("error".to_string());
                    set_error(friendly_studio_error(&e));
                }
            }
        });
    };

    let on_select_take = move |chunk_id: String, take_idx: usize| {
        let s = session_ref.get_value();
        let ok = {
            let mut guard = s.borrow_mut();
            guard.select_take(&chunk_id, take_idx).is_ok()
        };
        if ok {
            chunks.update(|list| {
                if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                    c.active_take_index = take_idx;
                }
            });
            sync_depths();
            if let Some(jid) = active_job_id.get_untracked()
                && !jid.starts_with("musical-")
            {
                let bid = selected_book_id.get_untracked();
                let client = state.client();
                let cid = chunk_id.clone();
                spawn_local(async move {
                    if let Err(err) = client.select_take(bid, &jid, &cid, take_idx).await {
                        set_error(format!("Could not save take selection: {}", friendly_studio_error(&err)));
                    }
                });
            }
            let msg = format!("Switched {chunk_id} to Take #{}", take_idx + 1);
            state.push_toast(msg.clone(), ToastKind::Info);
            announcer.announce_polite(&msg);
        }
    };

    let do_undo = move || {
        let s = session_ref.get_value();
        let undone = s.borrow_mut().undo();
        if let Some(cmd) = undone {
            sync_depths();
            match cmd {
                calibre_studio::EditCommand::SelectTake { chunk_id, .. } => {
                    if let Some(node) = s.borrow().cue(&chunk_id) {
                        let active = node.active_take;
                        chunks.update(|list| {
                            if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                                c.active_take_index = active;
                            }
                        });
                    }
                }
                calibre_studio::EditCommand::UpdateCue { chunk_id, .. } => {
                    if let Some(node) = s.borrow().cue(&chunk_id) {
                        let cue = node.cue.clone();
                        let active = node.active_take;
                        chunks.update(|list| {
                            if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                                c.speaker = cue.speaker;
                                c.mood = cue.mood.as_str().to_string();
                                c.intensity = cue.intensity;
                                c.pace = cue.pace.as_str().to_string();
                                c.pause_ms = cue.pause_ms;
                                c.active_take_index = active;
                                if let Some(ref text_ov) = cue.text_override {
                                    c.text = text_ov.clone();
                                }
                            }
                        });
                    }
                }
                _ => {}
            }
            if let Some(jid) = active_job_id.get_untracked()
                && !jid.starts_with("musical-")
            {
                let bid = selected_book_id.get_untracked();
                let client = state.client();
                spawn_local(async move {
                    if let Err(err) = client.studio_undo(bid, &jid).await {
                        set_error(format!("Undo sync failed: {}", friendly_studio_error(&err)));
                    }
                });
            }
            state.push_toast("Undid studio edit", ToastKind::Info);
            announcer.announce_polite("Undid studio edit");
        }
    };

    let on_undo = move |_| do_undo();

    let do_redo = move || {
        let s = session_ref.get_value();
        let redone = s.borrow_mut().redo();
        if let Some(cmd) = redone {
            sync_depths();
            match cmd {
                calibre_studio::EditCommand::SelectTake { chunk_id, .. } => {
                    if let Some(node) = s.borrow().cue(&chunk_id) {
                        let active = node.active_take;
                        chunks.update(|list| {
                            if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                                c.active_take_index = active;
                            }
                        });
                    }
                }
                calibre_studio::EditCommand::UpdateCue { chunk_id, .. } => {
                    if let Some(node) = s.borrow().cue(&chunk_id) {
                        let cue = node.cue.clone();
                        let active = node.active_take;
                        chunks.update(|list| {
                            if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                                c.speaker = cue.speaker;
                                c.mood = cue.mood.as_str().to_string();
                                c.intensity = cue.intensity;
                                c.pace = cue.pace.as_str().to_string();
                                c.pause_ms = cue.pause_ms;
                                c.active_take_index = active;
                                if let Some(ref text_ov) = cue.text_override {
                                    c.text = text_ov.clone();
                                }
                            }
                        });
                    }
                }
                _ => {}
            }
            if let Some(jid) = active_job_id.get_untracked()
                && !jid.starts_with("musical-")
            {
                let bid = selected_book_id.get_untracked();
                let client = state.client();
                spawn_local(async move {
                    if let Err(err) = client.studio_redo(bid, &jid).await {
                        set_error(format!("Redo sync failed: {}", friendly_studio_error(&err)));
                    }
                });
            }
            state.push_toast("Redid studio edit", ToastKind::Info);
            announcer.announce_polite("Redid studio edit");
        }
    };

    let on_redo = move |_| do_redo();

    // Keyboard shortcuts: `Escape` closes revise drawer, `u` undo, `r` redo, `p` audition first chunk.
    let studio_keys = window_event_listener(leptos::ev::keydown, move |ev: KeyboardEvent| {
        if ev.key() == "Escape" && revising_chunk.get_untracked().is_some() {
            ev.prevent_default();
            revising_chunk.set(None);
            announcer.announce_polite("Revise drawer closed");
            return;
        }
        if ev.ctrl_key() || ev.meta_key() || ev.alt_key() || ev.shift_key() || ev.repeat() || ev.is_composing() {
            return;
        }
        if state.shortcuts_open.get_untracked() || revising_chunk.get_untracked().is_some() {
            return;
        }
        if let Some(doc) = web_sys::window().and_then(|w| w.document())
            && doc.get_element_by_id("a11y-drawer-panel").is_some()
        {
            return;
        }
        if let Some(target) = ev.target()
            && let Some(el) = target.dyn_ref::<web_sys::HtmlElement>()
        {
            let tag = el.tag_name().to_ascii_lowercase();
            let role = el.get_attribute("role").unwrap_or_default().to_ascii_lowercase();
            let editable = el
                .get_attribute("contenteditable")
                .is_some_and(|v| v.is_empty() || v.eq_ignore_ascii_case("true"));
            if matches!(tag.as_str(), "input" | "textarea" | "select" | "audio" | "button" | "a" | "summary")
                || matches!(role.as_str(), "textbox" | "slider" | "combobox" | "listbox")
                || editable
            {
                return;
            }
        }
        match ev.key().as_str() {
            "u" => {
                if undo_depth.get_untracked() > 0 {
                    ev.prevent_default();
                    do_undo();
                }
            }
            "r" => {
                if redo_depth.get_untracked() > 0 {
                    ev.prevent_default();
                    do_redo();
                }
            }
            "p" => {
                if let Some(doc) = web_sys::window().and_then(|w| w.document())
                    && let Ok(Some(node)) = doc.query_selector("audio.chunk-audio")
                    && let Ok(audio) = node.dyn_into::<web_sys::HtmlAudioElement>()
                {
                    ev.prevent_default();
                    if audio.paused() {
                        if let Ok(promise) = audio.play() {
                            let noop = wasm_bindgen::closure::Closure::once_into_js(|_err: wasm_bindgen::JsValue| {});
                            let _ = js_sys::Reflect::get(&promise, &wasm_bindgen::JsValue::from_str("catch"))
                                .and_then(|f| f.dyn_into::<js_sys::Function>())
                                .and_then(|f| f.call1(&promise, &noop));
                        }
                        announcer.announce_polite("Playing first chunk preview");
                    } else {
                        let _ = audio.pause();
                        announcer.announce_polite("Paused chunk preview");
                    }
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || studio_keys.remove());

    let on_load_pirates = move |_| {
        libretto_title.set(PIRATES_SAMPLE_TITLE.to_string());
        libretto_text.set(PIRATES_SAMPLE_LIBRETTO.to_string());
        let score = parse_libretto(PIRATES_SAMPLE_TITLE, PIRATES_SAMPLE_LIBRETTO);
        let summary = summarize_musical_score(&score);
        parsed_score.set(Some(score));
        error_msg.set(None);
        let msg = format!(
            "Parsed Pirates of Penzance: {} acts, {} numbers, {} cues",
            summary.acts, summary.numbers, summary.cues
        );
        state.push_toast(msg.clone(), ToastKind::Ok);
        announcer.announce_polite(&msg);
    };

    let on_parse_libretto = move |_| {
        let raw = libretto_text.get_untracked();
        if raw.trim().is_empty() {
            set_error(
                "Paste a public-domain libretto or load the Pirates of Penzance sample first."
                    .to_string(),
            );
            return;
        }
        let title = {
            let t = libretto_title.get_untracked();
            if t.trim().is_empty() {
                "Untitled Score".to_string()
            } else {
                t
            }
        };
        let score = parse_libretto(&title, &raw);
        let summary = summarize_musical_score(&score);
        parsed_score.set(Some(score));
        error_msg.set(None);
        let msg = format!(
            "Parsed '{title}': {} acts, {} cues, {} non-verbal tags",
            summary.acts, summary.cues, summary.non_verbal_tags
        );
        state.push_toast(msg.clone(), ToastKind::Ok);
        announcer.announce_polite(&msg);
    };

    let on_import_score = move |_| {
        let Some(score) = parsed_score.get_untracked() else {
            return;
        };
        let now_ms = js_sys::Date::now() as i64;
        match import_musical_score_to_session(&score, now_ms) {
            Ok((session, imported_chunks)) => {
                let jid = session.job_id.clone();
                let count = imported_chunks.len();
                let default_cast_voice = voices
                    .get_untracked()
                    .into_iter()
                    .find(|v| v.id == DEFAULT_AHA_PROFILE_ID || v.is_default_aha)
                    .or_else(|| voices.get_untracked().into_iter().next())
                    .map(|v| v.id)
                    .unwrap_or_else(|| DEFAULT_AHA_PROFILE_ID.to_string());
                let cast_entries: Vec<CastMemberDto> = session
                    .cast
                    .values()
                    .map(|m| CastMemberDto {
                        speaker: m.id.clone(),
                        voice_id: Some(default_cast_voice.clone()),
                        style: m.style.clone(),
                    })
                    .collect();
                *session_ref.get_value().borrow_mut() = session;
                active_job_id.set(Some(jid));
                phase.set("completed".to_string());
                last_announced_phase.set_value("completed".to_string());
                completed.set(count);
                total.set(count);
                elapsed_s.set(0.0);
                eta_s.set(Some(0.0));
                chunks.set(imported_chunks);
                cast.set(cast_entries);
                sync_depths();
                error_msg.set(None);
                active_tab.set("narration".to_string());
                narration_mode.set("pipeline".to_string());
                let msg = format!("Imported {count} cues into narration session");
                state.push_toast(msg.clone(), ToastKind::Ok);
                announcer.announce_polite(&msg);
            }
            Err(e) => set_error(format!("Failed importing musical score: {e}")),
        }
    };

    let open_revise_drawer = move |ch: StudioChunkDto| {
        let cid = ch.chunk_id.clone();
        rev_speaker.set(ch.speaker.clone());
        rev_mood.set(ch.mood.clone());
        rev_intensity.set(ch.intensity as f32);
        rev_pace.set(ch.pace_multiplier());
        rev_pause.set(ch.pause_ms as f32 / 1000.0);
        rev_text.set(ch.text.clone());
        rev_reroll.set(true);
        revising_chunk.set(Some(ch));
        announcer.announce_polite(&format!("Opened revise drawer for {cid}"));
    };

    let on_submit_revision = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(target) = revising_chunk.get_untracked() else {
            return;
        };
        let Some(jid) = active_job_id.get_untracked() else {
            return;
        };
        let speaker_val = rev_speaker.get_untracked().trim().to_string();
        let mood_val = rev_mood.get_untracked();
        let pace_enum = crate::format::pace_from_float(rev_pace.get_untracked());
        let pace_str = pace_enum.as_str().to_string();
        let intensity_u8 = crate::format::discrete_intensity(rev_intensity.get_untracked());
        let pause_ms_u32 = crate::format::nearest_pause_ms(rev_pause.get_untracked());
        let text_val = rev_text.get_untracked();
        let reroll = rev_reroll.get_untracked();

        // Musical libretto sessions are purely local in WASM — apply revision directly to
        // `chunks` and `StudioSession` (pushing onto undo stack) instead of POSTing to server.
        if jid.starts_with("musical-") {
            let chunk_id = target.chunk_id.clone();
            let resolved_speaker = if speaker_val.is_empty() {
                "narrator".to_string()
            } else {
                speaker_val
            };
            let s = session_ref.get_value();
            let local_res = (|| -> Result<(usize, usize), calibre_studio::StudioError> {
                let mut guard = s.borrow_mut();
                if resolved_speaker != "narrator" && !guard.cast.contains_key(&resolved_speaker) {
                    guard.cast.insert(
                        resolved_speaker.clone(),
                        calibre_studio::CastMember::new(
                            resolved_speaker.clone(),
                            calibre_studio::Baseline::Neutral,
                        ),
                    );
                }
                let mut rev_req = calibre_studio::RevisionRequest::new(&chunk_id);
                rev_req.speaker = Some(resolved_speaker.clone());
                rev_req.mood = Some(crate::format::parse_mood_or_neutral(&mood_val));
                rev_req.intensity = Some(intensity_u8);
                rev_req.pace = Some(pace_enum);
                rev_req.pause_ms = Some(pause_ms_u32);
                rev_req.text_override = Some(text_val.clone());
                rev_req.reroll = reroll;
                let updated_cue = guard.apply_revision_cue(&rev_req)?;
                let mut take_count = guard
                    .cue(&chunk_id)
                    .map(|n| n.takes.len())
                    .unwrap_or(target.take_count.max(1));
                let mut active_idx = guard
                    .cue(&chunk_id)
                    .map(|n| n.active_take)
                    .unwrap_or(target.active_take_index);
                if reroll {
                    let take = calibre_studio::dto::TakeVersion {
                        take_number: (take_count + 1) as u32,
                        created_at: chrono::DateTime::from_timestamp_millis(
                            js_sys::Date::now() as i64,
                        )
                        .unwrap_or(chrono::DateTime::UNIX_EPOCH),
                        audio_ref: target.audio_url.clone(),
                        duration_ms: 0,
                        sample_rate: 24_000,
                        seed: None,
                        cue: updated_cue,
                        spoken_text: text_val.clone(),
                        reason: "local_revision".to_string(),
                        is_verified: false,
                    };
                    if let Ok(new_idx) = guard.record_take(&chunk_id, take) {
                        active_idx = new_idx;
                        take_count = new_idx + 1;
                    }
                }
                Ok((take_count, active_idx))
            })();
            match local_res {
                Ok((take_count, active_idx)) => {
                    chunks.update(|list| {
                        if let Some(c) = list.iter_mut().find(|c| c.chunk_id == chunk_id) {
                            c.speaker = resolved_speaker;
                            c.mood = mood_val;
                            c.intensity = intensity_u8;
                            c.pace = pace_str;
                            c.pause_ms = pause_ms_u32;
                            c.text = text_val;
                            c.take_count = take_count;
                            c.active_take_index = active_idx;
                            c.status = "revised".to_string();
                        }
                    });
                    sync_depths();
                    revising_chunk.set(None);
                    let msg = format!(
                        "Applied local revision for {chunk_id} (Take #{})",
                        active_idx + 1
                    );
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => set_error(format!("Could not revise cue locally: {e}")),
            }
            return;
        }

        let bid = selected_book_id.get_untracked();
        let client = state.client();
        let payload = SubmitRevisionPayload {
            chunk_id: target.chunk_id.clone(),
            speaker: Some(speaker_val),
            mood: Some(mood_val),
            intensity: Some(intensity_u8),
            pace: Some(pace_str),
            pause_ms: Some(pause_ms_u32),
            text_override: Some(text_val),
            reroll,
        };
        spawn_local(async move {
            match client.submit_revision(bid, &jid, &payload).await {
                Ok(resp) => {
                    chunks.update(|list| {
                        if let Some(c) = list.iter_mut().find(|c| c.chunk_id == resp.chunk.chunk_id) {
                            *c = resp.chunk.clone();
                        }
                    });
                    rebuild_session(&jid, &chunks.get_untracked());
                    revising_chunk.set(None);
                    let msg = format!("Queued live revision for {}", resp.chunk.chunk_id);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => set_error(friendly_studio_error(&e)),
            }
        });
    };

    let on_save_cast = move || {
        let bid = selected_book_id.get_untracked();
        let client = state.client();
        let cfg = CastConfigDto {
            cast: cast.get_untracked(),
        };
        spawn_local(async move {
            match client.put_cast(bid, &cfg).await {
                Ok(_) => {
                    state.push_toast("Cast saved", ToastKind::Ok);
                    announcer.announce_polite("Cast assignments saved");
                }
                Err(e) => set_error(format!("Could not save cast: {}", friendly_studio_error(&e))),
            }
        });
    };

    let on_add_cast = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let speaker = new_speaker.get_untracked().trim().to_string();
        if speaker.is_empty() {
            set_error("Enter a character name before adding a cast assignment.".to_string());
            return;
        }
        let voice_id = new_speaker_voice.get_untracked();
        let style = {
            let s = new_speaker_style.get_untracked().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        cast.update(|list| {
            list.retain(|m| !m.speaker.eq_ignore_ascii_case(&speaker));
            list.push(CastMemberDto {
                speaker,
                voice_id: Some(voice_id),
                style,
            });
        });
        new_speaker.set(String::new());
        new_speaker_style.set(String::new());
        on_save_cast();
    };

    let on_save_pronunciations = move || {
        let bid = selected_book_id.get_untracked();
        let client = state.client();
        let cfg = PronunciationsConfigDto {
            pronunciations: pronunciations.get_untracked(),
        };
        spawn_local(async move {
            match client.put_pronunciations(bid, &cfg).await {
                Ok(_) => {
                    state.push_toast("Pronunciation lexicon saved", ToastKind::Ok);
                    announcer.announce_polite("Pronunciation rules saved");
                }
                Err(e) => set_error(format!("Could not save pronunciation rules: {}", friendly_studio_error(&e))),
            }
        });
    };

    let on_add_pronunciation = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let term = new_term.get_untracked().trim().to_string();
        let phonetic = new_phonetic.get_untracked().trim().to_string();
        if !validate_pronunciation_token(&term) || !validate_pronunciation_token(&phonetic) {
            set_error(
                "Pronunciation entries must be 1–64 letters (spaces, apostrophes, or hyphens allowed)."
                    .to_string(),
            );
            return;
        }
        error_msg.set(None);
        pronunciations.update(|list| {
            list.retain(|p| p.term != term);
            list.push(PronunciationEntryDto { term, phonetic });
        });
        new_term.set(String::new());
        new_phonetic.set(String::new());
        on_save_pronunciations();
    };

    let on_save_ai_cfg = move |_| {
        let cfg = ai_cfg.get_untracked();
        if let Err(msg) = cfg.validate() {
            set_error(msg);
            return;
        }
        let client = state.client();
        error_msg.set(None);
        spawn_local(async move {
            match client.put_ai_config(&cfg).await {
                Ok(saved) => {
                    ai_cfg.set(saved);
                    state.push_toast("AI runtime configuration saved", ToastKind::Ok);
                    announcer.announce_polite("Voice engine settings saved");
                    match client.list_ai_models().await {
                        Ok(list) => models.set(list),
                        Err(e) => set_error(format!("Settings saved, but could not refresh models: {}", friendly_studio_error(&e))),
                    }
                }
                Err(e) => set_error(format!("Could not save settings: {}", friendly_studio_error(&e))),
            }
        });
    };

    let on_download_model = move |model_id: String| {
        let client = state.client();
        downloading_id.set(Some(model_id.clone()));
        error_msg.set(None);
        spawn_local(async move {
            match client.download_ai_model(&model_id).await {
                Ok(_) => {
                    let msg = format!("Triggered download: {model_id}");
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                    match client.list_ai_models().await {
                        Ok(list) => models.set(list),
                        Err(e) => set_error(format!("Download started, but could not refresh catalog: {}", friendly_studio_error(&e))),
                    }
                }
                Err(e) => set_error(format!("Download blocked/failed: {}", friendly_studio_error(&e))),
            }
            downloading_id.set(None);
        });
    };

    let pct = Signal::derive(move || progress_percent(completed.get(), total.get()));
    let is_done = Signal::derive(move || {
        let p = phase.get();
        p == "completed" || p == "complete"
    });
    let wall_clock_eta = move || match eta_s.get() {
        Some(eta) if eta > 0.0 => format_finish_clock(js_sys::Date::now() / 1000.0, eta),
        Some(_) => "Complete".to_string(),
        None => "—".to_string(),
    };

    view! {
        <div>
            <div class="row-between mb-1">
                <div>
                    <h1 style="margin:0;font-family:var(--font-serif);font-size:1.45rem;">
                        "Audiobook & Voicebox Studio"
                    </h1>
                    <p class="subtle" style="margin:2px 0 0;">
                        "Turn books into narrated audiobooks, compare takes, and manage local voice models."
                    </p>
                </div>
                <span class="subtle">"Keys: u undo · r redo · p audition · ? shortcuts"</span>
            </div>
            <p class="simple-hint">
                "Pick a book below and press Start to create spoken audio. Press any ? button for a plain-English explanation."
            </p>

            // Service Health Status Pills + Retry
            <div class="health-pills-row" role="status" aria-live="polite" aria-label="Studio service health">
                <span class=move || health_pill_class(server_health.get())>
                    <span class="health-pill-dot" aria-hidden="true"></span>
                    <span>{move || format!("Server: {}", server_label.get())}</span>
                </span>
                <span class=move || health_pill_class(tts_health.get())>
                    <span class="health-pill-dot" aria-hidden="true"></span>
                    <span>{move || format!("TTS: {}", tts_label.get())}</span>
                </span>
                <span class=move || health_pill_class(ollama_health.get())>
                    <span class="health-pill-dot" aria-hidden="true"></span>
                    <span>{move || format!("Ollama: {}", ollama_label.get())}</span>
                </span>
                <button
                    type="button"
                    class="btn btn-sm"
                    disabled=probing_health
                    on:click=move |_| refresh_studio_data(true)
                >
                    {move || if probing_health.get() { "Checking…" } else { "↻ Retry" }}
                </button>
            </div>

            // 4 Scannable Top-Level Studio Tabs with ArrowLeft/ArrowRight roving focus
            <div class="row-between mb-1" style="flex-wrap:wrap;gap:8px;">
                <div
                    class="studio-tabs"
                    role="tablist"
                    aria-label="Studio sections"
                    on:keydown=move |ev: KeyboardEvent| {
                        let key = ev.key();
                        if matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
                            ev.prevent_default();
                            let curr = active_tab.get_untracked();
                            let idx = STUDIO_TABS
                                .iter()
                                .position(|(k, _)| *k == curr)
                                .unwrap_or(0);
                            let next_idx = match key.as_str() {
                                "ArrowLeft" => if idx == 0 { STUDIO_TABS.len() - 1 } else { idx - 1 },
                                "ArrowRight" => (idx + 1) % STUDIO_TABS.len(),
                                "Home" => 0,
                                _ => STUDIO_TABS.len() - 1,
                            };
                            let (next_key, next_label) = STUDIO_TABS[next_idx];
                            active_tab.set(next_key.to_string());
                            announcer.announce_polite(&format!("Opened {next_label} tab"));
                            focus_studio_tab(next_key);
                        }
                    }
                >
                    {STUDIO_TABS.iter().map(|(key, label)| {
                        let tab_key = (*key).to_string();
                        let tab_key_sel = (*key).to_string();
                        let tab_key_aria = (*key).to_string();
                        let tab_key_idx = (*key).to_string();
                        let tab_id = format!("studio-tab-{key}");
                        let panel_id = format!("studio-panel-{key}");
                        let lbl = *label;
                        view! {
                            <button
                                id=tab_id
                                type="button"
                                role="tab"
                                aria-controls=panel_id
                                aria-selected=move || (active_tab.get() == tab_key_aria).to_string()
                                tabindex=move || if active_tab.get() == tab_key_idx { "0" } else { "-1" }
                                class=move || if active_tab.get() == tab_key { "studio-tab active" } else { "studio-tab" }
                                on:click=move |_| {
                                    active_tab.set(tab_key_sel.clone());
                                    announcer.announce_polite(&format!("Opened {lbl} tab"));
                                }
                            >
                                {lbl}
                            </button>
                        }
                    }).collect_view()}
                </div>
                <Show when=move || state.is_ultrawide()>
                    <button
                        type="button"
                        class=move || {
                            if ultrawide_all_in_one.get() {
                                "chip active studio-ultrawide-toggle"
                            } else {
                                "chip studio-ultrawide-toggle"
                            }
                        }
                        aria-pressed=move || ultrawide_all_in_one.get().to_string()
                        title="Toggle 3-column ultrawide Studio view"
                        on:click=move |_| {
                            let next = !ultrawide_all_in_one.get_untracked();
                            ultrawide_all_in_one.set(next);
                            crate::state::save_storage(
                                KEY_STUDIO_ULTRAWIDE_ALL,
                                if next { "true" } else { "false" },
                            );
                            announcer.announce_polite(if next {
                                "Switched to 3-Column Studio layout"
                            } else {
                                "Switched to tabbed Studio layout"
                            });
                        }
                    >
                        {move || {
                            if ultrawide_all_in_one.get() {
                                "⊞ 3-Column Studio"
                            } else {
                                "Tabs"
                            }
                        }}
                    </button>
                </Show>
            </div>

            <ErrorBanner message=error_msg.into() />
            <Show when=move || load_warning.get().is_some()>
                <div class="banner banner-warn row-between mb-1" role="status" style="gap:8px;flex-wrap:wrap;">
                    <span>{move || load_warning.get().unwrap_or_default()}</span>
                    <button type="button" class="btn btn-sm" on:click=move |_| refresh_studio_data(true)>"Retry"</button>
                </div>
            </Show>
            <Show when=move || sse_notice.get().is_some()>
                <div class="banner banner-warn mb-1" role="status">{move || sse_notice.get().unwrap_or_default()}</div>
            </Show>

            <div class=move || {
                if show_all_ultrawide.get() {
                    "studio-ultrawide-grid"
                } else {
                    "studio-tabs-panels"
                }
            }>
            // ===== TAB 1: NARRATION =====
            <div
                id="studio-panel-narration"
                class="studio-uw-col studio-uw-col-narration"
                role="tabpanel"
                aria-labelledby="studio-tab-narration"
                hidden=move || !show_all_ultrawide.get() && active_tab.get() != "narration"
            >
            <div class="row mb-1" style="gap:8px;flex-wrap:wrap;">
                <button
                    type="button"
                    class=move || if narration_mode.get() == "pipeline" { "chip active" } else { "chip" }
                    aria-pressed=move || (narration_mode.get() == "pipeline").to_string()
                    on:click=move |_| narration_mode.set("pipeline".to_string())
                >
                    "◉ Live Narration"
                </button>
                <button
                    type="button"
                    class=move || if narration_mode.get() == "libretto" { "chip active" } else { "chip" }
                    aria-pressed=move || (narration_mode.get() == "libretto").to_string()
                    on:click=move |_| narration_mode.set("libretto".to_string())
                >
                    "♫ Musical Score / Libretto"
                </button>
            </div>

            <Show when=move || narration_mode.get() == "libretto">
                <div class="studio-grid">
                    <section class="card col-12 stack">
                        <div class="panel-header" style="margin-bottom:0;">
                            <div>
                                <h2 class="panel-title heading-with-tip">
                                    <span>"Musical Score & Libretto Parser (WASM)"</span>
                                    <HelpTip term="WASM" />
                                </h2>
                                <span class="subtle">
                                    "Powered locally by calibre_studio::parse_libretto — detects Acts, Solos, Duets, Chorus, Stage Directions & OmniVoice non-verbal tags with zero server round-trip."
                                </span>
                            </div>
                            <div class="row">
                                <button
                                    type="button"
                                    class="btn btn-sm"
                                    on:click=on_load_pirates
                                >
                                    "♪ Load Pirates of Penzance sample"
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-sm btn-primary"
                                    on:click=on_parse_libretto
                                >
                                    "Parse Libretto"
                                </button>
                                <button
                                    type="button"
                                    class="btn btn-sm btn-primary"
                                    disabled=move || parsed_score.get().is_none()
                                    on:click=on_import_score
                                >
                                    "→ Import into StudioSession"
                                </button>
                            </div>
                        </div>

                        <div class="field">
                            <label for="libretto-title">"Work Title"</label>
                            <input
                                id="libretto-title"
                                class="input"
                                type="text"
                                placeholder="e.g. The Pirates of Penzance"
                                prop:value=libretto_title
                                on:input=move |ev| libretto_title.set(event_target_value(&ev))
                            />
                        </div>

                        <div class="field">
                            <label for="libretto-source">"Public-Domain Libretto Text"</label>
                            <textarea
                                id="libretto-source"
                                class="textarea libretto-textarea"
                                placeholder="Paste a libretto with ACT I, SCENE, SONG — ..., DUET — ..., CHORUS, [stage directions], and OmniVoice tags like [laughter], [sigh], [surprise-oh]..."
                                prop:value=libretto_text
                                on:input=move |ev| libretto_text.set(event_target_value(&ev))
                            />
                        </div>
                    </section>

                    <Show when=move || parsed_score.get().is_some()>
                        {move || {
                            let Some(score) = parsed_score.get() else {
                                return view! { <div /> }.into_any();
                            };
                            let stats = summarize_musical_score(&score);
                            let cast_items: Vec<_> = score.cast.values().cloned().collect();
                            let acts = score.acts.clone();
                            view! {
                                <section class="card col-12 stack">
                                    <div class="panel-header" style="margin-bottom:0;">
                                        <h2 class="panel-title">{format!("Parsed Score: {}", score.title)}</h2>
                                        <span class="badge badge-ok">"WASM Ready"</span>
                                    </div>

                                    <div class="stat-row" style="margin-top:0;">
                                        <div class="stat-box">
                                            <div class="stat-label">"Acts"</div>
                                            <div class="stat-value">{stats.acts}</div>
                                        </div>
                                        <div class="stat-box">
                                            <div class="stat-label">"Numbers"</div>
                                            <div class="stat-value">{stats.numbers}</div>
                                        </div>
                                        <div class="stat-box">
                                            <div class="stat-label">"Solos / Duets / Chorus"</div>
                                            <div class="stat-value" style="font-size:1rem;">
                                                {format!("{} / {} / {}", stats.solos, stats.duets, stats.choruses)}
                                            </div>
                                        </div>
                                        <div class="stat-box">
                                            <div class="stat-label">"Total Cues"</div>
                                            <div class="stat-value">{stats.cues}</div>
                                        </div>
                                        <div class="stat-box">
                                            <div class="stat-label">"Stage Dir."</div>
                                            <div class="stat-value">{stats.stage_directions}</div>
                                        </div>
                                        <div class="stat-box">
                                            <div class="stat-label">"OmniVoice Tags"</div>
                                            <div class="stat-value">{stats.non_verbal_tags}</div>
                                        </div>
                                    </div>

                                    <div>
                                        <h3 class="panel-title mb-1" style="font-size:0.9rem;">
                                            {format!("Detected Cast ({})", cast_items.len())}
                                        </h3>
                                        <div class="chip-row">
                                            {cast_items.into_iter().map(|m| {
                                                let style_note = m.style.unwrap_or_default();
                                                let label = if style_note.is_empty() {
                                                    m.id
                                                } else {
                                                    format!("{} · {}", m.id, style_note)
                                                };
                                                view! { <span class="badge badge-neutral">{label}</span> }
                                            }).collect_view()}
                                        </div>
                                    </div>

                                    <div class="stack">
                                        {acts.into_iter().map(|act| view! {
                                            <div class="libretto-act">
                                                <div class="row-between">
                                                    <strong>{act.title}</strong>
                                                    <span class="subtle">{format!("{} number(s)", act.numbers.len())}</span>
                                                </div>
                                                {act.numbers.into_iter().map(|num| {
                                                    let kind_cls = format!("badge badge-{}", cue_kind_badge_variant(num.kind));
                                                    let kind_txt = cue_kind_label(num.kind);
                                                    let meta_bits = [
                                                        num.tempo_bpm.map(|b| format!("{b} BPM")),
                                                        num.key_signature.clone(),
                                                    ]
                                                    .into_iter()
                                                    .flatten()
                                                    .collect::<Vec<_>>()
                                                    .join(" · ");
                                                    view! {
                                                        <div class="libretto-number">
                                                            <div class="row-between">
                                                                <div class="row">
                                                                    <span class=kind_cls>{kind_txt}</span>
                                                                    <strong>{num.title}</strong>
                                                                </div>
                                                                <span class="mono subtle">{meta_bits}</span>
                                                            </div>
                                                            <div class="book-table-wrap">
                                                                <table class="table">
                                                                    <thead>
                                                                        <tr>
                                                                            <th>"Cue"</th>
                                                                            <th>"Kind"</th>
                                                                            <th>"Speaker"</th>
                                                                            <th>"Text & Non-Verbal Tags"</th>
                                                                        </tr>
                                                                    </thead>
                                                                    <tbody>
                                                                        {num.cues.into_iter().map(|cue| {
                                                                            let c_cls = format!("badge badge-{}", cue_kind_badge_variant(cue.meta.kind));
                                                                            let c_lbl = cue_kind_label(cue.meta.kind);
                                                                            let tags = cue.meta.non_verbal_tags;
                                                                            view! {
                                                                                <tr>
                                                                                    <td class="mono subtle">{cue.id}</td>
                                                                                    <td><span class=c_cls>{c_lbl}</span></td>
                                                                                    <td style="font-weight:600;white-space:nowrap;">{cue.speaker}</td>
                                                                                    <td>
                                                                                        <div>{cue.text}</div>
                                                                                        {(!tags.is_empty()).then(|| view! {
                                                                                            <div class="chip-row" style="margin-top:4px;">
                                                                                                {tags.into_iter().map(|t| view! {
                                                                                                    <span class="tag-chip">{t.as_tag()}</span>
                                                                                                }).collect_view()}
                                                                                            </div>
                                                                                        })}
                                                                                    </td>
                                                                                </tr>
                                                                            }
                                                                        }).collect_view()}
                                                                    </tbody>
                                                                </table>
                                                            </div>
                                                        </div>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        }).collect_view()}
                                    </div>
                                </section>
                            }.into_any()
                        }}
                    </Show>
                </div>
            </Show>

            <Show when=move || narration_mode.get() == "pipeline">
            <div class="studio-grid">

            // Top Live Job Control & SSE Progress Telemetry
            <section class="card col-12">
                <div class="panel-header">
                    <div class="row">
                        <h2 class="panel-title heading-with-tip">
                            <span>"Live Narration Pipeline"</span>
                            <HelpTip term="SSE" />
                        </h2>
                        <StatusBadge label=Signal::derive(move || phase.get()) />
                        <Show when=move || active_job_id.get().is_some()>
                            <span class="mono subtle">
                                {move || format!("Job {}", active_job_id.get().unwrap_or_default())}
                            </span>
                        </Show>
                    </div>
                    <div class="row" style="flex-wrap:wrap;gap:8px;align-items:center;">
                        <label for="studio-book-select" class="sr-only">"Select book for narration"</label>
                        <select
                            id="studio-book-select"
                            class="select"
                            style="width:auto;min-width:210px;"
                            aria-label="Select book for narration"
                            prop:value=move || selected_book_id.get().to_string()
                            on:change=move |ev| {
                                if let Ok(id) = event_target_value(&ev).parse::<i64>() {
                                    selected_book_id.set(id);
                                }
                            }
                        >
                            <Show
                                when=move || !books.get().is_empty()
                                fallback=move || view! { <option value="1">"Book #1"</option> }
                            >
                                <For
                                    each=move || books.get()
                                    key=|b| b.id
                                    children=move |b| view! {
                                        <option value=b.id.to_string()>{format!("#{} · {}", b.id, b.title)}</option>
                                    }
                                />
                            </Show>
                        </select>
                        <div class="input-with-unit">
                            <label for="studio-max-chunks" class="subtle" style="font-size:0.84rem;white-space:nowrap;">"Max"</label>
                            <input
                                id="studio-max-chunks"
                                class="input mono"
                                type="number"
                                min="1"
                                max="64"
                                style="width:74px;"
                                title="Maximum chunks to generate"
                                aria-describedby="studio-max-chunks-unit"
                                prop:value=move || max_chunks.get().to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<usize>() {
                                        max_chunks.set(v.clamp(1, 64));
                                    }
                                }
                            />
                            <span id="studio-max-chunks-unit" class="subtle" style="font-size:0.84rem;white-space:nowrap;">"chunks"</span>
                        </div>
                        <button type="button" class="btn btn-primary" on:click=on_start_job>
                            "▶ Start / Resume Job"
                        </button>
                    </div>
                </div>
                <p class="simple-hint">
                    "Progress updates appear live as each passage finishes reading. Lower creation time means faster audio, and fewer word mistakes means clearer speech."
                </p>

                <ProgressBar percent=pct ok=is_done />

                <div class="stat-row">
                    <div class="stat-box">
                        <div class="stat-label">"Chunks"</div>
                        <div class="stat-value">{move || format!("{} / {}", completed.get(), total.get())}</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-label">"Elapsed"</div>
                        <div class="stat-value">{move || format_duration_secs(elapsed_s.get())}</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-label">"Rolling ETA"</div>
                        <div class="stat-value">{move || eta_s.get().map(format_duration_secs).unwrap_or_else(|| "—".to_string())}</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-label">"Est. Finish"</div>
                        <div class="stat-value" style="font-size:0.96rem;">{wall_clock_eta}</div>
                    </div>
                    <div class="stat-box">
                        <div class="stat-label heading-with-tip">
                            <span>"Throughput"</span>
                            <HelpTip
                                term="RTF"
                                detail="Measures how fast audio is created compared to listening time. Lower is faster."
                            />
                        </div>
                        <div class="stat-value">{move || format!("{:.0} c/s", rate_cps.get())}</div>
                    </div>
                </div>
            </section>

            // Live Completed Chunks + A/B Take Switcher + WASM Undo/Redo
            <section class="card col-8">
                <div class="panel-header">
                    <div class="row">
                        <h2 class="panel-title heading-with-tip">
                            <span>"Completed Chunks & A/B Takes"</span>
                            <HelpTip term="A/B Take" />
                        </h2>
                        <span class="subtle heading-with-tip advanced-only-inline">
                            <span>"WASM StudioSession"</span>
                            <HelpTip term="WASM" />
                        </span>
                    </div>
                    <div class="row">
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=move || undo_depth.get() == 0
                            on:click=on_undo
                        >
                            {move || format!("↶ Undo ({})", undo_depth.get())}
                        </button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=move || redo_depth.get() == 0
                            on:click=on_redo
                        >
                            {move || format!("↷ Redo ({})", redo_depth.get())}
                        </button>
                    </div>
                </div>

                <Show
                    when=move || !chunks.get().is_empty()
                    fallback=move || view! {
                        <div class="empty-state" style="padding:30px;">
                            <p class="muted" style="margin:0;">"Press Start above to generate spoken passages and compare takes here."</p>
                        </div>
                    }
                >
                    <div class="book-table-wrap">
                        <table class="table">
                            <thead>
                                <tr>
                                    <th>"Chunk"</th>
                                    <th>"Speaker / Cue"</th>
                                    <th>"Audition"</th>
                                    <th>"Takes (A/B)"</th>
                                    <th>"Status"</th>
                                    <th>"Edit"</th>
                                </tr>
                            </thead>
                            <tbody>
                                <For
                                    each=move || chunks.get()
                                    key=|c| c.chunk_id.clone()
                                    children=move |ch| {
                                        let cid = ch.chunk_id.clone();
                                        let cid_audio = cid.clone();
                                        let cid_aria = StoredValue::new(cid.clone());
                                        let cid_takes = StoredValue::new(cid.clone());
                                        let cid_status = cid.clone();
                                        let cid_rev = cid.clone();
                                        let cid_cue = cid.clone();
                                        let cid_text = cid.clone();
                                        let cid_has_audio = cid.clone();
                                        let active_take = Memo::new({
                                            let id_m = cid.clone();
                                            move |_| {
                                                chunks.with(|list| {
                                                    list.iter()
                                                        .find(|x| x.chunk_id == id_m)
                                                        .map(|x| x.active_take_index)
                                                        .unwrap_or(0)
                                                })
                                            }
                                        });
                                        let take_total = Memo::new({
                                            let id_m = cid.clone();
                                            move |_| {
                                                chunks.with(|list| {
                                                    list.iter()
                                                        .find(|x| x.chunk_id == id_m)
                                                        .map(|x| x.take_count.max(1))
                                                        .unwrap_or(1)
                                                })
                                            }
                                        });
                                        let audio_src = Memo::new({
                                            let id_m = cid_audio.clone();
                                            move |_| {
                                                chunks.with(|list| {
                                                    list.iter()
                                                        .find(|x| x.chunk_id == id_m)
                                                        .map(|x| {
                                                            if x.audio_url.is_empty() {
                                                                String::new()
                                                            } else {
                                                                let base = state.client().url(&x.audio_url);
                                                                if base.contains('?') {
                                                                    format!("{base}&take={}", x.active_take_index)
                                                                } else {
                                                                    format!("{base}?take={}", x.active_take_index)
                                                                }
                                                            }
                                                        })
                                                        .unwrap_or_default()
                                                })
                                            }
                                        });
                                        let has_audio = Memo::new({
                                            let id_m = cid_has_audio.clone();
                                            move |_| {
                                                chunks.with(|list| {
                                                    list.iter()
                                                        .find(|x| x.chunk_id == id_m)
                                                        .is_some_and(|x| !x.audio_url.is_empty())
                                                })
                                            }
                                        });
                                        let status_sig = Signal::derive(move || {
                                            chunks.with(|list| {
                                                list.iter()
                                                    .find(|x| x.chunk_id == cid_status)
                                                    .map(|x| x.status.clone())
                                                    .unwrap_or_else(|| "pending".to_string())
                                            })
                                        });
                                        view! {
                                            <tr>
                                                <td>
                                                    <div class="mono" style="font-weight:700;">{cid.clone()}</div>
                                                    <div class="subtle" style="max-width:220px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">
                                                        {move || chunks.with(|list| {
                                                            list.iter()
                                                                .find(|x| x.chunk_id == cid_text)
                                                                .map(|x| x.text.clone())
                                                                .unwrap_or_default()
                                                        })}
                                                    </div>
                                                </td>
                                                <td class="subtle">
                                                    {move || chunks.with(|list| {
                                                        list.iter()
                                                            .find(|x| x.chunk_id == cid_cue)
                                                            .map(|x| format!("{} · {} ({})", x.speaker, x.mood, x.pace))
                                                            .unwrap_or_default()
                                                    })}
                                                </td>
                                                <td>
                                                    <Show
                                                        when=move || has_audio.get()
                                                        fallback=move || view! { <span class="subtle mono">"Local cue"</span> }
                                                    >
                                                        <audio
                                                            class="chunk-audio"
                                                            controls=true
                                                            preload="none"
                                                            aria-label=move || format!("Preview audio for {}, Take {}", cid_aria.get_value(), active_take.get() + 1)
                                                            src=move || audio_src.get()
                                                        />
                                                    </Show>
                                                </td>
                                                <td>
                                                    <div class="take-pills" role="group" aria-label=format!("Takes for {}", cid_takes.get_value())>
                                                        <For
                                                            each=move || 0..take_total.get()
                                                            key=|idx| *idx
                                                            children=move |idx| {
                                                                let cid_t = cid_takes.get_value();
                                                                let is_sel = move || active_take.get() == idx;
                                                                let aria = format!("Select Take {} for {}", idx + 1, cid_t);
                                                                view! {
                                                                    <button
                                                                        type="button"
                                                                        class=move || if is_sel() { "take-pill active" } else { "take-pill" }
                                                                        aria-pressed=move || is_sel().to_string()
                                                                        aria-label=aria
                                                                        on:click=move |_| on_select_take(cid_t.clone(), idx)
                                                                    >
                                                                        {format!("T{}", idx + 1)}
                                                                    </button>
                                                                }
                                                            }
                                                        />
                                                    </div>
                                                </td>
                                                <td><StatusBadge label=status_sig /></td>
                                                <td>
                                                    <button
                                                        type="button"
                                                        class="btn btn-sm"
                                                        aria-label=format!("Revise {cid_rev}")
                                                        on:click=move |_| {
                                                            if let Some(latest) = chunks.with_untracked(|list| {
                                                                list.iter().find(|x| x.chunk_id == cid_rev).cloned()
                                                            }) {
                                                                open_revise_drawer(latest);
                                                            }
                                                        }
                                                    >
                                                        "Revise"
                                                    </button>
                                                </td>
                                            </tr>
                                        }
                                    }
                                />
                            </tbody>
                        </table>
                    </div>
                </Show>
            </section>

            // Cast & Pronunciation Lexicon Editor
            <section class="card col-4 stack">
                <div>
                    <h2 class="panel-title mb-1">"Cast & Voice Assignment"</h2>
                    <form class="stack" on:submit=on_add_cast>
                        <div class="form-grid-2">
                            <label for="cast-speaker-input" class="sr-only">"Character name"</label>
                            <input
                                id="cast-speaker-input"
                                class="input"
                                placeholder="Character (e.g. Harry)"
                                prop:value=new_speaker
                                on:input=move |ev| new_speaker.set(event_target_value(&ev))
                            />
                            <label for="cast-voice-select" class="sr-only">"Voice profile for character"</label>
                            <select
                                id="cast-voice-select"
                                class="select"
                                aria-label="Voice profile for character"
                                prop:value=new_speaker_voice
                                on:change=move |ev| new_speaker_voice.set(event_target_value(&ev))
                            >
                                <For
                                    each=move || voices.get()
                                    key=|v| v.id.clone()
                                    children=move |v| view! {
                                        <option value=v.id>{v.name}</option>
                                    }
                                />
                            </select>
                        </div>
                        <div class="row" style="flex-wrap:nowrap;">
                            <label for="cast-style-input" class="sr-only">"Voice style notes"</label>
                            <input
                                id="cast-style-input"
                                class="input"
                                placeholder="Style (e.g. weary, warm)"
                                prop:value=new_speaker_style
                                on:input=move |ev| new_speaker_style.set(event_target_value(&ev))
                            />
                            <button type="submit" class="btn btn-sm btn-primary">"Add"</button>
                        </div>
                    </form>
                    <div class="stack mt-1" style="gap:6px;">
                        <For
                            each=move || cast.get()
                            key=|m| m.speaker.clone()
                            children=move |m| {
                                let spk = m.speaker.clone();
                                let spk_aria = format!("Remove cast assignment for {spk}");
                                let voice_id_opt = m.voice_id.clone();
                                let style_opt = m.style.clone().filter(|s| !s.trim().is_empty());
                                view! {
                                    <div class="row-between" style="padding:6px 10px;background:var(--bg-elev);border-radius:8px;font-size:0.84rem;gap:8px;">
                                        <span class="row" style="gap:6px;flex-wrap:wrap;align-items:center;">
                                            <strong>{m.speaker.clone()}</strong>
                                            <span class="subtle">
                                                {move || {
                                                    let label = match voice_id_opt.as_deref() {
                                                        Some(vid) => voices
                                                            .with(|list| {
                                                                list.iter()
                                                                    .find(|v| v.id == vid)
                                                                    .map(|v| v.name.clone())
                                                            })
                                                            .unwrap_or_else(|| vid.to_string()),
                                                        None => "default".to_string(),
                                                    };
                                                    format!(" → {label}")
                                                }}
                                            </span>
                                            {style_opt.map(|st| view! {
                                                <span class="badge badge-neutral" style="font-size:0.75rem;">{st}</span>
                                            })}
                                        </span>
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            aria-label=spk_aria
                                            on:click=move |_| {
                                                cast.update(|l| l.retain(|x| x.speaker != spk));
                                                on_save_cast();
                                            }
                                        >"×"</button>
                                    </div>
                                }
                            }
                        />
                    </div>
                </div>

                <hr class="divider" />

                <div>
                    <h2 class="panel-title mb-1">"Pronunciation Lexicon"</h2>
                    <form class="stack" on:submit=on_add_pronunciation>
                        <div class="form-grid-2">
                            <label for="pron-term-input" class="sr-only">"Term to override pronunciation"</label>
                            <input
                                id="pron-term-input"
                                class="input"
                                placeholder="Term (e.g. Revachol)"
                                prop:value=new_term
                                on:input=move |ev| new_term.set(event_target_value(&ev))
                            />
                            <label for="pron-phonetic-input" class="sr-only">"Phonetic reading"</label>
                            <input
                                id="pron-phonetic-input"
                                class="input"
                                placeholder="Reading (e.g. Reh vah shol)"
                                prop:value=new_phonetic
                                on:input=move |ev| new_phonetic.set(event_target_value(&ev))
                            />
                        </div>
                        <button type="submit" class="btn btn-sm btn-primary">"Add Rule"</button>
                    </form>
                    <div class="stack mt-1" style="gap:6px;">
                        <For
                            each=move || pronunciations.get()
                            key=|p| p.term.clone()
                            children=move |p| {
                                let term = p.term.clone();
                                let term_aria = format!("Remove pronunciation rule for {term}");
                                view! {
                                    <div class="row-between" style="padding:6px 10px;background:var(--bg-elev);border-radius:8px;font-size:0.84rem;">
                                        <span class="mono">{format!("{} → {}", p.term, p.phonetic)}</span>
                                        <button
                                            type="button"
                                            class="btn btn-ghost btn-sm"
                                            aria-label=term_aria
                                            on:click=move |_| {
                                                pronunciations.update(|l| l.retain(|x| x.term != term));
                                                on_save_pronunciations();
                                            }
                                        >"×"</button>
                                    </div>
                                }
                            }
                        />
                    </div>
                </div>
            </section>

            </div>
            </Show>
            </div> // end #studio-panel-narration

            // ===== TAB 2: VOICES & CLONING =====
            <div
                id="studio-panel-voices"
                class="studio-uw-col studio-uw-col-voices"
                role="tabpanel"
                aria-labelledby="studio-tab-voices"
                hidden=move || !show_all_ultrawide.get() && active_tab.get() != "voices"
            >
                <div class="studio-grid">
                    <section class="card col-12">
                        <crate::components::voice_clone::VoicePersonaPicker selected_persona=selected_persona />
                    </section>
                    <section class="card col-12">
                        <crate::components::VoiceCloneWizard compact_id="studio" show_design_personas=false />
                    </section>
                </div>
            </div>

            <div class="studio-uw-col studio-uw-col-side">
            // ===== TAB 3: QUALITY JUDGE =====
            <div
                id="studio-panel-judge"
                role="tabpanel"
                aria-labelledby="studio-tab-judge"
                hidden=move || !show_all_ultrawide.get() && active_tab.get() != "judge"
            >
                <div class="studio-grid">
                    <section class="card col-12">
                        <crate::components::voice_clone::VoiceJudgePanel selected_persona=selected_persona />
                    </section>
                </div>
            </div>

            // ===== TAB 4: MODELS & GPU =====
            <div
                id="studio-panel-models"
                role="tabpanel"
                aria-labelledby="studio-tab-models"
                hidden=move || !show_all_ultrawide.get() && active_tab.get() != "models"
            >
                <div class="studio-grid">
            // Voicebox Cloning / Default Aha Narrator + GPU Backend + VRAM Residency + Hybrid Mode
            <section class="card col-12">
                <div class="panel-header">
                    <div>
                        <h2 class="panel-title">"Narrator Voice & Hardware Settings"</h2>
                        <span class="subtle advanced-only-inline">
                            {format!(
                                "Default fallback clone: {DEFAULT_AHA_PROFILE_NAME} · Transport: {}",
                                tauri_bridge::transport_label()
                            )}
                        </span>
                    </div>
                    <div class="row" style="flex-wrap:wrap;gap:8px;">
                        <button
                            type="button"
                            class="btn btn-sm advanced-only-inline"
                            on:click=move |_| {
                                ai_cfg.update(apply_qwen4_uncensored_4090_preset);
                                let msg = "Applied Qwen4-35B-A3B-Uncensored-A8E4-128K · 22.5 GB RTX 4090 preset";
                                state.push_toast(msg, ToastKind::Info);
                                announcer.announce_polite(msg);
                            }
                        >
                            "⚡ RTX 4090 · Qwen4 Uncensored (22.5 GB)"
                        </button>
                        <button type="button" class="btn btn-primary btn-sm" on:click=on_save_ai_cfg>
                            "Save Settings"
                        </button>
                    </div>
                </div>
                <p class="simple-hint">
                    "Choose your default narrator voice below. The built-in hardware defaults work well for most computers."
                </p>

                <div class="field mb-1">
                    <span class="sr-label-inline">
                        <label for="cfg-default-voice">"Default Voice / Clone Profile"</label>
                        <HelpTip term="Aha Narrator" />
                    </span>
                    <select
                        id="cfg-default-voice"
                        class="select"
                        prop:value=move || ai_cfg.get().default_voice_id
                        on:change=move |ev| {
                            let val = event_target_value(&ev);
                            ai_cfg.update(|c| c.default_voice_id = val);
                        }
                    >
                        <For
                            each=move || voices.get()
                            key=|v| v.id.clone()
                            children=move |v| {
                                let label = if v.is_default_aha {
                                    format!("★ {} (Default Fallback)", v.name)
                                } else {
                                    format!("{} ({})", v.name, v.engine)
                                };
                                view! { <option value=v.id>{label}</option> }
                            }
                        />
                    </select>
                </div>

                <details class="advanced-only" open=move || !is_simple()>
                    <summary class="advanced-only-summary">"Advanced hardware, memory, and engine settings"</summary>
                <div class="form-grid-3">
                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-gpu-backend">"GPU Compute Backend"</label>
                            <HelpTip term="GPU" />
                        </span>
                        <select
                            id="cfg-gpu-backend"
                            class="select"
                            prop:value=move || ai_cfg.get().gpu_backend.as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<GpuBackendChoice>() {
                                    ai_cfg.update(|c| c.gpu_backend = v);
                                }
                            }
                        >
                            {GpuBackendChoice::ALL.iter().map(|b| view! {
                                <option value=b.as_str()>{b.display_name()}</option>
                            }).collect_view()}
                        </select>
                    </div>

                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-tts-engine">"TTS Synthesis Engine"</label>
                            <HelpTip term="TTS" />
                        </span>
                        <select
                            id="cfg-tts-engine"
                            class="select"
                            prop:value=move || ai_cfg.get().tts_engine.as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<TtsEngineChoice>() {
                                    ai_cfg.update(|c| c.tts_engine = v);
                                }
                            }
                        >
                            {TtsEngineChoice::ALL.iter().map(|e| view! {
                                <option value=e.as_str()>{e.display_name()}</option>
                            }).collect_view()}
                        </select>
                    </div>

                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-stt-engine">"STT Verification Engine"</label>
                            <HelpTip term="STT" />
                        </span>
                        <select
                            id="cfg-stt-engine"
                            class="select"
                            prop:value=move || ai_cfg.get().stt_engine.as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<SttEngineChoice>() {
                                    ai_cfg.update(|c| c.stt_engine = v);
                                }
                            }
                        >
                            {SttEngineChoice::ALL.iter().map(|e| view! {
                                <option value=e.as_str()>{e.display_name()}</option>
                            }).collect_view()}
                        </select>
                    </div>

                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-llm-director">"LLM Director Model"</label>
                            <HelpTip term="LLM" />
                        </span>
                        <select
                            id="cfg-llm-director"
                            class="select"
                            prop:value=move || {
                                let d = ai_cfg.get().llm_director;
                                if is_qwen4_uncensored_selected(&d) {
                                    "qwen4".to_string()
                                } else {
                                    match d {
                                        LlmDirectorChoice::Qwen4 => "qwen4".to_string(),
                                        LlmDirectorChoice::Qwen3_8_27B => "qwen3_8_27b".to_string(),
                                        LlmDirectorChoice::LocalGguf => "local_gguf".to_string(),
                                        LlmDirectorChoice::Custom(tag)
                                            if tag == QWEN4_OLLAMA_TAG =>
                                        {
                                            "qwen4_standard".to_string()
                                        }
                                        LlmDirectorChoice::Custom(_) => "custom".to_string(),
                                    }
                                }
                            }
                            on:change=move |ev| {
                                let next = match event_target_value(&ev).as_str() {
                                    "qwen4" | "qwen4_uncensored" => LlmDirectorChoice::Qwen4,
                                    "qwen4_standard" => {
                                        LlmDirectorChoice::Custom(QWEN4_OLLAMA_TAG.to_string())
                                    }
                                    "qwen3_8_27b" => LlmDirectorChoice::Qwen3_8_27B,
                                    "local_gguf" => LlmDirectorChoice::LocalGguf,
                                    _ => LlmDirectorChoice::Qwen4,
                                };
                                ai_cfg.update(|c| c.llm_director = next);
                            }
                        >
                            <option value="qwen4">"Qwen4 35B-A3B Uncensored (128K, 24 GB VRAM)"</option>
                            <option value="qwen4_standard">"Qwen4 35B-A3B (Ollama)"</option>
                            <option value="qwen3_8_27b">"Qwen3.8 27B (Ollama)"</option>
                            <option value="local_gguf">"Local GGUF"</option>
                        </select>
                    </div>

                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-dist-profile">"Distribution Profile (License Gate)"</label>
                            <HelpTip term="Non-Commercial" />
                        </span>
                        <select
                            id="cfg-dist-profile"
                            class="select"
                            prop:value=move || ai_cfg.get().distribution_profile.as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(p) = event_target_value(&ev).parse::<DistributionProfile>() {
                                    ai_cfg.update(|c| c.distribution_profile = p);
                                }
                            }
                        >
                            <option value="non_commercial">"Non-Commercial (allows CC-BY-NC OmniVoice)"</option>
                            <option value="commercial">"Commercial (fail-closed gate)"</option>
                        </select>
                    </div>

                    <div class="field">
                        <span class="sr-label-inline">
                            <label for="cfg-vram-policy">"VRAM Residency Policy"</label>
                            <HelpTip term="VRAM" />
                        </span>
                        <select
                            id="cfg-vram-policy"
                            class="select"
                            prop:value=move || vram_policy_mode_key(ai_cfg.get().vram_policy).to_string()
                            on:change=move |ev| {
                                let current = ai_cfg.get_untracked().vram_policy;
                                let keep = match current {
                                    VramResidencyPolicy::KeepWarm { keep_alive_secs }
                                    | VramResidencyPolicy::PhaseGrouped { keep_alive_secs, .. } => keep_alive_secs,
                                    VramResidencyPolicy::EvictAfterPhase => DEFAULT_KEEP_ALIVE_SECS,
                                };
                                let budget = match current {
                                    VramResidencyPolicy::PhaseGrouped { vram_budget_mb, .. } => vram_budget_mb,
                                    _ => DEFAULT_VRAM_BUDGET_MB,
                                };
                                let next = match event_target_value(&ev).as_str() {
                                    "keep_warm" => VramResidencyPolicy::KeepWarm { keep_alive_secs: keep },
                                    "evict_after_phase" => VramResidencyPolicy::EvictAfterPhase,
                                    _ => VramResidencyPolicy::PhaseGrouped {
                                        vram_budget_mb: budget,
                                        keep_alive_secs: keep,
                                    },
                                };
                                ai_cfg.update(|c| c.vram_policy = next);
                            }
                        >
                            <option value="phase_grouped">"Phase-Grouped (24 GB RTX 4090)"</option>
                            <option value="keep_warm">"Keep Warm (persist across phases)"</option>
                            <option value="evict_after_phase">"Evict After Phase (<= 12 GB GPUs)"</option>
                        </select>
                        <span class="subtle">{move || vram_policy_summary(ai_cfg.get().vram_policy)}</span>
                    </div>

                    <div class="field">
                        <label for="cfg-vram-budget">"VRAM Budget (MiB) / Keep-Alive"</label>
                        <div class="form-grid-2">
                            <input
                                id="cfg-vram-budget"
                                class="input mono"
                                type="number"
                                min="4096"
                                max="98304"
                                step="500"
                                title="VRAM budget in MiB (PhaseGrouped)"
                                aria-label="VRAM budget in MiB"
                                disabled=move || !matches!(ai_cfg.get().vram_policy, VramResidencyPolicy::PhaseGrouped { .. })
                                prop:value=move || match ai_cfg.get().vram_policy {
                                    VramResidencyPolicy::PhaseGrouped { vram_budget_mb, .. } => vram_budget_mb.to_string(),
                                    _ => DEFAULT_VRAM_BUDGET_MB.to_string(),
                                }
                                on:input=move |ev| {
                                    if let Ok(mb) = event_target_value(&ev).parse::<u32>() {
                                        let clamped = mb.clamp(4_096, 98_304);
                                        ai_cfg.update(|c| {
                                            if let VramResidencyPolicy::PhaseGrouped { keep_alive_secs, .. } = c.vram_policy {
                                                c.vram_policy = VramResidencyPolicy::PhaseGrouped {
                                                    vram_budget_mb: clamped,
                                                    keep_alive_secs,
                                                };
                                            }
                                        });
                                    }
                                }
                            />
                            <label for="cfg-keep-alive" class="sr-only">"Ollama keep alive in seconds"</label>
                            <input
                                id="cfg-keep-alive"
                                class="input mono"
                                type="number"
                                min="0"
                                max="86400"
                                step="60"
                                title="Ollama keep_alive in seconds"
                                disabled=move || matches!(ai_cfg.get().vram_policy, VramResidencyPolicy::EvictAfterPhase)
                                prop:value=move || ai_cfg.get().vram_policy.keep_alive_secs().to_string()
                                on:input=move |ev| {
                                    if let Ok(secs) = event_target_value(&ev).parse::<u64>() {
                                        let clamped = secs.min(86_400);
                                        ai_cfg.update(|c| {
                                            c.vram_policy = match c.vram_policy {
                                                VramResidencyPolicy::PhaseGrouped { vram_budget_mb, .. } => {
                                                    VramResidencyPolicy::PhaseGrouped {
                                                        vram_budget_mb,
                                                        keep_alive_secs: clamped,
                                                    }
                                                }
                                                VramResidencyPolicy::KeepWarm { .. } => {
                                                    VramResidencyPolicy::KeepWarm {
                                                        keep_alive_secs: clamped,
                                                    }
                                                }
                                                VramResidencyPolicy::EvictAfterPhase => {
                                                    VramResidencyPolicy::EvictAfterPhase
                                                }
                                            };
                                        });
                                    }
                                }
                            />
                        </div>
                        <span class="subtle mono">
                            {move || format!("keep_alive {}", format_keep_alive(ai_cfg.get().vram_policy.keep_alive_secs()))}
                        </span>
                    </div>

                    <div class="field">
                        <label for="cfg-hybrid-mode">"Hybrid Execution Mode"</label>
                        <select
                            id="cfg-hybrid-mode"
                            class="select"
                            prop:value=move || state.hybrid_mode.get().as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(mode) = event_target_value(&ev).parse::<HybridExecutionMode>() {
                                    state.set_hybrid_mode(mode);
                                    state.push_toast(
                                        format!("Hybrid mode: {}", mode.display_name()),
                                        ToastKind::Info,
                                    );
                                }
                            }
                        >
                            {HybridExecutionMode::ALL.iter().map(|m| view! {
                                <option value=m.as_str()>{m.display_name()}</option>
                            }).collect_view()}
                        </select>
                        <span class="subtle">{move || state.hybrid_mode.get().description()}</span>
                    </div>
                </div>
                </details>
            </section>

            // Automated Model Download Manager
            <section class="card col-12">
                <div class="panel-header">
                    <h2 class="panel-title">"Voice & Language Models"</h2>
                    <span class="subtle heading-with-tip advanced-only-inline">
                        <span>"Resumable HF & Ollama weights with SHA-256 verification"</span>
                        <HelpTip term="SHA-256" />
                    </span>
                </div>
                <p class="simple-hint">
                    "Downloaded voice models let your computer read books aloud offline. Your installed models are ready to use right away."
                </p>

                <Show
                    when=move || !models.get().is_empty()
                    fallback=move || view! {
                        <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                            <p class="subtle" style="margin:0;">"Voice models will appear here once your library server is connected."</p>
                            <button type="button" class="btn btn-sm" on:click=move |_| refresh_studio_data(true)>"Retry"</button>
                        </div>
                    }
                >
                    <details class="advanced-only" open=move || !is_simple()>
                        <summary class="advanced-only-summary">
                            {move || format!("Browse & download {} voice and language models", models.get().len())}
                        </summary>
                    <div class="model-grid">
                        <For
                            each=move || models.get()
                            key=|m| (m.spec.id.clone(), format!("{:?}", m.state), m.allowed)
                            children=move |m| {
                                let mid = m.spec.id.clone();
                                let mid_btn = mid.clone();
                                let mid_dis = mid.clone();
                                let mid_lbl = mid.clone();
                                let allowed = m.allowed;
                                let (state_label, pct_val, detail, is_ok) = match &m.state {
                                    ModelDownloadState::Downloaded { path } => {
                                        ("downloaded".to_string(), 100.0, path.clone(), true)
                                    }
                                    ModelDownloadState::Downloading { bytes_done, bytes_total } => {
                                        let p = byte_progress_percent(*bytes_done, *bytes_total);
                                        let txt = format!(
                                            "{} / {}",
                                            format_bytes(*bytes_done),
                                            bytes_total.map(format_bytes).unwrap_or_else(|| "?".to_string())
                                        );
                                        ("downloading".to_string(), p, txt, false)
                                    }
                                    ModelDownloadState::Failed { error } => {
                                        ("failed".to_string(), 0.0, error.clone(), false)
                                    }
                                    ModelDownloadState::NotDownloaded => (
                                        if allowed { "ready".to_string() } else { "blocked".to_string() },
                                        0.0,
                                        format!("~{} MB · {}", m.spec.approx_size_mb, m.spec.license),
                                        false,
                                    ),
                                };
                                view! {
                                    <div class="model-card">
                                        <div class="row-between">
                                            <strong style="font-size:0.9rem;">{m.spec.display_name.clone()}</strong>
                                            <StatusBadge label=Signal::derive({
                                                let s = state_label.clone();
                                                move || s.clone()
                                            }) />
                                        </div>
                                        <div class="mono subtle advanced-only-inline" style="word-break:break-all;">{mid}</div>
                                        <ProgressBar
                                            percent=Signal::derive(move || pct_val)
                                            ok=Signal::derive(move || is_ok)
                                        />
                                        <div class="row-between">
                                            <span class="subtle" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:170px;">
                                                {detail}
                                            </span>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                disabled=move || !allowed || is_ok || downloading_id.get().as_deref() == Some(mid_dis.as_str())
                                                on:click=move |_| on_download_model(mid_btn.clone())
                                            >
                                                {move || {
                                                    if !allowed {
                                                        "Policy Blocked"
                                                    } else if is_ok {
                                                        "Installed"
                                                    } else if downloading_id.get().as_deref() == Some(mid_lbl.as_str()) {
                                                        "Downloading…"
                                                    } else {
                                                        "Download"
                                                    }
                                                }}
                                            </button>
                                        </div>
                                        {m.policy_reason.clone().map(|r| view! {
                                            <div class="subtle" style="color:var(--danger);">{r}</div>
                                        })}
                                    </div>
                                }
                            }
                        />
                    </div>
                    </details>
                </Show>
            </section>
                </div>
            </div> // end #studio-panel-models
            </div> // end .studio-uw-col-side
            </div> // end .studio-ultrawide-grid / .studio-tabs-panels

            // Non-blocking Revise Direction / Reroll Chunk Drawer (focus trapped + audio audition)
            <Show when=move || revising_chunk.get().is_some()>
                {move || {
                    let Some(ch) = revising_chunk.get() else {
                        return view! { <div /> }.into_any();
                    };
                    let audition_src = if ch.audio_url.is_empty() {
                        String::new()
                    } else {
                        let base = state.client().url(&ch.audio_url);
                        if base.contains('?') {
                            format!("{base}&take={}", ch.active_take_index)
                        } else {
                            format!("{base}?take={}", ch.active_take_index)
                        }
                    };
                    let chunk_label = ch.chunk_id.clone();
                    let active_take_num = ch.active_take_index + 1;
                    view! {
                        <div class="drawer-backdrop" on:click=move |_| revising_chunk.set(None)>
                            <aside
                                id="studio-revise-drawer"
                                class="drawer"
                                role="dialog"
                                aria-modal="true"
                                aria-labelledby="revise-drawer-title"
                                on:click=|ev| ev.stop_propagation()
                            >
                                <div class="drawer-header">
                                    <div>
                                        <h2 id="revise-drawer-title" style="margin:0;" class="mono">{format!("Revise {}", chunk_label)}</h2>
                                        <div class="subtle">"Non-blocking: rendering continues while this revision queues."</div>
                                    </div>
                                    <button type="button" class="btn btn-ghost btn-sm" aria-label="Close revise chunk drawer" on:click=move |_| revising_chunk.set(None)>"×"</button>
                                </div>
                                <form class="drawer-body" on:submit=on_submit_revision>
                                    {(!audition_src.is_empty()).then(|| view! {
                                        <div class="field">
                                            <label class="subtle" style="font-size:0.84rem;">{format!("Current Audio (Take {active_take_num})")}</label>
                                            <audio
                                                class="chunk-audio"
                                                style="width:100%;"
                                                controls=true
                                                preload="none"
                                                aria-label=format!("Audition current audio for {chunk_label}, Take {active_take_num}")
                                                src=audition_src
                                            />
                                        </div>
                                    })}
                                    <div class="field">
                                        <label for="rev-speaker">"Speaker"</label>
                                        <input
                                            id="rev-speaker"
                                            class="input"
                                            prop:value=rev_speaker
                                            on:input=move |ev| rev_speaker.set(event_target_value(&ev))
                                        />
                                    </div>
                                    <div class="form-grid-2">
                                        <div class="field">
                                            <label for="rev-mood">"Mood"</label>
                                            <select
                                                id="rev-mood"
                                                class="select"
                                                prop:value=rev_mood
                                                on:change=move |ev| rev_mood.set(event_target_value(&ev))
                                            >
                                                <option value="neutral">"Neutral"</option>
                                                <option value="relief">"Relief"</option>
                                                <option value="suspicion">"Suspicion"</option>
                                                <option value="joy">"Joy"</option>
                                                <option value="fear">"Fear"</option>
                                                <option value="anger">"Anger"</option>
                                                <option value="sadness">"Sadness"</option>
                                            </select>
                                        </div>
                                        <div class="field">
                                            <label for="rev-intensity">{move || format!("Intensity ({:.2} · {})", rev_intensity.get(), intensity_description(rev_intensity.get()))}</label>
                                            <input
                                                id="rev-intensity"
                                                type="range"
                                                min="0"
                                                max="2"
                                                step="0.5"
                                                aria-valuetext=move || format!("{:.1} out of 2, {}", rev_intensity.get(), intensity_description(rev_intensity.get()))
                                                prop:value=move || rev_intensity.get().to_string()
                                                on:input=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                                        rev_intensity.set(v);
                                                    }
                                                }
                                            />
                                        </div>
                                    </div>
                                    <div class="form-grid-2">
                                        <div class="field">
                                            <label for="rev-pace">{move || format!("Pace ({:.2}×)", rev_pace.get())}</label>
                                            <input
                                                id="rev-pace"
                                                type="range"
                                                min="0.8"
                                                max="1.25"
                                                step="0.05"
                                                aria-valuetext=move || format!("{:.2} times normal speed", rev_pace.get())
                                                prop:value=move || rev_pace.get().to_string()
                                                on:input=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                                        rev_pace.set(v);
                                                    }
                                                }
                                            />
                                        </div>
                                        <div class="field">
                                            <label for="rev-pause">{move || format!("Pause ({:.2}s)", rev_pause.get())}</label>
                                            <input
                                                id="rev-pause"
                                                type="range"
                                                min="0"
                                                max="0.5"
                                                step="0.12"
                                                aria-valuetext=move || format!("{:.2} seconds pause", rev_pause.get())
                                                prop:value=move || rev_pause.get().to_string()
                                                on:input=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                                        rev_pause.set(v);
                                                    }
                                                }
                                            />
                                        </div>
                                    </div>
                                    <div class="field">
                                        <label for="rev-text">"Text Override"</label>
                                        <textarea
                                            id="rev-text"
                                            class="textarea"
                                            prop:value=rev_text
                                            on:input=move |ev| rev_text.set(event_target_value(&ev))
                                        />
                                    </div>
                                    <label class="checkbox-row">
                                        <input
                                            type="checkbox"
                                            prop:checked=rev_reroll
                                            on:change=move |ev| rev_reroll.set(event_target_checked(&ev))
                                        />
                                        <span>"Reroll new take (preserves previous take for A/B comparison)"</span>
                                    </label>
                                    <div class="row mt-2">
                                        <button type="submit" class="btn btn-primary">"Submit Live Revision"</button>
                                        <button type="button" class="btn" on:click=move |_| revising_chunk.set(None)>"Cancel"</button>
                                    </div>
                                </form>
                            </aside>
                        </div>
                    }.into_any()
                }}
            </Show>
        </div>
    }
}
