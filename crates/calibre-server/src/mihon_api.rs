//! Mihon / Tachiyomi parity API: user categories, book-category memberships, Series Hub,
//! chapter reading states (with incognito suppression & tracker auto-progress), bulk chapter
//! actions, Mihon Local Source import, and portable backup/restore.
//!
//! ## Routes exposed by [`mihon_router`]
//! - `GET    /api/categories`                     → [`api_list_categories`]
//! - `POST   /api/categories`                     → [`api_create_category`]
//! - `PATCH  /api/categories/{id}`                → [`api_update_category`]
//! - `DELETE /api/categories/{id}`                → [`api_delete_category`]
//! - `GET    /api/books/{id}/categories`          → [`api_get_book_categories`]
//! - `PUT    /api/books/{id}/categories`          → [`api_put_book_categories`]
//! - `GET    /api/series`                         → [`api_list_series`]
//! - `GET    /api/series/{name}`                  → [`api_get_series`]
//! - `POST   /api/series/{name}/mark-chapters`    → [`api_mark_series_chapters`]
//! - `POST   /api/books/{id}/chapter-state`       → [`api_post_chapter_state`]
//! - `POST   /api/library/import-mihon-local`     → [`api_import_mihon_local`]
//! - `GET    /api/mihon/backup`                   → [`api_export_mihon_backup`]
//! - `POST   /api/mihon/restore`                  → [`api_restore_mihon_backup`]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use axum::extract::{Path as AxumPath, Request, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use calibre_db::{BookRecord, NewBook};
use calibre_formats::mihon::{
    MIHON_BACKUP_SCHEMA_VERSION, MihonBackupBookCategory, MihonBackupBundle,
    MihonBackupCategory, MihonBackupChapterState, MihonBackupTrackerLink,
    pack_mihon_chapter_dir_to_cbz, scan_mihon_local_source,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::auth_db::{
    AuthDb, AuthDbError, ChapterStateRecord, CreateTrackerLinkInput, LibraryCategoryRecord,
    TrackerLinkRecord, UpsertChapterStateInput,
};
use crate::trackers_api::{
    validate_tracker_remote_id, validate_tracker_remote_url, validate_tracker_score,
    validate_tracker_service, validate_tracker_status,
};
use crate::{ApiError, AppState, require_admin_user_if_auth_enabled, validate_safe_fs_path};

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct CategoriesListResponse {
    pub categories: Vec<LibraryCategoryRecord>,
}

#[derive(Debug, Serialize)]
pub struct CategorySingleResponse {
    pub category: LibraryCategoryRecord,
}

#[derive(Debug, Serialize)]
pub struct DeleteCategoryResponse {
    pub deleted: bool,
    pub id: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateCategoryRequest {
    pub name: String,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub flags: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateCategoryRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i32>,
    #[serde(default)]
    pub flags: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct BookCategoriesResponse {
    pub book_id: i64,
    pub book_uuid: String,
    pub categories: Vec<LibraryCategoryRecord>,
}

#[derive(Debug, Deserialize)]
pub struct SetBookCategoriesRequest {
    pub category_ids: Vec<i64>,
}

#[derive(Debug, Serialize)]
pub struct SeriesSummaryItem {
    pub name: String,
    pub cover_book_id: Option<i64>,
    pub total_chapters: usize,
    pub unread_count: usize,
    pub bookmarked_count: usize,
    pub categories: Vec<LibraryCategoryRecord>,
    pub latest_updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct SeriesListResponse {
    pub series: Vec<SeriesSummaryItem>,
}

#[derive(Debug, Serialize)]
pub struct SeriesChapterItem {
    pub book_id: i64,
    pub book_uuid: String,
    pub title: String,
    pub series_index: f64,
    pub formats: Vec<String>,
    pub is_read: bool,
    pub is_bookmarked: bool,
    pub last_page_read: i64,
    pub total_pages: i64,
    pub scanlator: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SeriesDetailResponse {
    pub name: String,
    pub total_chapters: usize,
    pub unread_count: usize,
    pub bookmarked_count: usize,
    pub next_unread_book_id: Option<i64>,
    pub chapters: Vec<SeriesChapterItem>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ChapterStateRequest {
    #[serde(default)]
    pub is_read: Option<bool>,
    #[serde(default)]
    pub is_bookmarked: Option<bool>,
    #[serde(default)]
    pub last_page_read: Option<i64>,
    #[serde(default)]
    pub total_pages: Option<i64>,
    #[serde(default)]
    pub scanlator: Option<Option<String>>,
    #[serde(default)]
    pub incognito: bool,
}

#[derive(Debug, Serialize)]
pub struct ChapterStateResponse {
    pub incognito: bool,
    pub persisted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ChapterStateRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transitioned_to_read: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub advanced_trackers: Vec<TrackerLinkRecord>,
}

#[derive(Debug, Deserialize)]
pub struct MarkSeriesChaptersRequest {
    pub action: String,
    #[serde(default)]
    pub up_to_book_id: Option<i64>,
    #[serde(default)]
    pub book_ids: Option<Vec<i64>>,
}

#[derive(Debug, Serialize)]
pub struct MarkSeriesChaptersResponse {
    pub series_name: String,
    pub action: String,
    pub updated_count: usize,
    pub updated_book_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub advanced_trackers: Vec<TrackerLinkRecord>,
}

#[derive(Debug, Deserialize)]
pub struct ImportMihonLocalRequest {
    pub source_dir: String,
    #[serde(default)]
    pub pack_loose_dir: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize)]
pub struct ImportedMihonSeriesSummary {
    pub name: String,
    pub has_details_json: bool,
    pub has_cover: bool,
    pub chapters_found: usize,
    pub chapters_imported: usize,
    pub chapters_packed: usize,
}

#[derive(Debug, Serialize)]
pub struct ImportMihonLocalResponse {
    pub dry_run: bool,
    pub series_count: usize,
    pub chapters_found: usize,
    pub imported_books: usize,
    pub packed_loose_chapters: usize,
    pub series: Vec<ImportedMihonSeriesSummary>,
}

#[derive(Debug, Serialize)]
pub struct RestoreMihonBackupResponse {
    pub restored_categories: usize,
    pub restored_book_categories: usize,
    pub restored_chapter_states: usize,
    pub restored_tracker_links: usize,
    pub skipped_missing_books: usize,
}

// ---------------------------------------------------------------------------
// Router & helpers
// ---------------------------------------------------------------------------

/// Builds a sub-router exposing all Mihon categories, Series Hub, chapter state,
/// local source import, and backup/restore endpoints for mounting into `AppState`.
pub fn mihon_router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/categories",
            get(api_list_categories).post(api_create_category),
        )
        .route(
            "/api/categories/{id}",
            axum::routing::patch(api_update_category).delete(api_delete_category),
        )
        .route(
            "/api/books/{id}/categories",
            get(api_get_book_categories).put(api_put_book_categories),
        )
        .route("/api/series", get(api_list_series))
        .route("/api/series/{name}", get(api_get_series))
        .route(
            "/api/series/{name}/mark-chapters",
            post(api_mark_series_chapters),
        )
        .route(
            "/api/books/{id}/chapter-state",
            post(api_post_chapter_state),
        )
        .route(
            "/api/library/import-mihon-local",
            post(api_import_mihon_local),
        )
        .route("/api/mihon/backup", get(api_export_mihon_backup))
        .route("/api/mihon/restore", post(api_restore_mihon_backup))
}

fn require_auth_db(state: &AppState) -> Result<&AuthDb, ApiError> {
    state
        .auth_db
        .as_deref()
        .ok_or_else(|| ApiError::internal("authentication store is not configured"))
}

fn require_user(ext: &axum::http::Extensions) -> Result<AuthenticatedUser, ApiError> {
    ext.get::<AuthenticatedUser>()
        .cloned()
        .ok_or_else(|| ApiError::unauthorized("authentication required"))
}

fn book_uuid_for_record(book: &BookRecord) -> String {
    book.uuid
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("book-{}", book.id))
}

fn map_auth_err(err: AuthDbError) -> ApiError {
    match err {
        AuthDbError::InvalidInput(msg) | AuthDbError::InvalidTimestamp(msg) => {
            ApiError::bad_request(msg)
        }
        AuthDbError::Conflict(msg) => ApiError::conflict(msg),
        other => ApiError::internal(other.to_string()),
    }
}

fn decode_path_segment(raw: &str) -> String {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned()
}

fn sort_series_books(books: &mut [BookRecord]) {
    books.sort_by(|a, b| {
        a.series_index
            .partial_cmp(&b.series_index)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
}

async fn read_json_body<T: serde::de::DeserializeOwned>(
    req: Request,
    max_bytes: usize,
) -> Result<T, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), max_bytes)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
}

// ---------------------------------------------------------------------------
// Categories CRUD
// ---------------------------------------------------------------------------

/// `GET /api/categories` — lists all categories owned by the current user.
pub async fn api_list_categories(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<CategoriesListResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let categories = auth_db
        .list_categories(principal.user.id)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(CategoriesListResponse { categories }))
}

