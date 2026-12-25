//! Category-item notes (`.calnotes/notes.db`) and multi-library switcher HTTP endpoints.
//!
//! When `state.auth_required` is `true`, mutating routes (`PUT`/`DELETE /api/notes/...`
//! and `POST /api/libraries/switch`) enforce the `admin` role.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use calibre_db::{CategoryNote, Library, delete_note, get_note, list_notes, search_notes, set_note};
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::{ApiError, AppState};

const MAX_RECENT_LIBRARIES: usize = 20;
const LIBRARIES_FILE_NAME: &str = "libraries.json";

/// Summary entry for a registered/recent Calibre library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub name: String,
    pub path: String,
    pub exists: bool,
}

impl LibraryEntry {
    pub fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Library")
            .to_string();
        let exists = path.join("metadata.db").is_file();
        Self {
            name,
            path: path.to_string_lossy().into_owned(),
            exists,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct NotesQuery {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NotesListResponse {
    pub notes: Vec<CategoryNote>,
    pub total: usize,
}

#[derive(Debug, Deserialize)]
pub struct UpsertNoteRequest {
    pub doc: String,
}

#[derive(Debug, Serialize)]
pub struct DeleteNoteResponse {
    pub deleted: bool,
    pub category: String,
    pub item: String,
}

#[derive(Debug, Serialize)]
pub struct LibrariesListResponse {
    pub active: LibraryEntry,
    pub libraries: Vec<LibraryEntry>,
}

#[derive(Debug, Deserialize)]
pub struct SwitchLibraryRequest {
    pub path: String,
    #[serde(default)]
    pub create: bool,
}

fn require_admin_if_auth_enabled(
    state: &AppState,
    user: Option<&Extension<AuthenticatedUser>>,
) -> Result<(), ApiError> {
    if !state.auth_required {
        return Ok(());
    }
    let Some(Extension(principal)) = user else {
        return Err(ApiError::unauthorized("authentication required"));
    };
    if principal.user.role != "admin" {
        return Err(ApiError::forbidden("admin role required"));
    }
    Ok(())
}

fn decode_path_segment(raw: &str) -> String {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned()
}

pub(crate) fn load_recent_libraries(state_dir: &Path, active_root: &Path) -> Vec<LibraryEntry> {
    let mut entries: Vec<LibraryEntry> = fs::read_to_string(state_dir.join(LIBRARIES_FILE_NAME))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<LibraryEntry>>(&raw).ok())
        .unwrap_or_default();

    for entry in &mut entries {
        entry.exists = Path::new(&entry.path).join("metadata.db").is_file();
    }

    let active_entry = LibraryEntry::from_path(active_root);
    entries.retain(|e| e.path != active_entry.path);
    entries.insert(0, active_entry);
    entries.truncate(MAX_RECENT_LIBRARIES);
    entries
}

fn persist_recent_libraries(state_dir: &Path, entries: &[LibraryEntry]) {
    if fs::create_dir_all(state_dir).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let _ = fs::write(state_dir.join(LIBRARIES_FILE_NAME), json);
    }
}

fn validate_library_switch_path(raw: &str, create: bool) -> Result<PathBuf, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("library path is required"));
    }
    if trimmed.chars().any(|c| c == '\0') {
        return Err(ApiError::bad_request(
            "library path cannot contain null bytes",
        ));
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(ApiError::bad_request("library path must be absolute"));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ApiError::bad_request(
            "library path cannot contain '..' traversal segments",
        ));
    }

    if path.exists() {
        if !path.is_dir() {
            return Err(ApiError::bad_request("library path must be a directory"));
        }
        let canonical = fs::canonicalize(path)
            .map_err(|e| ApiError::bad_request(format!("invalid library path: {e}")))?;
        if !create && !canonical.join("metadata.db").is_file() {
            return Err(ApiError::not_found(format!(
                "no Calibre library found at {} (missing metadata.db)",
                canonical.display()
            )));
        }
        Ok(canonical)
    } else if create {
        let parent = path
            .parent()
            .ok_or_else(|| ApiError::bad_request("library path must have a parent directory"))?;
        if !parent.is_dir() {
            return Err(ApiError::bad_request(format!(
                "parent directory does not exist: {}",
                parent.display()
            )));
        }
        let canonical_parent = fs::canonicalize(parent)
            .map_err(|e| ApiError::bad_request(format!("invalid parent directory: {e}")))?;
        let leaf = path
            .file_name()
            .ok_or_else(|| ApiError::bad_request("library path must include a directory name"))?;
        Ok(canonical_parent.join(leaf))
    } else {
        Err(ApiError::not_found(format!(
            "library directory does not exist: {}",
            path.display()
        )))
    }
}

