//! Upstream Calibre 9.17 parity endpoints: Tag Browser, Saved Searches, Tag Mapper,
//! Catalog Exports, Check Library, Global Annotations, Similar/Random Books, Template Tester,
//! and EPUB Book Editor.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use calibre_db::{
    BookRecord, LibraryHealthReport, MapperRule, TagBrowserCategory, apply_tag_mapper,
    build_tag_browser_tree, check_library, delete_saved_search, eval_calibre_template,
    export_catalog_bibtex, export_catalog_csv, export_catalog_epub, export_catalog_xml,
    find_similar_books, list_saved_searches, pick_random_book, save_search,
};
use calibre_formats::tweak_book::validate_epub_entry_name;
use calibre_formats::{
    BookCheckIssue, EpubEntryInfo, check_epub_book, inspect_epub_entries, read_epub_entry,
    write_epub_entry,
};
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::auth_db::{AnnotationRecord, AuthDb};
use crate::mime::resolve_safe_asset_path;
use crate::{ApiError, AppState, require_admin_if_auth_enabled};

#[derive(Debug, Serialize)]
pub struct TagBrowserResponse {
    pub categories: Vec<TagBrowserCategory>,
}

#[derive(Debug, Serialize)]
pub struct SavedSearchesResponse {
    pub searches: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SavedSearchPayload {
    pub name: String,
    pub query: String,
}

#[derive(Debug, Serialize)]
pub struct DeleteSavedSearchResponse {
    pub deleted: bool,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct TagMapperRequest {
    pub rules: Vec<MapperRule>,
}

#[derive(Debug, Serialize)]
pub struct TagMapperResponse {
    pub changed_books: usize,
}

#[derive(Debug, Default, Deserialize)]
pub struct CatalogQuery {
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GlobalAnnotationItem {
    #[serde(flatten)]
    pub annotation: AnnotationRecord,
    pub book_id: Option<i64>,
    pub book_title: String,
}

#[derive(Debug, Serialize)]
pub struct GlobalAnnotationsResponse {
    pub annotations: Vec<GlobalAnnotationItem>,
}

#[derive(Debug, Serialize)]
pub struct SimilarBooksResponse {
    pub book_id: i64,
    pub books: Vec<BookRecord>,
}

#[derive(Debug, Serialize)]
pub struct RandomBookResponse {
    pub book: Option<BookRecord>,
}

#[derive(Debug, Deserialize)]
pub struct TemplateTestRequest {
    pub template: String,
    pub book_id: i64,
}

#[derive(Debug, Serialize)]
pub struct TemplateTestResponse {
    pub book_id: i64,
    pub template: String,
    pub result: String,
}

#[derive(Debug, Serialize)]
pub struct EditorFilesResponse {
    pub book_id: i64,
    pub entries: Vec<EpubEntryInfo>,
}

#[derive(Debug, Deserialize)]
pub struct EditorFileQuery {
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct EditorFileContentResponse {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct EditorSaveFileRequest {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct EditorSaveFileResponse {
    pub saved: bool,
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct EditorCheckResponse {
    pub book_id: i64,
    pub issues: Vec<BookCheckIssue>,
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

async fn resolve_epub_path(state: &AppState, book_id: i64) -> Result<(BookRecord, PathBuf), ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let epub_fmt = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
        .ok_or_else(|| ApiError::not_found(format!("book {book_id} has no EPUB format")))?;
    let safe_path = resolve_safe_asset_path(library.root(), &book.path, &epub_fmt.path)?;
    Ok((book, safe_path))
}

/// `GET /api/library/tag-browser`
pub async fn api_tag_browser(
    State(state): State<AppState>,
) -> Result<Json<TagBrowserResponse>, ApiError> {
    let library = state.current_library().await;
    let categories = build_tag_browser_tree(&library).await?;
    Ok(Json(TagBrowserResponse { categories }))
}

/// `GET /api/library/saved-searches`
pub async fn api_list_saved_searches(
    State(state): State<AppState>,
) -> Result<Json<SavedSearchesResponse>, ApiError> {
    let library = state.current_library().await;
    let searches = list_saved_searches(&library).await?;
    Ok(Json(SavedSearchesResponse { searches }))
}

/// `POST /api/library/saved-searches`
pub async fn api_save_search(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<SavedSearchPayload>,
) -> Result<(StatusCode, Json<SavedSearchPayload>), ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let name = payload.name.trim().to_string();
    let query = payload.query.trim().to_string();
    if name.is_empty() || query.is_empty() {
        return Err(ApiError::bad_request("name and query are required"));
    }
    let library = state.current_library().await;
    save_search(&library, &name, &query).await?;
    Ok((StatusCode::CREATED, Json(SavedSearchPayload { name, query })))
}

/// `DELETE /api/library/saved-searches/{name}`
pub async fn api_delete_saved_search(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<DeleteSavedSearchResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let decoded = percent_encoding::percent_decode_str(&name)
        .decode_utf8_lossy()
        .into_owned();
    let library = state.current_library().await;
    let deleted = delete_saved_search(&library, &decoded).await?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "saved search '{decoded}' not found"
        )));
    }
    Ok(Json(DeleteSavedSearchResponse {
        deleted: true,
        name: decoded,
    }))
}

/// `POST /api/library/tag-mapper`
pub async fn api_tag_mapper(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<TagMapperRequest>,
) -> Result<Json<TagMapperResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let changed_books = apply_tag_mapper(&library, &payload.rules).await?;
    Ok(Json(TagMapperResponse { changed_books }))
}

#[derive(Debug, Serialize)]
struct CatalogJsonRecord<'a> {
    id: i64,
    title: &'a str,
    authors: &'a [String],
    author_sort: Option<&'a str>,
    series: Option<&'a str>,
    series_index: f64,
    publisher: Option<&'a str>,
    rating: Option<i64>,
    languages: &'a [String],
    tags: &'a [String],
    formats: Vec<&'a str>,
    identifiers: &'a BTreeMap<String, String>,
    pubdate: Option<&'a str>,
    comments: Option<&'a str>,
}