/// `POST /api/categories` — creates a new user category.
pub async fn api_create_category(
    State(state): State<AppState>,
    req: Request,
) -> Result<(StatusCode, Json<CategorySingleResponse>), ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let payload: CreateCategoryRequest = read_json_body(req, 64 * 1024).await?;
    let category = auth_db
        .create_category(
            principal.user.id,
            &payload.name,
            payload.sort_order,
            payload.flags,
        )
        .await
        .map_err(map_auth_err)?;
    Ok((
        StatusCode::CREATED,
        Json(CategorySingleResponse { category }),
    ))
}

/// `PATCH /api/categories/{id}` — updates a category owned by the current user.
pub async fn api_update_category(
    State(state): State<AppState>,
    AxumPath(category_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<CategorySingleResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let payload: UpdateCategoryRequest = read_json_body(req, 64 * 1024).await?;
    let category = auth_db
        .update_category(
            principal.user.id,
            category_id,
            payload.name,
            payload.sort_order,
            payload.flags,
        )
        .await
        .map_err(map_auth_err)?
        .ok_or_else(|| ApiError::not_found(format!("category {category_id} not found")))?;
    Ok(Json(CategorySingleResponse { category }))
}

/// `DELETE /api/categories/{id}` — deletes a category owned by the current user.
pub async fn api_delete_category(
    State(state): State<AppState>,
    AxumPath(category_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<DeleteCategoryResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let deleted = auth_db
        .delete_category(principal.user.id, category_id)
        .await
        .map_err(map_auth_err)?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "category {category_id} not found"
        )));
    }
    Ok(Json(DeleteCategoryResponse {
        deleted: true,
        id: category_id,
    }))
}

