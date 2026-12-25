//! Native desktop runtime support for `calibre-tauri`.
//!
//! Provides:
//! - Persistent desktop window/mode/library state at `~/.config/genesis/desktop_state.json`.
//! - Startup library resolution (`GENESIS_LIBRARY_DIR` -> `CALIBRE_RS_LIBRARY_DIR` ->
//!   last persisted library -> `~/Genesis Library` auto-initialized cleanly).
//! - Embedded in-process `calibre-server` Axum listener bound strictly to `127.0.0.1:0`
//!   with local single-user auth bypass (`auth_required = false`) and hot-swappable
//!   library handle via `AppState::active_library`.
//! - Safe book-folder resolution (`reveal_book_folder`) and drag-and-drop / picker file
//!   import (`import_book_paths`).

use std::fs;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use calibre_db::{Library, NewBook};
use calibre_devices::DiscoveredCalibreLibrary;
use calibre_formats::parse_file;
use calibre_server::{AppState as ServerAppState, spawn_desktop_loopback_server};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::commands::IpcError;

pub const DESKTOP_CONFIG_DIR_NAME: &str = "genesis";
pub const DESKTOP_STATE_FILE_NAME: &str = "desktop_state.json";
pub const GENESIS_LIBRARY_DIR_ENV: &str = "GENESIS_LIBRARY_DIR";
pub const CALIBRE_RS_LIBRARY_DIR_ENV: &str = "CALIBRE_RS_LIBRARY_DIR";
pub const DEFAULT_LIBRARY_FOLDER_NAME: &str = "Genesis Library";

pub const DEFAULT_WINDOW_WIDTH: u32 = 1280;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 840;
pub const MIN_WINDOW_WIDTH: u32 = 360;
pub const MIN_WINDOW_HEIGHT: u32 = 640;
pub const MAX_RECENT_LIBRARIES: usize = 20;

pub const MENU_ACTION_EVENT: &str = "genesis://menu-action";
pub const FILES_DROPPED_EVENT: &str = "genesis://files-dropped";
pub const DRAG_STATE_EVENT: &str = "genesis://drag-state";
pub const LIBRARY_SWITCHED_EVENT: &str = "genesis://library-switched";
pub const BACKUP_CREATED_EVENT: &str = "genesis://backup-created";
pub const OPEN_BOOK_EVENT: &str = "genesis://open-book";

pub const DEFAULT_BACKUP_FILENAME: &str = "genesis-library.calibre-backup.db";

/// Extensions advertised in the native OS book import file dialog.
pub const PICKER_BOOK_EXTENSIONS: &[&str] = &[
    "epub", "pdf", "mobi", "azw3", "cbz", "fb2", "docx", "rtf", "odt", "htmlz", "txtz", "m4b",
    "mp3", "flac", "ogg", "wav",
];

const SUPPORTED_EBOOK_EXTENSIONS: &[&str] = &[
    "epub", "pdf", "mobi", "azw", "azw3", "kf8", "fb2", "docx", "odt", "htmlz", "txtz", "txt",
    "md", "markdown", "html", "htm", "xhtml", "rtf", "cbz", "cbr",
];

const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &["mp3", "m4b", "m4a", "flac", "ogg", "opus", "wav"];

/// Desktop connection mode persisted across sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopMode {
    #[default]
    Local,
    Remote,
}

/// Persisted native window geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopWindowState {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    pub maximized: bool,
}

impl Default for DesktopWindowState {
    fn default() -> Self {
        Self {
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

impl DesktopWindowState {
    /// Clamps window dimensions to valid minimums matching `tauri.conf.json`.
    pub fn clamped(mut self) -> Self {
        self.width = self.width.max(MIN_WINDOW_WIDTH);
        self.height = self.height.max(MIN_WINDOW_HEIGHT);
        self
    }
}

/// Persisted desktop configuration stored at `~/.config/genesis/desktop_state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopState {
    pub window: DesktopWindowState,
    pub mode: DesktopMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_library_path: Option<String>,
    #[serde(default)]
    pub recent_libraries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_server_url: Option<String>,
}

impl DesktopState {
    /// Loads persisted desktop state from `path`, returning defaults when absent or invalid.
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut parsed: Self = serde_json::from_str(&raw).unwrap_or_default();
        parsed.window = parsed.window.clamped();
        parsed.dedup_recent();
        parsed
    }

    /// Atomically writes desktop state as pretty JSON to `path`.
    pub fn save_to(&self, path: &Path) -> Result<(), IpcError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                IpcError::internal(format!(
                    "failed to create desktop config directory {}: {e}",
                    parent.display()
                ))
            })?;
        }
        let mut normalized = self.clone();
        normalized.window = normalized.window.clamped();
        normalized.dedup_recent();
        let json = serde_json::to_string_pretty(&normalized)
            .map_err(|e| IpcError::internal(format!("failed to serialize desktop state: {e}")))?;

        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| {
            IpcError::internal(format!(
                "failed to write temporary desktop state {}: {e}",
                tmp.display()
            ))
        })?;
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            IpcError::internal(format!(
                "failed to commit desktop state {}: {e}",
                path.display()
            ))
        })?;
        Ok(())
    }

    /// Records `library_path` as active and promotes it to the front of `recent_libraries`.
    pub fn record_library(&mut self, library_path: &Path) {
        let value = library_path.to_string_lossy().into_owned();
        if value.trim().is_empty() {
            return;
        }
        self.last_library_path = Some(value.clone());
        self.recent_libraries.retain(|item| item != &value);
        self.recent_libraries.insert(0, value);
        self.recent_libraries.truncate(MAX_RECENT_LIBRARIES);
        self.mode = DesktopMode::Local;
    }

    fn dedup_recent(&mut self) {
        let mut seen = Vec::with_capacity(self.recent_libraries.len());
        for item in self.recent_libraries.drain(..) {
            let trimmed = item.trim().to_string();
            if !trimmed.is_empty() && !seen.contains(&trimmed) {
                seen.push(trimmed);
            }
        }
        seen.truncate(MAX_RECENT_LIBRARIES);
        self.recent_libraries = seen;
    }
}

/// Resolves the default `~/.config/genesis/desktop_state.json` path (honoring `XDG_CONFIG_HOME`).
pub fn default_desktop_state_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg)
            .join(DESKTOP_CONFIG_DIR_NAME)
            .join(DESKTOP_STATE_FILE_NAME);
    }
    if let Some(home) = resolve_home_dir() {
        return home
            .join(".config")
            .join(DESKTOP_CONFIG_DIR_NAME)
            .join(DESKTOP_STATE_FILE_NAME);
    }
    PathBuf::from(".")
        .join(DESKTOP_CONFIG_DIR_NAME)
        .join(DESKTOP_STATE_FILE_NAME)
}