/// `GET /api/library/catalog?format=csv|json|bibtex|xml|epub`
pub async fn api_export_catalog(
    State(state): State<AppState>,
    Query(query): Query<CatalogQuery>,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let fmt = query
        .format
        .as_deref()
        .unwrap_or("csv")
        .trim()
        .to_ascii_lowercase();
    let (bytes, content_type, filename) = match fmt.as_str() {
        "csv" => (
            export_catalog_csv(&library).await?.into_bytes(),
            "text/csv; charset=utf-8",
            "catalog.csv",
        ),
        "json" => {
            let books = library.list_books().await?;
            let records: Vec<CatalogJsonRecord<'_>> = books
                .iter()
                .map(|b| CatalogJsonRecord {
                    id: b.id,
                    title: &b.title,
                    authors: &b.authors,
                    author_sort: b.author_sort.as_deref(),
                    series: b.series.as_deref(),
                    series_index: b.series_index,
                    publisher: b.publisher.as_deref(),
                    rating: b.rating,
                    languages: &b.languages,
                    tags: &b.tags,
                    formats: b.formats.iter().map(|f| f.format.as_str()).collect(),
                    identifiers: &b.identifiers,
                    pubdate: b.pubdate.as_deref(),
                    comments: b.comments.as_deref(),
                })
                .collect();
            let json = serde_json::to_vec_pretty(&records)
                .map_err(|e| ApiError::internal(format!("failed to serialize catalog JSON: {e}")))?;
            (json, "application/json; charset=utf-8", "catalog.json")
        }
        "bibtex" | "bib" => (
            export_catalog_bibtex(&library).await?.into_bytes(),
            "application/x-bibtex; charset=utf-8",
            "catalog.bib",
        ),
        "xml" => (
            export_catalog_xml(&library).await?.into_bytes(),
            "application/xml; charset=utf-8",
            "catalog.xml",
        ),
        "epub" => (
            export_catalog_epub(&library, &state.catalog_title).await?,
            "application/epub+zip",
            "catalog.epub",
        ),
        other => {
            return Err(ApiError::bad_request(format!(
                "unsupported catalog format '{other}' (expected csv, json, bibtex, xml, or epub)"
            )));
        }
    };

    let disp = format!("attachment; filename=\"{filename}\"");
    let disp_val =
        HeaderValue::from_str(&disp).unwrap_or_else(|_| HeaderValue::from_static("attachment"));

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::CONTENT_DISPOSITION, disp_val),
        ],
        bytes,
    )
        .into_response())
}

/// `POST /api/library/check`
pub async fn api_check_library(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<LibraryHealthReport>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let report = check_library(&library).await?;
    Ok(Json(report))
}

