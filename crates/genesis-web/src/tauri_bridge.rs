//! Tauri v2 IPC bridge with automatic runtime detection, safe event listeners,
//! desktop loopback bootstrap contracts, and seamless `gloo-net` HTTP fallback.
//!
//! When `genesis-web` runs inside a Tauri Desktop / Android / iOS WebView, Tauri injects
//! `window.__TAURI_INTERNALS__`. Calling [`is_tauri_runtime`] detects that global and routes
//! supported calls directly through native Tauri IPC commands matching
//! `apps/genesis-tauri/src-tauri/src/commands.rs`. In a standard web browser, calls transparently
//! fall back to HTTP via `gloo-net`.

use serde::{Deserialize, Serialize};

use crate::api_types::BookAuthUser;
use crate::format::{join_url, normalize_base_url};

/// Global property injected onto `window` by Tauri v2 WebViews.
pub const TAURI_INTERNALS_GLOBAL: &str = "__TAURI_INTERNALS__";

/// Native Tauri v2 IPC command names shared across Desktop, Android, and iOS.
pub const CMD_LIST_BOOKS: &str = "list_books";
pub const CMD_SEARCH_BOOKS: &str = "search_books";
pub const CMD_GET_CHAPTERS: &str = "get_chapters";
pub const CMD_GET_AI_CONFIG: &str = "get_ai_config";
pub const CMD_SET_AI_CONFIG: &str = "set_ai_config";
pub const CMD_SELECT_CHUNK_TAKE: &str = "select_chunk_take";
pub const CMD_STUDIO_UNDO: &str = "studio_undo";
pub const CMD_STUDIO_REDO: &str = "studio_redo";
pub const CMD_LIST_MODELS: &str = "list_models";
pub const CMD_LIST_VOICES: &str = "list_voices";
pub const CMD_GET_VRAM_POLICY: &str = "get_vram_policy";
pub const CMD_SET_VRAM_POLICY: &str = "set_vram_policy";
pub const CMD_PARSE_MUSICAL_LIBRETTO: &str = "parse_musical_libretto";
pub const CMD_RESOLVE_HYBRID_ROUTE: &str = "resolve_hybrid_route";

/// Desktop bridge Tauri v2 IPC command names (Wave 25 / M28.2).
pub const CMD_GET_DESKTOP_BOOTSTRAP: &str = "get_desktop_bootstrap";
pub const CMD_REVEAL_BOOK_FOLDER: &str = "reveal_book_folder";
pub const CMD_IMPORT_BOOK_PATHS: &str = "import_book_paths";
pub const CMD_SWITCH_DESKTOP_LIBRARY: &str = "switch_desktop_library";
pub const CMD_GET_DESKTOP_WINDOW_STATE: &str = "get_desktop_window_state";
pub const CMD_SAVE_DESKTOP_WINDOW_STATE: &str = "save_desktop_window_state";
pub const CMD_PICK_LIBRARY_FOLDER: &str = "pick_library_folder";
pub const CMD_PICK_BOOK_FILES: &str = "pick_book_files";
pub const CMD_PICK_BACKUP_SAVE_PATH: &str = "pick_backup_save_path";
pub const CMD_SET_DESKTOP_WINDOW_TITLE: &str = "set_desktop_window_title";
pub const CMD_SAVE_BYTES_WITH_DIALOG: &str = "save_bytes_with_dialog";
pub const CMD_OPEN_BOOK_IN_NEW_WINDOW: &str = "open_book_in_new_window";

/// Tauri v2 custom event names emitted by the desktop shell.
pub const EVENT_MENU_ACTION: &str = "genesis://menu-action";
pub const EVENT_FILES_DROPPED: &str = "genesis://files-dropped";
pub const EVENT_OPEN_BOOK: &str = "genesis://open-book";
pub const EVENT_LIBRARY_SWITCHED: &str = "genesis://library-switched";
pub const EVENT_BACKUP_CREATED: &str = "genesis://backup-created";
pub const EVENT_DRAG_STATE: &str = "genesis://drag-state";

/// Active transport selected for client API calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeTransport {
    /// Running inside a Tauri v2 WebView (Desktop / Android / iOS) with `window.__TAURI_INTERNALS__`.
    TauriIpc,
    /// Running inside a standard browser (or remote-only fallback) using HTTP `gloo-net`.
    HttpGlooNet,
}

impl RuntimeTransport {
    pub const fn as_str(self) -> &'static str {
        match self {
            RuntimeTransport::TauriIpc => "tauri_ipc",
            RuntimeTransport::HttpGlooNet => "http_gloo_net",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            RuntimeTransport::TauriIpc => "Tauri Native IPC",
            RuntimeTransport::HttpGlooNet => "HTTP (gloo-net)",
        }
    }
}

/// Pure transport selector testable on both native hosts and `wasm32`.
pub const fn select_transport(has_tauri_internals: bool) -> RuntimeTransport {
    if has_tauri_internals {
        RuntimeTransport::TauriIpc
    } else {
        RuntimeTransport::HttpGlooNet
    }
}

/// Formats a consistent IPC error message for UI banners and toasts.
pub fn format_ipc_error(cmd: &str, err: &str) -> String {
    format!("Tauri IPC '{cmd}' failed: {err}")
}

/// Returns `true` when the user agent or platform indicates macOS / iPadOS / iOS keyboard conventions.
pub fn is_macos_platform(user_agent: &str, platform: &str) -> bool {
    let plat = platform.to_ascii_lowercase();
    let ua = user_agent.to_ascii_lowercase();
    plat.contains("mac") || ua.contains("mac os x") || ua.contains("macintosh")
}

