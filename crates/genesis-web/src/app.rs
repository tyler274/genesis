//! Top-level Leptos 0.8 router, auth gate, and Tauri Desktop event/bootstrap bridge.

use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::provide_meta_context;
use leptos_router::components::{Redirect, Route, Router, Routes};
use leptos_router::hooks::use_navigate;
use leptos_router::path;

use crate::components::{
    A11yPreferences, AppShell, LiveAnnouncer, LiveRegions, ToastHost, apply_a11y_dom,
};
use crate::format::is_network_error;
use crate::state::{AppState, ToastKind, apply_lang_dom};
use crate::tauri_bridge::{
    self, CMD_GET_DESKTOP_BOOTSTRAP, CMD_IMPORT_BOOK_PATHS, CMD_OPEN_BOOK_IN_NEW_WINDOW,
    DesktopBootstrap, DesktopImportResult, DesktopMenuAction, EVENT_BACKUP_CREATED,
    EVENT_DRAG_STATE, EVENT_FILES_DROPPED, EVENT_LIBRARY_SWITCHED, EVENT_MENU_ACTION,
    EVENT_OPEN_BOOK, TauriEventListener, extract_drag_active, extract_dropped_paths,
    extract_library_switched_path, extract_menu_action_name, extract_open_book_id,
    format_backup_created_toast, parse_menu_action,
};
use crate::views::library::LibraryView;
use crate::views::login::LoginView;
use crate::views::reader::ReaderView;
use crate::views::settings::SettingsView;
use crate::views::studio::StudioView;

#[component]
fn ProtectedRoute<F, IV>(render: F) -> impl IntoView
where
    F: Fn() -> IV + Send + Sync + Clone + 'static,
    IV: IntoView + 'static,
{
    let state = expect_context::<AppState>();
    let render = StoredValue::new(render);
    view! {
        <Show
            when=move || state.auth_checked.get()
            fallback=move || view! {
                <div style="min-height:100vh;display:flex;align-items:center;justify-content:center;" class="muted">
                    "Verifying session…"
                </div>
            }
        >
            <Show
                when=move || state.user.get().is_some()
                fallback=move || view! { <Redirect path="/login" /> }
            >
                <AppShell>{render.with_value(|f| f())}</AppShell>
            </Show>
        </Show>
    }
}