/// `GET /api/annotations` — lists all user annotations across the library with book titles.
pub async fn api_global_annotations(
    State(state): State<AppState>,
    req: axum::extract::Request,
) -> Result<Json<GlobalAnnotationsResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let rows = auth_db
        .list_all_annotations_for_user(principal.user.id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let library = state.current_library().await;
    let books = library.list_books().await.unwrap_or_default();

    let annotations = rows
        .into_iter()
        .map(|ann| {
            let matched = books.iter().find(|b| {
                b.uuid.as_deref() == Some(ann.book_uuid.as_str())
                    || format!("book-{}", b.id) == ann.book_uuid
            });
            GlobalAnnotationItem {
                book_id: matched.map(|b| b.id),
                book_title: matched
                    .map(|b| b.title.clone())
                    .unwrap_or_else(|| ann.book_uuid.clone()),
                annotation: ann,
            }
        })
        .collect();

    Ok(Json(GlobalAnnotationsResponse { annotations }))
}

/// `GET /api/books/{id}/similar`
pub async fn api_similar_books(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<SimilarBooksResponse>, ApiError> {
    let library = state.current_library().await;
    let books = find_similar_books(&library, book_id, 12).await?;
    Ok(Json(SimilarBooksResponse { book_id, books }))
}

/// `GET /api/library/random`
pub async fn api_random_book(
    State(state): State<AppState>,
) -> Result<Json<RandomBookResponse>, ApiError> {
    let library = state.current_library().await;
    let book = pick_random_book(&library, None, None).await?;
    Ok(Json(RandomBookResponse { book }))
}

/// `POST /api/library/template-test`
pub async fn api_template_test(
    State(state): State<AppState>,
    Json(payload): Json<TemplateTestRequest>,
) -> Result<Json<TemplateTestResponse>, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(payload.book_id).await?;
    let result = eval_calibre_template(&payload.template, &book);
    Ok(Json(TemplateTestResponse {
        book_id: payload.book_id,
        template: payload.template,
        result,
    }))
}

/// `GET /api/books/{id}/editor/files`
pub async fn api_editor_list_files(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<EditorFilesResponse>, ApiError> {
    let (_, epub_path) = resolve_epub_path(&state, book_id).await?;
    let bytes = fs::read(&epub_path).map_err(|e| ApiError::internal(e.to_string()))?;
    let entries = inspect_epub_entries(&bytes)
        .map_err(|e| ApiError::internal(format!("failed to inspect EPUB: {e}")))?;
    Ok(Json(EditorFilesResponse { book_id, entries }))
}

/// `GET /api/books/{id}/editor/file?path=...`
pub async fn api_editor_read_file(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Query(query): Query<EditorFileQuery>,
) -> Result<Json<EditorFileContentResponse>, ApiError> {
    let entry_path = validate_epub_entry_name(&query.path)
        .map_err(|e| ApiError::bad_request(format!("invalid EPUB entry path: {e}")))?;
    let (_, epub_path) = resolve_epub_path(&state, book_id).await?;
    let bytes = fs::read(&epub_path).map_err(|e| ApiError::internal(e.to_string()))?;
    let raw = read_epub_entry(&bytes, entry_path)
        .map_err(|e| ApiError::not_found(format!("EPUB entry '{entry_path}' error: {e}")))?;
    let content = String::from_utf8_lossy(&raw).into_owned();
    Ok(Json(EditorFileContentResponse {
        path: query.path,
        content,
    }))
}

/// `PUT /api/books/{id}/editor/file`
pub async fn api_editor_write_file(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    AxumPath(book_id): AxumPath<i64>,
    Json(payload): Json<EditorSaveFileRequest>,
) -> Result<Json<EditorSaveFileResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let entry_path = validate_epub_entry_name(&payload.path)
        .map_err(|e| ApiError::bad_request(format!("invalid EPUB entry path: {e}")))?;
    let (_, epub_path) = resolve_epub_path(&state, book_id).await?;
    let bytes = fs::read(&epub_path).map_err(|e| ApiError::internal(e.to_string()))?;
    let updated = write_epub_entry(&bytes, entry_path, payload.content.as_bytes())
        .map_err(|e| ApiError::bad_request(format!("failed to update EPUB entry: {e}")))?;
    let library = state.current_library().await;
    library
        .attach_format_bytes(book_id, "EPUB", &updated, true)
        .await?;
    Ok(Json(EditorSaveFileResponse {
        saved: true,
        path: payload.path,
    }))
}

/// `POST /api/books/{id}/editor/check`
pub async fn api_editor_check_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
) -> Result<Json<EditorCheckResponse>, ApiError> {
    let (_, epub_path) = resolve_epub_path(&state, book_id).await?;
    let bytes = fs::read(&epub_path).map_err(|e| ApiError::internal(e.to_string()))?;
    let issues = check_epub_book(&bytes)
        .map_err(|e| ApiError::internal(format!("EPUB check failed: {e}")))?;
    Ok(Json(EditorCheckResponse { book_id, issues }))
}