/// Returns `"⌘K"` on macOS and `"Ctrl+K"` on Linux / Windows / other platforms.
pub fn command_shortcut_label_for(user_agent: &str, platform: &str) -> &'static str {
    if is_macos_platform(user_agent, platform) {
        "⌘K"
    } else {
        "Ctrl+K"
    }
}

/// Returns the Command Palette shortcut hint matching the active platform.
pub fn command_palette_hint_for(user_agent: &str, platform: &str) -> &'static str {
    if is_macos_platform(user_agent, platform) {
        "⌘K / ⌘F1 · Esc"
    } else {
        "Ctrl+K / Ctrl+F1 · Esc"
    }
}

/// Formats a dynamic OS window / document title ending with `— Genesis`.
pub fn format_desktop_window_title(page_or_book: &str) -> String {
    let trimmed = page_or_book.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("genesis") {
        "Genesis".to_string()
    } else if trimmed.ends_with("— Genesis") {
        trimmed.to_string()
    } else {
        format!("{trimmed} — Genesis")
    }
}

/// Extracts whether a drag-and-drop hover overlay should be visible from a `genesis://drag-state` payload.
/// Accepts `"enter"` / `"over"` / `"leave"` / `"drop"`, a boolean, or `{ "state": "...", "active": bool }`.
pub fn extract_drag_active(payload: &serde_json::Value) -> Option<bool> {
    if let Some(b) = payload.as_bool() {
        return Some(b);
    }
    if let Some(s) = payload.as_str() {
        return parse_drag_state_str(s);
    }
    let obj = payload.as_object()?;
    for key in ["active", "dragging", "hover"] {
        if let Some(b) = obj.get(key).and_then(|v| v.as_bool()) {
            return Some(b);
        }
    }
    for key in ["state", "event", "kind", "phase"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str())
            && let Some(active) = parse_drag_state_str(s)
        {
            return Some(active);
        }
    }
    None
}

fn parse_drag_state_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "enter" | "dragenter" | "over" | "dragover" | "hover" | "active" => Some(true),
        "leave" | "dragleave" | "drop" | "cancel" | "cancelled" | "exit" | "idle" => Some(false),
        _ => None,
    }
}

/// Resolves an API, media (`<img>`/`<audio>`), or SSE URL against `api_base_url`.
/// Already-qualified URLs (`http://`, `https://`, `blob:`, `data:`) pass through unchanged.
pub fn resolve_api_url(api_base_url: &str, path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("blob:")
        || trimmed.starts_with("data:")
    {
        return trimmed.to_string();
    }
    join_url(api_base_url, trimmed)
}

/// Returns `true` when `base_url` targets a local loopback host (`127.0.0.1`, `localhost`, `[::1]`).
pub fn is_loopback_url(base_url: &str) -> bool {
    let norm = normalize_base_url(base_url).to_ascii_lowercase();
    let without_scheme = norm
        .strip_prefix("http://")
        .or_else(|| norm.strip_prefix("https://"))
        .unwrap_or(&norm);
    without_scheme.starts_with("127.0.0.1")
        || without_scheme.starts_with("localhost")
        || without_scheme.starts_with("[::1]")
}

/// Desktop runtime mode reported by `get_desktop_bootstrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopRuntimeMode {
    #[default]
    Local,
    Remote,
}

impl DesktopRuntimeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            DesktopRuntimeMode::Local => "local",
            DesktopRuntimeMode::Remote => "remote",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            DesktopRuntimeMode::Local => "Local",
            DesktopRuntimeMode::Remote => "Remote",
        }
    }
}

/// Summary of a discovered Python Calibre library included in `DesktopBootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesktopDiscoveredLibrary {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub book_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub custom_column_count: usize,
    #[serde(default)]
    pub virtual_library_count: usize,
    #[serde(default)]
    pub saved_search_count: usize,
    #[serde(default)]
    pub source_hint: String,
}

/// Payload returned by Tauri v2 command `get_desktop_bootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesktopBootstrap {
    #[serde(
        default,
        alias = "apiBaseUrl",
        alias = "server_url",
        alias = "serverUrl"
    )]
    pub api_base_url: String,
    #[serde(
        default,
        alias = "libraryPath",
        alias = "active_library_path",
        alias = "activeLibraryPath"
    )]
    pub library_path: Option<String>,
    #[serde(default, alias = "localAuthBypass")]
    pub local_auth_bypass: bool,
    #[serde(
        default,
        alias = "authToken",
        alias = "session_token",
        alias = "sessionToken"
    )]
    pub auth_token: Option<String>,
    #[serde(default, alias = "localUser", alias = "user")]
    pub local_user: Option<BookAuthUser>,
    #[serde(
        default,
        alias = "runtimeMode",
        alias = "desktop_mode",
        alias = "desktopMode"
    )]
    pub mode: DesktopRuntimeMode,
    #[serde(default, alias = "appVersion", alias = "app_version")]
    pub version: Option<String>,
    #[serde(default, alias = "pendingOpenBookId")]
    pub pending_open_book_id: Option<i64>,
    #[serde(default, alias = "recentLibraries")]
    pub recent_libraries: Vec<String>,
    #[serde(default, alias = "discoveredCalibreLibraries")]
    pub discovered_calibre_libraries: Vec<DesktopDiscoveredLibrary>,
}

impl DesktopBootstrap {
    /// Returns the normalized embedded loopback or remote API base URL.
    pub fn normalized_base_url(&self) -> String {
        normalize_base_url(&self.api_base_url)
    }

    /// Returns `true` when the desktop shell is running against its embedded local server.
    pub fn is_local_mode(&self) -> bool {
        match self.mode {
            DesktopRuntimeMode::Local => {
                let norm = self.normalized_base_url();
                norm.is_empty() || is_loopback_url(&norm)
            }
            DesktopRuntimeMode::Remote => false,
        }
    }

