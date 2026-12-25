//! Settings, OPDS 1.2/2.0 feed management, Design personal default voice & Voice Cloning Wizard,
//! Cover Generation Backend, Home Media Servers (Plex/Jellyfin/Emby/ABS/Kavita/Komga),
//! Global Language (150 languages, 99.47% coverage) & Gemini Translation (`gemini-4-neon` / `gemini-4-helium`),
//! AI & VRAM residency policies, and session diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use gloo_net::http::Request;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::hooks::{use_location, use_navigate};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wasm_bindgen::JsCast;
use web_sys::{KeyboardEvent, RequestCredentials};

use crate::api::ApiClient;
use crate::api_types::{
    AiRuntimeConfig, BookRecordDto, CoverGenBackendChoice, CreateMediaServerRequestDto,
    DEFAULT_DESIGN_HF_REPO, DEFAULT_DESIGN_VOICE_NAME, DEFAULT_GEMINI_TRANSLATION_MODEL,
    DEFAULT_KEEP_ALIVE_SECS, DEFAULT_VRAM_BUDGET_MB, DiscoveredCalibreLibraryDto, ErrorResponse,
    ExportNfoRequestDto, FullBackupCreateRequestDto, FullBackupReportDto,
    FullBackupRestoreRequestDto, FullBackupSummaryDto, FullBackupVerificationDto,
    FullRestoreReportDto, HybridExecutionMode, LlmDirectorChoice, MediaServerSummaryDto,
    MediaSyncRequestDto, MigrateExecuteRequestDto, MigratePlanRequestDto, MigrationPlanDto,
    ModelKind, ModelStatusDto, QWEN4_OLLAMA_TAG, RECOMMENDED_GEMINI_MODELS, RemoteMediaItemDto,
    SwitchReportDto, VramResidencyPolicy, apply_qwen4_uncensored_4090_preset, format_keep_alive,
    is_qwen4_uncensored_selected, vram_policy_mode_key, vram_policy_summary,
};
use crate::components::{
    ErrorBanner, HelpTip, LanguagePicker, LiveAnnouncer, MihonLocalImportPanel, StatusBadge,
    VoiceCloneWizard,
};
use crate::format::{format_bytes, opds_url};
use crate::state::{AppState, ToastKind, browser_origin};
use crate::tauri_bridge::{
    self, CMD_GET_DESKTOP_BOOTSTRAP, CMD_PICK_BACKUP_SAVE_PATH, CMD_PICK_BOOK_FILES,
    CMD_PICK_LIBRARY_FOLDER, CMD_SWITCH_DESKTOP_LIBRARY, DesktopBootstrap,
    DesktopDiscoveredLibrary, DesktopImportResult, extract_backup_path,
    extract_library_switched_path, format_backup_created_toast,
};

const MEDIA_SERVER_KINDS: &[(&str, &str)] = &[
    ("plex", "Plex"),
    ("jellyfin", "Jellyfin"),
    ("emby", "Emby"),
    ("audiobookshelf", "Audiobookshelf (ABS)"),
    ("kavita", "Kavita"),
    ("komga", "Komga"),
];

fn copy_to_clipboard(text: String, state: AppState, label: &'static str) {
    spawn_local(async move {
        let Some(window) = web_sys::window() else {
            state.push_toast("Clipboard unavailable", ToastKind::Error);
            return;
        };
        let clipboard = window.navigator().clipboard();
        let promise = clipboard.write_text(&text);
        match wasm_bindgen_futures::JsFuture::from(promise).await {
            Ok(_) => state.push_toast(format!("Copied {label}"), ToastKind::Ok),
            Err(_) => state.push_toast("Clipboard permission denied", ToastKind::Error),
        }
    });
}