/// `GET /api/books/{id}/categories` — lists categories assigned to a book.
pub async fn api_get_book_categories(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<BookCategoriesResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);
    let categories = auth_db
        .list_book_categories(principal.user.id, &book_uuid)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(BookCategoriesResponse {
        book_id,
        book_uuid,
        categories,
    }))
}

/// `PUT /api/books/{id}/categories` — replaces the categories assigned to a book.
pub async fn api_put_book_categories(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<BookCategoriesResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let payload: SetBookCategoriesRequest = read_json_body(req, 64 * 1024).await?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);
    let categories = auth_db
        .set_book_categories(principal.user.id, &book_uuid, &payload.category_ids)
        .await
        .map_err(map_auth_err)?;
    Ok(Json(BookCategoriesResponse {
        book_id,
        book_uuid,
        categories,
    }))
}

// ---------------------------------------------------------------------------
// Series Hub
// ---------------------------------------------------------------------------

/// `GET /api/series` — aggregates library books by `series` name with chapter/category counts.
pub async fn api_list_series(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<SeriesListResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let books = library.list_books().await?;

    let states: HashMap<String, ChapterStateRecord> = auth_db
        .list_all_chapter_states(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .map(|s| (s.book_uuid.clone(), s))
        .collect();

    let cats_by_id: HashMap<i64, LibraryCategoryRecord> = auth_db
        .list_categories(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();

    let mut cat_ids_by_uuid: HashMap<String, Vec<i64>> = HashMap::new();
    for link in auth_db
        .list_all_book_category_links(principal.user.id)
        .await
        .map_err(map_auth_err)?
    {
        cat_ids_by_uuid
            .entry(link.book_uuid)
            .or_default()
            .push(link.category_id);
    }

    let mut groups: BTreeMap<String, Vec<BookRecord>> = BTreeMap::new();
    for book in books {
        if let Some(series_name) = book
            .series
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            groups.entry(series_name.to_string()).or_default().push(book);
        }
    }

    let mut series = Vec::with_capacity(groups.len());
    for (name, mut members) in groups {
        sort_series_books(&mut members);
        let cover_book_id = members
            .iter()
            .find(|b| b.has_cover)
            .or_else(|| members.first())
            .map(|b| b.id);
        let total_chapters = members.len();
        let mut unread_count = 0usize;
        let mut bookmarked_count = 0usize;
        let mut latest_updated_at = String::new();
        let mut series_cat_ids = BTreeSet::new();

        for book in &members {
            let uuid = book_uuid_for_record(book);
            let st = states.get(&uuid);
            if !st.is_some_and(|s| s.is_read) {
                unread_count += 1;
            }
            if st.is_some_and(|s| s.is_bookmarked) {
                bookmarked_count += 1;
            }
            let ts = st
                .map(|s| s.updated_at.as_str())
                .unwrap_or(book.last_modified.as_str());
            if ts > latest_updated_at.as_str() {
                latest_updated_at = ts.to_string();
            }
            if let Some(ids) = cat_ids_by_uuid.get(&uuid) {
                for &cid in ids {
                    series_cat_ids.insert(cid);
                }
            }
        }

        let mut categories: Vec<LibraryCategoryRecord> = series_cat_ids
            .into_iter()
            .filter_map(|cid| cats_by_id.get(&cid).cloned())
            .collect();
        categories.sort_by_key(|c| (c.sort_order, c.id));

        series.push(SeriesSummaryItem {
            name,
            cover_book_id,
            total_chapters,
            unread_count,
            bookmarked_count,
            categories,
            latest_updated_at,
        });
    }

    Ok(Json(SeriesListResponse { series }))
}

/// `GET /api/series/{name}` — returns ordered chapter/volume entries with read/bookmark state.
pub async fn api_get_series(
    State(state): State<AppState>,
    AxumPath(raw_name): AxumPath<String>,
    req: Request,
) -> Result<Json<SeriesDetailResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let series_name = decode_path_segment(&raw_name);
    let library = state.current_library().await;
    let mut members: Vec<BookRecord> = library
        .list_books()
        .await?
        .into_iter()
        .filter(|b| {
            b.series
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| s == series_name.trim())
        })
        .collect();
    if members.is_empty() {
        return Err(ApiError::not_found(format!(
            "series '{series_name}' not found"
        )));
    }
    sort_series_books(&mut members);

    let states: HashMap<String, ChapterStateRecord> = auth_db
        .list_all_chapter_states(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .map(|s| (s.book_uuid.clone(), s))
        .collect();

    let mut unread_count = 0usize;
    let mut bookmarked_count = 0usize;
    let mut next_unread_book_id = None;
    let mut chapters = Vec::with_capacity(members.len());

    for book in members {
        let book_uuid = book_uuid_for_record(&book);
        let st = states.get(&book_uuid);
        let is_read = st.is_some_and(|s| s.is_read);
        let is_bookmarked = st.is_some_and(|s| s.is_bookmarked);
        if !is_read {
            unread_count += 1;
            if next_unread_book_id.is_none() {
                next_unread_book_id = Some(book.id);
            }
        }
        if is_bookmarked {
            bookmarked_count += 1;
        }
        chapters.push(SeriesChapterItem {
            book_id: book.id,
            book_uuid,
            title: book.title,
            series_index: book.series_index,
            formats: book.formats.into_iter().map(|f| f.format).collect(),
            is_read,
            is_bookmarked,
            last_page_read: st.map_or(0, |s| s.last_page_read),
            total_pages: st.map_or(0, |s| s.total_pages),
            scanlator: st.and_then(|s| s.scanlator.clone()),
            updated_at: st.map(|s| s.updated_at.clone()),
        });
    }

    Ok(Json(SeriesDetailResponse {
        name: series_name,
        total_chapters: chapters.len(),
        unread_count,
        bookmarked_count,
        next_unread_book_id,
        chapters,
    }))
}