    /// Resolves the auto-authenticated local desktop user when `local_auth_bypass` is enabled.
    pub fn resolve_local_user(&self) -> BookAuthUser {
        self.local_user.clone().unwrap_or_else(|| BookAuthUser {
            id: 1,
            username: "local".to_string(),
            role: "admin".to_string(),
            created_at: String::new(),
        })
    }
}

/// Summary returned by Tauri v2 command `import_book_paths`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DesktopImportResult {
    #[serde(default, alias = "importedCount")]
    pub imported: usize,
    #[serde(default, alias = "skippedCount")]
    pub skipped: usize,
    #[serde(default, alias = "failedCount")]
    pub failed: usize,
    #[serde(default, alias = "bookIds")]
    pub book_ids: Vec<i64>,
    #[serde(default)]
    pub message: Option<String>,
}

impl DesktopImportResult {
    /// Formats a concise toast notification summarizing a dropped-file import.
    pub fn summary_message(&self, requested: usize) -> String {
        if let Some(msg) = self.message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return msg.to_string();
        }
        let count = if self.imported > 0 || self.skipped > 0 || self.failed > 0 {
            self.imported
        } else {
            requested
        };
        let mut parts = vec![format!(
            "Imported {count} book{}",
            if count == 1 { "" } else { "s" }
        )];
        if self.skipped > 0 {
            parts.push(format!("{} skipped", self.skipped));
        }
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        parts.join(" · ")
    }
}

/// Persisted desktop window geometry payload for `get_desktop_window_state` / `save_desktop_window_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindowState {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub fullscreen: bool,
}

/// Parsed native menu actions emitted via `genesis://menu-action`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopMenuAction {
    Library,
    Reader,
    Studio,
    Settings,
    ToggleCommandPalette,
    ToggleFullscreen,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    OpenShortcuts,
    OpenA11yGuide,
    MigrateCalibre,
    SwitchServer,
    OpenBookWindow,
    Unknown(String),
}

/// Parses a normalized menu action identifier string.
pub fn parse_menu_action(raw: &str) -> DesktopMenuAction {
    let key = raw.trim().to_ascii_lowercase().replace('-', "_");
    match key.as_str() {
        "library" | "go_library" | "open_library" | "nav.library" | "/library" => {
            DesktopMenuAction::Library
        }
        "read" | "reader" | "go_reader" | "open_reader" | "nav.reader" | "/read" => {
            DesktopMenuAction::Reader
        }
        "studio" | "audiobook_studio" | "go_studio" | "open_studio" | "nav.studio" | "/studio" => {
            DesktopMenuAction::Studio
        }
        "settings" | "preferences" | "go_settings" | "open_settings" | "nav.settings"
        | "/settings" => DesktopMenuAction::Settings,
        "command_palette" | "palette" | "toggle_command_palette" | "toggle_palette"
        | "cmd_palette" => DesktopMenuAction::ToggleCommandPalette,
        "fullscreen" | "toggle_fullscreen" | "distraction_free" | "toggle_distraction_free" => {
            DesktopMenuAction::ToggleFullscreen
        }
        "view.zoom_in" | "zoom_in" => DesktopMenuAction::ZoomIn,
        "view.zoom_out" | "zoom_out" => DesktopMenuAction::ZoomOut,
        "view.zoom_reset" | "zoom_reset" => DesktopMenuAction::ZoomReset,
        "help.keyboard_shortcuts" | "keyboard_shortcuts" => DesktopMenuAction::OpenShortcuts,
        "help.accessibility_guide" | "accessibility_guide" => DesktopMenuAction::OpenA11yGuide,
        "file.migrate_calibre" | "migrate_calibre" => DesktopMenuAction::MigrateCalibre,
        "file.switch_server" | "switch_server" => DesktopMenuAction::SwitchServer,
        "file.open_book_window" | "open_book_window" => DesktopMenuAction::OpenBookWindow,
        _ => DesktopMenuAction::Unknown(raw.trim().to_string()),
    }
}