/// Resolves the user's home directory from standard environment variables.
pub fn resolve_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Resolves the startup library path using precedence:
/// 1. `GENESIS_LIBRARY_DIR`
/// 2. `CALIBRE_RS_LIBRARY_DIR`
/// 3. Persisted `last_library_path` (when its `metadata.db` still exists or directory exists)
/// 4. `~/Genesis Library`
pub fn resolve_startup_library_path(
    state: &DesktopState,
    env_genesis: Option<&str>,
    env_calibre: Option<&str>,
    home_dir: Option<&Path>,
) -> PathBuf {
    if let Some(path) = env_genesis.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(path) = env_calibre.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(last) = state
        .last_library_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let last_path = Path::new(last);
        if last_path.join("metadata.db").is_file() || last_path.is_dir() {
            return last_path.to_path_buf();
        }
    }
    if let Some(home) = home_dir {
        return home.join(DEFAULT_LIBRARY_FOLDER_NAME);
    }
    PathBuf::from(DEFAULT_LIBRARY_FOLDER_NAME)
}

/// Resolves the startup library path from the live process environment.
pub fn resolve_startup_library_from_env(state: &DesktopState) -> PathBuf {
    let env_genesis = std::env::var(GENESIS_LIBRARY_DIR_ENV).ok();
    let env_calibre = std::env::var(CALIBRE_RS_LIBRARY_DIR_ENV).ok();
    let home_dir = resolve_home_dir();
    resolve_startup_library_path(
        state,
        env_genesis.as_deref(),
        env_calibre.as_deref(),
        home_dir.as_deref(),
    )
}

/// Opens an existing Calibre library or initializes a brand-new SeaORM library at `path`.
pub async fn open_or_create_library(path: &Path) -> Result<Library, IpcError> {
    if path.join("metadata.db").is_file() {
        Library::open(path)
            .await
            .map_err(|e| IpcError::new("library_open_failed", e.to_string()))
    } else {
        Library::create(path)
            .await
            .map_err(|e| IpcError::new("library_create_failed", e.to_string()))
    }
}

/// Live handle to the embedded loopback `calibre-server` Axum listener bound to `127.0.0.1:0`.
pub struct EmbeddedServerHandle {
    addr: SocketAddr,
    api_base_url: String,
    server_state: ServerAppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl EmbeddedServerHandle {
    /// Starts the embedded loopback HTTP server serving `library` with `auth_required = false`
    /// and a persistent `AuthDb` stored under `state_dir` (defaulting to `<library>/.genesis-state`).
    pub async fn start(library: Arc<Library>, state_dir: Option<PathBuf>) -> Result<Self, IpcError> {
        let resolved_state_dir =
            state_dir.unwrap_or_else(|| library.root().join(".genesis-state"));
        fs::create_dir_all(&resolved_state_dir).map_err(|e| {
            IpcError::internal(format!(
                "failed to create desktop state directory {}: {e}",
                resolved_state_dir.display()
            ))
        })?;
        let auth_db_path = resolved_state_dir.join("auth.db");
        let auth_db = calibre_server::auth_db::AuthDb::open(&auth_db_path)
            .await
            .map_err(|e| {
                IpcError::internal(format!(
                    "failed to open desktop auth database {}: {e}",
                    auth_db_path.display()
                ))
            })?;

        // `ServerAppState` takes ownership of a `Library` handle; open a dedicated pooled
        // connection or clone via `active_library` after initializing with the same root.
        let root_lib = open_or_create_library(library.root()).await?;
        let server_state = ServerAppState::new(root_lib, "Genesis: As I've Written")
            .with_state_dir(Some(resolved_state_dir))
            .with_auth_db(Arc::new(auth_db))
            .with_auth_required(false);
        *server_state.active_library.write().await = library;

        let (addr, shutdown_tx, task) = spawn_desktop_loopback_server(server_state.clone())
            .await
            .map_err(|e| {
                IpcError::internal(format!("failed to start embedded loopback server: {e}"))
            })?;
        let api_base_url = format!("http://{addr}");

        Ok(Self {
            addr,
            api_base_url,
            server_state,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    /// Returns the bound loopback socket address (`127.0.0.1:<port>`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the base URL of the embedded loopback server (e.g. `http://127.0.0.1:43215`).
    pub fn api_base_url(&self) -> &str {
        &self.api_base_url
    }

    /// Hot-swaps the active SeaORM library served by the embedded loopback server.
    pub async fn swap_library(&self, library: Arc<Library>) {
        *self.server_state.active_library.write().await = library;
    }

    /// Returns the currently served library handle.
    pub async fn current_library(&self) -> Arc<Library> {
        self.server_state.current_library().await
    }

    /// Gracefully stops the embedded loopback listener.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.task.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for EmbeddedServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Bootstrap payload returned by `get_desktop_bootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopBootstrap {
    pub api_base_url: String,
    pub mode: DesktopMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_library_path: Option<String>,
    pub recent_libraries: Vec<String>,
    pub discovered_calibre_libraries: Vec<DiscoveredCalibreLibrary>,
    pub local_auth_bypass: bool,
    pub app_version: String,
    pub platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_open_book_id: Option<i64>,
}

/// Error entry for a single path that failed during `import_book_paths`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPathError {
    pub path: String,
    pub error: String,
}

/// Summary returned by `import_book_paths`.
///
/// Includes both `added_ids`/`added_titles`/`errors` and the `imported`/`failed`/`book_ids`
/// compatibility fields consumed by `calibre-web`'s `DesktopImportResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportBookPathsResult {
    pub added_ids: Vec<i64>,
    pub added_titles: Vec<String>,
    pub errors: Vec<ImportPathError>,
    pub imported: usize,
    pub failed: usize,
    pub book_ids: Vec<i64>,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub reused_ids: Vec<i64>,
}

/// Result returned by `reveal_book_folder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevealFolderResult {
    pub book_id: i64,
    pub path: String,
    pub opened: bool,
}

/// Returns `true` if `ext` (case-insensitive, without leading dot) is a supported ebook format.
pub fn is_supported_ebook_ext(ext: &str) -> bool {
    let lower = ext.to_ascii_lowercase();
    SUPPORTED_EBOOK_EXTENSIONS.contains(&lower.as_str())
}

/// Returns `true` if `ext` (case-insensitive, without leading dot) is a supported audio format.
pub fn is_supported_audio_ext(ext: &str) -> bool {
    let lower = ext.to_ascii_lowercase();
    SUPPORTED_AUDIO_EXTENSIONS.contains(&lower.as_str())
}

/// Returns `true` if `path` has a supported ebook or audiobook extension.
pub fn is_supported_book_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| is_supported_ebook_ext(ext) || is_supported_audio_ext(ext))
        .unwrap_or(false)
}