// ---------------------------------------------------------------------------
// Chapter state (with incognito suppression + tracker auto-progress)
// ---------------------------------------------------------------------------

/// `POST /api/books/{id}/chapter-state` — updates chapter reading/bookmark state.
/// When `incognito: true`, returns `{ incognito: true, persisted: false }` without writing DB.
pub async fn api_post_chapter_state(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: Request,
) -> Result<Json<ChapterStateResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let payload: ChapterStateRequest = read_json_body(req, 64 * 1024).await?;

    if payload.incognito {
        return Ok(Json(ChapterStateResponse {
            incognito: true,
            persisted: false,
            state: None,
            transitioned_to_read: None,
            advanced_trackers: Vec::new(),
        }));
    }

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let book_uuid = book_uuid_for_record(&book);

    let (record, transitioned_to_read) = auth_db
        .upsert_chapter_state(
            principal.user.id,
            &book_uuid,
            UpsertChapterStateInput {
                is_read: payload.is_read,
                is_bookmarked: payload.is_bookmarked,
                last_page_read: payload.last_page_read,
                total_pages: payload.total_pages,
                scanlator: payload.scanlator,
                updated_at: None,
            },
        )
        .await
        .map_err(map_auth_err)?;

    let mut advanced_trackers = Vec::new();
    if transitioned_to_read && book.series_index.is_finite() && book.series_index >= 0.0 {
        let series_ref = book
            .series
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if series_ref.is_some() || !book_uuid.is_empty() {
            advanced_trackers = auth_db
                .advance_trackers_for_chapter_read(
                    principal.user.id,
                    &book_uuid,
                    series_ref,
                    book.series_index,
                )
                .await
                .map_err(map_auth_err)?;
        }
    }

    Ok(Json(ChapterStateResponse {
        incognito: false,
        persisted: true,
        state: Some(record),
        transitioned_to_read: Some(transitioned_to_read),
        advanced_trackers,
    }))
}