/// Extracts a menu action name from either a JSON string or `{ "action": "..." }` / `{ "id": "..." }`.
pub fn extract_menu_action_name(payload: &serde_json::Value) -> Option<String> {
    if let Some(s) = payload.as_str() {
        let trimmed = s.trim();
        return if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    let obj = payload.as_object()?;
    for key in ["action", "id", "menu_action", "menuAction", "command"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Extracts non-empty, deduplicated file paths from a `genesis://files-dropped` payload.
/// Accepts either `["/path/a.epub", ...]` or `{ "paths": ["/path/a.epub", ...] }`.
pub fn extract_dropped_paths(payload: &serde_json::Value) -> Vec<String> {
    let arr = payload
        .as_array()
        .or_else(|| payload.as_object().and_then(|o| o.get("paths")).and_then(|v| v.as_array()));
    let Some(items) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn parse_positive_book_id(val: &serde_json::Value) -> Option<i64> {
    if let Some(id) = val.as_i64() {
        return (id > 0).then_some(id);
    }
    if let Some(id) = val.as_u64() {
        return i64::try_from(id).ok().filter(|&n| n > 0);
    }
    if let Some(s) = val.as_str() {
        return s.trim().parse::<i64>().ok().filter(|&n| n > 0);
    }
    None
}

/// Extracts a positive book ID from a `genesis://open-book` payload.
/// Accepts a JSON integer, numeric string, or object containing `book_id` / `bookId` / `id` /
/// `pending_open_book_id` / `pendingOpenBookId`.
pub fn extract_open_book_id(payload: &serde_json::Value) -> Option<i64> {
    if let Some(id) = parse_positive_book_id(payload) {
        return Some(id);
    }
    let obj = payload.as_object()?;
    for key in [
        "book_id",
        "bookId",
        "id",
        "pending_open_book_id",
        "pendingOpenBookId",
    ] {
        if let Some(v) = obj.get(key)
            && let Some(id) = parse_positive_book_id(v)
        {
            return Some(id);
        }
    }
    None
}

/// Extracts the active library path from a `genesis://library-switched` or `pick_library_folder` payload.
pub fn extract_library_switched_path(payload: &serde_json::Value) -> Option<String> {
    if let Some(s) = payload.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    let obj = payload.as_object()?;
    for key in [
        "active_library_path",
        "activeLibraryPath",
        "library_path",
        "libraryPath",
        "path",
    ] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Extracts the backup file path from a `genesis://backup-created` or `pick_backup_save_path` payload.
pub fn extract_backup_path(payload: &serde_json::Value) -> Option<String> {
    if let Some(s) = payload.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    let obj = payload.as_object()?;
    for key in ["backup_path", "backupPath", "path"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Formats a user-facing toast message for a `genesis://backup-created` event or save-dialog result.
pub fn format_backup_created_toast(payload: &serde_json::Value) -> String {
    let path = extract_backup_path(payload);
    let summary = payload
        .as_object()
        .and_then(|o| o.get("summary"))
        .and_then(|s| s.as_object())
        .or_else(|| payload.as_object());

    let book_count = summary
        .and_then(|o| o.get("book_count").or_else(|| o.get("bookCount")))
        .and_then(|v| v.as_u64());
    let stored_bytes = summary
        .and_then(|o| o.get("stored_bytes").or_else(|| o.get("storedBytes")))
        .and_then(|v| v.as_u64());

    let mut details = Vec::new();
    if let Some(books) = book_count {
        details.push(format!(
            "{books} book{}",
            if books == 1 { "" } else { "s" }
        ));
    }
    if let Some(bytes) = stored_bytes {
        details.push(crate::format::format_bytes(bytes));
    }

    let head = if details.is_empty() {
        "Full backup created".to_string()
    } else {
        format!("Full backup created ({})", details.join(", "))
    };
    match path {
        Some(p) => format!("{head} · {p}"),
        None => head,
    }
}

/// Descriptor for the Desktop Local / Remote status pill rendered in `AppShell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopStatusPill {
    pub label: String,
    pub variant: &'static str,
    pub aria_label: String,
    pub title: String,
}

/// Computes the status pill presentation for Desktop Local, Desktop Remote, or Browser Remote modes.
pub fn desktop_status_pill(
    is_desktop: bool,
    is_local_mode: bool,
    api_base_url: &str,
) -> Option<DesktopStatusPill> {
    let norm = normalize_base_url(api_base_url);
    if is_desktop {
        if is_local_mode {
            let title = if norm.is_empty() {
                "Desktop local mode (embedded loopback server)".to_string()
            } else {
                format!("Desktop local mode ({norm})")
            };
            Some(DesktopStatusPill {
                label: "Desktop Local".to_string(),
                variant: "ok",
                aria_label: title.clone(),
                title,
            })
        } else {
            let target = if norm.is_empty() {
                "remote server".to_string()
            } else {
                norm.clone()
            };
            let title = format!("Desktop remote mode ({target})");
            Some(DesktopStatusPill {
                label: if norm.is_empty() {
                    "Desktop Remote".to_string()
                } else {
                    format!("Desktop Remote · {norm}")
                },
                variant: "info",
                aria_label: title.clone(),
                title,
            })
        }
    } else if !norm.is_empty() {
        Some(DesktopStatusPill {
            label: norm.clone(),
            variant: "info",
            aria_label: format!("Remote self-hosted server {norm}"),
            title: format!("Remote self-hosted server ({norm})"),
        })
    } else {
        None
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use js_sys::{Function, JSON, Object, Promise, Reflect};
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::{JsFuture, spawn_local};

    use super::{RuntimeTransport, TAURI_INTERNALS_GLOBAL, format_ipc_error, select_transport};

    fn tauri_internals_obj() -> Option<Object> {
        let window = web_sys::window()?;
        let internals =
            Reflect::get(window.as_ref(), &JsValue::from_str(TAURI_INTERNALS_GLOBAL)).ok()?;
        if internals.is_undefined() || internals.is_null() {
            return None;
        }
        internals.dyn_into::<Object>().ok()
    }

    fn tauri_invoke_fn() -> Option<(Object, Function)> {
        let obj = tauri_internals_obj()?;
        let invoke = Reflect::get(&obj, &JsValue::from_str("invoke")).ok()?;
        let func = invoke.dyn_into::<Function>().ok()?;
        Some((obj, func))
    }

    /// Returns `true` when `window.__TAURI_INTERNALS__.invoke` is present.
    pub fn is_tauri_runtime() -> bool {
        tauri_invoke_fn().is_some()
    }

    /// Returns the active [`RuntimeTransport`] for the current execution environment.
    pub fn active_transport() -> RuntimeTransport {
        select_transport(is_tauri_runtime())
    }

    /// Returns a human-readable label for the active transport.
    pub fn transport_label() -> &'static str {
        active_transport().display_name()
    }

    fn js_error_to_string(err: JsValue) -> String {
        if let Some(s) = err.as_string() {
            return s;
        }
        if let Ok(json) = JSON::stringify(&err)
            && let Some(s) = json.as_string()
        {
            return s;
        }
        format!("{err:?}")
    }

    fn js_value_to_json(val: &JsValue) -> serde_json::Value {
        if val.is_undefined() || val.is_null() {
            return serde_json::Value::Null;
        }
        JSON::stringify(val)
            .ok()
            .and_then(|s| s.as_string())
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    /// Invokes a Tauri v2 command via `window.__TAURI_INTERNALS__.invoke(cmd, args)`.
    pub async fn invoke<A: Serialize, R: DeserializeOwned>(
        cmd: &str,
        args: &A,
    ) -> Result<R, String> {
        let Some((internals, invoke_fn)) = tauri_invoke_fn() else {
            return Err(format_ipc_error(cmd, "window.__TAURI_INTERNALS__ unavailable"));
        };
        let args_json =
            serde_json::to_string(args).map_err(|e| format_ipc_error(cmd, &e.to_string()))?;
        let js_args =
            JSON::parse(&args_json).map_err(|e| format_ipc_error(cmd, &js_error_to_string(e)))?;

        let raw_result = invoke_fn
            .call2(&internals, &JsValue::from_str(cmd), &js_args)
            .map_err(|e| format_ipc_error(cmd, &js_error_to_string(e)))?;
        let promise = raw_result
            .dyn_into::<Promise>()
            .map_err(|_| format_ipc_error(cmd, "invoke did not return a Promise"))?;
        let resolved = JsFuture::from(promise)
            .await
            .map_err(|e| format_ipc_error(cmd, &js_error_to_string(e)))?;

        let serialized = if resolved.is_undefined() {
            "null".to_string()
        } else {
            JSON::stringify(&resolved)
                .map_err(|e| format_ipc_error(cmd, &js_error_to_string(e)))?
                .as_string()
                .unwrap_or_else(|| "null".to_string())
        };
        serde_json::from_str::<R>(&serialized)
            .map_err(|e| format_ipc_error(cmd, &format!("invalid JSON result: {e}")))
    }

    /// Invokes a zero-argument Tauri v2 command with `{}`.
    pub async fn invoke_empty<R: DeserializeOwned>(cmd: &str) -> Result<R, String> {
        let empty = serde_json::json!({});
        invoke(cmd, &empty).await
    }

    /// Owned handle for a registered `window.__TAURI_INTERNALS__` event listener.
    /// Automatically unregisters on drop.
    pub struct TauriEventListener {
        event: String,
        event_id: Option<u64>,
        handler_id: JsValue,
        _callback: Closure<dyn FnMut(JsValue)>,
    }

    impl TauriEventListener {
        pub fn event_name(&self) -> &str {
            &self.event
        }

        pub fn unlisten(&mut self) {
            let Some(event_id) = self.event_id.take() else {
                return;
            };
            let event = self.event.clone();
            let handler_id = self.handler_id.clone();
            spawn_local(async move {
                if let Some(internals) = tauri_internals_obj() {
                    if let Ok(unreg) =
                        Reflect::get(&internals, &JsValue::from_str("unregisterCallback"))
                        && let Ok(unreg_fn) = unreg.dyn_into::<Function>()
                    {
                        let _ = unreg_fn.call1(&internals, &handler_id);
                    }
                }
                let _: Result<serde_json::Value, String> = invoke(
                    "plugin:event|unlisten",
                    &serde_json::json!({ "event": event, "eventId": event_id }),
                )
                .await;
            });
        }
    }

    impl Drop for TauriEventListener {
        fn drop(&mut self) {
            self.unlisten();
        }
    }

    /// Safely registers a listener for a Tauri v2 event via `window.__TAURI_INTERNALS__`.
    /// Delivers the deserialized `payload` JSON value (or the full event object if unwrapped).
    pub async fn listen_tauri_event<F>(event: &str, handler: F) -> Result<TauriEventListener, String>
    where
        F: Fn(serde_json::Value) + 'static,
    {
        let Some(internals) = tauri_internals_obj() else {
            return Err(format_ipc_error(
                "plugin:event|listen",
                "window.__TAURI_INTERNALS__ unavailable",
            ));
        };
        let transform = Reflect::get(&internals, &JsValue::from_str("transformCallback"))
            .map_err(|e| format_ipc_error("plugin:event|listen", &js_error_to_string(e)))?
            .dyn_into::<Function>()
            .map_err(|_| {
                format_ipc_error(
                    "plugin:event|listen",
                    "transformCallback unavailable on __TAURI_INTERNALS__",
                )
            })?;

        let callback = Closure::wrap(Box::new(move |ev: JsValue| {
            let payload_js = if ev.is_object() {
                Reflect::get(&ev, &JsValue::from_str("payload"))
                    .ok()
                    .filter(|v| !v.is_undefined())
                    .unwrap_or_else(|| ev.clone())
            } else {
                ev
            };
            handler(js_value_to_json(&payload_js));
        }) as Box<dyn FnMut(JsValue)>);

        let handler_id = transform
            .call1(&internals, callback.as_ref())
            .map_err(|e| format_ipc_error("plugin:event|listen", &js_error_to_string(e)))?;

        let handler_num = handler_id.as_f64().ok_or_else(|| {
            format_ipc_error("plugin:event|listen", "transformCallback did not return id")
        })? as u64;

        let event_id: u64 = invoke(
            "plugin:event|listen",
            &serde_json::json!({
                "event": event,
                "target": { "kind": "Any" },
                "handler": handler_num,
            }),
        )
        .await?;

        Ok(TauriEventListener {
            event: event.to_string(),
            event_id: Some(event_id),
            handler_id,
            _callback: callback,
        })
    }

    /// Returns `true` when running on macOS according to `navigator.userAgent` / `navigator.platform`.
    pub fn is_macos() -> bool {
        let Some(window) = web_sys::window() else {
            return false;
        };
        let nav = window.navigator();
        let ua = nav.user_agent().unwrap_or_default();
        let plat = nav.platform().unwrap_or_default();
        super::is_macos_platform(&ua, &plat)
    }

    /// Returns `"⌘K"` on macOS and `"Ctrl+K"` on Linux / Windows.
    pub fn command_shortcut_label() -> &'static str {
        if is_macos() { "⌘K" } else { "Ctrl+K" }
    }

    /// Returns the Command Palette shortcut hint matching the active platform.
    pub fn command_palette_hint() -> &'static str {
        if is_macos() {
            "⌘K / ⌘F1 · Esc"
        } else {
            "Ctrl+K / Ctrl+F1 · Esc"
        }
    }

    /// Updates both `document.title` and (inside Tauri Desktop) the native OS window title.
    pub fn set_document_and_window_title(page_or_book: &str) {
        let full = super::format_desktop_window_title(page_or_book);
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            doc.set_title(&full);
        }
        if is_tauri_runtime() {
            let args = serde_json::json!({ "title": full });
            spawn_local(async move {
                let _: Result<serde_json::Value, String> =
                    invoke(super::CMD_SET_DESKTOP_WINDOW_TITLE, &args).await;
            });
        }
    }

    /// Toggles native browser/WebView fullscreen without requiring extra `web-sys` feature flags.
    pub fn toggle_browser_fullscreen() {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Some(doc) = window.document() else {
            return;
        };
        let doc_val = doc.as_ref();
        let active = Reflect::get(doc_val, &JsValue::from_str("fullscreenElement"))
            .ok()
            .is_some_and(|v| !v.is_null() && !v.is_undefined());
        if active {
            if let Ok(exit) = Reflect::get(doc_val, &JsValue::from_str("exitFullscreen"))
                && let Ok(func) = exit.dyn_into::<Function>()
            {
                let _ = func.call0(doc_val);
            }
        } else if let Some(root) = doc.document_element() {
            let root_val = root.as_ref();
            if let Ok(req) = Reflect::get(root_val, &JsValue::from_str("requestFullscreen"))
                && let Ok(func) = req.dyn_into::<Function>()
            {
                let _ = func.call0(root_val);
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{
    TauriEventListener, active_transport, command_palette_hint, command_shortcut_label, invoke,
    invoke_empty, is_macos, is_tauri_runtime, listen_tauri_event, set_document_and_window_title,
    toggle_browser_fullscreen, transport_label,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_command_and_event_constants_match_contract() {
        assert_eq!(CMD_GET_DESKTOP_BOOTSTRAP, "get_desktop_bootstrap");
        assert_eq!(CMD_REVEAL_BOOK_FOLDER, "reveal_book_folder");
        assert_eq!(CMD_IMPORT_BOOK_PATHS, "import_book_paths");
        assert_eq!(CMD_SWITCH_DESKTOP_LIBRARY, "switch_desktop_library");
        assert_eq!(CMD_GET_DESKTOP_WINDOW_STATE, "get_desktop_window_state");
        assert_eq!(CMD_SAVE_DESKTOP_WINDOW_STATE, "save_desktop_window_state");
        assert_eq!(CMD_PICK_LIBRARY_FOLDER, "pick_library_folder");
        assert_eq!(CMD_PICK_BOOK_FILES, "pick_book_files");
        assert_eq!(CMD_PICK_BACKUP_SAVE_PATH, "pick_backup_save_path");
        assert_eq!(CMD_SET_DESKTOP_WINDOW_TITLE, "set_desktop_window_title");
        assert_eq!(CMD_SAVE_BYTES_WITH_DIALOG, "save_bytes_with_dialog");
        assert_eq!(CMD_OPEN_BOOK_IN_NEW_WINDOW, "open_book_in_new_window");
        assert_eq!(EVENT_MENU_ACTION, "genesis://menu-action");
        assert_eq!(EVENT_FILES_DROPPED, "genesis://files-dropped");
        assert_eq!(EVENT_OPEN_BOOK, "genesis://open-book");
        assert_eq!(EVENT_LIBRARY_SWITCHED, "genesis://library-switched");
        assert_eq!(EVENT_BACKUP_CREATED, "genesis://backup-created");
        assert_eq!(EVENT_DRAG_STATE, "genesis://drag-state");
    }

    #[test]
    fn platform_shortcuts_title_and_drag_state_helpers() {
        assert!(is_macos_platform("Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)", "MacIntel"));
        assert!(!is_macos_platform("Mozilla/5.0 (X11; Linux x86_64)", "Linux x86_64"));
        assert!(!is_macos_platform("Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "Win32"));
        assert_eq!(command_shortcut_label_for("X11; Linux x86_64", "Linux x86_64"), "Ctrl+K");
        assert_eq!(command_shortcut_label_for("Macintosh; Intel Mac OS X", "MacIntel"), "⌘K");
        assert_eq!(command_palette_hint_for("Windows NT 10.0", "Win32"), "Ctrl+K / Ctrl+F1 · Esc");
        assert_eq!(command_palette_hint_for("Macintosh", "MacIntel"), "⌘K / ⌘F1 · Esc");

        assert_eq!(format_desktop_window_title("Library"), "Library — Genesis");
        assert_eq!(format_desktop_window_title("Dune — Genesis"), "Dune — Genesis");
        assert_eq!(format_desktop_window_title(""), "Genesis");
        assert_eq!(format_desktop_window_title("Genesis"), "Genesis");

        assert_eq!(extract_drag_active(&serde_json::json!("enter")), Some(true));
        assert_eq!(extract_drag_active(&serde_json::json!("over")), Some(true));
        assert_eq!(extract_drag_active(&serde_json::json!("leave")), Some(false));
        assert_eq!(extract_drag_active(&serde_json::json!("drop")), Some(false));
        assert_eq!(extract_drag_active(&serde_json::json!({ "state": "enter" })), Some(true));
        assert_eq!(extract_drag_active(&serde_json::json!({ "active": false })), Some(false));
        assert_eq!(extract_drag_active(&serde_json::json!(true)), Some(true));
        assert_eq!(extract_drag_active(&serde_json::json!({})), None);
    }

    #[test]
    fn resolve_api_url_joins_relative_and_preserves_absolute_urls() {
        assert_eq!(resolve_api_url("", "/api/books"), "/api/books");
        assert_eq!(resolve_api_url("", "api/books/1/cover"), "/api/books/1/cover");
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152", "/api/books/7/cover"),
            "http://127.0.0.1:49152/api/books/7/cover"
        );
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152///", "/api/books/7/audiobook/jobs/j1/events"),
            "http://127.0.0.1:49152/api/books/7/audiobook/jobs/j1/events"
        );
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152", "api/books/7/audiobook/jobs/j1/chunks/c1/audio"),
            "http://127.0.0.1:49152/api/books/7/audiobook/jobs/j1/chunks/c1/audio"
        );
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152", "https://cdn.example.com/cover.jpg"),
            "https://cdn.example.com/cover.jpg"
        );
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152", "blob:http://localhost/abc"),
            "blob:http://localhost/abc"
        );
        assert_eq!(
            resolve_api_url("http://127.0.0.1:49152", "data:image/png;base64,AAAA"),
            "data:image/png;base64,AAAA"
        );
    }

    #[test]
    fn loopback_detection_and_bootstrap_deserialization() {
        assert!(is_loopback_url("http://127.0.0.1:49152"));
        assert!(is_loopback_url("http://localhost:8080/"));
        assert!(is_loopback_url("http://[::1]:9000"));
        assert!(!is_loopback_url("https://books.example.com"));
        assert!(!is_loopback_url(""));

        let snake: DesktopBootstrap = serde_json::from_str(
            r#"{
                "api_base_url": "http://127.0.0.1:49152/",
                "library_path": "/home/user/Books",
                "local_auth_bypass": true,
                "mode": "local"
            }"#,
        )
        .expect("deserialize snake_case bootstrap");
        assert_eq!(snake.normalized_base_url(), "http://127.0.0.1:49152");
        assert!(snake.is_local_mode());
        assert!(snake.local_auth_bypass);
        let u = snake.resolve_local_user();
        assert_eq!(u.username, "local");
        assert_eq!(u.role, "admin");

        let camel: DesktopBootstrap = serde_json::from_str(
            r#"{
                "apiBaseUrl": "https://nas.home:8443",
                "localAuthBypass": false,
                "runtimeMode": "remote"
            }"#,
        )
        .expect("deserialize camelCase bootstrap");
        assert_eq!(camel.normalized_base_url(), "https://nas.home:8443");
        assert!(!camel.is_local_mode());
        assert!(!camel.local_auth_bypass);
    }

    #[test]
    fn menu_action_and_dropped_paths_parsing() {
        assert_eq!(parse_menu_action("library"), DesktopMenuAction::Library);
        assert_eq!(parse_menu_action("/read"), DesktopMenuAction::Reader);
        assert_eq!(parse_menu_action("open-studio"), DesktopMenuAction::Studio);
        assert_eq!(parse_menu_action("nav.settings"), DesktopMenuAction::Settings);
        assert_eq!(
            parse_menu_action("toggle_command_palette"),
            DesktopMenuAction::ToggleCommandPalette
        );
        assert_eq!(
            parse_menu_action("fullscreen"),
            DesktopMenuAction::ToggleFullscreen
        );
        assert_eq!(parse_menu_action("view.zoom_in"), DesktopMenuAction::ZoomIn);
        assert_eq!(parse_menu_action("zoom_in"), DesktopMenuAction::ZoomIn);
        assert_eq!(parse_menu_action("view.zoom_out"), DesktopMenuAction::ZoomOut);
        assert_eq!(parse_menu_action("zoom_out"), DesktopMenuAction::ZoomOut);
        assert_eq!(
            parse_menu_action("view.zoom_reset"),
            DesktopMenuAction::ZoomReset
        );
        assert_eq!(parse_menu_action("zoom_reset"), DesktopMenuAction::ZoomReset);
        assert_eq!(
            parse_menu_action("help.keyboard_shortcuts"),
            DesktopMenuAction::OpenShortcuts
        );
        assert_eq!(
            parse_menu_action("keyboard_shortcuts"),
            DesktopMenuAction::OpenShortcuts
        );
        assert_eq!(
            parse_menu_action("help.accessibility_guide"),
            DesktopMenuAction::OpenA11yGuide
        );
        assert_eq!(
            parse_menu_action("accessibility_guide"),
            DesktopMenuAction::OpenA11yGuide
        );
        assert_eq!(
            parse_menu_action("file.migrate_calibre"),
            DesktopMenuAction::MigrateCalibre
        );
        assert_eq!(
            parse_menu_action("migrate_calibre"),
            DesktopMenuAction::MigrateCalibre
        );
        assert_eq!(
            parse_menu_action("file.switch_server"),
            DesktopMenuAction::SwitchServer
        );
        assert_eq!(
            parse_menu_action("switch_server"),
            DesktopMenuAction::SwitchServer
        );
        assert_eq!(
            parse_menu_action("file.open_book_window"),
            DesktopMenuAction::OpenBookWindow
        );
        assert_eq!(
            parse_menu_action("open_book_window"),
            DesktopMenuAction::OpenBookWindow
        );
        assert_eq!(
            parse_menu_action("custom_item"),
            DesktopMenuAction::Unknown("custom_item".to_string())
        );

        assert_eq!(
            extract_menu_action_name(&serde_json::json!("studio")).as_deref(),
            Some("studio")
        );
        assert_eq!(
            extract_menu_action_name(&serde_json::json!({ "action": "command_palette" })).as_deref(),
            Some("command_palette")
        );
        assert_eq!(
            extract_menu_action_name(&serde_json::json!({ "id": "settings" })).as_deref(),
            Some("settings")
        );
        assert_eq!(extract_menu_action_name(&serde_json::json!({})), None);

        assert_eq!(
            extract_dropped_paths(&serde_json::json!(["/a.epub", " /b.pdf ", "/a.epub", ""])),
            vec!["/a.epub", "/b.pdf"]
        );
        assert_eq!(
            extract_dropped_paths(&serde_json::json!({ "paths": ["/c.m4b", "/d.epub"] })),
            vec!["/c.m4b", "/d.epub"]
        );
        assert!(extract_dropped_paths(&serde_json::json!({ "other": 1 })).is_empty());
    }

    #[test]
    fn import_result_summary_and_status_pill() {
        let ok = DesktopImportResult {
            imported: 2,
            skipped: 1,
            failed: 0,
            book_ids: vec![10, 11],
            message: None,
        };
        assert_eq!(ok.summary_message(3), "Imported 2 books · 1 skipped");

        let single = DesktopImportResult {
            imported: 1,
            ..Default::default()
        };
        assert_eq!(single.summary_message(1), "Imported 1 book");

        let local_pill = desktop_status_pill(true, true, "http://127.0.0.1:49152").unwrap();
        assert_eq!(local_pill.label, "Desktop Local");
        assert_eq!(local_pill.variant, "ok");

        let remote_pill = desktop_status_pill(true, false, "https://books.lan").unwrap();
        assert_eq!(remote_pill.label, "Desktop Remote · https://books.lan");
        assert_eq!(remote_pill.variant, "info");

        assert!(desktop_status_pill(false, false, "").is_none());
        let web_remote = desktop_status_pill(false, false, "https://books.lan").unwrap();
        assert_eq!(web_remote.label, "https://books.lan");
    }

    #[test]
    fn extract_open_book_id_handles_supported_payload_shapes() {
        assert_eq!(extract_open_book_id(&serde_json::json!(42)), Some(42));
        assert_eq!(extract_open_book_id(&serde_json::json!(" 17 ")), Some(17));
        assert_eq!(
            extract_open_book_id(&serde_json::json!({ "book_id": 9 })),
            Some(9)
        );
        assert_eq!(
            extract_open_book_id(&serde_json::json!({ "bookId": 12 })),
            Some(12)
        );
        assert_eq!(
            extract_open_book_id(&serde_json::json!({ "id": "33" })),
            Some(33)
        );
        assert_eq!(
            extract_open_book_id(&serde_json::json!({ "pendingOpenBookId": 88 })),
            Some(88)
        );
        assert_eq!(extract_open_book_id(&serde_json::json!(0)), None);
        assert_eq!(extract_open_book_id(&serde_json::json!(-5)), None);
        assert_eq!(extract_open_book_id(&serde_json::json!("abc")), None);
        assert_eq!(extract_open_book_id(&serde_json::json!({})), None);
        assert_eq!(extract_open_book_id(&serde_json::json!(null)), None);
    }

    #[test]
    fn bootstrap_pending_open_and_library_backup_helpers() {
        let boot: DesktopBootstrap = serde_json::from_str(
            r#"{
                "api_base_url": "http://127.0.0.1:41234",
                "active_library_path": "/home/u/Genesis Library",
                "pending_open_book_id": 7,
                "recent_libraries": ["/home/u/Genesis Library", "/home/u/Archive"],
                "discovered_calibre_libraries": [
                    { "path": "/home/u/Calibre Library", "name": "Calibre Library", "book_count": 14, "total_bytes": 1024 }
                ],
                "local_auth_bypass": true,
                "mode": "local"
            }"#,
        )
        .expect("deserialize extended bootstrap");
        assert_eq!(boot.pending_open_book_id, Some(7));
        assert_eq!(boot.recent_libraries.len(), 2);
        assert_eq!(boot.discovered_calibre_libraries.len(), 1);
        assert_eq!(boot.discovered_calibre_libraries[0].book_count, 14);

        let camel: DesktopBootstrap = serde_json::from_str(
            r#"{
                "pendingOpenBookId": 19,
                "recentLibraries": ["/lib"]
            }"#,
        )
        .expect("deserialize camelCase extended bootstrap");
        assert_eq!(camel.pending_open_book_id, Some(19));
        assert_eq!(camel.recent_libraries, vec!["/lib"]);

        assert_eq!(
            extract_library_switched_path(&serde_json::json!("/tmp/Books")).as_deref(),
            Some("/tmp/Books")
        );
        assert_eq!(
            extract_library_switched_path(&serde_json::json!({ "active_library_path": "/tmp/Lib" }))
                .as_deref(),
            Some("/tmp/Lib")
        );
        assert_eq!(extract_library_switched_path(&serde_json::json!({})), None);

        assert_eq!(
            format_backup_created_toast(&serde_json::json!({
                "backup_path": "/tmp/full.genesis-backup.db",
                "summary": { "book_count": 5, "stored_bytes": 2048 }
            })),
            "Full backup created (5 books, 2 KB) · /tmp/full.genesis-backup.db"
        );
        assert_eq!(
            format_backup_created_toast(&serde_json::json!("/tmp/only.genesis-backup.db")),
            "Full backup created · /tmp/only.genesis-backup.db"
        );
        assert_eq!(
            format_backup_created_toast(&serde_json::json!(null)),
            "Full backup created"
        );
    }
}