/// `GET /api/notes?category=...&q=...` — list or FTS-search category-item notes.
pub async fn api_list_notes(
    State(state): State<AppState>,
    Query(query): Query<NotesQuery>,
) -> Result<Json<NotesListResponse>, ApiError> {
    let lib = state.current_library().await;
    let notes = match query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(q) => search_notes(&lib, q, query.category.as_deref()).await?,
        None => list_notes(&lib, query.category.as_deref()).await?,
    };
    let total = notes.len();
    Ok(Json(NotesListResponse { notes, total }))
}

/// `GET /api/notes/{category}/{item}` — retrieve a single category-item note.
pub async fn api_get_note(
    State(state): State<AppState>,
    AxumPath((category, item)): AxumPath<(String, String)>,
) -> Result<Json<CategoryNote>, ApiError> {
    let lib = state.current_library().await;
    let cat = decode_path_segment(&category);
    let item_dec = decode_path_segment(&item);
    let note = get_note(&lib, &cat, &item_dec).await?.ok_or_else(|| {
        ApiError::not_found(format!("no note found for {cat}:{item_dec}"))
    })?;
    Ok(Json(note))
}

/// `PUT /api/notes/{category}/{item}` — create or update a category-item note.
pub async fn api_put_note(
    State(state): State<AppState>,
    AxumPath((category, item)): AxumPath<(String, String)>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<UpsertNoteRequest>,
) -> Result<Json<CategoryNote>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let lib = state.current_library().await;
    let cat = decode_path_segment(&category);
    let item_dec = decode_path_segment(&item);
    let note = set_note(&lib, &cat, &item_dec, &payload.doc).await?;
    Ok(Json(note))
}

/// `DELETE /api/notes/{category}/{item}` — delete a category-item note.
pub async fn api_delete_note(
    State(state): State<AppState>,
    AxumPath((category, item)): AxumPath<(String, String)>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<DeleteNoteResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let lib = state.current_library().await;
    let cat = decode_path_segment(&category);
    let item_dec = decode_path_segment(&item);
    let deleted = delete_note(&lib, &cat, &item_dec).await?;
    Ok(Json(DeleteNoteResponse {
        deleted,
        category: cat,
        item: item_dec,
    }))
}

/// `GET /api/libraries` — return the active library and recent/registered libraries.
pub async fn api_list_libraries(
    State(state): State<AppState>,
) -> Result<Json<LibrariesListResponse>, ApiError> {
    let active_lib = state.current_library().await;
    let active = LibraryEntry::from_path(active_lib.root());
    let mut libraries = state.recent_libraries.read().await.clone();
    for entry in &mut libraries {
        entry.exists = Path::new(&entry.path).join("metadata.db").is_file();
    }
    if !libraries.iter().any(|e| e.path == active.path) {
        libraries.insert(0, active.clone());
    }
    Ok(Json(LibrariesListResponse { active, libraries }))
}

/// `POST /api/libraries/switch` — validate path, open or optionally create library, and make it active.
pub async fn api_switch_library(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<SwitchLibraryRequest>,
) -> Result<Json<LibrariesListResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let target = validate_library_switch_path(&payload.path, payload.create)?;
    let opened = if target.join("metadata.db").is_file() {
        Library::open(&target).await?
    } else if payload.create {
        Library::create(&target).await?
    } else {
        return Err(ApiError::not_found(format!(
            "no Calibre library found at {}",
            target.display()
        )));
    };

    let active = LibraryEntry::from_path(opened.root());
    {
        let mut slot = state.active_library.write().await;
        *slot = Arc::new(opened);
    }
    let libraries = {
        let mut list = state.recent_libraries.write().await;
        list.retain(|e| e.path != active.path);
        list.insert(0, active.clone());
        list.truncate(MAX_RECENT_LIBRARIES);
        if let Some(ref state_dir) = state.state_dir {
            persist_recent_libraries(state_dir, &list);
        }
        list.clone()
    };

    Ok(Json(LibrariesListResponse { active, libraries }))
}