// ---------------------------------------------------------------------------
// Bulk series chapter actions
// ---------------------------------------------------------------------------

/// `POST /api/series/{name}/mark-chapters` — bulk read/unread/bookmark actions on a series.
pub async fn api_mark_series_chapters(
    State(state): State<AppState>,
    AxumPath(raw_name): AxumPath<String>,
    req: Request,
) -> Result<Json<MarkSeriesChaptersResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let series_name = decode_path_segment(&raw_name);
    let payload: MarkSeriesChaptersRequest = read_json_body(req, 64 * 1024).await?;

    let library = state.current_library().await;
    let mut members: Vec<BookRecord> = library
        .list_books()
        .await?
        .into_iter()
        .filter(|b| {
            b.series
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| s == series_name.trim())
        })
        .collect();
    if members.is_empty() {
        return Err(ApiError::not_found(format!(
            "series '{series_name}' not found"
        )));
    }
    sort_series_books(&mut members);

    let action = payload.action.trim().to_ascii_lowercase();
    let filter_set: Option<BTreeSet<i64>> = payload
        .book_ids
        .map(|ids| ids.into_iter().collect());

    let targets: Vec<BookRecord> = match action.as_str() {
        "mark_previous_read" => {
            let Some(up_to) = payload.up_to_book_id else {
                return Err(ApiError::bad_request(
                    "up_to_book_id is required for mark_previous_read",
                ));
            };
            let Some(pos) = members.iter().position(|b| b.id == up_to) else {
                return Err(ApiError::not_found(format!(
                    "book {up_to} is not in series '{series_name}'"
                )));
            };
            members.into_iter().take(pos + 1).collect()
        }
        "mark_read" | "mark_unread" | "bookmark" | "unbookmark" => members
            .into_iter()
            .filter(|b| filter_set.as_ref().is_none_or(|s| s.contains(&b.id)))
            .collect(),
        other => {
            return Err(ApiError::bad_request(format!(
                "unsupported bulk action '{other}'; allowed: mark_read, mark_unread, mark_previous_read, bookmark, unbookmark"
            )));
        }
    };

    let mut updated_book_ids = Vec::with_capacity(targets.len());
    let mut max_transitioned_chapter: Option<(String, f64)> = None;

    for book in &targets {
        let uuid = book_uuid_for_record(book);
        let input = match action.as_str() {
            "mark_read" | "mark_previous_read" => UpsertChapterStateInput {
                is_read: Some(true),
                ..Default::default()
            },
            "mark_unread" => UpsertChapterStateInput {
                is_read: Some(false),
                ..Default::default()
            },
            "bookmark" => UpsertChapterStateInput {
                is_bookmarked: Some(true),
                ..Default::default()
            },
            "unbookmark" => UpsertChapterStateInput {
                is_bookmarked: Some(false),
                ..Default::default()
            },
            _ => unreachable!(),
        };
        let (_, transitioned) = auth_db
            .upsert_chapter_state(principal.user.id, &uuid, input)
            .await
            .map_err(map_auth_err)?;
        if transitioned && book.series_index.is_finite() && book.series_index >= 0.0 {
            let replace = max_transitioned_chapter
                .as_ref()
                .is_none_or(|(_, idx)| book.series_index > *idx);
            if replace {
                max_transitioned_chapter = Some((uuid, book.series_index));
            }
        }
        updated_book_ids.push(book.id);
    }

    let mut advanced_trackers = Vec::new();
    if let Some((uuid, max_idx)) = max_transitioned_chapter {
        advanced_trackers = auth_db
            .advance_trackers_for_chapter_read(
                principal.user.id,
                &uuid,
                Some(series_name.trim()),
                max_idx,
            )
            .await
            .map_err(map_auth_err)?;
    }

    Ok(Json(MarkSeriesChaptersResponse {
        series_name,
        action,
        updated_count: updated_book_ids.len(),
        updated_book_ids,
        advanced_trackers,
    }))
}

// ---------------------------------------------------------------------------
// Mihon Local Source import (admin-gated)
// ---------------------------------------------------------------------------

