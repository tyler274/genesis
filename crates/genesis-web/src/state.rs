//! Reactive global application state, theme management, toasts, and `localStorage` persistence.

use std::collections::BTreeMap;

use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::ApiClient;
use crate::api_types::{BookAuthUser, HybridExecutionMode, KEY_UI_LANG};
use crate::format::normalize_base_url;
use crate::tauri_bridge;

pub use crate::components::a11y::{
    A11yPreferences, KEY_A11Y_PREFS, UI_SCALE_STEPS, apply_a11y_dom, load_a11y_prefs,
    save_a11y_prefs, snap_ui_scale,
};
pub use crate::components::shell_model::{
    DeviceClass, KEY_EINK_MODE, KEY_READING_INDEX, KEY_READING_STATS, KEY_SIDEBAR_COLLAPSED,
    MiniPlayerTrack, READING_INDEX_MAX, ReadingProgressRecord, ReadingSessionStats, ViewportTier,
    advance_reading_streak, classify_viewport_width, next_theme_preference,
    resolve_effective_theme, upsert_reading_progress,
};

pub const KEY_THEME: &str = "genesis_theme";
pub const KEY_SERVER_URL: &str = "genesis_server_url";
pub const KEY_TOKEN: &str = "genesis_token";
pub const KEY_HYBRID_MODE: &str = "genesis_hybrid_mode";
pub const KEY_READER_PREFS: &str = "genesis_reader_prefs";
pub const KEY_LAST_OPENED_BOOK_ID: &str = "genesis_last_opened_book_id";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Ok,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub id: u64,
    pub message: String,
    pub kind: ToastKind,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub user: RwSignal<Option<BookAuthUser>>,
    pub auth_checked: RwSignal<bool>,
    pub server_url: RwSignal<String>,
    pub api_base_url: RwSignal<String>,
    pub is_desktop_runtime: RwSignal<bool>,
    pub desktop_local_mode: RwSignal<bool>,
    pub local_auth_bypass: RwSignal<bool>,
    pub desktop_bootstrap_done: RwSignal<bool>,
    pub desktop_library_path: RwSignal<Option<String>>,
    pub discovered_calibre_libraries: RwSignal<Vec<tauri_bridge::DesktopDiscoveredLibrary>>,
    pub last_opened_book_id: RwSignal<Option<i64>>,
    pub first_library_book_id: RwSignal<Option<i64>>,
    pub known_book_titles: RwSignal<BTreeMap<i64, String>>,
    pub command_palette_tick: RwSignal<u64>,
    pub library_refresh_tick: RwSignal<u64>,
    pub fullscreen_toggle_tick: RwSignal<u64>,
    pub token: RwSignal<Option<String>>,
    pub theme: RwSignal<String>,
    pub hybrid_mode: RwSignal<HybridExecutionMode>,
    pub toasts: RwSignal<Vec<ToastItem>>,
    pub shortcuts_open: RwSignal<bool>,
    pub is_offline: RwSignal<bool>,
    pub reconnecting: RwSignal<bool>,
    pub offline_reason: RwSignal<Option<String>>,
    pub a11y: RwSignal<A11yPreferences>,
    pub sidebar_collapsed: RwSignal<bool>,
    pub sidebar_user_toggled: RwSignal<bool>,
    pub a11y_bar_open_tick: RwSignal<u64>,
    pub settings_scroll_target: RwSignal<Option<String>>,
    pub library_book_count: RwSignal<usize>,
    pub library_selected_count: RwSignal<usize>,
    pub reading_progress: RwSignal<BTreeMap<i64, ReadingProgressRecord>>,
    pub reading_stats: RwSignal<ReadingSessionStats>,
    pub mini_player: RwSignal<Option<MiniPlayerTrack>>,
    pub ui_lang: RwSignal<String>,
    pub ui_locale_override: RwSignal<Option<BTreeMap<String, String>>>,
    pub viewport_tier: RwSignal<ViewportTier>,
    pub device_class: RwSignal<DeviceClass>,
    pub eink_mode: RwSignal<bool>,
    next_toast_id: RwSignal<u64>,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

pub use crate::format::legacy_storage_key;