/// Subscribes to native Tauri Desktop events and handles cold-launch open-book routing.
#[component]
fn DesktopEventBridge(
    pending_open_book_id: RwSignal<Option<i64>>,
    drag_active: RwSignal<bool>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let navigate = use_navigate();
    let listeners: StoredValue<Vec<TauriEventListener>, LocalStorage> =
        StoredValue::new_local(Vec::new());

    // Cold desktop bootstrap navigation: wait until auth is ready so ProtectedRoute does not redirect.
    let nav_pending = navigate.clone();
    Effect::new(move |_| {
        let ready = state.auth_checked.get() && state.user.get().is_some();
        let pending = pending_open_book_id.get();
        if ready
            && let Some(book_id) = pending
            && book_id > 0
        {
            pending_open_book_id.set(None);
            state.record_last_opened_book(book_id);
            nav_pending(&format!("/read/{book_id}"), Default::default());
        }
    });

    let nav_events = navigate;
    Effect::new(move |_| {
        if !tauri_bridge::is_tauri_runtime() {
            return;
        }
        let nav_menu = nav_events.clone();
        let nav_open = nav_events.clone();
        spawn_local(async move {
            let menu_handle = tauri_bridge::listen_tauri_event(EVENT_MENU_ACTION, move |payload| {
                let Some(name) = extract_menu_action_name(&payload) else {
                    return;
                };
                match parse_menu_action(&name) {
                    DesktopMenuAction::Library => nav_menu("/library", Default::default()),
                    DesktopMenuAction::Reader => {
                        let target = state.resolve_reader_href_untracked();
                        if target == "/library" {
                            state.push_toast("Open a book from Library to launch the Reader", ToastKind::Info);
                        }
                        nav_menu(&target, Default::default());
                    }
                    DesktopMenuAction::Studio => nav_menu("/studio", Default::default()),
                    DesktopMenuAction::Settings => nav_menu("/settings", Default::default()),
                    DesktopMenuAction::ToggleCommandPalette => {
                        state.request_command_palette_toggle();
                    }
                    DesktopMenuAction::ToggleFullscreen => {
                        state.request_fullscreen_toggle();
                        tauri_bridge::toggle_browser_fullscreen();
                    }
                    DesktopMenuAction::ZoomIn => state.adjust_ui_scale(1),
                    DesktopMenuAction::ZoomOut => state.adjust_ui_scale(-1),
                    DesktopMenuAction::ZoomReset => state.reset_ui_scale(),
                    DesktopMenuAction::OpenShortcuts => state.toggle_shortcuts_modal(),
                    DesktopMenuAction::OpenA11yGuide => {
                        state.a11y_bar_open_tick.update(|n| *n = n.wrapping_add(1));
                    }
                    DesktopMenuAction::MigrateCalibre => {
                        state
                            .settings_scroll_target
                            .set(Some("migrate-calibre".into()));
                        nav_menu("/settings", Default::default());
                    }
                    DesktopMenuAction::SwitchServer => {
                        state
                            .settings_scroll_target
                            .set(Some("server-connection".into()));
                        nav_menu("/settings", Default::default());
                    }
                    DesktopMenuAction::OpenBookWindow => {
                        if let Some(bid) =
                            state.last_opened_book_id.get_untracked().filter(|&id| id > 0)
                        {
                            let title = state
                                .known_book_titles
                                .with_untracked(|m| m.get(&bid).cloned());
                            spawn_local(async move {
                                let args = serde_json::json!({
                                    "bookId": bid,
                                    "title": title,
                                });
                                if let Err(err) =
                                    tauri_bridge::invoke::<_, serde_json::Value>(
                                        CMD_OPEN_BOOK_IN_NEW_WINDOW,
                                        &args,
                                    )
                                    .await
                                {
                                    state.push_toast(
                                        format!("Could not open book window: {err}"),
                                        ToastKind::Error,
                                    );
                                }
                            });
                        } else {
                            state.push_toast("Open a book first", ToastKind::Info);
                        }
                    }
                    DesktopMenuAction::Unknown(_) => {}
                }
            })
            .await;
            if let Ok(handle) = menu_handle {
                listeners.update_value(|list| list.push(handle));
            }

            let open_handle = tauri_bridge::listen_tauri_event(EVENT_OPEN_BOOK, move |payload| {
                if let Some(book_id) = extract_open_book_id(&payload) {
                    state.record_last_opened_book(book_id);
                    nav_open(&format!("/read/{book_id}"), Default::default());
                }
            })
            .await;
            if let Ok(handle) = open_handle {
                listeners.update_value(|list| list.push(handle));
            }

            let drag_handle = tauri_bridge::listen_tauri_event(EVENT_DRAG_STATE, move |payload| {
                if let Some(active) = extract_drag_active(&payload) {
                    drag_active.set(active);
                }
            })
            .await;
            if let Ok(handle) = drag_handle {
                listeners.update_value(|list| list.push(handle));
            }

            let switched_handle =
                tauri_bridge::listen_tauri_event(EVENT_LIBRARY_SWITCHED, move |payload| {
                    if let Some(path) = extract_library_switched_path(&payload) {
                        state.desktop_library_path.set(Some(path.clone()));
                        state.push_toast(format!("Switched library to {path}"), ToastKind::Ok);
                    } else {
                        state.push_toast("Desktop library switched", ToastKind::Ok);
                    }
                    state.request_library_refresh();
                })
                .await;
            if let Ok(handle) = switched_handle {
                listeners.update_value(|list| list.push(handle));
            }

            let backup_handle =
                tauri_bridge::listen_tauri_event(EVENT_BACKUP_CREATED, move |payload| {
                    state.push_toast(format_backup_created_toast(&payload), ToastKind::Ok);
                })
                .await;
            if let Ok(handle) = backup_handle {
                listeners.update_value(|list| list.push(handle));
            }

            let drop_handle =
                tauri_bridge::listen_tauri_event(EVENT_FILES_DROPPED, move |payload| {
                    drag_active.set(false);
                    let paths = extract_dropped_paths(&payload);
                    if paths.is_empty() {
                        return;
                    }
                    let count = paths.len();
                    state.push_toast(
                        format!(
                            "Importing {count} dropped book{}…",
                            if count == 1 { "" } else { "s" }
                        ),
                        ToastKind::Info,
                    );
                    spawn_local(async move {
                        let args = serde_json::json!({ "paths": paths });
                        match tauri_bridge::invoke::<_, DesktopImportResult>(
                            CMD_IMPORT_BOOK_PATHS,
                            &args,
                        )
                        .await
                        {
                            Ok(res) => {
                                state.push_toast(res.summary_message(count), ToastKind::Ok);
                                state.request_library_refresh();
                            }
                            Err(err) => {
                                state.push_toast(format!("Import failed: {err}"), ToastKind::Error);
                            }
                        }
                    });
                })
                .await;
            if let Ok(handle) = drop_handle {
                listeners.update_value(|list| list.push(handle));
            }
        });
    });

    on_cleanup(move || {
        listeners.update_value(|list| {
            for mut h in list.drain(..) {
                h.unlisten();
            }
        });
    });

    view! {}
}