/// `POST /api/library/import-mihon-local` — scans a validated local Mihon directory
/// via `calibre_formats::mihon` and optionally packs loose chapter folders to CBZ and imports.
pub async fn api_import_mihon_local(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<ImportMihonLocalResponse>, ApiError> {
    let principal = req.extensions().get::<AuthenticatedUser>().cloned();
    require_admin_user_if_auth_enabled(&state, principal.as_ref())?;
    let payload: ImportMihonLocalRequest = read_json_body(req, 64 * 1024).await?;

    let source_path = PathBuf::from(payload.source_dir.trim());
    validate_safe_fs_path(&source_path, "source_dir")?;

    let pack_root: Option<PathBuf> = match payload
        .pack_loose_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let p = PathBuf::from(raw);
            validate_safe_fs_path(&p, "pack_loose_dir")?;
            Some(p)
        }
        None => None,
    };

    let scanned = scan_mihon_local_source(&source_path)
        .map_err(|e| ApiError::bad_request(format!("Mihon local source scan failed: {e}")))?;

    let library = state.current_library().await;
    let mut series_summaries = Vec::with_capacity(scanned.len());
    let mut total_chapters_found = 0usize;
    let mut total_imported = 0usize;
    let mut total_packed = 0usize;

    for series in &scanned {
        let details = series.details.as_ref();
        let series_name = details
            .and_then(|d| d.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&series.folder_name)
            .to_string();
        let cover_bytes = series
            .cover_path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok());

        let mut chapters_imported = 0usize;
        let mut chapters_packed = 0usize;

        if !payload.dry_run {
            let temp_pack_dir = state
                .state_dir
                .clone()
                .unwrap_or_else(std::env::temp_dir)
                .join("mihon_packed");

            for (idx, ch) in series.chapters.iter().enumerate() {
                let archive_path = if ch.is_archive {
                    ch.source_path.clone()
                } else {
                    let base = pack_root.as_deref().unwrap_or(&temp_pack_dir);
                    let out_path = base
                        .join(sanitize_filename_segment(&series_name))
                        .join(format!("{}.cbz", sanitize_filename_segment(&ch.name)));
                    pack_mihon_chapter_dir_to_cbz(series, ch, &out_path).map_err(|e| {
                        ApiError::internal(format!(
                            "failed to pack loose chapter '{}': {e}",
                            ch.name
                        ))
                    })?;
                    chapters_packed += 1;
                    out_path
                };

                let mut new_book = NewBook::new(ch.name.clone());
                new_book.series = Some(series_name.clone());
                new_book.series_index =
                    Some(ch.chapter_number.map(f64::from).unwrap_or((idx + 1) as f64));
                if let Some(d) = details {
                    if let Some(author) = d.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        new_book.authors.push(author.to_string());
                    }
                    if let Some(artist) = d.artist.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        && !new_book.authors.iter().any(|a| a.eq_ignore_ascii_case(artist))
                    {
                        new_book.authors.push(artist.to_string());
                    }
                    new_book.comments = d
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    new_book.tags = d.genre.clone();
                }
                new_book.format_files = vec![archive_path];

                let created = library.add_book(new_book).await?;
                if let Some(ref bytes) = cover_bytes {
                    let _ = library.set_cover_bytes(created.id, bytes).await;
                }
                chapters_imported += 1;
            }
        }

        total_chapters_found += series.chapters.len();
        total_imported += chapters_imported;
        total_packed += chapters_packed;
        series_summaries.push(ImportedMihonSeriesSummary {
            name: series_name,
            has_details_json: series.details.is_some(),
            has_cover: series.cover_path.is_some(),
            chapters_found: series.chapters.len(),
            chapters_imported,
            chapters_packed,
        });
    }

    Ok(Json(ImportMihonLocalResponse {
        dry_run: payload.dry_run,
        series_count: scanned.len(),
        chapters_found: total_chapters_found,
        imported_books: total_imported,
        packed_loose_chapters: total_packed,
        series: series_summaries,
    }))
}

fn sanitize_filename_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "chapter".to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// Portable Mihon backup export & restore
// ---------------------------------------------------------------------------