/// Filters CLI arguments (excluding `argv[0]`) for existing supported ebook/audiobook files.
///
/// Ignores flags (`-…` / `--…`, honoring `--` end-of-options), empty strings, directories,
/// missing files, and unsupported extensions. Also decodes `file://` URIs and deduplicates
/// repeated paths while preserving argument order.
pub fn extract_cli_book_paths<I, S>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    let mut after_double_dash = false;

    for raw in args {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            continue;
        }
        if !after_double_dash {
            if trimmed == "--" {
                after_double_dash = true;
                continue;
            }
            if trimmed.starts_with('-') {
                continue;
            }
        }
        let decoded = if let Some(rest) = trimmed.strip_prefix("file://") {
            let local = rest.strip_prefix("localhost").unwrap_or(rest);
            if !local.starts_with('/') {
                continue;
            }
            decode_percent_utf8(local)
        } else {
            trimmed.to_string()
        };
        let path = PathBuf::from(decoded);
        if !path.is_file() || !is_supported_book_path(&path) {
            continue;
        }
        if !out.contains(&path) {
            out.push(path);
        }
    }

    out
}

fn decode_percent_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_identity_text(input: &str) -> String {
    input
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn normalized_title_authors_key(title: &str, authors: &[String]) -> Option<(String, Vec<String>)> {
    let norm_title = normalize_identity_text(title);
    if norm_title.is_empty() || norm_title == "untitled" {
        return None;
    }
    let mut norm_authors: Vec<String> = authors
        .iter()
        .map(|a| normalize_identity_text(a))
        .filter(|a| !a.is_empty())
        .collect();
    norm_authors.sort();
    norm_authors.dedup();
    if norm_authors.is_empty() || (norm_authors.len() == 1 && norm_authors[0] == "unknown") {
        return None;
    }
    Some((norm_title, norm_authors))
}

struct ExistingFormatFingerprint {
    canonical_path: Option<PathBuf>,
    raw_path: PathBuf,
    size: Option<u64>,
    sha256: Option<String>,
}

struct ExistingBookIndex {
    book_id: i64,
    title_authors: Option<(String, Vec<String>)>,
    formats: Vec<ExistingFormatFingerprint>,
}

impl ExistingBookIndex {
    fn from_record(book: &calibre_db::BookRecord) -> Self {
        let formats = book
            .formats
            .iter()
            .map(|f| {
                let canonical_path = fs::canonicalize(&f.path).ok();
                let size = fs::metadata(&f.path).ok().map(|m| m.len());
                ExistingFormatFingerprint {
                    canonical_path,
                    raw_path: f.path.clone(),
                    size,
                    sha256: None,
                }
            })
            .collect();
        Self {
            book_id: book.id,
            title_authors: normalized_title_authors_key(&book.title, &book.authors),
            formats,
        }
    }
}

fn find_duplicate_book_id(
    existing: &mut [ExistingBookIndex],
    candidate_canonical: Option<&Path>,
    candidate_size: Option<u64>,
    candidate_sha256: Option<&str>,
    candidate_title_authors: Option<&(String, Vec<String>)>,
) -> Option<i64> {
    // 1. Canonical source path match against an existing format file.
    if let Some(cand_canon) = candidate_canonical {
        for entry in existing.iter() {
            if entry
                .formats
                .iter()
                .any(|f| f.canonical_path.as_deref() == Some(cand_canon))
            {
                return Some(entry.book_id);
            }
        }
    }

    // 2. SHA-256 content hash match (lazily hashing only same-sized existing files).
    if let Some(cand_hash) = candidate_sha256 {
        for entry in existing.iter_mut() {
            for fmt in &mut entry.formats {
                if candidate_size.is_some() && fmt.size.is_some() && fmt.size != candidate_size {
                    continue;
                }
                if fmt.sha256.is_none() {
                    fmt.sha256 = crate::mobile_ai::compute_sha256_hex(&fmt.raw_path).ok();
                }
                if fmt
                    .sha256
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(cand_hash))
                {
                    return Some(entry.book_id);
                }
            }
        }
    }

    // 3. Normalized title + authors match for books with real metadata.
    if let Some(cand_key) = candidate_title_authors {
        for entry in existing.iter() {
            if entry.title_authors.as_ref() == Some(cand_key) {
                return Some(entry.book_id);
            }
        }
    }

    None
}

/// Imports dropped or user-selected ebook/audiobook paths into the active SeaORM `library`.
///
/// Deduplicates against existing library entries by canonical source path, SHA-256 of file
/// bytes, or normalized `title + authors`, returning reused book IDs in `reused_ids` / `skipped`.
pub async fn import_paths_into_library(
    library: &Library,
    paths: Vec<String>,
) -> ImportBookPathsResult {
    let mut added_ids = Vec::new();
    let mut added_titles = Vec::new();
    let mut reused_ids = Vec::new();
    let mut errors = Vec::new();

    let mut existing: Vec<ExistingBookIndex> = library
        .list_books()
        .await
        .unwrap_or_default()
        .iter()
        .map(ExistingBookIndex::from_record)
        .collect();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            errors.push(ImportPathError {
                path: raw,
                error: "path must not be empty".to_string(),
            });
            continue;
        }
        let path = PathBuf::from(trimmed);
        if !path.exists() {
            errors.push(ImportPathError {
                path: raw,
                error: "file does not exist".to_string(),
            });
            continue;
        }
        if !path.is_file() {
            errors.push(ImportPathError {
                path: raw,
                error: "path is not a regular file".to_string(),
            });
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            errors.push(ImportPathError {
                path: raw,
                error: "file has no extension".to_string(),
            });
            continue;
        };
        let is_ebook = is_supported_ebook_ext(ext);
        let is_audio = is_supported_audio_ext(ext);
        if !is_ebook && !is_audio {
            errors.push(ImportPathError {
                path: raw,
                error: format!("unsupported file format '.{ext}'"),
            });
            continue;
        }

        let candidate_canonical = fs::canonicalize(&path).ok();
        let candidate_size = fs::metadata(&path).ok().map(|m| m.len());
        let sha_path = path.clone();
        let candidate_sha256 = tokio::task::spawn_blocking(move || {
            crate::mobile_ai::compute_sha256_hex(&sha_path).ok()
        })
        .await
        .ok()
        .flatten();

        // Fast-path dedup before parsing the file if canonical path or SHA-256 already matches.
        if let Some(existing_id) = find_duplicate_book_id(
            &mut existing,
            candidate_canonical.as_deref(),
            candidate_size,
            candidate_sha256.as_deref(),
            None,
        ) {
            reused_ids.push(existing_id);
            continue;
        }

        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled")
            .to_string();

        let (title, authors, language) = if is_ebook {
            let parse_path = path.clone();
            match tokio::task::spawn_blocking(move || parse_file(&parse_path, None)).await {
                Ok(Ok(doc)) => {
                    let t = if doc.title.trim().is_empty() {
                        fallback_title.clone()
                    } else {
                        doc.title.trim().to_string()
                    };
                    let a: Vec<String> = doc
                        .authors
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let authors = if a.is_empty() {
                        vec!["Unknown".to_string()]
                    } else {
                        a
                    };
                    let lang = doc.language.trim().to_string();
                    (t, authors, (!lang.is_empty()).then_some(lang))
                }
                _ => (fallback_title, vec!["Unknown".to_string()], None),
            }
        } else {
            (fallback_title, vec!["Unknown".to_string()], None)
        };

        let candidate_title_authors = normalized_title_authors_key(&title, &authors);
        if let Some(existing_id) = find_duplicate_book_id(
            &mut existing,
            None,
            None,
            None,
            candidate_title_authors.as_ref(),
        ) {
            reused_ids.push(existing_id);
            continue;
        }

        let mut new_book = NewBook::new(title);
        new_book.authors = authors;
        if let Some(lang) = language {
            new_book.languages = vec![lang];
        }
        new_book.format_files = vec![path];

        match library.add_book(new_book).await {
            Ok(book) => {
                let mut record_idx = ExistingBookIndex::from_record(&book);
                // Also track the original source canonical path + SHA-256 within the same batch.
                if let Some(canon) = candidate_canonical {
                    record_idx.formats.push(ExistingFormatFingerprint {
                        canonical_path: Some(canon),
                        raw_path: PathBuf::new(),
                        size: candidate_size,
                        sha256: candidate_sha256,
                    });
                } else if let Some(ref mut first) = record_idx.formats.first_mut() {
                    first.sha256 = candidate_sha256;
                }
                existing.push(record_idx);
                added_ids.push(book.id);
                added_titles.push(book.title);
            }
            Err(err) => {
                errors.push(ImportPathError {
                    path: raw,
                    error: err.to_string(),
                });
            }
        }
    }

    let imported = added_ids.len();
    let failed = errors.len();
    let skipped = reused_ids.len();
    let book_ids = added_ids.clone();
    ImportBookPathsResult {
        added_ids,
        added_titles,
        errors,
        imported,
        failed,
        book_ids,
        skipped,
        reused_ids,
    }
}