#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();
    let state = AppState::init();
    let a11y_prefs: RwSignal<A11yPreferences> = state.a11y;
    let announcer = LiveAnnouncer::new(a11y_prefs);
    let pending_open_book_id = RwSignal::new(None::<i64>);
    let drag_active = RwSignal::new(false);
    provide_context(state);
    provide_context(a11y_prefs);
    provide_context(announcer);

    // Keep document root data-* accessibility attributes synchronized reactively.
    Effect::new(move |_| {
        let p = a11y_prefs.get();
        apply_a11y_dom(&p);
    });

    // Keep <html lang="..." dir="rtl|ltr"> and script-appropriate font stack synchronized.
    Effect::new(move |_| {
        let lang = state.ui_lang.get();
        apply_lang_dom(&lang);
    });

    // Desktop bootstrap (embedded loopback + zero-login local mode) or standard browser auth probe.
    Effect::new(move |_| {
        spawn_local(async move {
            if tauri_bridge::is_tauri_runtime() {
                if let Ok(boot) =
                    tauri_bridge::invoke_empty::<DesktopBootstrap>(CMD_GET_DESKTOP_BOOTSTRAP).await
                {
                    let base = boot.normalized_base_url();
                    if !base.is_empty() {
                        state.set_desktop_api_base_url(&base, boot.is_local_mode());
                    } else {
                        state.desktop_local_mode.set(boot.is_local_mode());
                    }
                    if let Some(lib_path) = boot.library_path.clone() {
                        state.desktop_library_path.set(Some(lib_path));
                    }
                    state.local_auth_bypass.set(boot.local_auth_bypass);
                    state
                        .discovered_calibre_libraries
                        .set(boot.discovered_calibre_libraries.clone());
                    if let Some(book_id) = boot.pending_open_book_id.filter(|&id| id > 0) {
                        state.record_last_opened_book(book_id);
                        pending_open_book_id.set(Some(book_id));
                    }
                    if let Some(tok) = boot.auth_token.clone().filter(|t| !t.trim().is_empty()) {
                        state.token.set(Some(tok));
                    }
                    if boot.local_auth_bypass {
                        state.mark_online();
                        state.user.set(Some(boot.resolve_local_user()));
                        state.desktop_bootstrap_done.set(true);
                        state.auth_checked.set(true);
                        return;
                    }
                }
                state.desktop_bootstrap_done.set(true);
            }

            let client = state.client();
            match client.me().await {
                Ok(resp) => {
                    state.mark_online();
                    state.user.set(Some(resp.user));
                }
                Err(err) => {
                    if is_network_error(&err) {
                        state.mark_offline(format!("Unable to reach genesis-server: {err}"));
                    }
                    state.user.set(None);
                }
            }
            state.auth_checked.set(true);
        });
    });

    view! {
        <Router>
            <DesktopEventBridge pending_open_book_id=pending_open_book_id drag_active=drag_active />
            <Routes fallback=|| view! { <Redirect path="/library" /> }>
                <Route path=path!("/login") view=LoginView />
                <Route
                    path=path!("/")
                    view=|| view! { <ProtectedRoute render=LibraryView /> }
                />
                <Route
                    path=path!("/library")
                    view=|| view! { <ProtectedRoute render=LibraryView /> }
                />
                <Route
                    path=path!("/read/:id")
                    view=|| view! { <ProtectedRoute render=ReaderView /> }
                />
                <Route
                    path=path!("/studio")
                    view=|| view! { <ProtectedRoute render=StudioView /> }
                />
                <Route
                    path=path!("/studio/:id")
                    view=|| view! { <ProtectedRoute render=StudioView /> }
                />
                <Route
                    path=path!("/settings")
                    view=|| view! { <ProtectedRoute render=SettingsView /> }
                />
            </Routes>
            <Show when=move || drag_active.get()>
                <div
                    class="genesis-drag-overlay"
                    role="status"
                    aria-live="polite"
                    on:click=move |_| drag_active.set(false)
                >
                    <div class="genesis-drag-overlay-card">
                        <div class="genesis-drag-overlay-icon" aria-hidden="true">"↓"</div>
                        <div class="genesis-drag-overlay-title">"Drop EPUB, PDF, or M4B to import"</div>
                        <div class="genesis-drag-overlay-sub">
                            "Files are imported directly into your active Genesis library."
                        </div>
                    </div>
                </div>
            </Show>
            <LiveRegions />
            <ToastHost />
        </Router>
    }
}