/// `GET /api/mihon/backup` — exports the user's categories, memberships, chapter states,
/// and tracker links as a portable [`MihonBackupBundle`].
pub async fn api_export_mihon_backup(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<MihonBackupBundle>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let books = library.list_books().await?;

    let uuid_to_id: HashMap<String, i64> = books
        .into_iter()
        .map(|b| (book_uuid_for_record(&b), b.id))
        .collect();

    let raw_cats = auth_db
        .list_categories(principal.user.id)
        .await
        .map_err(map_auth_err)?;
    let cat_id_to_name: HashMap<i64, String> = raw_cats
        .iter()
        .map(|c| (c.id, c.name.clone()))
        .collect();
    let categories = raw_cats
        .into_iter()
        .map(|c| MihonBackupCategory {
            id: Some(c.id),
            name: c.name,
            sort_order: c.sort_order,
            is_default: c.flags != 0,
        })
        .collect();

    let book_categories = auth_db
        .list_all_book_category_links(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .filter_map(|link| {
            let book_id = *uuid_to_id.get(&link.book_uuid)?;
            let category_name = cat_id_to_name.get(&link.category_id)?.clone();
            Some(MihonBackupBookCategory {
                book_id,
                category_name,
            })
        })
        .collect();

    let chapter_states = auth_db
        .list_all_chapter_states(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .filter_map(|st| {
            let book_id = *uuid_to_id.get(&st.book_uuid)?;
            Some(MihonBackupChapterState {
                book_id,
                is_read: st.is_read,
                is_bookmarked: st.is_bookmarked,
                last_page_read: st.last_page_read,
                total_pages: st.total_pages,
                scanlator: st.scanlator,
                updated_at: Some(st.updated_at),
            })
        })
        .collect();

    let tracker_links = auth_db
        .list_all_tracker_links(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .filter_map(|tr| {
            let book_id = *uuid_to_id.get(&tr.book_uuid)?;
            Some(MihonBackupTrackerLink {
                book_id,
                service: tr.service,
                remote_id: tr.remote_id,
                title: tr.remote_title,
                last_chapter_read: tr.last_chapter_read,
                total_chapters: tr.total_chapters,
                status: Some(tr.status),
                score: tr.score,
                remote_url: tr.remote_url,
                updated_at: Some(tr.updated_at),
            })
        })
        .collect();

    Ok(Json(MihonBackupBundle {
        schema_version: MIHON_BACKUP_SCHEMA_VERSION,
        exported_at: Utc::now().to_rfc3339(),
        categories,
        book_categories,
        chapter_states,
        tracker_links,
        reader_overrides: Vec::new(),
    }))
}

/// `POST /api/mihon/restore` — imports a portable [`MihonBackupBundle`] into the user's state.
pub async fn api_restore_mihon_backup(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<RestoreMihonBackupResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let bundle: MihonBackupBundle = read_json_body(req, 10 * 1024 * 1024).await?;

    if bundle.schema_version > MIHON_BACKUP_SCHEMA_VERSION {
        return Err(ApiError::bad_request(format!(
            "unsupported Mihon backup schema_version {} (max supported: {})",
            bundle.schema_version, MIHON_BACKUP_SCHEMA_VERSION
        )));
    }

    // Pre-validate every tracker entry before mutating DB so invalid/SSRF payloads fail cleanly.
    let mut validated_trackers = Vec::with_capacity(bundle.tracker_links.len());
    for tr in &bundle.tracker_links {
        let service = validate_tracker_service(&tr.service)?;
        let remote_id = validate_tracker_remote_id(&tr.remote_id)?;
        let remote_url = match tr.remote_url.as_deref() {
            Some(u) if !u.trim().is_empty() => Some(validate_tracker_remote_url(u)?),
            _ => None,
        };
        let status = validate_tracker_status(tr.status.as_deref().unwrap_or("reading"))?;
        let score = validate_tracker_score(tr.score)?;
        if !tr.last_chapter_read.is_finite() || tr.last_chapter_read < 0.0 {
            return Err(ApiError::bad_request(
                "tracker last_chapter_read must be finite and >= 0",
            ));
        }
        validated_trackers.push((tr, service, remote_id, remote_url, status, score));
    }

    let library = state.current_library().await;
    let id_to_book: HashMap<i64, BookRecord> = library
        .list_books()
        .await?
        .into_iter()
        .map(|b| (b.id, b))
        .collect();

    // 1. Restore categories (create missing, keep existing IDs)
    let mut cat_name_to_id: HashMap<String, i64> = auth_db
        .list_categories(principal.user.id)
        .await
        .map_err(map_auth_err)?
        .into_iter()
        .map(|c| (c.name, c.id))
        .collect();

    let mut restored_categories = 0usize;
    for cat in &bundle.categories {
        let trimmed = cat.name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let flags = if cat.is_default { 1 } else { 0 };
        if let Some(&existing_id) = cat_name_to_id.get(trimmed) {
            let _ = auth_db
                .update_category(
                    principal.user.id,
                    existing_id,
                    None,
                    Some(cat.sort_order),
                    Some(flags),
                )
                .await
                .map_err(map_auth_err)?;
        } else {
            let created = auth_db
                .create_category(principal.user.id, trimmed, cat.sort_order, flags)
                .await
                .map_err(map_auth_err)?;
            cat_name_to_id.insert(created.name, created.id);
        }
        restored_categories += 1;
    }

    // 2. Restore book-category memberships (grouped per book)
    let mut skipped_missing_books = 0usize;
    let mut desired_cats_by_uuid: HashMap<String, BTreeSet<i64>> = HashMap::new();
    for link in &bundle.book_categories {
        let Some(book) = id_to_book.get(&link.book_id) else {
            skipped_missing_books += 1;
            continue;
        };
        let cat_name = link.category_name.trim();
        if cat_name.is_empty() {
            continue;
        }
        let cat_id = match cat_name_to_id.get(cat_name).copied() {
            Some(id) => id,
            None => {
                let created = auth_db
                    .create_category(principal.user.id, cat_name, 0, 0)
                    .await
                    .map_err(map_auth_err)?;
                cat_name_to_id.insert(created.name, created.id);
                created.id
            }
        };
        desired_cats_by_uuid
            .entry(book_uuid_for_record(book))
            .or_default()
            .insert(cat_id);
    }

    let mut restored_book_categories = 0usize;
    for (uuid, add_ids) in desired_cats_by_uuid {
        let mut merged: BTreeSet<i64> = auth_db
            .list_book_categories(principal.user.id, &uuid)
            .await
            .map_err(map_auth_err)?
            .into_iter()
            .map(|c| c.id)
            .collect();
        merged.extend(add_ids.iter().copied());
        let ids: Vec<i64> = merged.into_iter().collect();
        auth_db
            .set_book_categories(principal.user.id, &uuid, &ids)
            .await
            .map_err(map_auth_err)?;
        restored_book_categories += add_ids.len();
    }

    // 3. Restore chapter states
    let mut restored_chapter_states = 0usize;
    for st in &bundle.chapter_states {
        let Some(book) = id_to_book.get(&st.book_id) else {
            skipped_missing_books += 1;
            continue;
        };
        let uuid = book_uuid_for_record(book);
        auth_db
            .upsert_chapter_state(
                principal.user.id,
                &uuid,
                UpsertChapterStateInput {
                    is_read: Some(st.is_read),
                    is_bookmarked: Some(st.is_bookmarked),
                    last_page_read: Some(st.last_page_read.max(0)),
                    total_pages: Some(st.total_pages.max(0)),
                    scanlator: Some(st.scanlator.clone()),
                    updated_at: st.updated_at.clone(),
                },
            )
            .await
            .map_err(map_auth_err)?;
        restored_chapter_states += 1;
    }

    // 4. Restore tracker links (idempotent on `(book_uuid, service, remote_id)`)
    let existing_trackers = auth_db
        .list_all_tracker_links(principal.user.id)
        .await
        .map_err(map_auth_err)?;
    let mut seen_trackers: BTreeSet<(String, String, String)> = existing_trackers
        .into_iter()
        .map(|t| (t.book_uuid, t.service, t.remote_id))
        .collect();

    let mut restored_tracker_links = 0usize;
    for (tr, service, remote_id, remote_url, status, score) in validated_trackers {
        let Some(book) = id_to_book.get(&tr.book_id) else {
            skipped_missing_books += 1;
            continue;
        };
        let uuid = book_uuid_for_record(book);
        let key = (uuid.clone(), service.clone(), remote_id.clone());
        if seen_trackers.contains(&key) {
            continue;
        }
        auth_db
            .create_tracker_link(
                principal.user.id,
                CreateTrackerLinkInput {
                    book_uuid: uuid,
                    series_name: book.series.clone(),
                    service,
                    remote_id,
                    remote_title: tr.title.clone(),
                    remote_url,
                    status,
                    last_chapter_read: tr.last_chapter_read,
                    total_chapters: tr.total_chapters,
                    score,
                    started_at: None,
                    finished_at: None,
                    updated_at: tr.updated_at.clone(),
                },
            )
            .await
            .map_err(map_auth_err)?;
        seen_trackers.insert(key);
        restored_tracker_links += 1;
    }

    Ok(Json(RestoreMihonBackupResponse {
        restored_categories,
        restored_book_categories,
        restored_chapter_states,
        restored_tracker_links,
        skipped_missing_books,
    }))
}