/// Safely resolves a book's directory inside `library_root`, rejecting traversal segments.
pub fn resolve_book_folder_path(
    library_root: &Path,
    book_rel_path: &str,
) -> Result<PathBuf, IpcError> {
    if book_rel_path.is_empty() || book_rel_path.contains('\0') {
        return Err(IpcError::invalid_input("invalid book relative path"));
    }
    let rel = Path::new(book_rel_path);
    if rel.is_absolute() {
        return Err(IpcError::invalid_input(
            "book path must be relative to library root",
        ));
    }
    for component in rel.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(IpcError::invalid_input(
                "book path cannot contain traversal segments",
            ));
        }
    }
    let candidate = library_root.join(rel);
    if !candidate.is_dir() {
        return Err(IpcError::not_found(format!(
            "book folder does not exist: {}",
            candidate.display()
        )));
    }
    let canonical_root = fs::canonicalize(library_root)
        .map_err(|e| IpcError::internal(format!("failed to resolve library root: {e}")))?;
    let canonical_dir = fs::canonicalize(&candidate)
        .map_err(|e| IpcError::internal(format!("failed to resolve book folder: {e}")))?;
    if !canonical_dir.starts_with(&canonical_root) {
        return Err(IpcError::invalid_input(
            "book folder escapes library root boundary",
        ));
    }
    Ok(canonical_dir)
}

/// Opens a validated book folder in the host OS file manager.
pub fn open_path_in_file_manager(path: &Path) -> Result<(), IpcError> {
    #[cfg(target_os = "linux")]
    let status = Command::new("xdg-open").arg(path).spawn();

    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg("-R").arg(path).spawn();

    #[cfg(target_os = "windows")]
    let status = Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn();

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let status: std::io::Result<std::process::Child> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening folders is unsupported on this platform",
    ));

    status
        .map(|_| ())
        .map_err(|e| IpcError::internal(format!("failed to launch file manager: {e}")))
}

/// Returns the deterministic Tauri webview window label for a standalone reader window.
pub fn reader_window_label(book_id: i64) -> Result<String, IpcError> {
    if book_id <= 0 {
        return Err(IpcError::invalid_input(format!(
            "book_id must be positive, got {book_id}"
        )));
    }
    Ok(format!("reader-book-{book_id}"))
}

/// Returns the SPA route path loaded inside a standalone reader window.
pub fn reader_window_url_path(book_id: i64) -> String {
    format!("/read/{book_id}")
}