#[component]
pub fn SettingsView() -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();
    let navigate = use_navigate();
    let location = use_location();

    let server_draft = RwSignal::new(state.server_url.get_untracked());
    let health_status = RwSignal::new("checking".to_string());
    let ai_config = RwSignal::new(AiRuntimeConfig::default());
    let ai_config_loaded = RwSignal::new(false);
    let saving_ai = RwSignal::new(false);
    let error_msg = RwSignal::new(None::<String>);
    let models = RwSignal::new(Vec::<ModelStatusDto>::new());

    // Global Gemini translation model preference
    let gemini_model = RwSignal::new(
        crate::state::load_storage("calibre_web_gemini_model")
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GEMINI_TRANSLATION_MODEL.to_string()),
    );

    // Home Media Servers state
    let media_servers = RwSignal::new(Vec::<MediaServerSummaryDto>::new());
    let ms_name = RwSignal::new(String::new());
    let ms_kind = RwSignal::new("jellyfin".to_string());
    let ms_url = RwSignal::new(String::new());
    let ms_token = RwSignal::new(String::new());
    let ms_user_id = RwSignal::new(String::new());
    let ms_sync_dir = RwSignal::new("two_way".to_string());
    let ms_busy = RwSignal::new(false);
    let ms_items = RwSignal::new(Option::<(String, Vec<RemoteMediaItemDto>)>::None);

    // M21.2 Python Calibre Switchover & Single-File Full-DB Backup state
    let mig_busy = RwSignal::new(false);
    let mig_error = RwSignal::new(None::<String>);
    let discovered_libs = RwSignal::new(Vec::<DiscoveredCalibreLibraryDto>::new());
    let discover_ran = RwSignal::new(false);
    let mig_source = RwSignal::new(String::new());
    let mig_target = RwSignal::new(String::new());
    let mig_mode = RwSignal::new("safe_copy_migrate".to_string());
    let mig_backup_dir = RwSignal::new(String::new());
    let mig_plan = RwSignal::new(None::<MigrationPlanDto>);
    let mig_report = RwSignal::new(None::<SwitchReportDto>);

    let bkp_busy = RwSignal::new(false);
    let bkp_error = RwSignal::new(None::<String>);
    let bkp_out_path = RwSignal::new(String::new());
    let bkp_include_state = RwSignal::new(true);
    let bkp_include_voices = RwSignal::new(true);
    let bkp_notes = RwSignal::new(String::new());
    let bkp_created = RwSignal::new(None::<FullBackupReportDto>);
    let bkp_path_input = RwSignal::new(String::new());
    let bkp_inspected = RwSignal::new(None::<FullBackupSummaryDto>);
    let bkp_verify = RwSignal::new(None::<FullBackupVerificationDto>);
    let bkp_restore_lib_dir = RwSignal::new(String::new());
    let bkp_restore_state_dir = RwSignal::new(String::new());
    let bkp_restore_overwrite = RwSignal::new(false);
    let bkp_restored = RwSignal::new(None::<FullRestoreReportDto>);

    // M29.3 Desktop App & Local Library state
    let desktop_busy = RwSignal::new(false);
    let desktop_recent_libs = RwSignal::new(Vec::<String>::new());
    let desktop_discovered_libs = RwSignal::new(Vec::<DesktopDiscoveredLibrary>::new());
    let desktop_error = RwSignal::new(None::<String>);

    let apply_desktop_bootstrap = move |boot: DesktopBootstrap| {
        let base = boot.normalized_base_url();
        if !base.is_empty() {
            state.set_desktop_api_base_url(&base, boot.is_local_mode());
        } else {
            state.desktop_local_mode.set(boot.is_local_mode());
        }
        if let Some(lib_path) = boot.library_path {
            state.desktop_library_path.set(Some(lib_path));
        }
        desktop_recent_libs.set(boot.recent_libraries);
        desktop_discovered_libs.set(boot.discovered_calibre_libraries);
    };

    let load_desktop_bootstrap = move || {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        spawn_local(async move {
            if let Ok(boot) =
                tauri_bridge::invoke_empty::<DesktopBootstrap>(CMD_GET_DESKTOP_BOOTSTRAP).await
            {
                apply_desktop_bootstrap(boot);
            }
        });
    };

    let on_pick_library_folder = move |_| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        desktop_busy.set(true);
        desktop_error.set(None);
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(CMD_PICK_LIBRARY_FOLDER)
                .await
            {
                Ok(Some(val)) => {
                    if let Ok(boot) = serde_json::from_value::<DesktopBootstrap>(val.clone())
                        && (boot.library_path.is_some()
                            || !boot.recent_libraries.is_empty()
                            || !boot.api_base_url.is_empty())
                    {
                        let active = boot.library_path.clone();
                        apply_desktop_bootstrap(boot);
                        state.request_library_refresh();
                        let msg = match active {
                            Some(p) => format!("Switched local library to {p}"),
                            None => "Local library folder updated".to_string(),
                        };
                        state.push_toast(msg.clone(), ToastKind::Ok);
                        announcer.announce_polite(&msg);
                    } else if let Some(path) = extract_library_switched_path(&val) {
                        state.desktop_library_path.set(Some(path.clone()));
                        state.request_library_refresh();
                        load_desktop_bootstrap();
                        let msg = format!("Switched local library to {path}");
                        state.push_toast(msg.clone(), ToastKind::Ok);
                        announcer.announce_polite(&msg);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("Could not open folder picker: {err}");
                    desktop_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            desktop_busy.set(false);
        });
    };

    let on_pick_book_files = move |_| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        desktop_busy.set(true);
        desktop_error.set(None);
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(CMD_PICK_BOOK_FILES).await
            {
                Ok(Some(val)) => {
                    let msg = if let Ok(res) = serde_json::from_value::<DesktopImportResult>(val) {
                        res.summary_message(res.book_ids.len())
                    } else {
                        "Book import completed".to_string()
                    };
                    state.request_library_refresh();
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("Could not open file picker: {err}");
                    desktop_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            desktop_busy.set(false);
        });
    };

    let on_pick_backup_save_path = move |_| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        desktop_busy.set(true);
        desktop_error.set(None);
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(CMD_PICK_BACKUP_SAVE_PATH)
                .await
            {
                Ok(Some(val)) => {
                    if let Some(path) = extract_backup_path(&val) {
                        bkp_path_input.set(path);
                    }
                    let msg = format_backup_created_toast(&val);
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("Could not save full backup: {err}");
                    desktop_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            desktop_busy.set(false);
        });
    };

    let switch_to_library = move |path: String| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        desktop_busy.set(true);
        desktop_error.set(None);
        spawn_local(async move {
            let args = serde_json::json!({ "path": path, "create": false });
            match tauri_bridge::invoke::<_, DesktopBootstrap>(CMD_SWITCH_DESKTOP_LIBRARY, &args)
                .await
            {
                Ok(boot) => {
                    let active = boot.library_path.clone().unwrap_or(path);
                    apply_desktop_bootstrap(boot);
                    state.request_library_refresh();
                    let msg = format!("Switched local library to {active}");
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(err) => {
                    let msg = format!("Could not switch library: {err}");
                    desktop_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            desktop_busy.set(false);
        });
    };

    let jump_to_safe_migrate = move |path: String| {
        mig_source.set(path.clone());
        mig_mode.set("safe_copy_migrate".to_string());
        if let Some(doc) = web_sys::window().and_then(|w| w.document())
            && let Some(el) = doc.get_element_by_id("mig-target-dir")
        {
            use wasm_bindgen::JsCast;
            if let Ok(html_el) = el.dyn_into::<web_sys::HtmlElement>() {
                let _ = html_el.focus();
            }
        }
        let msg = format!("Prepared Safe Migrate from {path}");
        state.push_toast(msg.clone(), ToastKind::Info);
        announcer.announce_polite(&msg);
    };

    let pick_folder_for_field = move |target: RwSignal<String>| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        desktop_busy.set(true);
        desktop_error.set(None);
        spawn_local(async move {
            match tauri_bridge::invoke_empty::<Option<serde_json::Value>>(CMD_PICK_LIBRARY_FOLDER)
                .await
            {
                Ok(Some(val)) => {
                    let chosen = if let Ok(boot) = serde_json::from_value::<DesktopBootstrap>(val.clone())
                        && (boot.library_path.is_some()
                            || !boot.recent_libraries.is_empty()
                            || !boot.api_base_url.is_empty())
                    {
                        let p = boot.library_path.clone();
                        apply_desktop_bootstrap(boot);
                        state.request_library_refresh();
                        p
                    } else {
                        extract_library_switched_path(&val)
                    };
                    if let Some(path) = chosen {
                        target.set(path.clone());
                        let msg = format!("Selected folder: {path}");
                        state.push_toast(msg.clone(), ToastKind::Info);
                        announcer.announce_polite(&msg);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    let msg = format!("Could not open folder picker: {err}");
                    desktop_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            desktop_busy.set(false);
        });
    };

    let on_discover_calibre = move |_| {
        let client = state.client();
        mig_busy.set(true);
        mig_error.set(None);
        spawn_local(async move {
            match client.discover_python_calibre().await {
                Ok(resp) => {
                    let count = resp.libraries.len();
                    if let Some(first) = resp.libraries.first()
                        && mig_source.get_untracked().trim().is_empty()
                    {
                        mig_source.set(first.path.clone());
                    }
                    discovered_libs.set(resp.libraries);
                    discover_ran.set(true);
                    let msg = format!("Found {count} Python Calibre library folder(s)");
                    state.push_toast(msg.clone(), ToastKind::Info);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Library scan failed: {e}");
                    mig_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            mig_busy.set(false);
        });
    };

    let on_preview_migration = move |_| {
        let source = mig_source.get_untracked().trim().to_string();
        let target = mig_target.get_untracked().trim().to_string();
        if source.is_empty() || target.is_empty() {
            mig_error.set(Some("Enter both a source Python Calibre directory and a target directory to preview.".to_string()));
            return;
        }
        let client = state.client();
        mig_busy.set(true);
        mig_error.set(None);
        mig_report.set(None);
        spawn_local(async move {
            match client.plan_migration(&MigratePlanRequestDto { source, target }).await {
                Ok(plan) => {
                    let msg = format!(
                        "Migration preview ready: {} book(s), {} format(s)",
                        plan.book_count, plan.format_count
                    );
                    mig_plan.set(Some(plan));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Preview failed: {e}");
                    mig_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            mig_busy.set(false);
        });
    };

    let on_run_switchover = move |_| {
        let source = mig_source.get_untracked().trim().to_string();
        let target = mig_target.get_untracked().trim().to_string();
        let mode = mig_mode.get_untracked();
        if source.is_empty() || target.is_empty() {
            mig_error.set(Some("Enter both a source directory and a target directory before running switchover.".to_string()));
            return;
        }
        let backup_dir = {
            let b = mig_backup_dir.get_untracked().trim().to_string();
            if b.is_empty() { None } else { Some(b) }
        };
        let client = state.client();
        mig_busy.set(true);
        mig_error.set(None);
        spawn_local(async move {
            let req = MigrateExecuteRequestDto {
                source,
                target,
                mode,
                backup_dir,
            };
            match client.execute_migration(&req).await {
                Ok(report) => {
                    if let Some(ref bp) = report.backup_path
                        && bkp_path_input.get_untracked().trim().is_empty()
                    {
                        bkp_path_input.set(bp.clone());
                    }
                    let msg = format!(
                        "Switchover complete: verified {} book(s)",
                        report.verified_book_count
                    );
                    mig_report.set(Some(report));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Switchover failed: {e}");
                    mig_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            mig_busy.set(false);
        });
    };

    let on_create_backup = move |_| {
        let out_path = {
            let s = bkp_out_path.get_untracked().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        let notes = {
            let s = bkp_notes.get_untracked().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        let req = FullBackupCreateRequestDto {
            out_path,
            include_state: Some(bkp_include_state.get_untracked()),
            include_voices: Some(bkp_include_voices.get_untracked()),
            notes,
        };
        let client = state.client();
        bkp_busy.set(true);
        bkp_error.set(None);
        spawn_local(async move {
            match client.create_full_backup(&req).await {
                Ok(report) => {
                    bkp_path_input.set(report.backup_path.clone());
                    bkp_inspected.set(Some(report.summary.clone()));
                    let msg = format!(
                        "Full backup created ({} book(s), {} stored)",
                        report.summary.book_count,
                        format_bytes(report.summary.stored_bytes)
                    );
                    bkp_created.set(Some(report));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Backup creation failed: {e}");
                    bkp_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            bkp_busy.set(false);
        });
    };

    let on_download_backup = move |_| {
        let client = state.client();
        bkp_busy.set(true);
        bkp_error.set(None);
        spawn_local(async move {
            match client.trigger_full_backup_download().await {
                Ok(bytes) => {
                    let msg = format!(
                        "Downloading genesis-library-full-backup.calibre-backup.db ({})",
                        format_bytes(bytes as u64)
                    );
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Backup download failed: {e}");
                    bkp_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            bkp_busy.set(false);
        });
    };

    let on_inspect_backup = move |_| {
        let backup_path = bkp_path_input.get_untracked().trim().to_string();
        if backup_path.is_empty() {
            bkp_error.set(Some("Enter or create a .calibre-backup.db path to inspect.".to_string()));
            return;
        }
        let client = state.client();
        bkp_busy.set(true);
        bkp_error.set(None);
        spawn_local(async move {
            match client.inspect_full_backup(&backup_path).await {
                Ok(summary) => {
                    let msg = format!("Backup holds {} book(s) and {} file(s)", summary.book_count, summary.file_count);
                    bkp_inspected.set(Some(summary));
                    state.push_toast(msg.clone(), ToastKind::Info);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Inspect failed: {e}");
                    bkp_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            bkp_busy.set(false);
        });
    };

    let on_verify_backup = move |_| {
        let backup_path = bkp_path_input.get_untracked().trim().to_string();
        if backup_path.is_empty() {
            bkp_error.set(Some("Enter or create a .calibre-backup.db path to verify.".to_string()));
            return;
        }
        let client = state.client();
        bkp_busy.set(true);
        bkp_error.set(None);
        spawn_local(async move {
            match client.verify_full_backup(&backup_path).await {
                Ok(v) => {
                    let msg = if v.ok {
                        format!("SHA-256 verification passed ({} blobs, {} files)", v.blobs_checked, v.files_checked)
                    } else {
                        format!("Verification found {} issue(s)", v.errors.len())
                    };
                    let kind = if v.ok { ToastKind::Ok } else { ToastKind::Error };
                    bkp_verify.set(Some(v));
                    state.push_toast(msg.clone(), kind);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Verification failed: {e}");
                    bkp_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            bkp_busy.set(false);
        });
    };

    let on_restore_backup = move |_| {
        let backup_path = bkp_path_input.get_untracked().trim().to_string();
        let target_library_dir = bkp_restore_lib_dir.get_untracked().trim().to_string();
        if backup_path.is_empty() || target_library_dir.is_empty() {
            bkp_error.set(Some("Enter both a backup .calibre-backup.db path and a target restore library directory.".to_string()));
            return;
        }
        let target_state_dir = {
            let s = bkp_restore_state_dir.get_untracked().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        let req = FullBackupRestoreRequestDto {
            backup_path,
            target_library_dir,
            target_state_dir,
            overwrite: Some(bkp_restore_overwrite.get_untracked()),
        };
        let client = state.client();
        bkp_busy.set(true);
        bkp_error.set(None);
        spawn_local(async move {
            match client.restore_full_backup(&req).await {
                Ok(rep) => {
                    let msg = format!(
                        "Restored {} file(s) ({} book(s) verified)",
                        rep.restored_files, rep.verified_book_count
                    );
                    bkp_restored.set(Some(rep));
                    state.push_toast(msg.clone(), ToastKind::Ok);
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let msg = format!("Restore failed: {e}");
                    bkp_error.set(Some(msg.clone()));
                    announcer.announce_assertive(&msg);
                }
            }
            bkp_busy.set(false);
        });
    };

    let load_media_servers = move || {
        let client = state.client();
        spawn_local(async move {
            if let Ok(resp) = client.list_media_servers().await {
                media_servers.set(resp.servers);
            }
        });
    };

    let run_diagnostics = move || {
        let client = state.client();
        health_status.set("checking".to_string());
        error_msg.set(None);
        spawn_local(async move {
            match client.health().await {
                Ok(h) => health_status.set(h.status),
                Err(e) => {
                    health_status.set(if tauri_bridge::is_tauri_runtime() {
                        "local-ipc".to_string()
                    } else {
                        "error".to_string()
                    });
                    if !tauri_bridge::is_tauri_runtime() {
                        error_msg.set(Some(format!("Health check failed: {e}")));
                    }
                }
            }
            if let Ok(cfg) = client.get_ai_config().await {
                ai_config.set(cfg);
                ai_config_loaded.set(true);
            }
            if let Ok(list) = client.list_ai_models().await {
                models.set(list);
            }
        });
        load_media_servers();
    };

    let on_save_ai_policy = move |_| {
        let cfg = ai_config.get_untracked();
        if let Err(msg) = cfg.validate() {
            error_msg.set(Some(msg));
            return;
        }
        let client = state.client();
        saving_ai.set(true);
        error_msg.set(None);
        spawn_local(async move {
            match client.put_ai_config(&cfg).await {
                Ok(saved) => {
                    ai_config.set(saved);
                    ai_config_loaded.set(true);
                    state.push_toast("AI, Cover Studio & VRAM policy saved", ToastKind::Ok);
                    announcer.announce_polite("AI settings saved");
                }
                Err(e) => error_msg.set(Some(format!("Failed saving AI config: {e}"))),
            }
            saving_ai.set(false);
        });
    };

    let on_apply_4090_preset = move |_| {
        ai_config.update(apply_qwen4_uncensored_4090_preset);
        state.push_toast(
            "Applied Qwen4-35B-A3B-Uncensored-A8E4-128K · 22.5 GB RTX 4090 preset",
            ToastKind::Info,
        );
    };

    let on_add_media_server = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let name = ms_name.get_untracked().trim().to_string();
        let base_url = ms_url.get_untracked().trim().to_string();
        let api_token = ms_token.get_untracked().trim().to_string();
        if name.is_empty() || base_url.is_empty() {
            error_msg.set(Some("Enter a name and server URL to add a media server.".to_string()));
            return;
        }
        let client = state.client();
        let req = CreateMediaServerRequestDto {
            name,
            kind: ms_kind.get_untracked(),
            base_url,
            api_token,
            user_id: {
                let u = ms_user_id.get_untracked().trim().to_string();
                if u.is_empty() { None } else { Some(u) }
            },
            sync_direction: ms_sync_dir.get_untracked(),
        };
        ms_busy.set(true);
        spawn_local(async move {
            match client.create_media_server(&req).await {
                Ok(resp) => {
                    ms_name.set(String::new());
                    ms_url.set(String::new());
                    ms_token.set(String::new());
                    ms_user_id.set(String::new());
                    state.push_toast(format!("Connected '{}'", resp.server.name), ToastKind::Ok);
                    load_media_servers();
                }
                Err(e) => error_msg.set(Some(format!("Could not add media server: {e}"))),
            }
            ms_busy.set(false);
        });
    };

    Effect::new(move |_| {
        load_desktop_bootstrap();
        run_diagnostics();
    });

    // Smooth-scroll to `#migrate-calibre` or `#server-connection` when requested via menu or hash.
    Effect::new(move |_| {
        let sig_target = state.settings_scroll_target.get();
        let hash = location.hash.get();
        let target = sig_target
            .as_deref()
            .filter(|t| *t == "migrate-calibre" || *t == "server-connection")
            .map(str::to_string)
            .or_else(|| {
                let h = hash.trim_start_matches('#');
                (h == "migrate-calibre" || h == "server-connection").then(|| h.to_string())
            });
        if let Some(id) = target {
            if sig_target.is_some() {
                state.settings_scroll_target.set(None);
            }
            spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(40).await;
                if let Some(doc) = web_sys::window().and_then(|w| w.document())
                    && let Some(el) = doc.get_element_by_id(&id)
                {
                    let opts = js_sys::Object::new();
                    let _ = js_sys::Reflect::set(
                        &opts,
                        &wasm_bindgen::JsValue::from_str("behavior"),
                        &wasm_bindgen::JsValue::from_str("smooth"),
                    );
                    let _ = js_sys::Reflect::set(
                        &opts,
                        &wasm_bindgen::JsValue::from_str("block"),
                        &wasm_bindgen::JsValue::from_str("start"),
                    );
                    if let Ok(fn_val) = js_sys::Reflect::get(
                        el.as_ref(),
                        &wasm_bindgen::JsValue::from_str("scrollIntoView"),
                    ) && let Ok(scroll_fn) = fn_val.dyn_into::<js_sys::Function>()
                    {
                        let _ = scroll_fn.call1(el.as_ref(), &opts);
                    }
                }
            });
        }
    });

    let origin = browser_origin();
    let opds_base = move || {
        let api = state.api_base_url.get();
        if api.trim().is_empty() {
            state.server_url.get()
        } else {
            api
        }
    };
    let opds1_root = Memo::new({
        let origin = origin.clone();
        move |_| opds_url(&opds_base(), &origin, "/opds")
    });
    let opds1_all = Memo::new({
        let origin = origin.clone();
        move |_| opds_url(&opds_base(), &origin, "/opds/all")
    });
    let opds2_root = Memo::new({
        let origin = origin.clone();
        move |_| opds_url(&opds_base(), &origin, "/opds/v2")
    });
    let opds2_books = Memo::new({
        let origin = origin.clone();
        move |_| opds_url(&opds_base(), &origin, "/opds/v2/books")
    });

    let on_save_server = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        state.set_server_url(&server_draft.get_untracked());
        state.push_toast("Server URL saved", ToastKind::Ok);
        run_diagnostics();
    };

    let on_logout = move |_| {
        let client = state.client();
        let nav = navigate.clone();
        spawn_local(async move {
            let _ = client.logout().await;
            state.clear_session();
            nav("/login", Default::default());
        });
    };

    let total_langs = calibre_i18n::WORLD_LANGUAGES.len();
    let coverage_pct = calibre_i18n::global_population_coverage_pct();

    view! {
        <div class="studio-grid">
            <div class="col-12">
                <h1 style="margin:0 0 8px;font-family:var(--font-serif);font-size:1.55rem;">
                    {move || state.tr("settings.title")}
                </h1>
                <ErrorBanner message=error_msg.into() />
            </div>

            // ---- Calibre 9.17 Tabbed Preferences Center (M33.2) ----
            <CalibrePreferencesCenter />

            // ---- Desktop App & Local Library ----
            <section class="card col-12 stack" aria-labelledby="desktop-app-heading">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 id="desktop-app-heading" class="panel-title">
                            "Desktop App & Local Library"
                        </h2>
                        <span class="subtle">
                            "Manage your active local library, native file pickers, recent libraries, and discovered Python Calibre libraries."
                        </span>
                    </div>
                    <div class="row" style="gap:6px;flex-wrap:wrap;">
                        <span
                            class=move || {
                                if state.is_desktop_runtime.get() {
                                    if state.desktop_local_mode.get() {
                                        "badge badge-ok"
                                    } else {
                                        "badge badge-info"
                                    }
                                } else {
                                    "badge badge-muted"
                                }
                            }
                            aria-label="Current desktop runtime mode"
                        >
                            {move || {
                                if state.is_desktop_runtime.get() {
                                    if state.desktop_local_mode.get() {
                                        "Local Loopback"
                                    } else {
                                        "Remote Server"
                                    }
                                } else {
                                    "Web Browser Mode"
                                }
                            }}
                        </span>
                        <Show when=move || state.is_desktop_runtime.get()>
                            <button
                                type="button"
                                class="btn btn-sm"
                                aria-label="Refresh desktop library details"
                                disabled=desktop_busy
                                on:click=move |_| load_desktop_bootstrap()
                            >"↻ Refresh"</button>
                        </Show>
                    </div>
                </div>

                <ErrorBanner message=desktop_error.into() />

                <div class="meta-grid meta-grid-wide" role="region" aria-label="Active desktop configuration">
                    <span class="meta-key">"Desktop Mode"</span>
                    <span>
                        {move || {
                            if state.is_desktop_runtime.get() {
                                if state.desktop_local_mode.get() {
                                    "Local Loopback (embedded calibre-server)"
                                } else {
                                    "Remote Server"
                                }
                            } else {
                                "Web Browser (outside Tauri Desktop)"
                            }
                        }}
                    </span>
                    <span class="meta-key">"Active Local Library"</span>
                    <span class="mono" style="word-break:break-all;">
                        {move || {
                            state
                                .desktop_library_path
                                .get()
                                .filter(|p| !p.trim().is_empty())
                                .unwrap_or_else(|| {
                                    if state.is_desktop_runtime.get() {
                                        "Not set (connect or browse a library folder)".to_string()
                                    } else {
                                        "Managed by remote server".to_string()
                                    }
                                })
                        }}
                    </span>
                </div>

                <div class="row" style="flex-wrap:wrap;gap:8px;" role="group" aria-label="Native desktop file actions">
                    <button
                        type="button"
                        class=move || if state.is_desktop_runtime.get() { "btn btn-primary btn-sm" } else { "btn btn-sm btn-disabled-muted" }
                        aria-label="Browse local library folder"
                        disabled=move || desktop_busy.get() || !state.is_desktop_runtime.get()
                        on:click=on_pick_library_folder
                    >"Browse Library Folder…"</button>
                    <button
                        type="button"
                        class="btn btn-sm btn-disabled-muted"
                        aria-label="Import book files from disk"
                        disabled=move || desktop_busy.get() || !state.is_desktop_runtime.get()
                        on:click=on_pick_book_files
                    >"Import Book Files…"</button>
                    <button
                        type="button"
                        class="btn btn-sm btn-disabled-muted"
                        aria-label="Save full backup database as file"
                        disabled=move || desktop_busy.get() || !state.is_desktop_runtime.get()
                        on:click=on_pick_backup_save_path
                    >"Save Full Backup As…"</button>
                </div>

                <Show when=move || !state.is_desktop_runtime.get()>
                    <p class="simple-hint" role="note" style="margin:0;">
                        "Native OS folder, file, and save dialogs are available when running inside the Genesis Desktop app. In a standard web browser, use the Migration and Backup Download controls below."
                    </p>
                </Show>

                <div class="studio-grid" style="gap:12px;">
                    <div class="col-6 genesis-subpanel stack" style="gap:8px;">
                        <h3 style="margin:0;font-size:0.95rem;">"Recent Local Libraries"</h3>
                        <Show
                            when=move || !desktop_recent_libs.get().is_empty()
                            fallback=move || view! {
                                <p class="subtle" style="margin:0;">
                                    {move || if state.is_desktop_runtime.get() {
                                        "No recent local libraries recorded yet."
                                    } else {
                                        "Available in the Genesis Desktop app."
                                    }}
                                </p>
                            }
                        >
                            <div class="discovered-lib-list" role="list" aria-label="Recent local libraries">
                                <For
                                    each=move || desktop_recent_libs.get()
                                    key=|p| p.clone()
                                    children=move |path| {
                                        let path_check = path.clone();
                                        let path_btn = path.clone();
                                        let aria_switch = format!("Switch to library {path}");
                                        view! {
                                            <div class="discovered-lib-item" role="listitem">
                                                <div style="min-width:0;flex:1;">
                                                    <div class="mono" style="word-break:break-all;font-size:0.84rem;">{path.clone()}</div>
                                                </div>
                                                <Show
                                                    when=move || state.desktop_library_path.get().as_deref() == Some(path_check.as_str())
                                                    fallback={
                                                        let path_btn = path_btn.clone();
                                                        let aria_switch = aria_switch.clone();
                                                        move || {
                                                            let p = path_btn.clone();
                                                            view! {
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-sm"
                                                                    aria-label=aria_switch.clone()
                                                                    disabled=move || desktop_busy.get() || !state.is_desktop_runtime.get()
                                                                    on:click=move |_| switch_to_library(p.clone())
                                                                >"Switch"</button>
                                                            }
                                                        }
                                                    }
                                                >
                                                    <span class="badge badge-ok">"Active"</span>
                                                </Show>
                                            </div>
                                        }
                                    }
                                />
                            </div>
                        </Show>
                    </div>

                    <div class="col-6 genesis-subpanel stack" style="gap:8px;">
                        <div class="row-between" style="flex-wrap:wrap;gap:6px;">
                            <h3 style="margin:0;font-size:0.95rem;">"Discovered Python Calibre Libraries"</h3>
                            <button
                                type="button"
                                class="btn btn-sm"
                                disabled=mig_busy
                                on:click=on_discover_calibre
                            >
                                {move || if mig_busy.get() { "Scanning…" } else { "Scan for Python Calibre Libraries" }}
                            </button>
                        </div>
                        <Show
                            when=move || !desktop_discovered_libs.get().is_empty()
                            fallback=move || view! {
                                <p class="subtle" style="margin:0;">
                                    "No Python Calibre libraries discovered automatically. Use \"Scan for Python Calibre Libraries\" below to rescan."
                                </p>
                            }
                        >
                            <div class="discovered-lib-list" role="list" aria-label="Discovered Python Calibre libraries from desktop bootstrap">
                                <For
                                    each=move || desktop_discovered_libs.get()
                                    key=|lib| lib.path.clone()
                                    children=move |lib| {
                                        let path_mig = lib.path.clone();
                                        let label = if lib.name.trim().is_empty() {
                                            lib.path.clone()
                                        } else {
                                            lib.name.clone()
                                        };
                                        let aria_mig = format!("Open Safe Migrate for {label}");
                                        view! {
                                            <div class="discovered-lib-item" role="listitem">
                                                <div style="min-width:0;flex:1;">
                                                    <div style="font-weight:700;">{label}</div>
                                                    <div class="mono subtle" style="word-break:break-all;font-size:0.8rem;">{lib.path.clone()}</div>
                                                    <div class="subtle" style="font-size:0.78rem;">
                                                        {format!(
                                                            "{} book(s) · {}",
                                                            lib.book_count,
                                                            format_bytes(lib.total_bytes)
                                                        )}
                                                    </div>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    aria-label=aria_mig
                                                    on:click=move |_| jump_to_safe_migrate(path_mig.clone())
                                                >"Safe Migrate"</button>
                                            </div>
                                        }
                                    }
                                />
                            </div>
                        </Show>
                    </div>
                </div>
            </section>

            // ---- Clone Your Own Voice Wizard + Design Default Voice ----
            <section class="card col-12 stack">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 class="panel-title heading-with-tip">
                            "Personal Narrator & Voice Cloning"
                            <HelpTip term="Design Voice" />
                        </h2>
                        <span class="subtle">
                            {format!("Default narrator: {DEFAULT_DESIGN_VOICE_NAME} ({DEFAULT_DESIGN_HF_REPO})")}
                        </span>
                    </div>
                    <span class="badge badge-accent">"Dual-Engine: OmniVoice + Qwen3-TTS"</span>
                </div>
                <VoiceCloneWizard compact_id="settings" />
            </section>

            // ---- Home Media Servers (Plex, Jellyfin, Emby, ABS, Kavita, Komga) ----
            <section class="card col-12 stack">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 class="panel-title heading-with-tip">
                            {move || state.tr("settings.media_servers")}
                            <HelpTip term="Plex" />
                            <HelpTip term="Jellyfin" />
                            <HelpTip term="Emby" />
                            <HelpTip term="ABS" />
                            <HelpTip term="Kavita" />
                            <HelpTip term="Komga" />
                        </h2>
                        <span class="subtle">"Mirror audiobook & e-book progress with two-way timestamp sync and NFO exports."</span>
                    </div>
                    <button type="button" class="btn btn-sm" on:click=move |_| load_media_servers()>"↻ Refresh"</button>
                </div>
                <p class="simple-hint">
                    "Connect your home media server to keep listening and reading progress aligned across apps. API keys are masked after saving for privacy."
                </p>

                <form class="stack" on:submit=on_add_media_server>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="ms-name">"Server Name"</label>
                            <input
                                id="ms-name"
                                class="input"
                                type="text"
                                placeholder="e.g. Living Room Jellyfin"
                                prop:value=ms_name
                                on:input=move |ev| ms_name.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="ms-kind">"Server Type"</label>
                            <select
                                id="ms-kind"
                                class="select"
                                prop:value=ms_kind
                                on:change=move |ev| ms_kind.set(event_target_value(&ev))
                            >
                                {MEDIA_SERVER_KINDS.iter().map(|(k, label)| view! {
                                    <option value=*k>{*label}</option>
                                }).collect_view()}
                            </select>
                        </div>
                        <div class="field">
                            <label for="ms-sync-dir" class="sr-label-inline">
                                "Sync Direction"
                                <HelpTip term="Two-Way Sync" />
                            </label>
                            <select
                                id="ms-sync-dir"
                                class="select"
                                prop:value=ms_sync_dir
                                on:change=move |ev| ms_sync_dir.set(event_target_value(&ev))
                            >
                                <option value="two_way">"Two-Way Sync (Newest Wins)"</option>
                                <option value="pull_only">"Pull Only (Read-Only)"</option>
                                <option value="push_only">"Push Only (Mirror Out)"</option>
                            </select>
                        </div>
                        <div class="field">
                            <label for="ms-url">"Server URL"</label>
                            <input
                                id="ms-url"
                                class="input mono"
                                type="url"
                                placeholder="http://192.168.1.50:8096"
                                prop:value=ms_url
                                on:input=move |ev| ms_url.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="ms-token" class="sr-label-inline">
                                "API Key / Token"
                                <HelpTip term="API Key" />
                            </label>
                            <input
                                id="ms-token"
                                class="input mono"
                                type="password"
                                placeholder="Paste API key or Plex token"
                                prop:value=ms_token
                                on:input=move |ev| ms_token.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="ms-user-id">"User ID (optional, Jellyfin/Emby)"</label>
                            <input
                                id="ms-user-id"
                                class="input mono"
                                type="text"
                                placeholder="Optional remote user ID"
                                prop:value=ms_user_id
                                on:input=move |ev| ms_user_id.set(event_target_value(&ev))
                            />
                        </div>
                    </div>
                    <div>
                        <button type="submit" class="btn btn-primary btn-sm" disabled=ms_busy>
                            {move || if ms_busy.get() { "Adding…" } else { "+ Add Media Server" }}
                        </button>
                    </div>
                </form>

                <Show
                    when=move || !media_servers.get().is_empty()
                    fallback=move || view! { <p class="subtle" style="margin:0;">"No home media servers connected yet."</p> }
                >
                    <div class="stack" style="gap:8px;">
                        <For
                            each=move || media_servers.get()
                            key=|s| s.id.clone()
                            children=move |srv| {
                                let id_test = srv.id.clone();
                                let id_items = srv.id.clone();
                                let id_sync = srv.id.clone();
                                let id_nfo = srv.id.clone();
                                let id_del = srv.id.clone();
                                let name_items = srv.name.clone();
                                view! {
                                    <div class="media-server-row">
                                        <div class="stack" style="gap:2px;min-width:0;">
                                            <div class="row" style="gap:6px;flex-wrap:wrap;">
                                                <strong>{srv.name.clone()}</strong>
                                                <span class="badge badge-info">{srv.kind.clone()}</span>
                                                <span class="badge badge-accent">{srv.sync_direction.clone()}</span>
                                            </div>
                                            <span class="subtle mono" style="font-size:0.78rem;">
                                                {format!("{} · Token: {}", srv.base_url, if srv.has_token { srv.api_token_preview.as_str() } else { "none" })}
                                            </span>
                                        </div>
                                        <div class="row" style="gap:4px;flex-wrap:wrap;">
                                            <button type="button" class="btn btn-sm" on:click=move |_| {
                                                let client = state.client();
                                                let sid = id_test.clone();
                                                spawn_local(async move {
                                                    match client.test_media_server(&sid).await {
                                                        Ok(p) => state.push_toast(format!("Test {}: {}", if p.ok { "OK" } else { "failed" }, p.server_name), if p.ok { ToastKind::Ok } else { ToastKind::Error }),
                                                        Err(e) => state.push_toast(format!("Test failed: {e}"), ToastKind::Error),
                                                    }
                                                });
                                            }>"Test"</button>
                                            <button type="button" class="btn btn-sm" on:click=move |_| {
                                                let client = state.client();
                                                let sid = id_items.clone();
                                                let sname = name_items.clone();
                                                spawn_local(async move {
                                                    match client.list_media_server_items(&sid).await {
                                                        Ok(r) => ms_items.set(Some((sname, r.items))),
                                                        Err(e) => state.push_toast(format!("Browse failed: {e}"), ToastKind::Error),
                                                    }
                                                });
                                            }>"Browse Items"</button>
                                            <button type="button" class="btn btn-primary btn-sm" on:click=move |_| {
                                                let client = state.client();
                                                let sid = id_sync.clone();
                                                spawn_local(async move {
                                                    match client.sync_media_server(&sid, &MediaSyncRequestDto { direction: None }).await {
                                                        Ok(rep) => state.push_toast(format!("Synced: {} matched, {} pulled, {} pushed", rep.matched, rep.pulled, rep.pushed), ToastKind::Ok),
                                                        Err(e) => state.push_toast(format!("Sync failed: {e}"), ToastKind::Error),
                                                    }
                                                });
                                            }>"Sync Now"</button>
                                            <span class="sr-label-inline">
                                                <button type="button" class="btn btn-sm" on:click=move |_| {
                                                    let client = state.client();
                                                    let sid = id_nfo.clone();
                                                    spawn_local(async move {
                                                        match client.export_media_server_nfo(&sid, &ExportNfoRequestDto::default()).await {
                                                            Ok(rep) => state.push_toast(format!("Exported NFO for {} book(s)", rep.exported_books), ToastKind::Ok),
                                                            Err(e) => state.push_toast(format!("NFO export failed: {e}"), ToastKind::Error),
                                                        }
                                                    });
                                                }>"Export NFO"</button>
                                                <HelpTip term="NFO" />
                                            </span>
                                            <button type="button" class="btn btn-danger btn-sm" on:click=move |_| {
                                                let client = state.client();
                                                let sid = id_del.clone();
                                                spawn_local(async move {
                                                    if client.delete_media_server(&sid).await.is_ok() {
                                                        load_media_servers();
                                                    }
                                                });
                                            }>"Remove"</button>
                                        </div>
                                    </div>
                                }
                            }
                        />
                    </div>
                </Show>

                <Show when=move || ms_items.get().is_some()>
                    {move || ms_items.get().map(|(sname, items)| view! {
                        <div class="card stack" style="padding:10px;background:var(--bg-elev);">
                            <div class="row-between">
                                <strong>{format!("Remote Items — {sname} ({})", items.len())}</strong>
                                <button type="button" class="btn btn-ghost btn-sm" on:click=move |_| ms_items.set(None)>"×"</button>
                            </div>
                            <div class="stack" style="max-height:180px;overflow-y:auto;gap:4px;">
                                {items.into_iter().take(40).map(|it| view! {
                                    <div class="row-between" style="font-size:0.82rem;">
                                        <span>{it.title}</span>
                                        <span class="subtle">{it.progress_pct.map(|p| format!("{p:.0}%")).unwrap_or_else(|| it.media_kind)}</span>
                                    </div>
                                }).collect_view()}
                            </div>
                        </div>
                    })}
                </Show>
            </section>

            // ---- Global Language & Gemini Translation Panel ----
            <section class="card col-12 stack">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 class="panel-title heading-with-tip">
                            "Global Language & Gemini Translation"
                            <HelpTip term="Gemini Translation" />
                            <HelpTip term="RTL" />
                            <HelpTip term="Cantillation" />
                            <HelpTip term="Furigana" />
                            <HelpTip term="Tonal Script" />
                        </h2>
                        <span class="subtle">
                            {format!("{total_langs} languages · {coverage_pct:.2}% world population coverage")}
                        </span>
                    </div>
                    <span class="badge badge-ok">{format!("{coverage_pct:.2}% World Coverage")}</span>
                </div>
                <p class="simple-hint">
                    "Pick any language to update menus, right-to-left layout, and typography fonts automatically. Hebrew cantillation, Arabic harakat, Vietnamese tones, and Japanese furigana all render clearly."
                </p>
                <div class="form-grid-2">
                    <div class="field">
                        <label for="settings-gemini-model">{move || state.tr("settings.translation_model")}</label>
                        <select
                            id="settings-gemini-model"
                            class="select"
                            prop:value=gemini_model
                            on:change=move |ev| {
                                let v = event_target_value(&ev);
                                crate::state::save_storage("calibre_web_gemini_model", &v);
                                gemini_model.set(v);
                            }
                        >
                            {RECOMMENDED_GEMINI_MODELS.iter().map(|m| {
                                let label = if *m == DEFAULT_GEMINI_TRANSLATION_MODEL {
                                    format!("{m} (Default)")
                                } else {
                                    format!("{m} (Option)")
                                };
                                view! { <option value=*m>{label}</option> }
                            }).collect_view()}
                        </select>
                        <span class="subtle">"Default: gemini-4-neon · Alternate: gemini-4-helium"</span>
                    </div>
                    <div class="field">
                        <span style="font-size:0.84rem;font-weight:600;">"Active Script Capabilities"</span>
                        <div class="row" style="gap:6px;flex-wrap:wrap;min-height:38px;align-items:center;">
                            <span class="lang-badge rtl">"RTL (AR/HE/FA/UR/SYR)"</span>
                            <span class="lang-badge semitic">"Semitic Niqqud/Cantillation"</span>
                            <span class="lang-badge tonal">"Tonal (VI/YO/ZH/TH)"</span>
                            <span class="lang-badge ruby">"Ruby / Furigana (JA/ZH)"</span>
                        </div>
                    </div>
                </div>
                <LanguagePicker compact=false />
            </section>

            // ---- AI, Cover Generation Backend & VRAM Residency Policy ----
            <section class="card col-12 stack">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 class="panel-title heading-with-tip">
                            "Hybrid Execution, Cover Studio & VRAM Policy"
                            <HelpTip term="VRAM" />
                            <HelpTip term="LLM" />
                        </h2>
                        <span class="subtle">
                            "Shared UX surface across Desktop, Web WASM, and Android/iOS Tauri shells."
                        </span>
                    </div>
                    <div class="row">
                        <button type="button" class="btn btn-sm" on:click=on_apply_4090_preset>
                            "⚡ RTX 4090 · Qwen4 Uncensored (22.5 GB)"
                        </button>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=move || saving_ai.get()
                            on:click=on_save_ai_policy
                        >
                            {move || if saving_ai.get() { "Saving…" } else { "Save AI & VRAM Policy" }}
                        </button>
                    </div>
                </div>
                <p class="simple-hint">
                    "Choose how AI models use your graphics card (VRAM) and which backend creates book cover artwork. Defaults work well on most machines."
                </p>

                <div class="form-grid-3">
                    <div class="field">
                        <label for="settings-hybrid-mode" class="sr-label-inline">
                            "Hybrid Execution Mode"
                            <HelpTip term="WASM" />
                        </label>
                        <select
                            id="settings-hybrid-mode"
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

                    <div class="field">
                        <label for="settings-llm-director" class="sr-label-inline">
                            "LLM Director Preset"
                            <HelpTip term="LLM" />
                            <HelpTip term="Ollama" />
                        </label>
                        <select
                            id="settings-llm-director"
                            class="select"
                            prop:value=move || {
                                let d = ai_config.get().llm_director;
                                if is_qwen4_uncensored_selected(&d) {
                                    "qwen4".to_string()
                                } else {
                                    match d {
                                        LlmDirectorChoice::Qwen4 => "qwen4".to_string(),
                                        LlmDirectorChoice::Qwen3_8_27B => "qwen3_8_27b".to_string(),
                                        LlmDirectorChoice::LocalGguf => "local_gguf".to_string(),
                                        LlmDirectorChoice::Custom(tag) if tag == QWEN4_OLLAMA_TAG => {
                                            "qwen4_standard".to_string()
                                        }
                                        LlmDirectorChoice::Custom(_) => "custom".to_string(),
                                    }
                                }
                            }
                            on:change=move |ev| {
                                let next = match event_target_value(&ev).as_str() {
                                    "qwen4" | "qwen4_uncensored" => LlmDirectorChoice::Qwen4,
                                    "qwen4_standard" => LlmDirectorChoice::Custom(QWEN4_OLLAMA_TAG.to_string()),
                                    "qwen3_8_27b" => LlmDirectorChoice::Qwen3_8_27B,
                                    "local_gguf" => LlmDirectorChoice::LocalGguf,
                                    _ => LlmDirectorChoice::Qwen4,
                                };
                                ai_config.update(|c| c.llm_director = next);
                            }
                        >
                            <option value="qwen4">"Qwen4 35B-A3B Uncensored (128K, 24 GB VRAM)"</option>
                            <option value="qwen4_standard">"Qwen4 35B-A3B (Ollama)"</option>
                            <option value="qwen3_8_27b">"Qwen3.8 27B (Ollama)"</option>
                            <option value="local_gguf">"Local GGUF"</option>
                        </select>
                        <span class="subtle mono">
                            {move || ai_config.get().llm_director.ollama_tag().unwrap_or("local-gguf").to_string()}
                        </span>
                    </div>

                    <div class="field">
                        <label for="settings-cover-backend" class="sr-label-inline">
                            "Cover Generation Backend"
                            <HelpTip term="Local Diffusion" />
                            <HelpTip term="SVG Cover Art" />
                        </label>
                        <select
                            id="settings-cover-backend"
                            class="select"
                            prop:value=move || ai_config.get().cover_gen_backend.as_str().to_string()
                            on:change=move |ev| {
                                if let Ok(b) = event_target_value(&ev).parse::<CoverGenBackendChoice>() {
                                    ai_config.update(|c| c.cover_gen_backend = b);
                                }
                            }
                        >
                            <option value="auto">"Auto (Best Available)"</option>
                            <option value="local_diffusion">"Local Diffusion (FLUX.1-schnell / Z-Image-Turbo)"</option>
                            <option value="llm_svg">"Qwen4 SVG Art (Vector)"</option>
                            <option value="procedural">"Editorial (Procedural Instant)"</option>
                        </select>
                    </div>

                    <div class="field">
                        <label for="settings-vram-mode" class="sr-label-inline">
                            "VRAM Residency Policy"
                            <HelpTip term="VRAM" />
                        </label>
                        <select
                            id="settings-vram-mode"
                            class="select"
                            prop:value=move || vram_policy_mode_key(ai_config.get().vram_policy).to_string()
                            on:change=move |ev| {
                                let current = ai_config.get_untracked().vram_policy;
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
                                ai_config.update(|c| c.vram_policy = next);
                            }
                        >
                            <option value="phase_grouped">"Phase-Grouped (24 GB RTX 4090)"</option>
                            <option value="keep_warm">"Keep Warm (persist across phases)"</option>
                            <option value="evict_after_phase">"Evict After Phase (<= 12 GB GPUs)"</option>
                        </select>
                        <span class="subtle">{move || vram_policy_summary(ai_config.get().vram_policy)}</span>
                    </div>

                    <div class="field">
                        <label for="settings-vram-budget">"VRAM Budget (MiB)"</label>
                        <input
                            id="settings-vram-budget"
                            class="input mono"
                            type="number"
                            min="4096"
                            max="98304"
                            step="500"
                            disabled=move || !matches!(ai_config.get().vram_policy, VramResidencyPolicy::PhaseGrouped { .. })
                            prop:value=move || match ai_config.get().vram_policy {
                                VramResidencyPolicy::PhaseGrouped { vram_budget_mb, .. } => vram_budget_mb.to_string(),
                                _ => DEFAULT_VRAM_BUDGET_MB.to_string(),
                            }
                            on:input=move |ev| {
                                if let Ok(mb) = event_target_value(&ev).parse::<u32>() {
                                    let clamped = mb.clamp(4_096, 98_304);
                                    ai_config.update(|c| {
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
                    </div>

                    <div class="field">
                        <label for="settings-keep-alive">
                            {move || format!(
                                "Keep-Alive (seconds · {})",
                                format_keep_alive(ai_config.get().vram_policy.keep_alive_secs())
                            )}
                        </label>
                        <input
                            id="settings-keep-alive"
                            class="input mono"
                            type="number"
                            min="0"
                            max="86400"
                            step="60"
                            disabled=move || matches!(ai_config.get().vram_policy, VramResidencyPolicy::EvictAfterPhase)
                            prop:value=move || ai_config.get().vram_policy.keep_alive_secs().to_string()
                            on:input=move |ev| {
                                if let Ok(secs) = event_target_value(&ev).parse::<u64>() {
                                    let clamped = secs.min(86_400);
                                    ai_config.update(|c| {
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
                </div>

                // Advanced Endpoints & Model Weights grouped in <details>
                <details>
                    <summary class="subtle" style="cursor:pointer;font-weight:600;">
                        "Advanced Endpoints & ImageGen Weight Catalog (FLUX.1-schnell, Z-Image-Turbo)"
                    </summary>
                    <div class="stack" style="margin-top:10px;">
                        <div class="form-grid-2">
                            <div class="field">
                                <label for="settings-cover-url" class="sr-label-inline">
                                    "Local Diffusion Endpoint URL"
                                    <HelpTip term="Local Diffusion" />
                                </label>
                                <input
                                    id="settings-cover-url"
                                    class="input mono"
                                    type="url"
                                    placeholder="http://127.0.0.1:7860"
                                    prop:value=move || ai_config.get().cover_gen_url.unwrap_or_default()
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        ai_config.update(|c| {
                                            c.cover_gen_url = if v.trim().is_empty() { None } else { Some(v) };
                                        });
                                    }
                                />
                            </div>
                            <div class="field">
                                <label for="settings-design-hf-repo" class="sr-label-inline">
                                    "Design Voice HF Repo"
                                    <HelpTip term="HF Token" />
                                </label>
                                <input
                                    id="settings-design-hf-repo"
                                    class="input mono"
                                    type="text"
                                    prop:value=move || ai_config.get().design_voice_hf_repo
                                    on:input=move |ev| {
                                        let v = event_target_value(&ev);
                                        ai_config.update(|c| c.design_voice_hf_repo = v);
                                    }
                                />
                            </div>
                        </div>

                        <Show when=move || models.get().iter().any(|m| m.spec.kind == ModelKind::ImageGen)>
                            <div class="stack" style="gap:6px;">
                                <h3 style="margin:0;font-size:0.9rem;">"ImageGen Models (Cover Studio)"</h3>
                                <For
                                    each={move || models.get().into_iter().filter(|m| m.spec.kind == ModelKind::ImageGen).collect::<Vec<_>>()}
                                    key=|m| m.spec.id.clone()
                                    children=move |m| view! {
                                        <div class="row-between" style="font-size:0.82rem;padding:6px 10px;border:1px solid var(--border);border-radius:8px;">
                                            <span><strong>{m.spec.display_name}</strong>{format!(" · {} MB ({})", m.spec.approx_size_mb, m.spec.license)}</span>
                                            <span class="badge badge-info">{format!("{:?}", m.state)}</span>
                                        </div>
                                    }
                                />
                            </div>
                        </Show>
                    </div>
                </details>
            </section>

            // ---- OPDS Catalog Feeds ----
            <section class="card col-6 stack">
                <div class="panel-header" style="margin-bottom:0;">
                    <h2 class="panel-title heading-with-tip">
                        "OPDS Catalog Feeds"
                        <HelpTip term="OPDS" />
                    </h2>
                    <span class="badge badge-accent">"1.2 & 2.0"</span>
                </div>
                <p class="subtle" style="margin:0;">
                    "Connect KOReader, Thorium, Panels, or Cantook using HTTP Basic Auth or your active session."
                </p>

                <div class="field">
                    <label for="opds1-root-input">"OPDS 1.2 Root (Atom XML)"</label>
                    <div class="row" style="flex-wrap:nowrap;">
                        <input id="opds1-root-input" class="input mono" readonly=true prop:value=opds1_root />
                        <button type="button" class="btn btn-sm" on:click=move |_| copy_to_clipboard(opds1_root.get(), state, "OPDS 1.2 Root URL")>"Copy"</button>
                    </div>
                </div>
                <div class="field">
                    <label for="opds1-all-input">"OPDS 1.2 All Books"</label>
                    <div class="row" style="flex-wrap:nowrap;">
                        <input id="opds1-all-input" class="input mono" readonly=true prop:value=opds1_all />
                        <button type="button" class="btn btn-sm" on:click=move |_| copy_to_clipboard(opds1_all.get(), state, "OPDS 1.2 All Books URL")>"Copy"</button>
                    </div>
                </div>
                <div class="field">
                    <label for="opds2-root-input">"OPDS 2.0 Root (JSON)"</label>
                    <div class="row" style="flex-wrap:nowrap;">
                        <input id="opds2-root-input" class="input mono" readonly=true prop:value=opds2_root />
                        <button type="button" class="btn btn-sm" on:click=move |_| copy_to_clipboard(opds2_root.get(), state, "OPDS 2.0 Root URL")>"Copy"</button>
                    </div>
                </div>
                <div class="field">
                    <label for="opds2-books-input">"OPDS 2.0 Books Publication Feed"</label>
                    <div class="row" style="flex-wrap:nowrap;">
                        <input id="opds2-books-input" class="input mono" readonly=true prop:value=opds2_books />
                        <button type="button" class="btn btn-sm" on:click=move |_| copy_to_clipboard(opds2_books.get(), state, "OPDS 2.0 Books URL")>"Copy"</button>
                    </div>
                </div>
            </section>

            // ---- Server Connection & Diagnostics ----
            <section id="server-connection" class="card col-6 stack">
                <div class="panel-header" style="margin-bottom:0;">
                    <h2 class="panel-title">"Server Connection & Diagnostics"</h2>
                    <StatusBadge label=Signal::derive(move || health_status.get()) />
                </div>
                <form class="stack" on:submit=on_save_server>
                    <div class="field">
                        <label for="settings-server-url">"Server Base URL"</label>
                        <input
                            id="settings-server-url"
                            class="input mono"
                            type="url"
                            placeholder="Same-origin (empty)"
                            prop:value=server_draft
                            on:input=move |ev| server_draft.set(event_target_value(&ev))
                        />
                        <span class="subtle">"Empty uses the current origin. Mobile Tauri apps store your self-hosted URL here."</span>
                    </div>
                    <div class="row">
                        <button type="submit" class="btn btn-primary btn-sm">"Save & Probe"</button>
                        <button type="button" class="btn btn-sm" on:click=move |_| run_diagnostics()>"Re-check Health"</button>
                    </div>
                </form>

                <hr class="divider" />

                <div class="meta-grid">
                    <span class="meta-key">"Active Transport"</span>
                    <span class="badge badge-info">{tauri_bridge::transport_label()}</span>
                    <span class="meta-key">"Default Voice"</span>
                    <span>{DEFAULT_DESIGN_VOICE_NAME}</span>
                    <span class="meta-key">"GPU Backend"</span>
                    <span class="mono">{move || ai_config.get().gpu_backend.display_name()}</span>
                    <span class="meta-key">"TTS / STT"</span>
                    <span class="mono">{move || {
                        let c = ai_config.get();
                        format!("{} / {}", c.tts_engine.display_name(), c.stt_engine.display_name())
                    }}</span>
                    <span class="meta-key">"LLM Director"</span>
                    <span class="mono">{move || ai_config.get().llm_director.display_name()}</span>
                    <span class="meta-key">"VRAM Policy"</span>
                    <span class="mono">{move || vram_policy_summary(ai_config.get().vram_policy)}</span>
                    <span class="meta-key">"License Gate"</span>
                    <span>{move || ai_config.get().distribution_profile.as_str()}</span>
                </div>
                <Show when=move || !ai_config_loaded.get()>
                    <p class="subtle" style="margin:0;">"Showing local defaults until connected to calibre-server or Tauri IPC."</p>
                </Show>
            </section>

            // ---- Switch from Python Calibre & Full-Database Backup ----
            <section id="migrate-calibre" class="card col-12 stack" aria-labelledby="switchover-backup-heading">
                <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:8px;">
                    <div>
                        <h2 id="switchover-backup-heading" class="panel-title heading-with-tip">
                            "Switch from Python Calibre & Full-Database Backup"
                            <HelpTip term="Full-DB Backup" />
                        </h2>
                        <span class="subtle">
                            "Move safely from desktop Python Calibre, or archive your whole Genesis library into one portable `.calibre-backup.db` file."
                        </span>
                    </div>
                </div>
                <p class="simple-hint">
                    "Everything here is designed to keep your books safe. Scanning is read-only, Safe Copy Migrate leaves your original Calibre folder untouched, and backups check every file with SHA-256 fingerprints."
                </p>

                <div class="genesis-divider" aria-hidden="true">"✦ Migration"</div>

                <div class="genesis-subpanel">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <h3 class="heading-with-tip">
                            "1. Discover & Migrate from Python Calibre"
                            <HelpTip term="Python Calibre Migration" />
                        </h3>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=mig_busy
                            on:click=on_discover_calibre
                        >
                            {move || if mig_busy.get() { "Scanning…" } else { "Scan for Python Calibre Libraries" }}
                        </button>
                    </div>
                    <p class="simple-hint">
                        "Looks inside standard Calibre config files and your home folder without modifying a single byte."
                    </p>
                    <ErrorBanner message=mig_error.into() />

                    <Show when=move || discover_ran.get()>
                        <Show
                            when=move || !discovered_libs.get().is_empty()
                            fallback=move || view! {
                                <div class="subtle">"No Python Calibre libraries were automatically found. You can still type a folder path below."</div>
                            }
                        >
                            <div class="discovered-lib-list" role="list" aria-label="Discovered Python Calibre libraries">
                                <For
                                    each=move || discovered_libs.get()
                                    key=|lib| lib.path.clone()
                                    children=move |lib| {
                                        let path_pick = lib.path.clone();
                                        view! {
                                            <div class="discovered-lib-item" role="listitem">
                                                <div style="min-width:0;flex:1;">
                                                    <div style="font-weight:700;">{lib.name.clone()}</div>
                                                    <div class="mono subtle" style="word-break:break-all;">{lib.path.clone()}</div>
                                                    <div class="subtle">
                                                        {format!(
                                                            "{} book(s) · {} · {} custom column(s) · {} virtual lib(s) · {} saved search(es) · source: {}",
                                                            lib.book_count,
                                                            format_bytes(lib.total_bytes),
                                                            lib.custom_column_count,
                                                            lib.virtual_library_count,
                                                            lib.saved_search_count,
                                                            lib.source_hint
                                                        )}
                                                    </div>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    on:click=move |_| {
                                                        mig_source.set(path_pick.clone());
                                                        announcer.announce_polite("Selected discovered library as migration source");
                                                    }
                                                >"Use as Source"</button>
                                            </div>
                                        }
                                    }
                                />
                            </div>
                        </Show>
                    </Show>

                    <div class="studio-grid" style="gap:10px;">
                        <div class="field col-6">
                            <label for="mig-source-dir">"Source Python Calibre Library Directory"</label>
                            <div class="input-with-browse">
                                <input
                                    id="mig-source-dir"
                                    class="input mono"
                                    type="text"
                                    placeholder="/home/you/Calibre Library"
                                    prop:value=mig_source
                                    on:input=move |ev| mig_source.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=move |_| pick_folder_for_field(mig_source)
                                    >"Browse…"</button>
                                </Show>
                            </div>
                        </div>
                        <div class="field col-6">
                            <label for="mig-target-dir">"Target Genesis Library Directory"</label>
                            <div class="input-with-browse">
                                <input
                                    id="mig-target-dir"
                                    class="input mono"
                                    type="text"
                                    placeholder="/home/you/Genesis Library"
                                    prop:value=mig_target
                                    on:input=move |ev| mig_target.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=move |_| pick_folder_for_field(mig_target)
                                    >"Browse…"</button>
                                </Show>
                            </div>
                        </div>
                        <div class="field col-6">
                            <label for="mig-mode-select" class="sr-label-inline">
                                "Switchover Mode"
                                <HelpTip term="Safe Copy Migrate" />
                            </label>
                            <select
                                id="mig-mode-select"
                                class="select"
                                prop:value=mig_mode
                                on:change=move |ev| mig_mode.set(event_target_value(&ev))
                            >
                                <option value="safe_copy_migrate">"Safe Copy Migrate (Recommended — leaves original untouched!)"</option>
                                <option value="in_place_with_backup">"In-Place With Backup (creates full .calibre-backup.db first)"</option>
                            </select>
                            <span class="simple-hint">
                                "Safe Copy Migrate is the safest option because your original Calibre library stays intact."
                            </span>
                        </div>
                        <div class="field col-6">
                            <label for="mig-backup-dir">"Optional Pre-Migration Backup Directory"</label>
                            <div class="input-with-browse">
                                <input
                                    id="mig-backup-dir"
                                    class="input mono"
                                    type="text"
                                    placeholder="Auto-chosen under Genesis state directory"
                                    prop:value=mig_backup_dir
                                    on:input=move |ev| mig_backup_dir.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=move |_| pick_folder_for_field(mig_backup_dir)
                                    >"Browse…"</button>
                                </Show>
                            </div>
                        </div>
                    </div>

                    <div class="row" style="flex-wrap:wrap;gap:8px;">
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=mig_busy
                            on:click=on_preview_migration
                        >"Preview Migration"</button>
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=mig_busy
                            on:click=on_run_switchover
                        >
                            {move || if mig_busy.get() { "Working…" } else { "Run Switchover" }}
                        </button>
                    </div>

                    <Show when=move || mig_plan.get().is_some()>
                        {move || {
                            let p = mig_plan.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:4px;">
                                    <strong>{format!(
                                        "Preview Plan · {} book(s), {} format(s), {} total · Integrity: {}",
                                        p.book_count,
                                        p.format_count,
                                        format_bytes(p.total_bytes),
                                        if p.integrity_ok { "OK" } else { "Needs attention" }
                                    )}</strong>
                                    <span class="subtle">
                                        {format!("{} custom column(s) detected · {} warning(s)", p.custom_columns.len(), p.warnings.len())}
                                    </span>
                                    {(!p.warnings.is_empty()).then(|| view! {
                                        <ul style="margin:4px 0 0;padding-left:18px;font-size:0.84rem;">
                                            {p.warnings.iter().map(|w| view! { <li>{w.clone()}</li> }).collect_view()}
                                        </ul>
                                    })}
                                </div>
                            }
                        }}
                    </Show>

                    <Show when=move || mig_report.get().is_some()>
                        {move || {
                            let r = mig_report.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:4px;">
                                    <strong>{format!(
                                        "Switchover Complete · Mode: {} · Verified {} book(s)",
                                        r.mode, r.verified_book_count
                                    )}</strong>
                                    <span class="mono subtle">{format!("Target: {}", r.target)}</span>
                                    {r.backup_path.map(|bp| view! {
                                        <span class="mono subtle">{format!("Backup saved to: {bp}")}</span>
                                    })}
                                </div>
                            }
                        }}
                    </Show>
                </div>

                <div class="genesis-divider" aria-hidden="true">"✦ Full-Database Archive"</div>

                <div class="genesis-subpanel">
                    <h3 class="heading-with-tip">
                        "2. Single-File Full-Database Backup (.calibre-backup.db)"
                        <HelpTip term="Deduplication" />
                    </h3>
                    <p class="simple-hint">
                        "Bundles your database, every book file, covers, optional Whispersync state, and cloned voices into one deduplicated SQLite file."
                    </p>
                    <ErrorBanner message=bkp_error.into() />

                    <div class="studio-grid" style="gap:10px;">
                        <div class="field col-6">
                            <label for="bkp-out-path">"Optional Output Path on Server"</label>
                            <input
                                id="bkp-out-path"
                                class="input mono"
                                type="text"
                                placeholder="Leave blank for automatic timestamped path"
                                prop:value=bkp_out_path
                                on:input=move |ev| bkp_out_path.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field col-6">
                            <label for="bkp-notes">"Optional Backup Notes"</label>
                            <input
                                id="bkp-notes"
                                class="input"
                                type="text"
                                placeholder="e.g., Before upgrading or moving computers"
                                prop:value=bkp_notes
                                on:input=move |ev| bkp_notes.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="col-12 row" style="flex-wrap:wrap;gap:16px;">
                            <label for="bkp-include-state" class="row" style="gap:6px;cursor:pointer;">
                                <input
                                    id="bkp-include-state"
                                    type="checkbox"
                                    prop:checked=bkp_include_state
                                    on:change=move |ev| bkp_include_state.set(event_target_checked(&ev))
                                />
                                <span>"Include Whispersync State"</span>
                            </label>
                            <label for="bkp-include-voices" class="row" style="gap:6px;cursor:pointer;">
                                <input
                                    id="bkp-include-voices"
                                    type="checkbox"
                                    prop:checked=bkp_include_voices
                                    on:change=move |ev| bkp_include_voices.set(event_target_checked(&ev))
                                />
                                <span>"Include Cloned Voices"</span>
                            </label>
                        </div>
                    </div>

                    <div class="row" style="flex-wrap:wrap;gap:8px;">
                        <button
                            type="button"
                            class="btn btn-primary btn-sm"
                            disabled=bkp_busy
                            on:click=on_create_backup
                        >"Create Full Single-File Backup (.calibre-backup.db)"</button>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=bkp_busy
                            on:click=on_download_backup
                        >"⬇ Download Backup File"</button>
                    </div>

                    <Show when=move || bkp_created.get().is_some()>
                        {move || {
                            let rep = bkp_created.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:3px;">
                                    <strong>{format!("Backup Saved · {}", rep.backup_path)}</strong>
                                    <span class="subtle">{format!(
                                        "{} book(s) · {} file(s) ({} unique blob(s)) · {} stored · Saved by dedup: {}",
                                        rep.summary.book_count,
                                        rep.summary.file_count,
                                        rep.summary.unique_blob_count,
                                        format_bytes(rep.summary.stored_bytes),
                                        format_bytes(rep.summary.dedup_saved_bytes)
                                    )}</span>
                                </div>
                            }
                        }}
                    </Show>

                    <hr class="divider" />

                    <h3 class="heading-with-tip">
                        "3. Inspect, Verify & Restore a Backup"
                        <HelpTip term="SHA-256 Verification" />
                    </h3>
                    <p class="simple-hint">
                        "Verify checks SQLite integrity and every SHA-256 file fingerprint. Restore unpacks the archive into your chosen library folder."
                    </p>

                    <div class="studio-grid" style="gap:10px;">
                        <div class="field col-12">
                            <label for="bkp-path-input">"Backup File Path (.calibre-backup.db)"</label>
                            <div class="input-with-browse">
                                <input
                                    id="bkp-path-input"
                                    class="input mono"
                                    type="text"
                                    placeholder="/path/to/genesis-backup.calibre-backup.db"
                                    prop:value=bkp_path_input
                                    on:input=move |ev| bkp_path_input.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=on_pick_backup_save_path
                                    >"Save As…"</button>
                                </Show>
                            </div>
                        </div>
                        <div class="field col-6">
                            <label for="bkp-restore-lib-dir">"Restore Target Library Directory"</label>
                            <div class="input-with-browse">
                                <input
                                    id="bkp-restore-lib-dir"
                                    class="input mono"
                                    type="text"
                                    placeholder="/path/to/restored-library"
                                    prop:value=bkp_restore_lib_dir
                                    on:input=move |ev| bkp_restore_lib_dir.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=move |_| pick_folder_for_field(bkp_restore_lib_dir)
                                    >"Browse…"</button>
                                </Show>
                            </div>
                        </div>
                        <div class="field col-6">
                            <label for="bkp-restore-state-dir">"Optional Restore State Directory"</label>
                            <div class="input-with-browse">
                                <input
                                    id="bkp-restore-state-dir"
                                    class="input mono"
                                    type="text"
                                    placeholder="Leave blank to skip or use default"
                                    prop:value=bkp_restore_state_dir
                                    on:input=move |ev| bkp_restore_state_dir.set(event_target_value(&ev))
                                />
                                <Show when=move || state.is_desktop_runtime.get()>
                                    <button
                                        type="button"
                                        class="btn btn-sm"
                                        disabled=desktop_busy
                                        on:click=move |_| pick_folder_for_field(bkp_restore_state_dir)
                                    >"Browse…"</button>
                                </Show>
                            </div>
                        </div>
                        <div class="col-12">
                            <label for="bkp-restore-overwrite" class="row" style="gap:6px;cursor:pointer;">
                                <input
                                    id="bkp-restore-overwrite"
                                    type="checkbox"
                                    prop:checked=bkp_restore_overwrite
                                    on:change=move |ev| bkp_restore_overwrite.set(event_target_checked(&ev))
                                />
                                <span>"Allow overwriting existing files in target directory"</span>
                            </label>
                        </div>
                    </div>

                    <div class="row" style="flex-wrap:wrap;gap:8px;">
                        <button type="button" class="btn btn-sm" disabled=bkp_busy on:click=on_inspect_backup>"Inspect Backup"</button>
                        <button type="button" class="btn btn-sm" disabled=bkp_busy on:click=on_verify_backup>"Verify Backup Integrity"</button>
                        <button type="button" class="btn btn-primary btn-sm" disabled=bkp_busy on:click=on_restore_backup>"Restore from Backup DB"</button>
                    </div>

                    <Show when=move || bkp_inspected.get().is_some()>
                        {move || {
                            let s = bkp_inspected.get().unwrap_or_default();
                            view! {
                                <div class="meta-grid" role="region" aria-label="Backup summary">
                                    <span class="meta-key">"Created / Schema"</span>
                                    <span class="mono">{format!("{} (v{})", s.created_at, s.schema_version)}</span>
                                    <span class="meta-key">"Contents"</span>
                                    <span>{format!(
                                        "{} book(s) · {} file(s) · {} unique blob(s)",
                                        s.book_count, s.file_count, s.unique_blob_count
                                    )}</span>
                                    <span class="meta-key">"Sizes"</span>
                                    <span>{format!(
                                        "{} uncompressed → {} stored (dedup saved {})",
                                        format_bytes(s.uncompressed_bytes),
                                        format_bytes(s.stored_bytes),
                                        format_bytes(s.dedup_saved_bytes)
                                    )}</span>
                                    <span class="meta-key">"Includes"</span>
                                    <span>{format!(
                                        "State: {} · Cloned Voices: {}",
                                        if s.includes_state { "yes" } else { "no" },
                                        if s.includes_voices { "yes" } else { "no" }
                                    )}</span>
                                    <span class="meta-key">"Manifest SHA-256"</span>
                                    <span class="mono" style="word-break:break-all;">{s.manifest_sha256}</span>
                                </div>
                            }
                        }}
                    </Show>

                    <Show when=move || bkp_verify.get().is_some()>
                        {move || {
                            let v = bkp_verify.get().unwrap_or_default();
                            let cls = if v.ok { "banner banner-ok" } else { "banner banner-error" };
                            view! {
                                <div class=cls role="status" style="flex-direction:column;align-items:flex-start;gap:4px;">
                                    <strong>{if v.ok { "Backup Integrity Verified (OK)" } else { "Backup Integrity Check Failed" }}</strong>
                                    <span class="subtle">{format!(
                                        "SQLite integrity: {} · Manifest: {} · Checked {} blob(s), {} file(s)",
                                        if v.integrity_ok { "OK" } else { "FAIL" },
                                        if v.manifest_ok { "OK" } else { "FAIL" },
                                        v.blobs_checked,
                                        v.files_checked
                                    )}</span>
                                    {(!v.errors.is_empty()).then(|| view! {
                                        <ul style="margin:4px 0 0;padding-left:18px;font-size:0.84rem;">
                                            {v.errors.iter().map(|err| view! { <li>{err.clone()}</li> }).collect_view()}
                                        </ul>
                                    })}
                                </div>
                            }
                        }}
                    </Show>

                    <Show when=move || bkp_restored.get().is_some()>
                        {move || {
                            let r = bkp_restored.get().unwrap_or_default();
                            view! {
                                <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:3px;">
                                    <strong>{format!(
                                        "Restore Complete · {} file(s) ({}) · {} book(s) verified",
                                        r.restored_files,
                                        format_bytes(r.restored_bytes),
                                        r.verified_book_count
                                    )}</strong>
                                    <span class="mono subtle">{format!("Restored library: {}", r.restored_library_dir)}</span>
                                    {r.restored_state_dir.map(|sd| view! {
                                        <span class="mono subtle">{format!("Restored state: {sd}")}</span>
                                    })}
                                </div>
                            }
                        }}
                    </Show>
                </div>
            </section>

            <MihonLocalImportPanel />

            // ---- Appearance & Session ----
            <section class="card col-6 stack">
                <h2 class="panel-title">"Appearance"</h2>
                <div class="row">
                    <button
                        type="button"
                        class=move || if state.theme.get() == "dark" { "btn btn-primary btn-sm" } else { "btn btn-sm" }
                        on:click=move |_| state.set_theme("dark")
                    >"☾ Eternal Page (Dark)"</button>
                    <button
                        type="button"
                        class=move || if state.theme.get() == "light" { "btn btn-primary btn-sm" } else { "btn btn-sm" }
                        on:click=move |_| state.set_theme("light")
                    >"☀ Amphoreus Parchment (Light)"</button>
                </div>
            </section>

            <section class="card col-6 stack">
                <Show
                    when=move || !state.is_zero_login_local()
                    fallback=move || view! {
                        <h2 class="panel-title">"Local Library Mode"</h2>
                        <div class="meta-grid meta-grid-wide">
                            <span class="meta-key">"Authentication"</span>
                            <span class="badge badge-ok">"Zero-login Local Desktop"</span>
                            <span class="meta-key">"Remote Server"</span>
                            <span class="mono">
                                {move || {
                                    let url = state.server_url.get();
                                    if url.trim().is_empty() {
                                        "Not connected".to_string()
                                    } else {
                                        url
                                    }
                                }}
                            </span>
                        </div>
                        <p class="simple-hint" style="margin:0;">
                            "Your books live directly on this computer with no sign-in required. Connect to a self-hosted Genesis server any time."
                        </p>
                        <div class="row mt-1">
                            <a href="#server-connection" class="btn btn-sm">"Connect Remote Server…"</a>
                        </div>
                    }
                >
                    <h2 class="panel-title">"Session & Auth"</h2>
                    <div class="meta-grid">
                        <span class="meta-key">"User"</span>
                        <span>{move || state.user.get().map(|u| u.username).unwrap_or_else(|| "Guest".to_string())}</span>
                        <span class="meta-key">"Role"</span>
                        <span>{move || state.user.get().map(|u| u.role).unwrap_or_else(|| "—".to_string())}</span>
                        <span class="meta-key">"Bearer Token"</span>
                        <span class="mono">{move || if state.token.get().is_some() { "stored in localStorage" } else { "cookie / none" }}</span>
                    </div>
                    <div class="row mt-1">
                        <button type="button" class="btn btn-danger btn-sm" on:click=on_logout.clone()>"Sign Out & Revoke Session"</button>
                    </div>
                </Show>
            </section>

            // ---- About & Elysian Stack ----
            <section class="card col-12 stack elysian-about-card" aria-labelledby="about-genesis-heading">
                <div class="row-between" style="flex-wrap:wrap;gap:10px;align-items:center;">
                    <div>
                        <h2 id="about-genesis-heading" class="panel-title">"About Genesis"</h2>
                        <div class="subtle">
                            "Part of the "
                            <a
                                href="https://github.com/tyler274/genesis"
                                target="_blank"
                                rel="noopener noreferrer"
                                class="elysian-stack-link"
                            >"Elysian Stack"</a>
                            " · Powered by "
                            <a
                                href="https://github.com/tyler274/voicebox-rs"
                                target="_blank"
                                rel="noopener noreferrer"
                                class="elysian-stack-link"
                            >"voicebox-rs"</a>
                        </div>
                    </div>
                    <div class="row" style="gap:8px;flex-wrap:wrap;">
                        <a
                            href="https://github.com/tyler274/genesis"
                            target="_blank"
                            rel="noopener noreferrer"
                            class="btn btn-sm"
                        >"GitHub: genesis"</a>
                        <a
                            href="https://github.com/tyler274/voicebox-rs"
                            target="_blank"
                            rel="noopener noreferrer"
                            class="btn btn-sm"
                        >"GitHub: voicebox-rs"</a>
                    </div>
                </div>
            </section>
        </div>
    }
}

// =============================================================================
// Calibre 9.17 Preferences Center — Shared Client DTOs & gloo-net Helpers
// (Matched exactly to crates/calibre-db/src/prefs_schema.rs and prefs_api.rs)
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AutomergePolicyDto {
    #[default]
    Ignore,
    Overwrite,
    NewRecord,
}

impl AutomergePolicyDto {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Overwrite => "overwrite",
            Self::NewRecord => "new_record",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "overwrite" => Self::Overwrite,
            "new_record" => Self::NewRecord,
            _ => Self::Ignore,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MetadataManagementDto {
    #[default]
    Manual,
    Automatic,
}

impl MetadataManagementDto {
    fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Automatic => "automatic",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        if s == "automatic" {
            Self::Automatic
        } else {
            Self::Manual
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PageSetupProfileDto {
    #[default]
    Default,
    Kindle,
    Kobo,
    Ipad,
    Tablet,
}

impl PageSetupProfileDto {
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Kindle => "kindle",
            Self::Kobo => "kobo",
            Self::Ipad => "ipad",
            Self::Tablet => "tablet",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "kindle" => Self::Kindle,
            "kobo" => Self::Kobo,
            "ipad" => Self::Ipad,
            "tablet" => Self::Tablet,
            _ => Self::Default,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorRuleOperatorDto {
    #[default]
    Equals,
    NotEquals,
    Contains,
    StartsWith,
    EndsWith,
    GreaterThan,
    LessThan,
    IsEmpty,
    NotEmpty,
    Regex,
}

impl ColorRuleOperatorDto {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Equals => "equals",
            Self::NotEquals => "not_equals",
            Self::Contains => "contains",
            Self::StartsWith => "starts_with",
            Self::EndsWith => "ends_with",
            Self::GreaterThan => "greater_than",
            Self::LessThan => "less_than",
            Self::IsEmpty => "is_empty",
            Self::NotEmpty => "not_empty",
            Self::Regex => "regex",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "not_equals" => Self::NotEquals,
            "contains" => Self::Contains,
            "starts_with" => Self::StartsWith,
            "ends_with" => Self::EndsWith,
            "greater_than" => Self::GreaterThan,
            "less_than" => Self::LessThan,
            "is_empty" => Self::IsEmpty,
            "not_empty" => Self::NotEmpty,
            "regex" => Self::Regex,
            _ => Self::Equals,
        }
    }

    const ALL: &'static [(Self, &'static str)] = &[
        (Self::Equals, "Equals"),
        (Self::NotEquals, "Not equals"),
        (Self::Contains, "Contains"),
        (Self::StartsWith, "Starts with"),
        (Self::EndsWith, "Ends with"),
        (Self::GreaterThan, "Greater than"),
        (Self::LessThan, "Less than"),
        (Self::IsEmpty, "Is empty"),
        (Self::NotEmpty, "Not empty"),
        (Self::Regex, "Regex"),
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AddingPreferencesDto {
    pub automerge_policy: AutomergePolicyDto,
    pub filename_regex: String,
    pub auto_add_tags: Vec<String>,
    pub read_metadata_from_file: bool,
}

impl Default for AddingPreferencesDto {
    fn default() -> Self {
        Self {
            automerge_policy: AutomergePolicyDto::Ignore,
            filename_regex: r"^(?P<title>.+) - (?P<author>[^_]+)$".to_string(),
            auto_add_tags: Vec::new(),
            read_metadata_from_file: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavingPreferencesDto {
    pub save_template: String,
    pub ascii_filenames: bool,
    pub write_opf_sidecar: bool,
    pub save_cover_separately: bool,
    pub replace_whitespace: bool,
}

impl Default for SavingPreferencesDto {
    fn default() -> Self {
        Self {
            save_template: "{author_sort}/{title}/{title} - {authors}".to_string(),
            ascii_filenames: false,
            write_opf_sidecar: true,
            save_cover_separately: true,
            replace_whitespace: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SendingPreferencesDto {
    pub device_save_template: String,
    pub metadata_management: MetadataManagementDto,
}

impl Default for SendingPreferencesDto {
    fn default() -> Self {
        Self {
            device_save_template: "{author_sort}/{title} - {authors}".to_string(),
            metadata_management: MetadataManagementDto::Manual,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ConversionPreferencesDto {
    pub default_output_format: String,
    pub base_font_size: f64,
    pub smarten_punctuation: bool,
    pub heuristic_processing: bool,
    pub page_setup_profile: PageSetupProfileDto,
    pub extra_css: String,
}

impl Default for ConversionPreferencesDto {
    fn default() -> Self {
        Self {
            default_output_format: "EPUB".to_string(),
            base_font_size: 12.0,
            smarten_punctuation: false,
            heuristic_processing: false,
            page_setup_profile: PageSetupProfileDto::Default,
            extra_css: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct PlugboardRuleDto {
    pub format: String,
    pub device: String,
    pub source_template: String,
    pub destination_field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ColumnColorRuleDto {
    pub id: String,
    pub column: String,
    pub condition_field: String,
    pub operator: ColorRuleOperatorDto,
    pub value: String,
    pub color_hex: String,
    pub icon_name: Option<String>,
}

impl Default for ColumnColorRuleDto {
    fn default() -> Self {
        Self {
            id: String::new(),
            column: String::new(),
            condition_field: "rating".to_string(),
            operator: ColorRuleOperatorDto::GreaterThan,
            value: "7".to_string(),
            color_hex: "#E2BA6F".to_string(),
            icon_name: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct VisibleColumnConfigDto {
    pub key: String,
    pub width: u32,
    pub visible: bool,
}

impl Default for VisibleColumnConfigDto {
    fn default() -> Self {
        Self {
            key: String::new(),
            width: 140,
            visible: true,
        }
    }
}

fn default_visible_columns_dto() -> Vec<VisibleColumnConfigDto> {
    vec![
        VisibleColumnConfigDto {
            key: "title".to_string(),
            width: 280,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "authors".to_string(),
            width: 200,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "series".to_string(),
            width: 160,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "rating".to_string(),
            width: 96,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "tags".to_string(),
            width: 180,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "formats".to_string(),
            width: 110,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "publisher".to_string(),
            width: 140,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "pubdate".to_string(),
            width: 110,
            visible: true,
        },
        VisibleColumnConfigDto {
            key: "timestamp".to_string(),
            width: 120,
            visible: true,
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EmailProfileDto {
    pub id: String,
    pub name: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub use_tls: bool,
    pub username: Option<String>,
    pub password_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    pub has_password: bool,
    pub from_address: String,
    pub recipients: Vec<String>,
}

impl Default for EmailProfileDto {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            smtp_host: String::new(),
            smtp_port: 587,
            use_tls: true,
            username: None,
            password_env: None,
            password: None,
            has_password: false,
            from_address: String::new(),
            recipients: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct EmailDeliveryPreferencesDto {
    pub default_profile: Option<String>,
    pub profiles: Vec<EmailProfileDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct MetadataSourceConfigDto {
    pub id: String,
    pub enabled: bool,
    pub priority: u32,
}

impl Default for MetadataSourceConfigDto {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            priority: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CalibrePreferencesBundleDto {
    pub adding: AddingPreferencesDto,
    pub saving: SavingPreferencesDto,
    pub sending: SendingPreferencesDto,
    pub conversion: ConversionPreferencesDto,
    pub plugboards: Vec<PlugboardRuleDto>,
    pub coloring_rules: Vec<ColumnColorRuleDto>,
    pub visible_columns: Vec<VisibleColumnConfigDto>,
    pub keyboard_shortcuts: BTreeMap<String, String>,
    pub tweaks: BTreeMap<String, Value>,
    pub stored_templates: BTreeMap<String, String>,
    pub email_delivery: EmailDeliveryPreferencesDto,
    pub metadata_sources: Vec<MetadataSourceConfigDto>,
}

impl Default for CalibrePreferencesBundleDto {
    fn default() -> Self {
        Self {
            adding: AddingPreferencesDto::default(),
            saving: SavingPreferencesDto::default(),
            sending: SendingPreferencesDto::default(),
            conversion: ConversionPreferencesDto::default(),
            plugboards: Vec::new(),
            coloring_rules: Vec::new(),
            visible_columns: default_visible_columns_dto(),
            keyboard_shortcuts: BTreeMap::new(),
            tweaks: BTreeMap::new(),
            stored_templates: BTreeMap::new(),
            email_delivery: EmailDeliveryPreferencesDto::default(),
            metadata_sources: Vec::new(),
        }
    }
}

impl CalibrePreferencesBundleDto {
    /// Never retain even masked secret sentinels inside client-side input models.
    fn strip_password_echoes(mut self) -> Self {
        for p in &mut self.email_delivery.profiles {
            p.password = None;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct CustomColumnDto {
    pub id: i64,
    pub label: String,
    pub name: String,
    pub datatype: String,
    pub mark_for_delete: bool,
    pub editable: bool,
    pub display: Value,
    pub is_multiple: bool,
    pub normalized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
struct CustomColumnsListResponseDto {
    columns: Vec<CustomColumnDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct CreateCustomColumnRequestDto {
    label: String,
    name: String,
    datatype: String,
    is_multiple: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default)]
struct DeleteCustomColumnResponseDto {
    deleted: bool,
    label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct PlugboardPreviewRequestDto {
    book_id: i64,
    format: String,
    device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<Vec<PlugboardRuleDto>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct PlugboardPreviewResponseDto {
    book_id: i64,
    format: String,
    device: String,
    applied_rules: usize,
    original: BookRecordDto,
    transformed: BookRecordDto,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct TemplateEvaluateRequestDto {
    book_id: i64,
    template: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stored_templates: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct TemplateEvaluateResponseDto {
    book_id: i64,
    template: String,
    result: String,
}

// --- gloo-net HTTP helpers ---

fn prefs_auth(
    client: &ApiClient,
    req: gloo_net::http::RequestBuilder,
) -> gloo_net::http::RequestBuilder {
    let creds = if client.base_url.is_empty() {
        RequestCredentials::SameOrigin
    } else {
        RequestCredentials::Include
    };
    let req = req.credentials(creds);
    if let Some(token) = &client.token {
        req.header("Authorization", &format!("Bearer {token}"))
    } else {
        req
    }
}

async fn prefs_parse<T: DeserializeOwned>(resp: gloo_net::http::Response) -> Result<T, String> {
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if (200..300).contains(&status) {
        serde_json::from_str::<T>(&text)
            .map_err(|e| format!("Invalid JSON response ({status}): {e}"))
    } else if let Ok(err) = serde_json::from_str::<ErrorResponse>(&text) {
        Err(format!("HTTP {status}: {}", err.error))
    } else if text.trim().is_empty() {
        Err(format!("HTTP {status}"))
    } else {
        Err(format!("HTTP {status}: {text}"))
    }
}

pub(crate) async fn fetch_preferences(
    client: &ApiClient,
) -> Result<CalibrePreferencesBundleDto, String> {
    let resp = prefs_auth(client, Request::get(&client.url("/api/preferences")))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let bundle: CalibrePreferencesBundleDto = prefs_parse(resp).await?;
    Ok(bundle.strip_password_echoes())
}

async fn put_preferences_patch(
    client: &ApiClient,
    patch: &Value,
) -> Result<CalibrePreferencesBundleDto, String> {
    let req = prefs_auth(client, Request::put(&client.url("/api/preferences")))
        .json(patch)
        .map_err(|e| format!("Serialization error: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let bundle: CalibrePreferencesBundleDto = prefs_parse(resp).await?;
    Ok(bundle.strip_password_echoes())
}

async fn reset_preferences_api(client: &ApiClient) -> Result<CalibrePreferencesBundleDto, String> {
    let resp = prefs_auth(client, Request::post(&client.url("/api/preferences/reset")))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let bundle: CalibrePreferencesBundleDto = prefs_parse(resp).await?;
    Ok(bundle.strip_password_echoes())
}

async fn list_custom_columns_api(client: &ApiClient) -> Result<Vec<CustomColumnDto>, String> {
    let resp = prefs_auth(client, Request::get(&client.url("/api/custom-columns")))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    let parsed: CustomColumnsListResponseDto = prefs_parse(resp).await?;
    Ok(parsed.columns)
}

async fn create_custom_column_api(
    client: &ApiClient,
    payload: &CreateCustomColumnRequestDto,
) -> Result<CustomColumnDto, String> {
    let req = prefs_auth(client, Request::post(&client.url("/api/custom-columns")))
        .json(payload)
        .map_err(|e| format!("Serialization error: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    prefs_parse(resp).await
}

async fn delete_custom_column_api(
    client: &ApiClient,
    label: &str,
) -> Result<DeleteCustomColumnResponseDto, String> {
    let encoded = urlencoding::encode(label.trim().trim_start_matches('#'));
    let path = format!("/api/custom-columns/{encoded}");
    let resp = prefs_auth(client, Request::delete(&client.url(&path)))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    prefs_parse(resp).await
}

async fn preview_plugboards_api(
    client: &ApiClient,
    payload: &PlugboardPreviewRequestDto,
) -> Result<PlugboardPreviewResponseDto, String> {
    let req = prefs_auth(client, Request::post(&client.url("/api/plugboards/preview")))
        .json(payload)
        .map_err(|e| format!("Serialization error: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    prefs_parse(resp).await
}

async fn evaluate_template_api(
    client: &ApiClient,
    payload: &TemplateEvaluateRequestDto,
) -> Result<TemplateEvaluateResponseDto, String> {
    let req = prefs_auth(client, Request::post(&client.url("/api/templates/evaluate")))
        .json(payload)
        .map_err(|e| format!("Serialization error: {e}"))?;
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;
    prefs_parse(resp).await
}

// =============================================================================
// Tabbed Calibre 9.17 Preferences Center UI
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrefsTab {
    AddingSaving,
    SendingConversion,
    CustomColumns,
    Plugboards,
    ColumnsColoring,
    ShortcutsTweaks,
    Templates,
    EmailMetadata,
}

impl PrefsTab {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Self::AddingSaving, "adding-saving", "Adding & Saving"),
        (
            Self::SendingConversion,
            "sending-conversion",
            "Sending & Conversion",
        ),
        (Self::CustomColumns, "custom-columns", "Custom Columns"),
        (Self::Plugboards, "plugboards", "Plugboards"),
        (
            Self::ColumnsColoring,
            "columns-coloring",
            "Columns & Coloring",
        ),
        (
            Self::ShortcutsTweaks,
            "shortcuts-tweaks",
            "Shortcuts & Tweaks",
        ),
        (Self::Templates, "templates", "Templates"),
        (
            Self::EmailMetadata,
            "email-metadata",
            "Email & Metadata Sources",
        ),
    ];

    fn id(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(t, _, _)| *t == self)
            .map(|(_, id, _)| *id)
            .unwrap_or("adding-saving")
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|(t, _, _)| *t == self).unwrap_or(0)
    }

    fn from_index(idx: usize) -> Self {
        Self::ALL
            .get(idx % Self::ALL.len())
            .map(|(t, _, _)| *t)
            .unwrap_or(Self::AddingSaving)
    }
}

const CUSTOM_COLUMN_DATATYPES: &[(&str, &str)] = &[
    ("text", "Text"),
    ("bool", "Yes / No (bool)"),
    ("int", "Integer"),
    ("float", "Decimal (float)"),
    ("rating", "Rating (0–10)"),
    ("datetime", "Date / Time"),
    ("comments", "Long Text / Comments"),
    ("series", "Series"),
    ("enumeration", "Enumeration"),
];

const SHORTCUT_ACTION_HINTS: &[(&str, &str, &str)] = &[
    ("focus_search", "Focus library search", "/"),
    ("next_book", "Focus next book", "j"),
    ("prev_book", "Focus previous book", "k"),
    ("quickview", "Toggle Quickview preview", "q"),
    ("open_book", "Open focused book drawer", "Enter"),
    ("command_palette", "Toggle command palette", "Ctrl+k"),
    ("select_all", "Select all visible books", "Ctrl+a"),
    ("toggle_view", "Toggle grid / table view", "v"),
];

const CONVERSION_FORMATS: &[&str] = &["EPUB", "AZW3", "KEPUB", "MOBI", "PDF", "DOCX", "TXT", "CBZ"];

const CONDITION_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("authors", "Authors"),
    ("series", "Series"),
    ("rating", "Rating (0–10)"),
    ("tags", "Tags"),
    ("formats", "Formats"),
    ("publisher", "Publisher"),
    ("pubdate", "Publication Date"),
    ("languages", "Languages"),
    ("comments", "Comments"),
    ("timestamp", "Modified / Added"),
];

fn parse_csv_tags(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let t = part.trim();
        if !t.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}

fn sanitize_hex_for_picker(hex: &str) -> String {
    let h = hex.trim();
    if let Some(digits) = h.strip_prefix('#') {
        if digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return h.to_string();
        }
        if digits.len() == 3 && digits.chars().all(|c| c.is_ascii_hexdigit()) {
            let mut expanded = String::from("#");
            for c in digits.chars() {
                expanded.push(c);
                expanded.push(c);
            }
            return expanded;
        }
    }
    "#E2BA6F".to_string()
}

fn swap_vec_items<T>(vec: &mut [T], idx: usize, delta: isize) {
    let target = idx as isize + delta;
    if target >= 0 && (target as usize) < vec.len() {
        vec.swap(idx, target as usize);
    }
}

fn renumber_source_priorities(sources: &mut [MetadataSourceConfigDto]) {
    for (i, src) in sources.iter_mut().enumerate() {
        src.priority = (i + 1) as u32;
    }
}

fn column_display_name(key: &str) -> String {
    match key {
        "title" => "Title".to_string(),
        "authors" => "Authors".to_string(),
        "series" => "Series".to_string(),
        "rating" => "Rating".to_string(),
        "tags" => "Tags".to_string(),
        "formats" => "Formats".to_string(),
        "publisher" => "Publisher".to_string(),
        "pubdate" => "Pub Date".to_string(),
        "timestamp" => "Modified".to_string(),
        other => other.to_string(),
    }
}

fn focus_prefs_tab(tab: PrefsTab) {
    let id = format!("prefs-tab-{}", tab.id());
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(&id))
        && let Ok(html_el) = el.dyn_into::<web_sys::HtmlElement>()
    {
        let _ = html_el.focus();
    }
}

fn book_diff_rows(orig: &BookRecordDto, tr: &BookRecordDto) -> Vec<(&'static str, String, String, bool)> {
    let orig_authors = orig.authors.join(", ");
    let tr_authors = tr.authors.join(", ");
    let orig_tags = orig.tags.join(", ");
    let tr_tags = tr.tags.join(", ");
    let orig_langs = orig.languages.join(", ");
    let tr_langs = tr.languages.join(", ");
    let orig_series = orig.series.clone().unwrap_or_default();
    let tr_series = tr.series.clone().unwrap_or_default();
    let orig_pub = orig.publisher.clone().unwrap_or_default();
    let tr_pub = tr.publisher.clone().unwrap_or_default();
    let orig_sort = orig.sort.clone().unwrap_or_default();
    let tr_sort = tr.sort.clone().unwrap_or_default();
    let orig_asort = orig.author_sort.clone().unwrap_or_default();
    let tr_asort = tr.author_sort.clone().unwrap_or_default();
    let orig_rating = orig.rating.map(|r| r.to_string()).unwrap_or_default();
    let tr_rating = tr.rating.map(|r| r.to_string()).unwrap_or_default();
    let orig_pubdate = orig.pubdate.clone().unwrap_or_default();
    let tr_pubdate = tr.pubdate.clone().unwrap_or_default();

    let rows = vec![
        ("Title", orig.title.clone(), tr.title.clone()),
        ("Title Sort", orig_sort, tr_sort),
        ("Authors", orig_authors, tr_authors),
        ("Author Sort", orig_asort, tr_asort),
        ("Series", orig_series, tr_series),
        (
            "Series Index",
            format!("{}", orig.series_index),
            format!("{}", tr.series_index),
        ),
        ("Tags", orig_tags, tr_tags),
        ("Publisher", orig_pub, tr_pub),
        ("Rating", orig_rating, tr_rating),
        ("Languages", orig_langs, tr_langs),
        ("Pub Date", orig_pubdate, tr_pubdate),
    ];
    rows.into_iter()
        .map(|(k, a, b)| {
            let changed = a != b;
            (k, a, b, changed)
        })
        .collect()
}

fn build_prefs_patch(
    bundle: &CalibrePreferencesBundleDto,
    tweaks_map: &BTreeMap<String, Value>,
    orig_tweak_keys: &BTreeSet<String>,
    orig_shortcut_keys: &BTreeSet<String>,
    orig_template_keys: &BTreeSet<String>,
    email_new_passwords: &BTreeMap<String, String>,
    email_clear_passwords: &BTreeSet<String>,
) -> Result<Value, String> {
    let mut shortcuts_obj = Map::new();
    for k in orig_shortcut_keys {
        if !bundle.keyboard_shortcuts.contains_key(k) {
            shortcuts_obj.insert(k.clone(), Value::Null);
        }
    }
    for (k, v) in &bundle.keyboard_shortcuts {
        let key = k.trim();
        if !key.is_empty() {
            shortcuts_obj.insert(key.to_string(), Value::String(v.trim().to_string()));
        }
    }

    let mut templates_obj = Map::new();
    for k in orig_template_keys {
        if !bundle.stored_templates.contains_key(k) {
            templates_obj.insert(k.clone(), Value::Null);
        }
    }
    for (k, v) in &bundle.stored_templates {
        let key = k.trim();
        if !key.is_empty() {
            templates_obj.insert(key.to_string(), Value::String(v.clone()));
        }
    }

    let mut tweaks_obj = Map::new();
    for k in orig_tweak_keys {
        if !tweaks_map.contains_key(k) {
            tweaks_obj.insert(k.clone(), Value::Null);
        }
    }
    for (k, v) in tweaks_map {
        tweaks_obj.insert(k.clone(), v.clone());
    }

    let mut profiles_json = Vec::with_capacity(bundle.email_delivery.profiles.len());
    for profile in &bundle.email_delivery.profiles {
        let mut p_val = serde_json::to_value(profile)
            .map_err(|e| format!("Failed serializing email profile: {e}"))?;
        if let Some(p_obj) = p_val.as_object_mut() {
            p_obj.remove("password");
            if email_clear_passwords.contains(&profile.id) {
                p_obj.insert("password".to_string(), Value::String(String::new()));
            } else if let Some(new_pw) = email_new_passwords.get(&profile.id)
                && !new_pw.is_empty()
            {
                p_obj.insert("password".to_string(), Value::String(new_pw.clone()));
            }
        }
        profiles_json.push(p_val);
    }

    let patch = serde_json::json!({
        "adding": bundle.adding,
        "saving": bundle.saving,
        "sending": bundle.sending,
        "conversion": bundle.conversion,
        "plugboards": bundle.plugboards,
        "coloring_rules": bundle.coloring_rules,
        "visible_columns": bundle.visible_columns,
        "keyboard_shortcuts": Value::Object(shortcuts_obj),
        "tweaks": Value::Object(tweaks_obj),
        "stored_templates": Value::Object(templates_obj),
        "email_delivery": {
            "default_profile": bundle.email_delivery.default_profile,
            "profiles": Value::Array(profiles_json),
        },
        "metadata_sources": bundle.metadata_sources,
    });
    Ok(patch)
}

#[component]
fn CalibrePreferencesCenter() -> impl IntoView {
    let state = expect_context::<AppState>();
    let announcer = expect_context::<LiveAnnouncer>();

    let active_tab = RwSignal::new(PrefsTab::AddingSaving);
    let prefs = RwSignal::new(CalibrePreferencesBundleDto::default());
    let prefs_loaded = RwSignal::new(false);
    let prefs_loading = RwSignal::new(false);
    let prefs_saving = RwSignal::new(false);
    let prefs_error = RwSignal::new(None::<String>);
    let confirm_reset = RwSignal::new(false);

    // Track initial keys for map fields so deleted keys send null in PATCH
    let orig_tweak_keys = RwSignal::new(BTreeSet::<String>::new());
    let orig_shortcut_keys = RwSignal::new(BTreeSet::<String>::new());
    let orig_template_keys = RwSignal::new(BTreeSet::<String>::new());

    // Text mirrors for CSV/JSON inputs
    let auto_add_tags_raw = RwSignal::new(String::new());
    let tweaks_json = RwSignal::new("{}".to_string());
    let tweaks_json_error = RwSignal::new(None::<String>);

    // SMTP secret handling: never store or echo raw/masked passwords from server
    let email_new_passwords = RwSignal::new(BTreeMap::<String, String>::new());
    let email_clear_passwords = RwSignal::new(BTreeSet::<String>::new());

    // Custom columns state
    let custom_cols = RwSignal::new(Vec::<CustomColumnDto>::new());
    let cc_loading = RwSignal::new(false);
    let cc_busy = RwSignal::new(false);
    let cc_error = RwSignal::new(None::<String>);
    let cc_label = RwSignal::new(String::new());
    let cc_name = RwSignal::new(String::new());
    let cc_datatype = RwSignal::new("text".to_string());
    let cc_multiple = RwSignal::new(false);
    let cc_confirm_delete = RwSignal::new(None::<String>);

    // Plugboard live preview state
    let pb_book_id = RwSignal::new("1".to_string());
    let pb_format = RwSignal::new("EPUB".to_string());
    let pb_device = RwSignal::new("any".to_string());
    let pb_preview_busy = RwSignal::new(false);
    let pb_preview_err = RwSignal::new(None::<String>);
    let pb_preview_result = RwSignal::new(None::<PlugboardPreviewResponseDto>);

    // Shortcuts & Stored Templates add-row inputs
    let new_sc_action = RwSignal::new("toggle_view".to_string());
    let new_sc_binding = RwSignal::new(String::new());
    let new_tpl_name = RwSignal::new(String::new());
    let new_tpl_body = RwSignal::new(String::new());

    // Live Template Tester state
    let tpl_test_book_id = RwSignal::new("1".to_string());
    let tpl_test_expr = RwSignal::new("{title} — {authors}".to_string());
    let tpl_test_busy = RwSignal::new(false);
    let tpl_test_err = RwSignal::new(None::<String>);
    let tpl_test_out = RwSignal::new(None::<TemplateEvaluateResponseDto>);

    // New Email Profile quick-add fields
    let new_email_name = RwSignal::new(String::new());
    let new_email_host = RwSignal::new(String::new());
    let new_email_port = RwSignal::new("587".to_string());
    let next_uid = RwSignal::new(1u64);

    let apply_loaded_bundle = move |bundle: CalibrePreferencesBundleDto| {
        let clean = bundle.strip_password_echoes();
        let _ = auto_add_tags_raw.try_set(clean.adding.auto_add_tags.join(", "));
        let _ = tweaks_json.try_set(
            serde_json::to_string_pretty(&clean.tweaks).unwrap_or_else(|_| "{}".to_string()),
        );
        let _ = tweaks_json_error.try_set(None);
        let _ = orig_tweak_keys.try_set(clean.tweaks.keys().cloned().collect());
        let _ = orig_shortcut_keys.try_set(clean.keyboard_shortcuts.keys().cloned().collect());
        let _ = orig_template_keys.try_set(clean.stored_templates.keys().cloned().collect());
        let _ = email_new_passwords.try_set(BTreeMap::new());
        let _ = email_clear_passwords.try_set(BTreeSet::new());
        let _ = prefs.try_set(clean);
        let _ = prefs_loaded.try_set(true);
    };

    let load_prefs = move || {
        let client = state.client();
        if prefs_loading.try_set(true).is_some() {
            return;
        }
        let _ = prefs_error.try_set(None);
        spawn_local(async move {
            match fetch_preferences(&client).await {
                Ok(bundle) => apply_loaded_bundle(bundle),
                Err(e) => {
                    let _ = prefs_error.try_set(Some(format!("Could not load preferences: {e}")));
                }
            }
            let _ = prefs_loading.try_set(false);
        });
    };

    let load_custom_columns = move || {
        let client = state.client();
        if cc_loading.try_set(true).is_some() {
            return;
        }
        let _ = cc_error.try_set(None);
        spawn_local(async move {
            match list_custom_columns_api(&client).await {
                Ok(cols) => {
                    let _ = custom_cols.try_set(cols);
                }
                Err(e) => {
                    let _ = cc_error.try_set(Some(format!("Could not load custom columns: {e}")));
                }
            }
            let _ = cc_loading.try_set(false);
        });
    };

    Effect::new(move |_| {
        let _base = state.api_base_url.get();
        load_prefs();
        load_custom_columns();
    });

    let on_save_prefs = move |_| {
        let raw_tweaks = tweaks_json.get_untracked();
        let tweaks_map: BTreeMap<String, Value> = match serde_json::from_str(&raw_tweaks) {
            Ok(m) => {
                tweaks_json_error.set(None);
                m
            }
            Err(e) => {
                let msg = format!("Tweaks JSON is invalid: {e}");
                tweaks_json_error.set(Some(msg.clone()));
                prefs_error.set(Some(msg));
                active_tab.set(PrefsTab::ShortcutsTweaks);
                return;
            }
        };

        let mut snapshot = prefs.get_untracked();
        snapshot.adding.auto_add_tags = parse_csv_tags(&auto_add_tags_raw.get_untracked());
        snapshot.tweaks = tweaks_map.clone();

        let patch = match build_prefs_patch(
            &snapshot,
            &tweaks_map,
            &orig_tweak_keys.get_untracked(),
            &orig_shortcut_keys.get_untracked(),
            &orig_template_keys.get_untracked(),
            &email_new_passwords.get_untracked(),
            &email_clear_passwords.get_untracked(),
        ) {
            Ok(p) => p,
            Err(e) => {
                prefs_error.set(Some(e));
                return;
            }
        };

        let client = state.client();
        prefs_saving.set(true);
        prefs_error.set(None);
        confirm_reset.set(false);
        spawn_local(async move {
            match put_preferences_patch(&client, &patch).await {
                Ok(saved) => {
                    apply_loaded_bundle(saved);
                    state.push_toast("Preferences saved", ToastKind::Ok);
                    announcer.announce_polite("Calibre preferences saved");
                }
                Err(e) => {
                    let msg = format!("Failed saving preferences: {e}");
                    let _ = prefs_error.try_set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                    announcer.announce_assertive("Failed saving preferences");
                }
            }
            let _ = prefs_saving.try_set(false);
        });
    };

    let on_confirm_reset = move |_| {
        let client = state.client();
        prefs_saving.set(true);
        prefs_error.set(None);
        confirm_reset.set(false);
        spawn_local(async move {
            match reset_preferences_api(&client).await {
                Ok(defaults) => {
                    apply_loaded_bundle(defaults);
                    state.push_toast("Preferences reset to defaults", ToastKind::Ok);
                    announcer.announce_polite("Preferences reset to defaults");
                }
                Err(e) => {
                    let msg = format!("Failed resetting preferences: {e}");
                    let _ = prefs_error.try_set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                }
            }
            let _ = prefs_saving.try_set(false);
        });
    };

    let on_create_custom_col = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let label = cc_label
            .get_untracked()
            .trim()
            .trim_start_matches('#')
            .to_string();
        let name = cc_name.get_untracked().trim().to_string();
        if label.is_empty() || name.is_empty() {
            cc_error.set(Some("Enter both a lookup label and a display name.".to_string()));
            return;
        }
        let payload = CreateCustomColumnRequestDto {
            label: label.clone(),
            name,
            datatype: cc_datatype.get_untracked(),
            is_multiple: cc_multiple.get_untracked(),
            display: None,
        };
        let client = state.client();
        cc_busy.set(true);
        cc_error.set(None);
        spawn_local(async move {
            match create_custom_column_api(&client, &payload).await {
                Ok(created) => {
                    let _ = cc_label.try_set(String::new());
                    let _ = cc_name.try_set(String::new());
                    let _ = cc_multiple.try_set(false);
                    state.push_toast(
                        format!("Created custom column '#{}'", created.label),
                        ToastKind::Ok,
                    );
                    announcer.announce_polite(&format!("Created custom column {}", created.label));
                    load_custom_columns();
                }
                Err(e) => {
                    let msg = format!("Could not create custom column: {e}");
                    let _ = cc_error.try_set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                }
            }
            let _ = cc_busy.try_set(false);
        });
    };

    let on_delete_custom_col = move |label: String| {
        let client = state.client();
        cc_busy.set(true);
        cc_error.set(None);
        cc_confirm_delete.set(None);
        spawn_local(async move {
            match delete_custom_column_api(&client, &label).await {
                Ok(res) => {
                    state.push_toast(
                        format!("Deleted custom column '#{}'", res.label),
                        ToastKind::Ok,
                    );
                    announcer.announce_polite(&format!("Deleted custom column {}", res.label));
                    load_custom_columns();
                }
                Err(e) => {
                    let msg = format!("Could not delete custom column: {e}");
                    let _ = cc_error.try_set(Some(msg.clone()));
                    state.push_toast(msg, ToastKind::Error);
                }
            }
            let _ = cc_busy.try_set(false);
        });
    };

    let on_preview_plugboards = move |_| {
        let Ok(book_id) = pb_book_id.get_untracked().trim().parse::<i64>() else {
            pb_preview_err.set(Some("Enter a valid numeric book ID.".to_string()));
            return;
        };
        let payload = PlugboardPreviewRequestDto {
            book_id,
            format: pb_format.get_untracked().trim().to_string(),
            device: pb_device.get_untracked().trim().to_string(),
            rules: Some(prefs.get_untracked().plugboards),
        };
        let client = state.client();
        pb_preview_busy.set(true);
        pb_preview_err.set(None);
        spawn_local(async move {
            match preview_plugboards_api(&client, &payload).await {
                Ok(res) => {
                    let msg = format!(
                        "Preview ready: {} rule(s) matched book #{}",
                        res.applied_rules, res.book_id
                    );
                    let _ = pb_preview_result.try_set(Some(res));
                    announcer.announce_polite(&msg);
                }
                Err(e) => {
                    let _ = pb_preview_err.try_set(Some(format!("Plugboard preview failed: {e}")));
                }
            }
            let _ = pb_preview_busy.try_set(false);
        });
    };

    let on_eval_template = move |_| {
        let Ok(book_id) = tpl_test_book_id.get_untracked().trim().parse::<i64>() else {
            tpl_test_err.set(Some("Enter a valid numeric book ID.".to_string()));
            return;
        };
        let template = tpl_test_expr.get_untracked();
        if template.trim().is_empty() {
            tpl_test_err.set(Some("Enter a template expression to evaluate.".to_string()));
            return;
        }
        let payload = TemplateEvaluateRequestDto {
            book_id,
            template,
            stored_templates: Some(prefs.get_untracked().stored_templates),
        };
        let client = state.client();
        tpl_test_busy.set(true);
        tpl_test_err.set(None);
        spawn_local(async move {
            match evaluate_template_api(&client, &payload).await {
                Ok(res) => {
                    let _ = tpl_test_out.try_set(Some(res));
                    announcer.announce_polite("Template evaluated");
                }
                Err(e) => {
                    let _ = tpl_test_err.try_set(Some(format!("Template evaluation failed: {e}")));
                }
            }
            let _ = tpl_test_busy.try_set(false);
        });
    };

    let on_tab_keydown = move |ev: KeyboardEvent| {
        let cur = active_tab.get_untracked().index();
        let len = PrefsTab::ALL.len();
        let next = match ev.key().as_str() {
            "ArrowRight" => Some((cur + 1) % len),
            "ArrowLeft" => Some((cur + len - 1) % len),
            "Home" => Some(0),
            "End" => Some(len - 1),
            _ => None,
        };
        if let Some(idx) = next {
            ev.prevent_default();
            let tab = PrefsTab::from_index(idx);
            active_tab.set(tab);
            focus_prefs_tab(tab);
        }
    };

    view! {
        <section class="card col-12 stack prefs-center" aria-labelledby="calibre-prefs-heading">
            <div class="panel-header" style="margin-bottom:0;flex-wrap:wrap;gap:10px;">
                <div>
                    <h2 id="calibre-prefs-heading" class="panel-title heading-with-tip">
                        "Calibre Preferences Center"
                        <HelpTip term="Preferences" />
                    </h2>
                    <span class="subtle">
                        "Adding, saving, sending, conversion, custom columns, plugboards, coloring rules, shortcuts, templates, email & metadata sources."
                    </span>
                </div>
                <div class="row" style="gap:8px;flex-wrap:wrap;">
                    <button
                        type="button"
                        class="btn btn-sm"
                        disabled=move || prefs_loading.get() || prefs_saving.get()
                        on:click=move |_| load_prefs()
                    >"↻ Reload"</button>
                    <Show
                        when=move || confirm_reset.get()
                        fallback=move || view! {
                            <button
                                type="button"
                                class="btn btn-sm"
                                disabled=move || prefs_saving.get()
                                on:click=move |_| confirm_reset.set(true)
                            >"Reset to Defaults"</button>
                        }
                    >
                        <button
                            type="button"
                            class="btn btn-danger btn-sm"
                            disabled=move || prefs_saving.get()
                            on:click=on_confirm_reset
                        >"Confirm Reset"</button>
                        <button
                            type="button"
                            class="btn btn-ghost btn-sm"
                            on:click=move |_| confirm_reset.set(false)
                        >"Cancel"</button>
                    </Show>
                    <button
                        type="button"
                        class="btn btn-primary btn-sm"
                        disabled=move || prefs_saving.get() || prefs_loading.get()
                        on:click=on_save_prefs
                    >
                        {move || if prefs_saving.get() { "Saving…" } else { "Save Preferences" }}
                    </button>
                </div>
            </div>

            <ErrorBanner message=prefs_error.into() />
            <Show when=move || prefs_loading.get() && !prefs_loaded.get()>
                <p class="subtle" role="status" style="margin:0;">"Loading preferences from server…"</p>
            </Show>

            <div class="prefs-center-layout">
            // Accessible tablist with Arrow / Home / End navigation
            <div
                class="prefs-tablist"
                role="tablist"
                aria-label="Calibre preferences sections"
                on:keydown=on_tab_keydown
            >
                {PrefsTab::ALL.iter().map(|(tab, id, label)| {
                    let tab = *tab;
                    let tab_id = format!("prefs-tab-{id}");
                    let panel_id = format!("prefs-panel-{id}");
                    view! {
                        <button
                            type="button"
                            id=tab_id
                            role="tab"
                            class=move || if active_tab.get() == tab { "prefs-tab active" } else { "prefs-tab" }
                            aria-selected=move || if active_tab.get() == tab { "true" } else { "false" }
                            aria-controls=panel_id
                            tabindex=move || if active_tab.get() == tab { "0" } else { "-1" }
                            on:click=move |_| active_tab.set(tab)
                        >{*label}</button>
                    }
                }).collect_view()}
            </div>

            <div class="prefs-panels-col">
            // ---- Tab 1: Adding & Saving ----
            <div
                id="prefs-panel-adding-saving"
                role="tabpanel"
                aria-labelledby="prefs-tab-adding-saving"
                hidden=move || active_tab.get() != PrefsTab::AddingSaving
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Adding Books"</h3>
                    <div class="form-grid-2">
                        <div class="field">
                            <label for="pref-automerge">"Automerge / Duplicate Policy"</label>
                            <select
                                id="pref-automerge"
                                class="select"
                                prop:value=move || prefs.get().adding.automerge_policy.as_str().to_string()
                                on:change=move |ev| {
                                    let next = AutomergePolicyDto::from_str_lossy(&event_target_value(&ev));
                                    prefs.update(|p| p.adding.automerge_policy = next);
                                }
                            >
                                <option value="ignore">"Ignore duplicates"</option>
                                <option value="overwrite">"Overwrite existing format"</option>
                                <option value="new_record">"Create new book record"</option>
                            </select>
                        </div>
                        <div class="field">
                            <label for="pref-auto-tags">"Auto-Add Tags (comma-separated)"</label>
                            <input
                                id="pref-auto-tags"
                                class="input"
                                type="text"
                                placeholder="e.g. inbox, unread"
                                prop:value=auto_add_tags_raw
                                on:input=move |ev| auto_add_tags_raw.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="grid-column:1 / -1;">
                            <label for="pref-filename-regex">"Filename Metadata Regex"</label>
                            <input
                                id="pref-filename-regex"
                                class="input mono"
                                type="text"
                                placeholder="^(?P<title>.+) - (?P<author>[^_]+)$"
                                prop:value=move || prefs.get().adding.filename_regex
                                on:input=move |ev| {
                                    let v = event_target_value(&ev);
                                    prefs.update(|p| p.adding.filename_regex = v);
                                }
                            />
                        </div>
                    </div>
                    <label for="pref-read-meta-file" class="row" style="gap:8px;cursor:pointer;">
                        <input
                            id="pref-read-meta-file"
                            type="checkbox"
                            prop:checked=move || prefs.get().adding.read_metadata_from_file
                            on:change=move |ev| {
                                let v = event_target_checked(&ev);
                                prefs.update(|p| p.adding.read_metadata_from_file = v);
                            }
                        />
                        <span>"Read metadata from file contents instead of filename"</span>
                    </label>
                </div>

                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Saving to Disk"</h3>
                    <div class="field">
                        <label for="pref-save-template">"Save Template"</label>
                        <input
                            id="pref-save-template"
                            class="input mono"
                            type="text"
                            placeholder="{author_sort}/{title}/{title} - {authors}"
                            prop:value=move || prefs.get().saving.save_template
                            on:input=move |ev| {
                                let v = event_target_value(&ev);
                                prefs.update(|p| p.saving.save_template = v);
                            }
                        />
                    </div>
                    <div class="prefs-check-grid">
                        <label for="pref-ascii-filenames" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-ascii-filenames"
                                type="checkbox"
                                prop:checked=move || prefs.get().saving.ascii_filenames
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.saving.ascii_filenames = v);
                                }
                            />
                            <span>"Convert non-English characters to ASCII filenames"</span>
                        </label>
                        <label for="pref-write-opf" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-write-opf"
                                type="checkbox"
                                prop:checked=move || prefs.get().saving.write_opf_sidecar
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.saving.write_opf_sidecar = v);
                                }
                            />
                            <span>"Write metadata OPF sidecar file"</span>
                        </label>
                        <label for="pref-save-cover" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-save-cover"
                                type="checkbox"
                                prop:checked=move || prefs.get().saving.save_cover_separately
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.saving.save_cover_separately = v);
                                }
                            />
                            <span>"Save cover image separately"</span>
                        </label>
                        <label for="pref-replace-ws" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-replace-ws"
                                type="checkbox"
                                prop:checked=move || prefs.get().saving.replace_whitespace
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.saving.replace_whitespace = v);
                                }
                            />
                            <span>"Replace spaces with underscores"</span>
                        </label>
                    </div>
                </div>
            </div>

            // ---- Tab 2: Sending & Conversion ----
            <div
                id="prefs-panel-sending-conversion"
                role="tabpanel"
                aria-labelledby="prefs-tab-sending-conversion"
                hidden=move || active_tab.get() != PrefsTab::SendingConversion
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Sending to Devices"</h3>
                    <div class="form-grid-2">
                        <div class="field">
                            <label for="pref-device-save-tpl">"Device Save Template"</label>
                            <input
                                id="pref-device-save-tpl"
                                class="input mono"
                                type="text"
                                placeholder="{author_sort}/{title} - {authors}"
                                prop:value=move || prefs.get().sending.device_save_template
                                on:input=move |ev| {
                                    let v = event_target_value(&ev);
                                    prefs.update(|p| p.sending.device_save_template = v);
                                }
                            />
                        </div>
                        <div class="field">
                            <label for="pref-meta-mgmt">"Metadata Management"</label>
                            <select
                                id="pref-meta-mgmt"
                                class="select"
                                prop:value=move || prefs.get().sending.metadata_management.as_str().to_string()
                                on:change=move |ev| {
                                    let next = MetadataManagementDto::from_str_lossy(&event_target_value(&ev));
                                    prefs.update(|p| p.sending.metadata_management = next);
                                }
                            >
                                <option value="manual">"Manual management"</option>
                                <option value="automatic">"Automatic management"</option>
                            </select>
                        </div>
                    </div>
                </div>

                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Conversion Defaults"</h3>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="pref-conv-format">"Default Output Format"</label>
                            <select
                                id="pref-conv-format"
                                class="select"
                                prop:value=move || prefs.get().conversion.default_output_format
                                on:change=move |ev| {
                                    let v = event_target_value(&ev);
                                    prefs.update(|p| p.conversion.default_output_format = v);
                                }
                            >
                                {CONVERSION_FORMATS.iter().map(|fmt| view! {
                                    <option value=*fmt>{*fmt}</option>
                                }).collect_view()}
                            </select>
                        </div>
                        <div class="field">
                            <label for="pref-base-font">"Base Font Size (pt)"</label>
                            <input
                                id="pref-base-font"
                                class="input mono"
                                type="number"
                                step="0.5"
                                min="4"
                                max="48"
                                prop:value=move || format!("{}", prefs.get().conversion.base_font_size)
                                on:input=move |ev| {
                                    if let Ok(sz) = event_target_value(&ev).parse::<f64>()
                                        && sz.is_finite()
                                        && sz > 0.0
                                    {
                                        prefs.update(|p| p.conversion.base_font_size = sz);
                                    }
                                }
                            />
                        </div>
                        <div class="field">
                            <label for="pref-page-profile">"Page Setup Profile"</label>
                            <select
                                id="pref-page-profile"
                                class="select"
                                prop:value=move || prefs.get().conversion.page_setup_profile.as_str().to_string()
                                on:change=move |ev| {
                                    let next = PageSetupProfileDto::from_str_lossy(&event_target_value(&ev));
                                    prefs.update(|p| p.conversion.page_setup_profile = next);
                                }
                            >
                                <option value="default">"Default"</option>
                                <option value="kindle">"Kindle"</option>
                                <option value="kobo">"Kobo"</option>
                                <option value="ipad">"iPad"</option>
                                <option value="tablet">"Tablet"</option>
                            </select>
                        </div>
                    </div>
                    <div class="prefs-check-grid">
                        <label for="pref-smarten-punct" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-smarten-punct"
                                type="checkbox"
                                prop:checked=move || prefs.get().conversion.smarten_punctuation
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.conversion.smarten_punctuation = v);
                                }
                            />
                            <span>"Smarten punctuation (curly quotes, em-dashes)"</span>
                        </label>
                        <label for="pref-heuristics" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="pref-heuristics"
                                type="checkbox"
                                prop:checked=move || prefs.get().conversion.heuristic_processing
                                on:change=move |ev| {
                                    let v = event_target_checked(&ev);
                                    prefs.update(|p| p.conversion.heuristic_processing = v);
                                }
                            />
                            <span>"Enable heuristic processing"</span>
                        </label>
                    </div>
                    <div class="field">
                        <label for="pref-extra-css">"Extra CSS"</label>
                        <textarea
                            id="pref-extra-css"
                            class="textarea mono"
                            rows="4"
                            placeholder="p { text-indent: 1.2em; margin-top: 0; }"
                            prop:value=move || prefs.get().conversion.extra_css
                            on:input=move |ev| {
                                let v = event_target_value(&ev);
                                prefs.update(|p| p.conversion.extra_css = v);
                            }
                        ></textarea>
                    </div>
                </div>
            </div>

            // ---- Tab 3: Custom Columns ----
            <div
                id="prefs-panel-custom-columns"
                role="tabpanel"
                aria-labelledby="prefs-tab-custom-columns"
                hidden=move || active_tab.get() != PrefsTab::CustomColumns
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <h3 style="margin:0;font-size:0.98rem;">"Existing Custom Columns"</h3>
                        <button
                            type="button"
                            class="btn btn-sm"
                            disabled=cc_loading
                            on:click=move |_| load_custom_columns()
                        >"↻ Refresh Columns"</button>
                    </div>
                    <ErrorBanner message=cc_error.into() />
                    <Show
                        when=move || !custom_cols.get().is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">
                                {move || if cc_loading.get() { "Loading custom columns…" } else { "No custom columns defined in this library yet." }}
                            </p>
                        }
                    >
                        <div class="prefs-list" role="list" aria-label="Library custom columns">
                            <For
                                each=move || custom_cols.get()
                                key=|c| c.label.clone()
                                children=move |col| {
                                    let lbl_check = col.label.clone();
                                    let lbl_req = col.label.clone();
                                    let lbl_del = col.label.clone();
                                    view! {
                                        <div class="prefs-list-row" role="listitem">
                                            <div class="row" style="gap:8px;flex-wrap:wrap;min-width:0;flex:1;">
                                                <span class="mono badge badge-info">{format!("#{}", col.label)}</span>
                                                <strong>{col.name.clone()}</strong>
                                                <span class="badge badge-muted">{col.datatype.clone()}</span>
                                                {col.is_multiple.then(|| view! {
                                                    <span class="badge badge-accent">"multiple"</span>
                                                })}
                                            </div>
                                            <div class="row" style="gap:6px;">
                                                <Show
                                                    when=move || cc_confirm_delete.get().as_deref() == Some(lbl_check.as_str())
                                                    fallback={
                                                        let lbl_req = lbl_req.clone();
                                                        move || {
                                                            let l = lbl_req.clone();
                                                            view! {
                                                                <button
                                                                    type="button"
                                                                    class="btn btn-danger btn-sm"
                                                                    aria-label=format!("Delete custom column #{l}")
                                                                    disabled=cc_busy
                                                                    on:click=move |_| cc_confirm_delete.set(Some(l.clone()))
                                                                >"Delete"</button>
                                                            }
                                                        }
                                                    }
                                                >
                                                    <button
                                                        type="button"
                                                        class="btn btn-danger btn-sm"
                                                        aria-label=format!("Confirm delete custom column #{lbl_del}")
                                                        disabled=cc_busy
                                                        on:click={
                                                            let l = lbl_del.clone();
                                                            move |_| on_delete_custom_col(l.clone())
                                                        }
                                                    >"Confirm Delete"</button>
                                                    <button
                                                        type="button"
                                                        class="btn btn-ghost btn-sm"
                                                        on:click=move |_| cc_confirm_delete.set(None)
                                                    >"Cancel"</button>
                                                </Show>
                                            </div>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </Show>
                </div>

                <form class="genesis-subpanel stack" on:submit=on_create_custom_col>
                    <h3 style="margin:0;font-size:0.98rem;">"Create Custom Column"</h3>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="cc-new-label">"Lookup Label"</label>
                            <input
                                id="cc-new-label"
                                class="input mono"
                                type="text"
                                placeholder="e.g. reading_status"
                                prop:value=cc_label
                                on:input=move |ev| cc_label.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="cc-new-name">"Display Name"</label>
                            <input
                                id="cc-new-name"
                                class="input"
                                type="text"
                                placeholder="e.g. Reading Status"
                                prop:value=cc_name
                                on:input=move |ev| cc_name.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="cc-new-datatype">"Datatype"</label>
                            <select
                                id="cc-new-datatype"
                                class="select"
                                prop:value=cc_datatype
                                on:change=move |ev| cc_datatype.set(event_target_value(&ev))
                            >
                                {CUSTOM_COLUMN_DATATYPES.iter().map(|(k, lbl)| view! {
                                    <option value=*k>{*lbl}</option>
                                }).collect_view()}
                            </select>
                        </div>
                    </div>
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <label for="cc-new-multiple" class="row" style="gap:8px;cursor:pointer;">
                            <input
                                id="cc-new-multiple"
                                type="checkbox"
                                prop:checked=cc_multiple
                                on:change=move |ev| cc_multiple.set(event_target_checked(&ev))
                            />
                            <span>"Contains multiple comma-separated values (tag-like)"</span>
                        </label>
                        <button type="submit" class="btn btn-primary btn-sm" disabled=cc_busy>
                            {move || if cc_busy.get() { "Creating…" } else { "+ Create Column" }}
                        </button>
                    </div>
                </form>
            </div>

            // ---- Tab 4: Plugboards ----
            <div
                id="prefs-panel-plugboards"
                role="tabpanel"
                aria-labelledby="prefs-tab-plugboards"
                hidden=move || active_tab.get() != PrefsTab::Plugboards
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <div>
                            <h3 style="margin:0;font-size:0.98rem;">"Metadata Plugboard Rules"</h3>
                            <span class="subtle">"Rewrite metadata fields dynamically when exporting or sending books to devices."</span>
                        </div>
                        <button
                            type="button"
                            class="btn btn-sm"
                            on:click=move |_| {
                                prefs.update(|p| {
                                    p.plugboards.push(PlugboardRuleDto {
                                        format: "EPUB".to_string(),
                                        device: "any".to_string(),
                                        source_template: "{series:|| - }{title}".to_string(),
                                        destination_field: "title".to_string(),
                                    });
                                });
                            }
                        >"+ Add Rule"</button>
                    </div>

                    <Show
                        when=move || !prefs.get().plugboards.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No plugboard rules configured yet. Click \"+ Add Rule\" to create one."</p>
                        }
                    >
                        <div class="stack" style="gap:8px;">
                            {move || {
                                let rules = prefs.get().plugboards;
                                let total = rules.len();
                                rules.into_iter().enumerate().map(|(idx, rule)| {
                                    let fmt_id = format!("pb-fmt-{idx}");
                                    let dev_id = format!("pb-dev-{idx}");
                                    let tpl_id = format!("pb-tpl-{idx}");
                                    let dst_id = format!("pb-dst-{idx}");
                                    view! {
                                        <div class="prefs-rule-card">
                                            <div class="form-grid-4" style="flex:1;">
                                                <div class="field">
                                                    <label for=fmt_id.clone()>"Format"</label>
                                                    <input
                                                        id=fmt_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="EPUB or *"
                                                        prop:value=rule.format
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.plugboards.get_mut(idx) {
                                                                    r.format = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=dev_id.clone()>"Device"</label>
                                                    <input
                                                        id=dev_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="any, kindle, kobo"
                                                        prop:value=rule.device
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.plugboards.get_mut(idx) {
                                                                    r.device = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=tpl_id.clone()>"Source Template"</label>
                                                    <input
                                                        id=tpl_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="{title} ({series})"
                                                        prop:value=rule.source_template
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.plugboards.get_mut(idx) {
                                                                    r.source_template = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=dst_id.clone()>"Destination Field"</label>
                                                    <input
                                                        id=dst_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="title"
                                                        prop:value=rule.destination_field
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.plugboards.get_mut(idx) {
                                                                    r.destination_field = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                            </div>
                                            <div class="row prefs-rule-actions">
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    aria-label=format!("Move plugboard rule {} up", idx + 1)
                                                    disabled=idx == 0
                                                    on:click=move |_| prefs.update(|p| swap_vec_items(&mut p.plugboards, idx, -1))
                                                >"↑"</button>
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    aria-label=format!("Move plugboard rule {} down", idx + 1)
                                                    disabled={idx + 1 >= total}
                                                    on:click=move |_| prefs.update(|p| swap_vec_items(&mut p.plugboards, idx, 1))
                                                >"↓"</button>
                                                <button
                                                    type="button"
                                                    class="btn btn-danger btn-sm"
                                                    aria-label=format!("Remove plugboard rule {}", idx + 1)
                                                    on:click=move |_| prefs.update(|p| {
                                                        if idx < p.plugboards.len() {
                                                            p.plugboards.remove(idx);
                                                        }
                                                    })
                                                >"Remove"</button>
                                            </div>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>
                </div>

                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Live Plugboard Preview"</h3>
                    <div class="form-grid-4">
                        <div class="field">
                            <label for="pb-preview-book-id">"Book ID"</label>
                            <input
                                id="pb-preview-book-id"
                                class="input mono"
                                type="number"
                                min="1"
                                prop:value=pb_book_id
                                on:input=move |ev| pb_book_id.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="pb-preview-format">"Target Format"</label>
                            <input
                                id="pb-preview-format"
                                class="input mono"
                                type="text"
                                prop:value=pb_format
                                on:input=move |ev| pb_format.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="pb-preview-device">"Target Device"</label>
                            <input
                                id="pb-preview-device"
                                class="input mono"
                                type="text"
                                prop:value=pb_device
                                on:input=move |ev| pb_device.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="justify-content:flex-end;">
                            <button
                                type="button"
                                class="btn btn-primary btn-sm"
                                disabled=pb_preview_busy
                                on:click=on_preview_plugboards
                            >
                                {move || if pb_preview_busy.get() { "Previewing…" } else { "Run Live Preview" }}
                            </button>
                        </div>
                    </div>
                    <ErrorBanner message=pb_preview_err.into() />
                    <Show when=move || pb_preview_result.get().is_some()>
                        {move || pb_preview_result.get().map(|res| {
                            let rows = book_diff_rows(&res.original, &res.transformed);
                            view! {
                                <div class="stack" style="gap:8px;">
                                    <div class="row" style="gap:8px;flex-wrap:wrap;">
                                        <span class="badge badge-ok">{format!("{} rule(s) matched", res.applied_rules)}</span>
                                        <span class="subtle mono">{format!("Book #{} · {} · {}", res.book_id, res.format, res.device)}</span>
                                    </div>
                                    <div class="book-table-wrap">
                                        <table class="table">
                                            <thead>
                                                <tr>
                                                    <th>"Field"</th>
                                                    <th>"Original"</th>
                                                    <th>"Transformed"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {rows.into_iter().map(|(field, orig, tr, changed)| view! {
                                                    <tr class=if changed { "prefs-diff-changed" } else { "" }>
                                                        <td style="font-weight:600;">{field}</td>
                                                        <td class="mono subtle">{if orig.is_empty() { "—".to_string() } else { orig }}</td>
                                                        <td class="mono">{if tr.is_empty() { "—".to_string() } else { tr }}</td>
                                                    </tr>
                                                }).collect_view()}
                                            </tbody>
                                        </table>
                                    </div>
                                </div>
                            }
                        })}
                    </Show>
                </div>
            </div>

            // ---- Tab 5: Columns & Coloring Rules ----
            <div
                id="prefs-panel-columns-coloring"
                role="tabpanel"
                aria-labelledby="prefs-tab-columns-coloring"
                hidden=move || active_tab.get() != PrefsTab::ColumnsColoring
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div>
                        <h3 style="margin:0;font-size:0.98rem;">"Visible Library Table Columns"</h3>
                        <span class="subtle">"Toggle visibility, adjust width (px), and reorder columns shown in the Library table view."</span>
                    </div>
                    <div class="prefs-list" role="list" aria-label="Visible table columns">
                        {move || {
                            let cols = prefs.get().visible_columns;
                            let total = cols.len();
                            cols.into_iter().enumerate().map(|(idx, col)| {
                                let chk_id = format!("pref-col-vis-{idx}");
                                let w_id = format!("pref-col-w-{idx}");
                                let label = column_display_name(&col.key);
                                view! {
                                    <div class="prefs-list-row" role="listitem">
                                        <div class="row" style="gap:10px;flex:1;min-width:0;">
                                            <input
                                                id=chk_id.clone()
                                                type="checkbox"
                                                prop:checked=col.visible
                                                on:change=move |ev| {
                                                    let v = event_target_checked(&ev);
                                                    prefs.update(|p| {
                                                        if let Some(c) = p.visible_columns.get_mut(idx) {
                                                            c.visible = v;
                                                        }
                                                    });
                                                }
                                            />
                                            <label for=chk_id style="font-weight:600;cursor:pointer;">{label}</label>
                                            <span class="mono subtle" style="font-size:0.78rem;">{col.key}</span>
                                        </div>
                                        <div class="row" style="gap:6px;">
                                            <label for=w_id.clone() class="subtle" style="font-size:0.78rem;">"Width (px)"</label>
                                            <input
                                                id=w_id
                                                class="input mono"
                                                type="number"
                                                min="56"
                                                max="600"
                                                style="width:76px;padding:4px 6px;"
                                                prop:value=col.width.to_string()
                                                on:input=move |ev| {
                                                    if let Ok(w) = event_target_value(&ev).parse::<u32>() {
                                                        prefs.update(|p| {
                                                            if let Some(c) = p.visible_columns.get_mut(idx) {
                                                                c.width = w.clamp(56, 600);
                                                            }
                                                        });
                                                    }
                                                }
                                            />
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                aria-label=format!("Move column {} up", idx + 1)
                                                disabled=idx == 0
                                                on:click=move |_| prefs.update(|p| swap_vec_items(&mut p.visible_columns, idx, -1))
                                            >"↑"</button>
                                            <button
                                                type="button"
                                                class="btn btn-sm"
                                                aria-label=format!("Move column {} down", idx + 1)
                                                disabled={idx + 1 >= total}
                                                on:click=move |_| prefs.update(|p| swap_vec_items(&mut p.visible_columns, idx, 1))
                                            >"↓"</button>
                                        </div>
                                    </div>
                                }
                            }).collect_view()
                        }}
                    </div>
                </div>

                <div class="genesis-subpanel stack">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <div>
                            <h3 style="margin:0;font-size:0.98rem;">"Conditional Coloring Rules"</h3>
                            <span class="subtle">"Tint matching rows (leave Column blank or *) or specific cells with an accessible accent border."</span>
                        </div>
                        <button
                            type="button"
                            class="btn btn-sm"
                            on:click=move |_| {
                                let id = next_uid.get_untracked();
                                next_uid.set(id + 1);
                                prefs.update(|p| {
                                    p.coloring_rules.push(ColumnColorRuleDto {
                                        id: format!("rule-{id}"),
                                        column: "*".to_string(),
                                        condition_field: "rating".to_string(),
                                        operator: ColorRuleOperatorDto::GreaterThan,
                                        value: "7".to_string(),
                                        color_hex: "#E2BA6F".to_string(),
                                        icon_name: None,
                                    });
                                });
                            }
                        >"+ Add Coloring Rule"</button>
                    </div>

                    <Show
                        when=move || !prefs.get().coloring_rules.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No coloring rules defined yet."</p>
                        }
                    >
                        <div class="stack" style="gap:8px;">
                            {move || {
                                let rules = prefs.get().coloring_rules;
                                rules.into_iter().enumerate().map(|(idx, rule)| {
                                    let col_id = format!("cr-col-{idx}");
                                    let fld_id = format!("cr-fld-{idx}");
                                    let op_id = format!("cr-op-{idx}");
                                    let val_id = format!("cr-val-{idx}");
                                    let clr_id = format!("cr-clr-{idx}");
                                    let hex_id = format!("cr-hex-{idx}");
                                    let ico_id = format!("cr-ico-{idx}");
                                    let picker_hex = sanitize_hex_for_picker(&rule.color_hex);
                                    view! {
                                        <div class="prefs-rule-card stack" style="gap:8px;">
                                            <div class="form-grid-4">
                                                <div class="field">
                                                    <label for=col_id.clone()>"Target Column (* = row)"</label>
                                                    <input
                                                        id=col_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="* or title"
                                                        prop:value=rule.column
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.column = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=fld_id.clone()>"Condition Field"</label>
                                                    <select
                                                        id=fld_id
                                                        class="select"
                                                        prop:value=rule.condition_field
                                                        on:change=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.condition_field = v;
                                                                }
                                                            });
                                                        }
                                                    >
                                                        {CONDITION_FIELDS.iter().map(|(k, lbl)| view! {
                                                            <option value=*k>{*lbl}</option>
                                                        }).collect_view()}
                                                    </select>
                                                </div>
                                                <div class="field">
                                                    <label for=op_id.clone()>"Operator"</label>
                                                    <select
                                                        id=op_id
                                                        class="select"
                                                        prop:value=rule.operator.as_str().to_string()
                                                        on:change=move |ev| {
                                                            let next = ColorRuleOperatorDto::from_str_lossy(&event_target_value(&ev));
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.operator = next;
                                                                }
                                                            });
                                                        }
                                                    >
                                                        {ColorRuleOperatorDto::ALL.iter().map(|(op, lbl)| view! {
                                                            <option value=op.as_str()>{*lbl}</option>
                                                        }).collect_view()}
                                                    </select>
                                                </div>
                                                <div class="field">
                                                    <label for=val_id.clone()>"Match Value"</label>
                                                    <input
                                                        id=val_id
                                                        class="input"
                                                        type="text"
                                                        placeholder="e.g. 7 or favorites"
                                                        prop:value=rule.value
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.value = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                            </div>
                                            <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                                                <div class="row" style="gap:8px;flex-wrap:wrap;">
                                                    <label for=clr_id.clone() class="subtle" style="font-size:0.8rem;">"Color"</label>
                                                    <input
                                                        id=clr_id
                                                        class="prefs-color-input"
                                                        type="color"
                                                        aria-label=format!("Pick color for coloring rule {}", idx + 1)
                                                        prop:value=picker_hex
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.color_hex = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                    <input
                                                        id=hex_id
                                                        class="input mono"
                                                        type="text"
                                                        aria-label=format!("Color hex for rule {}", idx + 1)
                                                        style="width:104px;"
                                                        prop:value=rule.color_hex
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    r.color_hex = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                    <label for=ico_id.clone() class="subtle" style="font-size:0.8rem;">"Icon / Marker"</label>
                                                    <input
                                                        id=ico_id
                                                        class="input"
                                                        type="text"
                                                        style="width:120px;"
                                                        placeholder="optional e.g. ★"
                                                        prop:value=rule.icon_name.unwrap_or_default()
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(r) = p.coloring_rules.get_mut(idx) {
                                                                    let t = v.trim();
                                                                    r.icon_name = if t.is_empty() { None } else { Some(t.to_string()) };
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <button
                                                    type="button"
                                                    class="btn btn-danger btn-sm"
                                                    aria-label=format!("Remove coloring rule {}", idx + 1)
                                                    on:click=move |_| prefs.update(|p| {
                                                        if idx < p.coloring_rules.len() {
                                                            p.coloring_rules.remove(idx);
                                                        }
                                                    })
                                                >"Remove"</button>
                                            </div>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>
                </div>
            </div>

            // ---- Tab 6: Shortcuts & Tweaks ----
            <div
                id="prefs-panel-shortcuts-tweaks"
                role="tabpanel"
                aria-labelledby="prefs-tab-shortcuts-tweaks"
                hidden=move || active_tab.get() != PrefsTab::ShortcutsTweaks
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div>
                        <h3 style="margin:0;font-size:0.98rem;">"Keyboard Shortcut Overrides"</h3>
                        <span class="subtle">"Override Library view shortcuts. Leave unset to keep defaults."</span>
                    </div>
                    <div class="prefs-shortcut-hints">
                        {SHORTCUT_ACTION_HINTS.iter().map(|(act, desc, def)| view! {
                            <span class="badge badge-muted">
                                {format!("{act}: {desc} (default: {def})")}
                            </span>
                        }).collect_view()}
                    </div>
                    <Show
                        when=move || !prefs.get().keyboard_shortcuts.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No custom shortcut overrides set (using defaults)."</p>
                        }
                    >
                        <div class="prefs-list" role="list" aria-label="Custom keyboard shortcuts">
                            {move || {
                                prefs.get().keyboard_shortcuts.into_iter().map(|(action, binding)| {
                                    let act_edit = action.clone();
                                    let act_rm = action.clone();
                                    let inp_id = format!("sc-bind-{action}");
                                    view! {
                                        <div class="prefs-list-row" role="listitem">
                                            <span class="mono" style="font-weight:600;min-width:160px;">{action.clone()}</span>
                                            <input
                                                id=inp_id
                                                class="input mono"
                                                type="text"
                                                aria-label=format!("Shortcut binding for {action}")
                                                style="max-width:180px;"
                                                prop:value=binding
                                                on:input=move |ev| {
                                                    let v = event_target_value(&ev);
                                                    let k = act_edit.clone();
                                                    prefs.update(|p| {
                                                        p.keyboard_shortcuts.insert(k, v);
                                                    });
                                                }
                                            />
                                            <button
                                                type="button"
                                                class="btn btn-danger btn-sm"
                                                aria-label=format!("Remove shortcut override for {action}")
                                                on:click=move |_| {
                                                    let k = act_rm.clone();
                                                    prefs.update(|p| {
                                                        p.keyboard_shortcuts.remove(&k);
                                                    });
                                                }
                                            >"Remove"</button>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="new-sc-action">"Action Key"</label>
                            <select
                                id="new-sc-action"
                                class="select mono"
                                prop:value=new_sc_action
                                on:change=move |ev| new_sc_action.set(event_target_value(&ev))
                            >
                                {SHORTCUT_ACTION_HINTS.iter().map(|(k, desc, _)| view! {
                                    <option value=*k>{format!("{k} — {desc}")}</option>
                                }).collect_view()}
                            </select>
                        </div>
                        <div class="field">
                            <label for="new-sc-binding">"Key Binding (e.g. f, Ctrl+Shift+k)"</label>
                            <input
                                id="new-sc-binding"
                                class="input mono"
                                type="text"
                                placeholder="e.g. s"
                                prop:value=new_sc_binding
                                on:input=move |ev| new_sc_binding.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="justify-content:flex-end;">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    let action = new_sc_action.get_untracked().trim().to_string();
                                    let binding = new_sc_binding.get_untracked().trim().to_string();
                                    if !action.is_empty() && !binding.is_empty() {
                                        prefs.update(|p| {
                                            p.keyboard_shortcuts.insert(action, binding);
                                        });
                                        new_sc_binding.set(String::new());
                                    }
                                }
                            >"+ Set Override"</button>
                        </div>
                    </div>
                </div>

                <div class="genesis-subpanel stack">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <div>
                            <h3 style="margin:0;font-size:0.98rem;">"Advanced Tweaks (JSON)"</h3>
                            <span class="subtle">"Edit Calibre tweak keys such as title sorting, article lists, and default sort column."</span>
                        </div>
                        <button
                            type="button"
                            class="btn btn-sm"
                            on:click=move |_| {
                                let raw = tweaks_json.get_untracked();
                                match serde_json::from_str::<BTreeMap<String, Value>>(&raw) {
                                    Ok(map) => {
                                        tweaks_json.set(
                                            serde_json::to_string_pretty(&map).unwrap_or(raw),
                                        );
                                        tweaks_json_error.set(None);
                                    }
                                    Err(e) => tweaks_json_error.set(Some(format!("Invalid JSON: {e}"))),
                                }
                            }
                        >"Format JSON"</button>
                    </div>
                    <div class="field">
                        <label for="pref-tweaks-json">"Tweaks JSON Object"</label>
                        <textarea
                            id="pref-tweaks-json"
                            class="textarea mono"
                            rows="8"
                            prop:value=tweaks_json
                            on:input=move |ev| {
                                let raw = event_target_value(&ev);
                                match serde_json::from_str::<BTreeMap<String, Value>>(&raw) {
                                    Ok(_) => tweaks_json_error.set(None),
                                    Err(e) => tweaks_json_error.set(Some(format!("Invalid JSON: {e}"))),
                                }
                                tweaks_json.set(raw);
                            }
                        ></textarea>
                    </div>
                    <ErrorBanner message=tweaks_json_error.into() />
                </div>
            </div>

            // ---- Tab 7: Templates ----
            <div
                id="prefs-panel-templates"
                role="tabpanel"
                aria-labelledby="prefs-tab-templates"
                hidden=move || active_tab.get() != PrefsTab::Templates
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div>
                        <h3 style="margin:0;font-size:0.98rem;">"Stored Template Functions"</h3>
                        <span class="subtle">"Reusable templates referenced in any template or plugboard via {@name} or {stored:name}."</span>
                    </div>
                    <Show
                        when=move || !prefs.get().stored_templates.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No stored templates yet."</p>
                        }
                    >
                        <div class="stack" style="gap:8px;">
                            {move || {
                                prefs.get().stored_templates.into_iter().map(|(name, body)| {
                                    let name_edit = name.clone();
                                    let name_rm = name.clone();
                                    let body_id = format!("tpl-body-{name}");
                                    view! {
                                        <div class="prefs-rule-card stack" style="gap:6px;">
                                            <div class="row-between">
                                                <span class="mono badge badge-info">{format!("{{@{name}}}")}</span>
                                                <button
                                                    type="button"
                                                    class="btn btn-danger btn-sm"
                                                    aria-label=format!("Delete stored template {name}")
                                                    on:click=move |_| {
                                                        let k = name_rm.clone();
                                                        prefs.update(|p| {
                                                            p.stored_templates.remove(&k);
                                                        });
                                                    }
                                                >"Delete"</button>
                                            </div>
                                            <label for=body_id.clone() class="sr-only">{format!("Body for stored template {name}")}</label>
                                            <textarea
                                                id=body_id
                                                class="textarea mono"
                                                rows="2"
                                                prop:value=body
                                                on:input=move |ev| {
                                                    let v = event_target_value(&ev);
                                                    let k = name_edit.clone();
                                                    prefs.update(|p| {
                                                        p.stored_templates.insert(k, v);
                                                    });
                                                }
                                            ></textarea>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="new-tpl-name">"Function Name"</label>
                            <input
                                id="new-tpl-name"
                                class="input mono"
                                type="text"
                                placeholder="e.g. citation"
                                prop:value=new_tpl_name
                                on:input=move |ev| new_tpl_name.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="new-tpl-body">"Template Body"</label>
                            <input
                                id="new-tpl-body"
                                class="input mono"
                                type="text"
                                placeholder="{authors} — {title}"
                                prop:value=new_tpl_body
                                on:input=move |ev| new_tpl_body.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="justify-content:flex-end;">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    let name = new_tpl_name.get_untracked().trim().to_string();
                                    let body = new_tpl_body.get_untracked();
                                    if !name.is_empty() {
                                        prefs.update(|p| {
                                            p.stored_templates.insert(name, body);
                                        });
                                        new_tpl_name.set(String::new());
                                        new_tpl_body.set(String::new());
                                    }
                                }
                            >"+ Add Template"</button>
                        </div>
                    </div>
                </div>

                <div class="genesis-subpanel stack">
                    <h3 style="margin:0;font-size:0.98rem;">"Live Template Tester"</h3>
                    <div class="form-grid-3">
                        <div class="field">
                            <label for="tpl-test-book-id">"Book ID"</label>
                            <input
                                id="tpl-test-book-id"
                                class="input mono"
                                type="number"
                                min="1"
                                prop:value=tpl_test_book_id
                                on:input=move |ev| tpl_test_book_id.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="grid-column:span 2;">
                            <label for="tpl-test-expr">"Template Expression"</label>
                            <div class="row" style="gap:8px;flex-wrap:nowrap;">
                                <input
                                    id="tpl-test-expr"
                                    class="input mono"
                                    type="text"
                                    style="flex:1;"
                                    placeholder="{@citation} [{formats}]"
                                    prop:value=tpl_test_expr
                                    on:input=move |ev| tpl_test_expr.set(event_target_value(&ev))
                                />
                                <button
                                    type="button"
                                    class="btn btn-primary btn-sm"
                                    disabled=tpl_test_busy
                                    on:click=on_eval_template
                                >
                                    {move || if tpl_test_busy.get() { "Evaluating…" } else { "Evaluate" }}
                                </button>
                            </div>
                        </div>
                    </div>
                    <ErrorBanner message=tpl_test_err.into() />
                    <Show when=move || tpl_test_out.get().is_some()>
                        {move || tpl_test_out.get().map(|res| view! {
                            <div class="banner banner-ok" role="status" style="flex-direction:column;align-items:flex-start;gap:4px;">
                                <span class="subtle" style="font-size:0.8rem;">
                                    {format!("Result for book #{} ({})", res.book_id, res.template)}
                                </span>
                                <code class="mono" style="word-break:break-word;font-size:0.95rem;">
                                    {if res.result.is_empty() { "(empty output)".to_string() } else { res.result }}
                                </code>
                            </div>
                        })}
                    </Show>
                </div>
            </div>

            // ---- Tab 8: Email & Metadata Sources ----
            <div
                id="prefs-panel-email-metadata"
                role="tabpanel"
                aria-labelledby="prefs-tab-email-metadata"
                hidden=move || active_tab.get() != PrefsTab::EmailMetadata
                class="prefs-tabpanel stack"
            >
                <div class="genesis-subpanel stack">
                    <div class="row-between" style="flex-wrap:wrap;gap:8px;">
                        <div>
                            <h3 style="margin:0;font-size:0.98rem;">"SMTP Email Delivery Profiles"</h3>
                            <span class="subtle">"Passwords are write-only and never echoed back from the server."</span>
                        </div>
                        <div class="field" style="min-width:190px;">
                            <label for="pref-default-email-profile">"Default Profile"</label>
                            <select
                                id="pref-default-email-profile"
                                class="select"
                                prop:value=move || prefs.get().email_delivery.default_profile.unwrap_or_default()
                                on:change=move |ev| {
                                    let v = event_target_value(&ev);
                                    prefs.update(|p| {
                                        p.email_delivery.default_profile = if v.is_empty() { None } else { Some(v) };
                                    });
                                }
                            >
                                <option value="">"None"</option>
                                {move || prefs.get().email_delivery.profiles.into_iter().map(|ep| {
                                    let opt_label = if ep.name.is_empty() { ep.id.clone() } else { ep.name };
                                    view! {
                                        <option value=ep.id>{opt_label}</option>
                                    }
                                }).collect_view()}
                            </select>
                        </div>
                    </div>

                    <Show
                        when=move || !prefs.get().email_delivery.profiles.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No SMTP profiles configured yet."</p>
                        }
                    >
                        <div class="stack" style="gap:10px;">
                            {move || {
                                let profiles = prefs.get().email_delivery.profiles;
                                profiles.into_iter().enumerate().map(|(idx, prof)| {
                                    let pid = prof.id.clone();
                                    let pid_pw = pid.clone();
                                    let pid_clr = pid.clone();
                                    let pid_clr_check = pid.clone();
                                    let pid_rm = pid.clone();
                                    let has_pw = prof.has_password;
                                    let name_id = format!("smtp-name-{idx}");
                                    let host_id = format!("smtp-host-{idx}");
                                    let port_id = format!("smtp-port-{idx}");
                                    let user_id = format!("smtp-user-{idx}");
                                    let pw_id = format!("smtp-pw-{idx}");
                                    let penv_id = format!("smtp-penv-{idx}");
                                    let from_id = format!("smtp-from-{idx}");
                                    let rcpt_id = format!("smtp-rcpt-{idx}");
                                    let tls_id = format!("smtp-tls-{idx}");
                                    let clr_id = format!("smtp-clr-{idx}");
                                    let rcpt_raw = prof.recipients.join(", ");
                                    view! {
                                        <div class="prefs-rule-card stack" style="gap:8px;">
                                            <div class="row-between" style="flex-wrap:wrap;gap:6px;">
                                                <div class="row" style="gap:8px;">
                                                    <strong>{if prof.name.is_empty() { prof.id.clone() } else { prof.name.clone() }}</strong>
                                                    <span class="mono subtle" style="font-size:0.78rem;">{prof.id.clone()}</span>
                                                    <span class=if has_pw { "badge badge-ok" } else { "badge badge-muted" }>
                                                        {if has_pw { "Password stored" } else { "No password" }}
                                                    </span>
                                                </div>
                                                <button
                                                    type="button"
                                                    class="btn btn-danger btn-sm"
                                                    aria-label=format!("Remove email profile {}", prof.name)
                                                    on:click=move |_| {
                                                        let remove_id = pid_rm.clone();
                                                        prefs.update(|p| {
                                                            p.email_delivery.profiles.retain(|x| x.id != remove_id);
                                                            if p.email_delivery.default_profile.as_deref() == Some(remove_id.as_str()) {
                                                                p.email_delivery.default_profile = None;
                                                            }
                                                        });
                                                        email_new_passwords.update(|m| { m.remove(&remove_id); });
                                                        email_clear_passwords.update(|s| { s.remove(&remove_id); });
                                                    }
                                                >"Remove"</button>
                                            </div>
                                            <div class="form-grid-3">
                                                <div class="field">
                                                    <label for=name_id.clone()>"Profile Name"</label>
                                                    <input
                                                        id=name_id
                                                        class="input"
                                                        type="text"
                                                        prop:value=prof.name
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    ep.name = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=host_id.clone()>"SMTP Host"</label>
                                                    <input
                                                        id=host_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="smtp.example.org"
                                                        prop:value=prof.smtp_host
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    ep.smtp_host = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=port_id.clone()>"SMTP Port"</label>
                                                    <input
                                                        id=port_id
                                                        class="input mono"
                                                        type="number"
                                                        min="1"
                                                        max="65535"
                                                        prop:value=prof.smtp_port.to_string()
                                                        on:input=move |ev| {
                                                            if let Ok(port) = event_target_value(&ev).parse::<u16>()
                                                                && port > 0
                                                            {
                                                                prefs.update(|p| {
                                                                    if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                        ep.smtp_port = port;
                                                                    }
                                                                });
                                                            }
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=user_id.clone()>"Username"</label>
                                                    <input
                                                        id=user_id
                                                        class="input"
                                                        type="text"
                                                        prop:value=prof.username.unwrap_or_default()
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    let t = v.trim();
                                                                    ep.username = if t.is_empty() { None } else { Some(t.to_string()) };
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=pw_id.clone()>"SMTP Password (masked)"</label>
                                                    <input
                                                        id=pw_id
                                                        class="input mono"
                                                        type="password"
                                                        autocomplete="new-password"
                                                        placeholder=if has_pw {
                                                            "Stored — leave blank to keep"
                                                        } else {
                                                            "Enter new password"
                                                        }
                                                        prop:value=move || {
                                                            email_new_passwords.get().get(&pid_pw).cloned().unwrap_or_default()
                                                        }
                                                        on:input={
                                                            let key = pid.clone();
                                                            move |ev| {
                                                                let v = event_target_value(&ev);
                                                                if v.is_empty() {
                                                                    email_new_passwords.update(|m| { m.remove(&key); });
                                                                } else {
                                                                    email_clear_passwords.update(|s| { s.remove(&key); });
                                                                    email_new_passwords.update(|m| { m.insert(key.clone(), v); });
                                                                }
                                                            }
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=penv_id.clone()>"Password Env Var (optional)"</label>
                                                    <input
                                                        id=penv_id
                                                        class="input mono"
                                                        type="text"
                                                        placeholder="SMTP_PASSWORD"
                                                        prop:value=prof.password_env.unwrap_or_default()
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    let t = v.trim();
                                                                    ep.password_env = if t.is_empty() { None } else { Some(t.to_string()) };
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field">
                                                    <label for=from_id.clone()>"From Address"</label>
                                                    <input
                                                        id=from_id
                                                        class="input"
                                                        type="email"
                                                        placeholder="library@example.org"
                                                        prop:value=prof.from_address
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    ep.from_address = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                                <div class="field" style="grid-column:span 2;">
                                                    <label for=rcpt_id.clone()>"Recipients (comma-separated)"</label>
                                                    <input
                                                        id=rcpt_id
                                                        class="input"
                                                        type="text"
                                                        placeholder="reader@kindle.com"
                                                        prop:value=rcpt_raw
                                                        on:input=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    ep.recipients = parse_csv_tags(&v);
                                                                }
                                                            });
                                                        }
                                                    />
                                                </div>
                                            </div>
                                            <div class="row" style="gap:16px;flex-wrap:wrap;">
                                                <label for=tls_id.clone() class="row" style="gap:6px;cursor:pointer;">
                                                    <input
                                                        id=tls_id.clone()
                                                        type="checkbox"
                                                        prop:checked=prof.use_tls
                                                        on:change=move |ev| {
                                                            let v = event_target_checked(&ev);
                                                            prefs.update(|p| {
                                                                if let Some(ep) = p.email_delivery.profiles.get_mut(idx) {
                                                                    ep.use_tls = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                    <span>"Use TLS"</span>
                                                </label>
                                                {has_pw.then(|| {
                                                    let key_chk = pid_clr_check.clone();
                                                    let key_chg = pid_clr.clone();
                                                    let cid = clr_id.clone();
                                                    view! {
                                                        <label for=cid.clone() class="row" style="gap:6px;cursor:pointer;">
                                                            <input
                                                                id=cid.clone()
                                                                type="checkbox"
                                                                prop:checked=move || email_clear_passwords.get().contains(&key_chk)
                                                                on:change=move |ev| {
                                                                    let checked = event_target_checked(&ev);
                                                                    email_clear_passwords.update(|s| {
                                                                        if checked {
                                                                            s.insert(key_chg.clone());
                                                                        } else {
                                                                            s.remove(&key_chg);
                                                                        }
                                                                    });
                                                                    if checked {
                                                                        email_new_passwords.update(|m| { m.remove(&key_chg); });
                                                                    }
                                                                }
                                                            />
                                                            <span>"Clear stored password on save"</span>
                                                        </label>
                                                    }
                                                })}
                                            </div>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>

                    <div class="form-grid-4">
                        <div class="field">
                            <label for="new-smtp-name">"New Profile Name"</label>
                            <input
                                id="new-smtp-name"
                                class="input"
                                type="text"
                                placeholder="Kindle Delivery"
                                prop:value=new_email_name
                                on:input=move |ev| new_email_name.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="new-smtp-host">"SMTP Host"</label>
                            <input
                                id="new-smtp-host"
                                class="input mono"
                                type="text"
                                placeholder="smtp.gmail.com"
                                prop:value=new_email_host
                                on:input=move |ev| new_email_host.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field">
                            <label for="new-smtp-port">"Port"</label>
                            <input
                                id="new-smtp-port"
                                class="input mono"
                                type="number"
                                min="1"
                                max="65535"
                                prop:value=new_email_port
                                on:input=move |ev| new_email_port.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="field" style="justify-content:flex-end;">
                            <button
                                type="button"
                                class="btn btn-sm"
                                on:click=move |_| {
                                    let name = new_email_name.get_untracked().trim().to_string();
                                    let host = new_email_host.get_untracked().trim().to_string();
                                    let port = new_email_port.get_untracked().trim().parse::<u16>().unwrap_or(587).max(1);
                                    if name.is_empty() && host.is_empty() {
                                        return;
                                    }
                                    let uid = next_uid.get_untracked();
                                    next_uid.set(uid + 1);
                                    let id = format!("smtp-{uid}");
                                    prefs.update(|p| {
                                        p.email_delivery.profiles.push(EmailProfileDto {
                                            id: id.clone(),
                                            name: if name.is_empty() { id.clone() } else { name },
                                            smtp_host: host,
                                            smtp_port: port,
                                            use_tls: true,
                                            ..Default::default()
                                        });
                                        if p.email_delivery.default_profile.is_none() {
                                            p.email_delivery.default_profile = Some(id);
                                        }
                                    });
                                    new_email_name.set(String::new());
                                    new_email_host.set(String::new());
                                    new_email_port.set("587".to_string());
                                }
                            >"+ Add SMTP Profile"</button>
                        </div>
                    </div>
                </div>

                <div class="genesis-subpanel stack">
                    <div>
                        <h3 style="margin:0;font-size:0.98rem;">"Metadata Download Sources"</h3>
                        <span class="subtle">"Enable/disable sources and reorder priority (top runs first)."</span>
                    </div>
                    <Show
                        when=move || !prefs.get().metadata_sources.is_empty()
                        fallback=move || view! {
                            <p class="subtle" style="margin:0;">"No metadata sources listed."</p>
                        }
                    >
                        <div class="prefs-list" role="list" aria-label="Metadata source priority list">
                            {move || {
                                let mut sources = prefs.get().metadata_sources;
                                sources.sort_by_key(|s| s.priority);
                                let total = sources.len();
                                sources.into_iter().enumerate().map(|(idx, src)| {
                                    let chk_id = format!("meta-src-{idx}");
                                    view! {
                                        <div class="prefs-list-row" role="listitem">
                                            <div class="row" style="gap:10px;flex:1;">
                                                <span class="badge badge-info mono">{format!("#{}", src.priority)}</span>
                                                <input
                                                    id=chk_id.clone()
                                                    type="checkbox"
                                                    prop:checked=src.enabled
                                                    on:change=move |ev| {
                                                        let v = event_target_checked(&ev);
                                                        prefs.update(|p| {
                                                            p.metadata_sources.sort_by_key(|s| s.priority);
                                                            if let Some(s) = p.metadata_sources.get_mut(idx) {
                                                                s.enabled = v;
                                                            }
                                                        });
                                                    }
                                                />
                                                <label for=chk_id class="mono" style="font-weight:600;cursor:pointer;">{src.id}</label>
                                            </div>
                                            <div class="row" style="gap:6px;">
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    aria-label=format!("Move metadata source {} up", idx + 1)
                                                    disabled=idx == 0
                                                    on:click=move |_| prefs.update(|p| {
                                                        p.metadata_sources.sort_by_key(|s| s.priority);
                                                        swap_vec_items(&mut p.metadata_sources, idx, -1);
                                                        renumber_source_priorities(&mut p.metadata_sources);
                                                    })
                                                >"↑"</button>
                                                <button
                                                    type="button"
                                                    class="btn btn-sm"
                                                    aria-label=format!("Move metadata source {} down", idx + 1)
                                                    disabled={idx + 1 >= total}
                                                    on:click=move |_| prefs.update(|p| {
                                                        p.metadata_sources.sort_by_key(|s| s.priority);
                                                        swap_vec_items(&mut p.metadata_sources, idx, 1);
                                                        renumber_source_priorities(&mut p.metadata_sources);
                                                    })
                                                >"↓"</button>
                                            </div>
                                        </div>
                                    }
                                }).collect_view()
                            }}
                        </div>
                    </Show>
                </div>
            </div>
            </div>
            </div>
        </section>
    }
}