pub fn load_storage(key: &str) -> Option<String> {
    let s = storage()?;
    crate::format::load_storage_with_fallback(key, |k| s.get_item(k).ok().flatten())
}

pub fn save_storage(key: &str, value: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(key, value);
    }
}

pub fn remove_storage(key: &str) {
    if let Some(s) = storage() {
        let _ = s.remove_item(key);
        if let Some(legacy) = legacy_storage_key(key) {
            let _ = s.remove_item(&legacy);
        }
    }
}

pub fn load_reader_prefs() -> crate::api_types::ReaderPrefs {
    load_storage(KEY_READER_PREFS)
        .and_then(|raw| serde_json::from_str::<crate::api_types::ReaderPrefs>(&raw).ok())
        .map(crate::api_types::ReaderPrefs::sanitized)
        .unwrap_or_default()
}

pub fn save_reader_prefs(prefs: &crate::api_types::ReaderPrefs) {
    let clean = prefs.clone().sanitized();
    if let Ok(json) = serde_json::to_string(&clean) {
        save_storage(KEY_READER_PREFS, &json);
    }
}

/// Returns `true` when the OS/browser reports `prefers-color-scheme: dark`.
pub fn system_prefers_dark() -> bool {
    let Some(win) = web_sys::window() else {
        return true;
    };
    let Ok(mm_val) = js_sys::Reflect::get(
        win.as_ref(),
        &wasm_bindgen::JsValue::from_str("matchMedia"),
    ) else {
        return true;
    };
    let Ok(mm_fn) = wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(mm_val) else {
        return true;
    };
    let Ok(mql) = mm_fn.call1(
        win.as_ref(),
        &wasm_bindgen::JsValue::from_str("(prefers-color-scheme: dark)"),
    ) else {
        return true;
    };
    js_sys::Reflect::get(&mql, &wasm_bindgen::JsValue::from_str("matches"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn apply_theme_dom(theme: &str) {
    let resolved = resolve_effective_theme(theme, system_prefers_dark());
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(root) = doc.document_element()
    {
        let _ = root.set_attribute("data-theme", resolved);
    }
}

/// Synchronizes `<html lang="..." dir="rtl|ltr">` and script-appropriate font stack.
pub fn apply_lang_dom(lang_code: &str) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(root) = doc.document_element() else {
        return;
    };
    let spec = genesis_i18n::lookup_language(lang_code);
    let dir = spec
        .map(|s| s.direction.as_str())
        .unwrap_or("ltr");
    let _ = root.set_attribute("lang", lang_code);
    let _ = root.set_attribute("dir", dir);
    let font_stack = spec
        .map(|s| s.font_stack)
        .unwrap_or("'Noto Sans', 'Inter', system-ui, sans-serif");
    let is_script_special = spec
        .map(|s| s.is_semitic || s.is_tonal || s.supports_ruby_annotations || s.direction == genesis_i18n::TextDirection::Rtl)
        .unwrap_or(false);
    let _ = root.set_attribute("data-script-enhanced", if is_script_special { "true" } else { "false" });
    if let Some(el) = doc.body() {
        let style = el.style();
        let _ = style.set_property("--font-script", font_stack);
    }
}

#[cfg(target_arch = "wasm32")]
pub fn current_viewport_tier() -> ViewportTier {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .map(classify_viewport_width)
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn current_viewport_tier() -> ViewportTier {
    ViewportTier::Standard
}

#[cfg(target_arch = "wasm32")]
pub fn current_device_class() -> DeviceClass {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .map(DeviceClass::from_width)
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn current_device_class() -> DeviceClass {
    DeviceClass::Desktop
}

#[cfg(target_arch = "wasm32")]
pub fn apply_device_class_dom(device: DeviceClass) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(root) = doc.document_element()
    {
        let _ = root.set_attribute("data-device-class", device.as_attr());
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn apply_device_class_dom(_device: DeviceClass) {}

#[cfg(target_arch = "wasm32")]
pub fn apply_eink_dom(enabled: bool) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document())
        && let Some(root) = doc.document_element()
    {
        if enabled {
            let _ = root.set_attribute("data-eink-mode", "true");
        } else {
            let _ = root.remove_attribute("data-eink-mode");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn apply_eink_dom(_enabled: bool) {}

pub fn browser_origin() -> String {
    web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_else(|| "http://127.0.0.1:8080".to_string())
}

impl AppState {
    pub fn init() -> Self {
        let initial_theme = load_storage(KEY_THEME)
            .filter(|t| t == "light" || t == "dark" || t == "auto")
            .unwrap_or_else(|| "dark".to_string());
        apply_theme_dom(&initial_theme);

        let initial_sidebar_collapsed = load_storage(KEY_SIDEBAR_COLLAPSED)
            .is_some_and(|v| v == "true" || v == "1");
        let initial_device_class = current_device_class();
        apply_device_class_dom(initial_device_class);
        let initial_eink_mode = load_storage(KEY_EINK_MODE).is_some_and(|v| v == "true");
        apply_eink_dom(initial_eink_mode);
        let initial_reading_progress = load_storage(KEY_READING_INDEX)
            .and_then(|raw| serde_json::from_str::<BTreeMap<i64, ReadingProgressRecord>>(&raw).ok())
            .unwrap_or_default();
        let initial_reading_stats = load_storage(KEY_READING_STATS)
            .and_then(|raw| serde_json::from_str::<ReadingSessionStats>(&raw).ok())
            .unwrap_or_default();

        let is_desktop = tauri_bridge::is_tauri_runtime();
        let initial_url = load_storage(KEY_SERVER_URL)
            .map(|u| normalize_base_url(&u))
            .unwrap_or_default();
        let initial_token = load_storage(KEY_TOKEN).filter(|t| !t.trim().is_empty());
        let initial_hybrid_mode = load_storage(KEY_HYBRID_MODE)
            .and_then(|s| s.parse::<HybridExecutionMode>().ok())
            .unwrap_or_default();
        let initial_a11y = load_a11y_prefs();
        apply_a11y_dom(&initial_a11y);
        let initial_lang = load_storage(KEY_UI_LANG)
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| "en".to_string());
        apply_lang_dom(&initial_lang);
        let initial_last_book = load_storage(KEY_LAST_OPENED_BOOK_ID)
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|&id| id > 0);

        Self {
            user: RwSignal::new(None),
            auth_checked: RwSignal::new(false),
            server_url: RwSignal::new(initial_url.clone()),
            api_base_url: RwSignal::new(initial_url),
            is_desktop_runtime: RwSignal::new(is_desktop),
            desktop_local_mode: RwSignal::new(false),
            local_auth_bypass: RwSignal::new(false),
            desktop_bootstrap_done: RwSignal::new(!is_desktop),
            desktop_library_path: RwSignal::new(None),
            discovered_calibre_libraries: RwSignal::new(Vec::new()),
            last_opened_book_id: RwSignal::new(initial_last_book),
            first_library_book_id: RwSignal::new(None),
            known_book_titles: RwSignal::new(BTreeMap::new()),
            command_palette_tick: RwSignal::new(0),
            library_refresh_tick: RwSignal::new(0),
            fullscreen_toggle_tick: RwSignal::new(0),
            token: RwSignal::new(initial_token),
            theme: RwSignal::new(initial_theme),
            hybrid_mode: RwSignal::new(initial_hybrid_mode),
            toasts: RwSignal::new(Vec::new()),
            shortcuts_open: RwSignal::new(false),
            is_offline: RwSignal::new(false),
            reconnecting: RwSignal::new(false),
            offline_reason: RwSignal::new(None),
            a11y: RwSignal::new(initial_a11y),
            sidebar_collapsed: RwSignal::new(initial_sidebar_collapsed),
            sidebar_user_toggled: RwSignal::new(false),
            a11y_bar_open_tick: RwSignal::new(0),
            settings_scroll_target: RwSignal::new(None),
            library_book_count: RwSignal::new(0),
            library_selected_count: RwSignal::new(0),
            reading_progress: RwSignal::new(initial_reading_progress),
            reading_stats: RwSignal::new(initial_reading_stats),
            mini_player: RwSignal::new(None),
            ui_lang: RwSignal::new(initial_lang),
            ui_locale_override: RwSignal::new(None),
            viewport_tier: RwSignal::new(current_viewport_tier()),
            device_class: RwSignal::new(initial_device_class),
            eink_mode: RwSignal::new(initial_eink_mode),
            next_toast_id: RwSignal::new(1),
        }
    }

    pub fn is_wide_or_ultrawide(&self) -> bool {
        self.viewport_tier.get().is_wide_or_ultrawide()
    }

    pub fn is_ultrawide(&self) -> bool {
        self.viewport_tier.get().is_ultrawide()
    }

    pub fn is_phone(&self) -> bool {
        self.device_class.get() == DeviceClass::Phone
    }

    pub fn is_tablet(&self) -> bool {
        self.device_class.get() == DeviceClass::Tablet
    }

    pub fn is_touch_layout(&self) -> bool {
        self.device_class.get().is_touch_layout()
    }

    pub fn set_eink_mode(&self, enabled: bool) {
        let _ = self.eink_mode.try_set(enabled);
        save_storage(KEY_EINK_MODE, if enabled { "true" } else { "false" });
        apply_eink_dom(enabled);
    }

    pub fn toggle_eink_mode(&self) {
        let next = !self.eink_mode.try_get_untracked().unwrap_or(false);
        self.set_eink_mode(next);
    }

    pub fn client(&self) -> ApiClient {
        let base = self.api_base_url.get_untracked();
        let resolved = if base.is_empty() {
            self.server_url.get_untracked()
        } else {
            base
        };
        ApiClient::new(resolved, self.token.get_untracked())
    }

    /// Resolves a relative `/api/...`, media, or SSE URL reactively against `api_base_url`.
    pub fn api_url(&self, path: &str) -> String {
        tauri_bridge::resolve_api_url(&self.api_base_url.get(), path)
    }

    /// Updates `api_base_url` from Tauri Desktop bootstrap without overwriting
    /// `server_url` (or `localStorage`) with the ephemeral embedded loopback URL.
    pub fn set_desktop_api_base_url(&self, raw: &str, is_local: bool) {
        let normalized = normalize_base_url(raw);
        self.api_base_url.set(normalized.clone());
        if !is_local && !normalized.is_empty() && !tauri_bridge::is_loopback_url(&normalized) {
            self.server_url.set(normalized);
        }
        self.desktop_local_mode.set(is_local);
    }

    /// Returns `true` when running against the embedded local desktop server with zero-login bypass.
    pub fn is_zero_login_local(&self) -> bool {
        self.desktop_local_mode.get() && self.local_auth_bypass.get()
    }

    /// Persists the most recently opened book ID for Reader navigation.
    pub fn record_last_opened_book(&self, book_id: i64) {
        if book_id <= 0 {
            return;
        }
        if self.last_opened_book_id.get_untracked() != Some(book_id) {
            self.last_opened_book_id.set(Some(book_id));
            save_storage(KEY_LAST_OPENED_BOOK_ID, &book_id.to_string());
        }
    }

    /// Resolves the Reader route href reactively from `last_opened_book_id`, falling back to
    /// the first book in the active library or `/library` (never hardcoded `/read/1`).
    pub fn resolve_reader_href(&self) -> String {
        if let Some(id) = self.last_opened_book_id.get().filter(|&n| n > 0) {
            format!("/read/{id}")
        } else if let Some(id) = self.first_library_book_id.get().filter(|&n| n > 0) {
            format!("/read/{id}")
        } else {
            "/library".to_string()
        }
    }

    /// Untracked variant of [`Self::resolve_reader_href`] for event handlers and native menus.
    pub fn resolve_reader_href_untracked(&self) -> String {
        if let Some(id) = self.last_opened_book_id.get_untracked().filter(|&n| n > 0) {
            format!("/read/{id}")
        } else if let Some(id) = self.first_library_book_id.get_untracked().filter(|&n| n > 0) {
            format!("/read/{id}")
        } else {
            "/library".to_string()
        }
    }

    /// Caches a book title for dynamic OS window / document titles on `/read/:id`.
    pub fn cache_book_title(&self, book_id: i64, title: impl Into<String>) {
        if book_id <= 0 {
            return;
        }
        let title = title.into();
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let needs_update = self
            .known_book_titles
            .with_untracked(|m| m.get(&book_id).map(String::as_str) != Some(trimmed));
        if needs_update {
            let clean = trimmed.to_string();
            self.known_book_titles.update(|m| {
                m.insert(book_id, clean);
            });
        }
    }

    /// Looks up a cached book title reactively for dynamic OS window / document titles.
    pub fn lookup_book_title(&self, book_id: i64) -> Option<String> {
        self.known_book_titles
            .with(|m| m.get(&book_id).cloned())
    }

    pub fn request_command_palette_toggle(&self) {
        self.command_palette_tick.update(|n| *n = n.wrapping_add(1));
    }

    pub fn request_library_refresh(&self) {
        self.library_refresh_tick.update(|n| *n = n.wrapping_add(1));
    }

    pub fn request_fullscreen_toggle(&self) {
        self.fullscreen_toggle_tick.update(|n| *n = n.wrapping_add(1));
    }

    pub fn set_server_url(&self, raw: &str) {
        let normalized = normalize_base_url(raw);
        if normalized.is_empty() {
            remove_storage(KEY_SERVER_URL);
        } else {
            save_storage(KEY_SERVER_URL, &normalized);
        }
        self.server_url.set(normalized.clone());
        self.api_base_url.set(normalized.clone());
        if self.is_desktop_runtime.get_untracked() {
            self.desktop_local_mode
                .set(normalized.is_empty() || tauri_bridge::is_loopback_url(&normalized));
        }
    }

    pub fn set_session(&self, token: String, user: BookAuthUser) {
        save_storage(KEY_TOKEN, &token);
        self.token.set(Some(token));
        self.user.set(Some(user));
        self.auth_checked.set(true);
    }

    pub fn clear_session(&self) {
        remove_storage(KEY_TOKEN);
        self.token.set(None);
        self.user.set(None);
        self.auth_checked.set(true);
    }

    pub fn set_theme(&self, theme: &str) {
        let normalized = match theme.trim().to_ascii_lowercase().as_str() {
            "light" => "light",
            "auto" => "auto",
            _ => "dark",
        };
        save_storage(KEY_THEME, normalized);
        apply_theme_dom(normalized);
        self.theme.set(normalized.to_string());
    }

    pub fn effective_theme(&self) -> String {
        resolve_effective_theme(&self.theme.get(), system_prefers_dark()).to_string()
    }

    pub fn toggle_theme(&self) {
        let next = next_theme_preference(&self.theme.get_untracked());
        self.set_theme(next);
    }

    pub fn toggle_sidebar(&self) {
        let _ = self.sidebar_user_toggled.try_set(true);
        let mut next = false;
        self.sidebar_collapsed.update(|c| {
            *c = !*c;
            next = *c;
        });
        save_storage(KEY_SIDEBAR_COLLAPSED, if next { "true" } else { "false" });
    }

    pub fn record_reading_progress(&self, rec: ReadingProgressRecord) {
        self.reading_progress.update(|map| {
            upsert_reading_progress(map, rec);
        });
        if let Ok(json) = self.reading_progress.with_untracked(serde_json::to_string) {
            save_storage(KEY_READING_INDEX, &json);
        }
    }

    pub fn save_reading_stats(&self) {
        if let Ok(json) = self.reading_stats.with_untracked(serde_json::to_string) {
            save_storage(KEY_READING_STATS, &json);
        }
    }

    pub fn handoff_mini_player(&self, track: MiniPlayerTrack) {
        let _ = self.mini_player.try_set(Some(track));
    }

    pub fn dismiss_mini_player(&self) {
        let _ = self.mini_player.try_set(None);
    }

    pub fn take_mini_player_for_book(&self, book_id: i64) -> Option<MiniPlayerTrack> {
        let current = self.mini_player.try_get_untracked().flatten()?;
        if current.book_id == book_id {
            let _ = self.mini_player.try_set(None);
            Some(current)
        } else {
            None
        }
    }

    pub fn adjust_ui_scale(&self, delta_steps: i32) {
        let mut next_pct = 100u16;
        self.a11y.update(|prefs| {
            let cur = snap_ui_scale(prefs.ui_scale_pct);
            let cur_idx = UI_SCALE_STEPS
                .iter()
                .position(|&s| s == cur)
                .unwrap_or(0) as i32;
            let max_idx = UI_SCALE_STEPS.len().saturating_sub(1) as i32;
            let next_idx = (cur_idx + delta_steps).clamp(0, max_idx) as usize;
            prefs.ui_scale_pct = UI_SCALE_STEPS[next_idx];
            next_pct = prefs.ui_scale_pct;
            save_a11y_prefs(prefs);
            apply_a11y_dom(prefs);
        });
        self.push_toast(format!("Zoom: {next_pct}%"), ToastKind::Info);
    }

    pub fn reset_ui_scale(&self) {
        self.a11y.update(|prefs| {
            prefs.ui_scale_pct = 100;
            save_a11y_prefs(prefs);
            apply_a11y_dom(prefs);
        });
        self.push_toast("Zoom: 100%", ToastKind::Info);
    }

    pub fn set_hybrid_mode(&self, mode: HybridExecutionMode) {
        save_storage(KEY_HYBRID_MODE, mode.as_str());
        self.hybrid_mode.set(mode);
    }

    /// Sets the active UI language, persists it to `localStorage`, updates `<html lang dir>`,
    /// and attempts to fetch an optional server-cached/Gemini override locale bundle.
    pub fn set_ui_lang(&self, lang: &str) {
        let trimmed = lang.trim();
        let next = if trimmed.is_empty() { "en" } else { trimmed }.to_string();
        save_storage(KEY_UI_LANG, &next);
        apply_lang_dom(&next);
        self.ui_lang.set(next.clone());
        self.ui_locale_override.set(None);
        let client = self.client();
        let ov_sig = self.ui_locale_override;
        let active_sig = self.ui_lang;
        spawn_local(async move {
            if let Ok(bundle) = client.get_i18n_bundle(&next).await
                && active_sig.get_untracked() == next
                && !bundle.strings.is_empty()
            {
                ov_sig.set(Some(bundle.strings));
            }
        });
    }

    /// Translates a UI key using the active language + optional override bundle.
    pub fn tr(&self, key: &str) -> String {
        let lang = self.ui_lang.get();
        let ov = self.ui_locale_override.get();
        genesis_i18n::lookup_with_override(&lang, key, ov.as_ref())
    }

    pub fn push_toast(&self, message: impl Into<String>, kind: ToastKind) {
        let id = self.next_toast_id.get_untracked();
        self.next_toast_id.set(id + 1);
        let item = ToastItem {
            id,
            message: message.into(),
            kind,
        };
        self.toasts.update(|list| {
            list.push(item);
            if list.len() > 4 {
                list.remove(0);
            }
        });
        let toasts = self.toasts;
        spawn_local(async move {
            TimeoutFuture::new(3800).await;
            toasts.update(|list| list.retain(|t| t.id != id));
        });
    }

    pub fn dismiss_toast(&self, id: u64) {
        self.toasts.update(|list| list.retain(|t| t.id != id));
    }

    pub fn mark_offline(&self, reason: impl Into<String>) {
        self.is_offline.set(true);
        self.offline_reason.set(Some(reason.into()));
    }

    pub fn mark_online(&self) {
        let was_offline = self.is_offline.get_untracked();
        self.is_offline.set(false);
        self.offline_reason.set(None);
        self.reconnecting.set(false);
        if was_offline {
            self.push_toast("Reconnected to genesis-server", ToastKind::Ok);
        }
    }

    pub fn toggle_shortcuts_modal(&self) {
        self.shortcuts_open.update(|open| *open = !*open);
    }

    /// Probes `/api/health` to verify connectivity and clear the offline banner.
    pub fn retry_connection(&self) {
        let state = *self;
        let client = self.client();
        self.reconnecting.set(true);
        spawn_local(async move {
            match client.health().await {
                Ok(_) => {
                    state.mark_online();
                }
                Err(err) => {
                    state.reconnecting.set(false);
                    state.mark_offline(format!("Server unreachable: {err}"));
                    state.push_toast("Still unable to reach genesis-server", ToastKind::Error);
                }
            }
        });
    }
}