/// Formats the native window title for a standalone reader window.
pub fn format_reader_window_title(book_id: i64, title: Option<&str>) -> String {
    match title.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => format!("{t} — Genesis"),
        None => format!("Book #{book_id} — Genesis"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_REQUEST_METHOD, ORIGIN};
    use tempfile::TempDir;

    #[test]
    fn desktop_state_round_trip_and_recent_libraries_cap() {
        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("genesis").join("desktop_state.json");

        let mut state = DesktopState::default();
        state.window = DesktopWindowState {
            width: 100, // below min
            height: 200, // below min
            x: Some(42),
            y: Some(84),
            maximized: true,
        };
        for i in 0..25 {
            state.record_library(Path::new(&format!("/libs/lib-{i}")));
        }
        state.record_library(Path::new("/libs/lib-10")); // promote duplicate

        state.save_to(&cfg_path).expect("save desktop state");
        let loaded = DesktopState::load_from(&cfg_path);

        assert_eq!(loaded.window.width, MIN_WINDOW_WIDTH);
        assert_eq!(loaded.window.height, MIN_WINDOW_HEIGHT);
        assert_eq!(loaded.window.x, Some(42));
        assert_eq!(loaded.window.y, Some(84));
        assert!(loaded.window.maximized);
        assert_eq!(loaded.mode, DesktopMode::Local);
        assert_eq!(loaded.last_library_path.as_deref(), Some("/libs/lib-10"));
        assert_eq!(loaded.recent_libraries.len(), MAX_RECENT_LIBRARIES);
        assert_eq!(loaded.recent_libraries[0], "/libs/lib-10");
        assert_eq!(
            loaded
                .recent_libraries
                .iter()
                .filter(|p| p.as_str() == "/libs/lib-10")
                .count(),
            1
        );
    }

    #[test]
    fn startup_library_resolution_precedence() {
        let tmp = TempDir::new().expect("tempdir");
        let persisted = tmp.path().join("persisted");
        fs::create_dir_all(&persisted).expect("mkdir persisted");
        let home = tmp.path().join("home");

        let mut state = DesktopState::default();
        state.last_library_path = Some(persisted.to_string_lossy().into_owned());

        assert_eq!(
            resolve_startup_library_path(&state, Some("/env/genesis"), Some("/env/calibre"), Some(&home)),
            PathBuf::from("/env/genesis")
        );
        assert_eq!(
            resolve_startup_library_path(&state, None, Some("/env/calibre"), Some(&home)),
            PathBuf::from("/env/calibre")
        );
        assert_eq!(
            resolve_startup_library_path(&state, None, None, Some(&home)),
            persisted
        );

        let missing_state = DesktopState {
            last_library_path: Some(tmp.path().join("gone").to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert_eq!(
            resolve_startup_library_path(&missing_state, None, None, Some(&home)),
            home.join(DEFAULT_LIBRARY_FOLDER_NAME)
        );
    }

    #[tokio::test]
    async fn embedded_loopback_server_health_books_cors_import_and_hot_swap() {
        let tmp = TempDir::new().expect("tempdir");
        let lib_a_dir = tmp.path().join("lib-a");
        let lib_b_dir = tmp.path().join("lib-b");
        let state_dir = tmp.path().join("state");

        let lib_a = Arc::new(open_or_create_library(&lib_a_dir).await.expect("create lib-a"));
        let server = EmbeddedServerHandle::start(Arc::clone(&lib_a), Some(state_dir))
            .await
            .expect("start loopback server");
        assert!(server.addr().ip().is_loopback());

        let base = server.api_base_url().to_string();
        let client = reqwest::Client::new();

        // /api/health returns ok with auth_required = false.
        let health: serde_json::Value = client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .expect("health request")
            .json()
            .await
            .expect("health json");
        assert_eq!(health["status"], "ok");

        // CORS preflight succeeds for tauri://localhost, http://tauri.localhost, and loopback ports.
        for origin in [
            "tauri://localhost",
            "http://tauri.localhost",
            "http://127.0.0.1:1420",
        ] {
            let preflight = client
                .request(reqwest::Method::OPTIONS, format!("{base}/api/books"))
                .header(ORIGIN, origin)
                .header(ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .send()
                .await
                .expect("preflight");
            assert_eq!(preflight.status(), reqwest::StatusCode::NO_CONTENT);
            assert_eq!(
                preflight
                    .headers()
                    .get(ACCESS_CONTROL_ALLOW_ORIGIN)
                    .and_then(|v| v.to_str().ok()),
                Some(origin)
            );
        }

        // Foreign origin preflight is denied.
        let denied = client
            .request(reqwest::Method::OPTIONS, format!("{base}/api/books"))
            .header(ORIGIN, "https://evil.example")
            .header(ACCESS_CONTROL_REQUEST_METHOD, "GET")
            .send()
            .await
            .expect("denied preflight");
        assert_eq!(denied.status(), reqwest::StatusCode::FORBIDDEN);
        assert!(denied.headers().get(ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

        // Import a text book and verify /api/books serves it immediately without auth.
        let txt_path = tmp.path().join("odyssey_notes.txt");
        fs::write(&txt_path, "Chapter 1\n\nSing in me, Muse.\n").expect("write txt");
        let audio_path = tmp.path().join("sample_chapter.mp3");
        fs::write(&audio_path, b"ID3fake").expect("write mp3");
        let bad_ext = tmp.path().join("archive.exe");
        fs::write(&bad_ext, b"MZ").expect("write exe");

        let imported = import_paths_into_library(
            &lib_a,
            vec![
                txt_path.to_string_lossy().into_owned(),
                audio_path.to_string_lossy().into_owned(),
                bad_ext.to_string_lossy().into_owned(),
                tmp.path().join("missing.epub").to_string_lossy().into_owned(),
            ],
        )
        .await;
        assert_eq!(imported.added_ids.len(), 2);
        assert_eq!(imported.errors.len(), 2);

        let books_a: serde_json::Value = client
            .get(format!("{base}/api/books"))
            .send()
            .await
            .expect("list books a")
            .json()
            .await
            .expect("books a json");
        assert_eq!(books_a["total"], 2);

        // Hot-swap embedded server to a brand-new empty library B.
        let lib_b = Arc::new(open_or_create_library(&lib_b_dir).await.expect("create lib-b"));
        server.swap_library(lib_b).await;

        let books_b: serde_json::Value = client
            .get(format!("{base}/api/books"))
            .send()
            .await
            .expect("list books b")
            .json()
            .await
            .expect("books b json");
        assert_eq!(books_b["total"], 0);

        // Verify AuthDb is initialized in state_dir.
        assert!(tmp.path().join("state").join("auth.db").is_file());

        server.shutdown().await;
    }

    fn make_test_wav_base64() -> String {
        use base64::Engine;
        let sample_rate: u32 = 24_000;
        let num_samples: u32 = 2_400; // 0.1s sine/silence tone
        let data_size = num_samples * 2;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        base64::engine::general_purpose::STANDARD.encode(&wav)
    }

    #[tokio::test]
    async fn embedded_loopback_server_auth_db_endpoints_work() {
        let tmp = TempDir::new().expect("tempdir");
        let lib_dir = tmp.path().join("auth-lib");
        let lib = Arc::new(open_or_create_library(&lib_dir).await.expect("create lib"));

        // Passing state_dir = None must default to <library>/.genesis-state and create auth.db.
        let server = EmbeddedServerHandle::start(Arc::clone(&lib), None)
            .await
            .expect("start loopback server with default state_dir");
        assert!(lib_dir.join(".genesis-state").join("auth.db").is_file());

        let txt_path = tmp.path().join("note.txt");
        fs::write(&txt_path, "Chapter 1\n\nAuthDb integration check.\n").expect("write txt");
        let imported = import_paths_into_library(&lib, vec![txt_path.to_string_lossy().into_owned()])
            .await;
        let book_id = imported.added_ids[0];
        let book = lib.get_book(book_id).await.expect("get book");
        let book_uuid = book.uuid.clone().unwrap_or_else(|| format!("book-{book_id}"));

        let base = server.api_base_url().to_string();
        let client = reqwest::Client::new();

        // Unauthenticated desktop loopback requests must succeed (200/201) via the local
        // desktop principal when auth_required = false and AuthDb is attached.
        let wav_b64 = make_test_wav_base64();
        // POST /api/ai/voices/clone
        let clone_resp = client
            .post(format!("{base}/api/ai/voices/clone"))
            .json(&serde_json::json!({
                "name": "Desktop Cloned Narrator",
                "language": "en",
                "engine_target": "both",
                "samples": [{
                    "label": "clip1.wav",
                    "audio_wav_base64": wav_b64,
                    "transcript": "Hello from desktop."
                }],
                "set_as_default": false
            }))
            .send()
            .await
            .expect("clone voice request");
        assert_eq!(clone_resp.status(), reqwest::StatusCode::CREATED);
        let clone_json: serde_json::Value = clone_resp.json().await.expect("clone json");
        let voice_id = clone_json["voice"]["id"].as_str().expect("voice id").to_string();

        // GET /api/ai/voices — cloned voice must appear.
        let voices_resp = client
            .get(format!("{base}/api/ai/voices"))
            .send()
            .await
            .expect("list voices request");
        assert_eq!(voices_resp.status(), reqwest::StatusCode::OK);
        let voices_json: serde_json::Value = voices_resp.json().await.expect("voices json");
        assert!(
            voices_json["voices"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v["id"].as_str() == Some(voice_id.as_str()))),
            "cloned voice {voice_id} missing from GET /api/ai/voices: {voices_json}"
        );

        // POST /api/books/{id}/annotations
        let ann_resp = client
            .post(format!("{base}/api/books/{book_id}/annotations"))
            .json(&serde_json::json!({
                "chapter_index": 0,
                "start_offset": 0,
                "end_offset": 12,
                "color": "yellow",
                "kind": "highlight",
                "quote": "Chapter 1",
                "note": "Desktop check"
            }))
            .send()
            .await
            .expect("create annotation request");
        assert_eq!(ann_resp.status(), reqwest::StatusCode::CREATED);

        // GET /api/media-servers
        let ms_resp = client
            .get(format!("{base}/api/media-servers"))
            .send()
            .await
            .expect("list media servers request");
        assert_eq!(ms_resp.status(), reqwest::StatusCode::OK);

        // PUT /api/sync/position/{uuid}
        let sync_resp = client
            .put(format!("{base}/api/sync/position/{book_uuid}"))
            .json(&serde_json::json!({
                "edition": "ebook",
                "recording_sha256": "abc123",
                "source_anchor": "c0#0",
                "offset_ms": 1500,
                "updated_at": "2026-12-25T14:00:00Z"
            }))
            .send()
            .await
            .expect("put sync position request");
        assert_eq!(sync_resp.status(), reqwest::StatusCode::OK);

        // DELETE /api/ai/voices/{id} — zero 503/500, returns 200.
        let del_resp = client
            .delete(format!("{base}/api/ai/voices/{voice_id}"))
            .send()
            .await
            .expect("delete voice request");
        assert_eq!(del_resp.status(), reqwest::StatusCode::OK);

        // Even unauthenticated, none of these endpoints may return 503 or 500 (AuthDb is attached).
        for (method, path) in [
            (reqwest::Method::GET, "/api/ai/voices".to_string()),
            (reqwest::Method::GET, "/api/media-servers".to_string()),
            (
                reqwest::Method::DELETE,
                format!("/api/ai/voices/{voice_id}"),
            ),
        ] {
            let st = client
                .request(method, format!("{base}{path}"))
                .send()
                .await
                .expect("unauth request")
                .status();
            assert_ne!(st, reqwest::StatusCode::SERVICE_UNAVAILABLE, "{path}");
            assert_ne!(st, reqwest::StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        }

        server.shutdown().await;
    }

    #[tokio::test]
    async fn reveal_book_folder_validates_and_rejects_traversal() {
        let tmp = TempDir::new().expect("tempdir");
        let lib_dir = tmp.path().join("lib");
        let lib = open_or_create_library(&lib_dir).await.expect("create lib");

        let txt_path = tmp.path().join("guide.txt");
        fs::write(&txt_path, "Hello world\n").expect("write txt");
        let mut new_book = NewBook::new("Field Guide");
        new_book.authors = vec!["Ada Lovelace".to_string()];
        new_book.format_files = vec![txt_path];
        let book = lib.add_book(new_book).await.expect("add book");

        let resolved =
            resolve_book_folder_path(lib.root(), &book.path).expect("resolve valid book folder");
        assert!(resolved.is_dir());
        assert!(resolved.starts_with(fs::canonicalize(lib.root()).expect("canon root")));

        assert!(resolve_book_folder_path(lib.root(), "../escape").is_err());
        assert!(resolve_book_folder_path(lib.root(), "/etc").is_err());
        assert!(resolve_book_folder_path(lib.root(), "missing/folder (999)").is_err());
    }

    #[tokio::test]
    async fn app_controller_desktop_ipc_commands_round_trip() {
        use crate::commands::AppController;

        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("desktop_state.json");
        let lib_a = tmp.path().join("lib-a");
        let lib_b = tmp.path().join("lib-b");

        let controller = AppController::new();
        controller.set_desktop_state_path(cfg_path.clone()).await;

        let saved_win = controller
            .save_desktop_window_state(DesktopWindowState {
                width: 1440,
                height: 900,
                x: Some(100),
                y: Some(60),
                maximized: false,
            })
            .await
            .expect("save window state");
        assert_eq!(saved_win.width, 1440);
        assert_eq!(
            controller.get_desktop_window_state().await.expect("get win"),
            saved_win
        );

        let boot_a = controller
            .switch_desktop_library(lib_a.to_string_lossy().into_owned(), true)
            .await
            .expect("switch create lib-a");
        assert_eq!(boot_a.mode, DesktopMode::Local);
        assert!(boot_a.local_auth_bypass);
        assert!(boot_a.api_base_url.starts_with("http://127.0.0.1:"));

        let txt = tmp.path().join("ipc_import.txt");
        fs::write(&txt, "Chapter 1\n\nIPC import content.\n").expect("write txt");
        let res = controller
            .import_book_paths(vec![txt.to_string_lossy().into_owned()])
            .await
            .expect("import paths");
        assert_eq!(res.added_ids.len(), 1);
        assert_eq!(res.imported, 1);
        assert_eq!(res.failed, 0);
        assert_eq!(res.book_ids, res.added_ids);

        let client = reqwest::Client::new();
        let books_a: serde_json::Value = client
            .get(format!("{}/api/books", boot_a.api_base_url))
            .send()
            .await
            .expect("books a")
            .json()
            .await
            .expect("books a json");
        assert_eq!(books_a["total"], 1);

        let boot_b = controller
            .switch_desktop_library(lib_b.to_string_lossy().into_owned(), true)
            .await
            .expect("switch create lib-b");
        assert_eq!(boot_b.api_base_url, boot_a.api_base_url);
        let books_b: serde_json::Value = client
            .get(format!("{}/api/books", boot_b.api_base_url))
            .send()
            .await
            .expect("books b")
            .json()
            .await
            .expect("books b json");
        assert_eq!(books_b["total"], 0);

        let persisted = DesktopState::load_from(&cfg_path);
        assert_eq!(persisted.last_library_path.as_deref(), boot_b.active_library_path.as_deref());
        assert_eq!(persisted.recent_libraries.len(), 2);

        controller.shutdown_embedded_server().await;
    }

    #[test]
    fn supported_extension_filtering_covers_all_picker_extensions() {
        for ext in PICKER_BOOK_EXTENSIONS {
            assert!(
                is_supported_ebook_ext(ext) || is_supported_audio_ext(ext),
                "picker extension '{ext}' must be accepted by import/CLI filters"
            );
            let upper = ext.to_ascii_uppercase();
            assert!(
                is_supported_ebook_ext(&upper) || is_supported_audio_ext(&upper),
                "uppercase picker extension '{upper}' must be accepted case-insensitively"
            );
        }

        assert!(is_supported_book_path(Path::new("/books/novel.EPUB")));
        assert!(is_supported_book_path(Path::new("/books/notes.docx")));
        assert!(is_supported_book_path(Path::new("/books/draft.odt")));
        assert!(is_supported_book_path(Path::new("/books/site.htmlz")));
        assert!(is_supported_book_path(Path::new("/books/plain.txtz")));
        assert!(is_supported_book_path(Path::new("/audio/chapter.m4b")));
        assert!(is_supported_book_path(Path::new("/audio/chapter.FLAC")));
        assert!(!is_supported_book_path(Path::new("/tmp/installer.exe")));
        assert!(!is_supported_book_path(Path::new("/tmp/no_extension")));
        assert!(!is_supported_book_path(Path::new("/tmp/archive.zip")));
    }

    #[test]
    fn extract_cli_book_paths_filters_flags_uris_missing_and_duplicates() {
        let tmp = TempDir::new().expect("tempdir");
        let epub = tmp.path().join("odyssey.epub");
        let docx = tmp.path().join("My Book.DOCX");
        let audio = tmp.path().join("chapter1.m4b");
        let dashed = tmp.path().join("-leading-dash.pdf");
        let bad_ext = tmp.path().join("notes.exe");
        let subdir = tmp.path().join("nested.epub"); // directory, not a regular file

        fs::write(&epub, b"epub").expect("write epub");
        fs::write(&docx, b"docx").expect("write docx");
        fs::write(&audio, b"m4b").expect("write m4b");
        fs::write(&dashed, b"pdf").expect("write dashed pdf");
        fs::write(&bad_ext, b"exe").expect("write exe");
        fs::create_dir_all(&subdir).expect("mkdir subdir");

        let docx_uri = format!(
            "file://{}",
            docx.to_string_lossy().replace(' ', "%20")
        );
        let missing = tmp.path().join("does-not-exist.epub");

        let args = vec![
            "".to_string(),
            "--minimized".to_string(),
            "-v".to_string(),
            epub.to_string_lossy().into_owned(),
            epub.to_string_lossy().into_owned(), // duplicate
            docx_uri,
            audio.to_string_lossy().into_owned(),
            bad_ext.to_string_lossy().into_owned(),
            subdir.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
            "file://remote-host/share/book.epub".to_string(),
            "--".to_string(),
            dashed.to_string_lossy().into_owned(),
        ];

        let extracted = extract_cli_book_paths(&args);
        assert_eq!(extracted, vec![epub, docx, audio, dashed]);
    }

    #[test]
    fn desktop_bootstrap_pending_open_book_id_serde_compat() {
        let base = DesktopBootstrap {
            api_base_url: "http://127.0.0.1:4321".to_string(),
            mode: DesktopMode::Local,
            active_library_path: Some("/libs/main".to_string()),
            recent_libraries: vec!["/libs/main".to_string()],
            discovered_calibre_libraries: Vec::new(),
            local_auth_bypass: true,
            app_version: "0.1.0".to_string(),
            platform: "linux".to_string(),
            pending_open_book_id: None,
        };
        let json_none = serde_json::to_value(&base).expect("serialize none");
        assert!(json_none.get("pending_open_book_id").is_none());

        let legacy_parsed: DesktopBootstrap =
            serde_json::from_value(json_none).expect("deserialize legacy");
        assert_eq!(legacy_parsed.pending_open_book_id, None);

        let mut with_pending = base;
        with_pending.pending_open_book_id = Some(42);
        let json_some = serde_json::to_value(&with_pending).expect("serialize some");
        assert_eq!(json_some["pending_open_book_id"], 42);

        let parsed: DesktopBootstrap =
            serde_json::from_value(json_some).expect("deserialize some");
        assert_eq!(parsed.pending_open_book_id, Some(42));
    }

    #[tokio::test]
    async fn app_controller_cli_import_sets_pending_open_book_id() {
        use crate::commands::AppController;

        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("desktop_state.json");
        let lib_dir = tmp.path().join("cli-lib");
        let txt_path = tmp.path().join("startup_open.txt");
        fs::write(&txt_path, "Chapter 1\n\nOpen me on launch.\n").expect("write txt");

        let controller = AppController::new();
        controller.set_desktop_state_path(cfg_path).await;
        let boot_before = controller
            .switch_desktop_library(lib_dir.to_string_lossy().into_owned(), true)
            .await
            .expect("init cli-lib");
        assert_eq!(boot_before.pending_open_book_id, None);

        let first_id = controller
            .import_cli_book_paths(vec![txt_path])
            .await
            .expect("import cli paths")
            .expect("added book id");

        let boot_after = controller
            .get_desktop_bootstrap()
            .await
            .expect("bootstrap after cli import");
        assert_eq!(boot_after.pending_open_book_id, Some(first_id));

        controller.set_pending_open_book_id(None).await;
        let boot_cleared = controller
            .get_desktop_bootstrap()
            .await
            .expect("bootstrap after clear");
        assert_eq!(boot_cleared.pending_open_book_id, None);

        controller.shutdown_embedded_server().await;
    }

    #[tokio::test]
    async fn import_deduplicates_by_path_sha256_and_title_authors() {
        use crate::commands::AppController;
        use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes};

        fn make_epub(title: &str, author: &str, body: &str) -> Vec<u8> {
            let ch = Chapter::from_blocks(
                "Chapter 1",
                vec![Block::new("b0", BlockKind::Paragraph, "c1#0", body)],
            );
            let mut doc = Document::new(title, "EPUB", vec![ch]);
            doc.authors = vec![author.to_string()];
            write_epub_bytes(&doc).expect("write epub")
        }

        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("desktop_state.json");
        let lib_dir = tmp.path().join("dedup-lib");

        let epub_bytes = make_epub(
            "Alice's Adventures in Wonderland",
            "Lewis Carroll",
            "Down the rabbit hole.",
        );
        let original = tmp.path().join("alice.epub");
        let identical_copy = tmp.path().join("alice_copy.epub");
        let same_meta_diff_bytes = tmp.path().join("alice_reformatted.epub");
        fs::write(&original, &epub_bytes).expect("write original");
        fs::write(&identical_copy, &epub_bytes).expect("write copy");
        fs::write(
            &same_meta_diff_bytes,
            make_epub(
                "Alice's Adventures   in Wonderland",
                "lewis  carroll",
                "Revised edition text with different SHA-256.",
            ),
        )
        .expect("write reformatted");

        let controller = AppController::new();
        controller.set_desktop_state_path(cfg_path).await;
        controller
            .switch_desktop_library(lib_dir.to_string_lossy().into_owned(), true)
            .await
            .expect("init dedup lib");

        // First import creates book #1.
        let first_id = controller
            .import_cli_book_paths(vec![original.clone()])
            .await
            .expect("first cli import")
            .expect("first book id");

        // Re-importing the exact same path reuses book #1 without creating a duplicate.
        let dup_path = controller
            .import_book_paths(vec![original.to_string_lossy().into_owned()])
            .await
            .expect("dup path import");
        assert_eq!(dup_path.imported, 0);
        assert_eq!(dup_path.skipped, 1);
        assert_eq!(dup_path.reused_ids, vec![first_id]);

        // Importing a renamed byte-identical copy matches by SHA-256 and reuses book #1.
        let dup_sha = controller
            .import_book_paths(vec![identical_copy.to_string_lossy().into_owned()])
            .await
            .expect("dup sha import");
        assert_eq!(dup_sha.imported, 0);
        assert_eq!(dup_sha.skipped, 1);
        assert_eq!(dup_sha.reused_ids, vec![first_id]);

        // Importing different bytes with the same normalized title + authors reuses book #1.
        let dup_meta = controller
            .import_book_paths(vec![same_meta_diff_bytes.to_string_lossy().into_owned()])
            .await
            .expect("dup meta import");
        assert_eq!(dup_meta.imported, 0);
        assert_eq!(dup_meta.skipped, 1);
        assert_eq!(dup_meta.reused_ids, vec![first_id]);

        // CLI open on already-imported EPUB returns existing book ID and sets pending_open_book_id.
        let cli_reopen_id = controller
            .import_cli_book_paths(vec![identical_copy])
            .await
            .expect("cli reopen")
            .expect("reused book id");
        assert_eq!(cli_reopen_id, first_id);

        let books = controller.list_books().await.expect("list books");
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].id, first_id);

        // Batch duplicate inside one call also deduplicates.
        let other = tmp.path().join("other.txt");
        fs::write(&other, "Completely unique note.\n").expect("write other");
        let batch = controller
            .import_book_paths(vec![
                other.to_string_lossy().into_owned(),
                other.to_string_lossy().into_owned(),
            ])
            .await
            .expect("batch import");
        assert_eq!(batch.imported, 1);
        assert_eq!(batch.skipped, 1);
        assert_eq!(batch.reused_ids, batch.added_ids);

        controller.shutdown_embedded_server().await;
    }

    #[tokio::test]
    async fn chapter_dto_block_count_and_get_chapter_content_offline() {
        use crate::commands::AppController;
        use calibre_formats::{Block, BlockKind, Chapter, Document, write_epub_bytes};

        let tmp = TempDir::new().expect("tempdir");
        let cfg_path = tmp.path().join("desktop_state.json");
        let lib_dir = tmp.path().join("reader-lib");
        let epub_path = tmp.path().join("wonderland.epub");

        let ch1 = Chapter::from_blocks(
            "Down the Rabbit-Hole",
            vec![
                Block::new(
                    "b0",
                    BlockKind::Heading,
                    "c1#0",
                    "Down the Rabbit-Hole",
                ),
                Block::new(
                    "b1",
                    BlockKind::Paragraph,
                    "c1#1",
                    "Alice was beginning to get very tired.",
                ),
            ],
        );
        let mut doc = Document::new("Wonderland", "EPUB", vec![ch1]);
        doc.authors = vec!["Lewis Carroll".to_string()];
        fs::write(&epub_path, write_epub_bytes(&doc).expect("write epub")).expect("save epub");

        let controller = AppController::new();
        controller.set_desktop_state_path(cfg_path).await;
        controller
            .switch_desktop_library(lib_dir.to_string_lossy().into_owned(), true)
            .await
            .expect("init reader lib");

        let book_id = controller
            .import_cli_book_paths(vec![epub_path])
            .await
            .expect("import epub")
            .expect("book id");

        let chapters = controller.get_chapters(book_id).await.expect("get chapters");
        assert_eq!(chapters.len(), 1);
        assert!(chapters[0].block_count >= 1);
        let serialized = serde_json::to_value(&chapters[0]).expect("serialize ChapterDto");
        assert!(serialized.get("block_count").is_some());

        let content = controller
            .get_chapter_content(book_id, 0)
            .await
            .expect("get chapter content");
        assert_eq!(content.book_id, book_id);
        assert_eq!(content.index, 0);
        assert_eq!(content.total_chapters, 1);
        assert_eq!(content.blocks.len(), chapters[0].block_count);
        assert!(content.word_count > 0);
        assert!(content.char_count > 0);

        let oob = controller.get_chapter_content(book_id, 42).await;
        assert!(oob.is_err());

        controller.shutdown_embedded_server().await;
    }

    #[test]
    fn reader_window_helpers_validate_and_format() {
        assert_eq!(
            reader_window_label(42).expect("positive id"),
            "reader-book-42"
        );
        assert!(reader_window_label(0).is_err());
        assert!(reader_window_label(-7).is_err());

        assert_eq!(reader_window_url_path(42), "/read/42");

        assert_eq!(
            format_reader_window_title(42, Some("  Dune  ")),
            "Dune — Genesis"
        );
        assert_eq!(format_reader_window_title(42, Some("   ")), "Book #42 — Genesis");
        assert_eq!(format_reader_window_title(42, None), "Book #42 — Genesis");
    }

    #[test]
    fn app_controller_prepare_reader_window_contract() {
        use crate::commands::AppController;

        let controller = AppController::new();
        let (label, url_path, win_title) = controller
            .prepare_reader_window(17, Some("The Left Hand of Darkness".to_string()))
            .expect("valid reader window");
        assert_eq!(label, "reader-book-17");
        assert_eq!(url_path, "/read/17");
        assert_eq!(win_title, "The Left Hand of Darkness — Genesis");

        let (_, _, fallback_title) = controller
            .prepare_reader_window(17, Some("  ".to_string()))
            .expect("blank title fallback");
        assert_eq!(fallback_title, "Book #17 — Genesis");

        assert!(controller.prepare_reader_window(0, None).is_err());
        assert!(controller.prepare_reader_window(-3, Some("Nope".to_string())).is_err());
    }
}
