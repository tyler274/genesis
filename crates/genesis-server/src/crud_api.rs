//! Tier-2 Calibre CRUD, Trash/Restore, Bulk Edit, Convert, and EPUB Polish HTTP endpoints.
//!
//! When `state.auth_required` is `true`, mutating routes and `/api/trash` enforce the
//! `admin` role via [`require_admin_if_auth_enabled`].

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use genesis_db::{
    BookRecord, BulkMetadataPatch, CustomColumnValue, MetadataUpdate, NewBook, TrashedBook,
    bulk_edit_metadata, list_trash, move_book_to_trash, restore_book_from_trash,
};
use genesis_formats::{
    ComicInfoMetadata, ConvertOptions, Document, PolishOptions, PolishReport,
    apply_convert_options, extract_comic_cover, inspect_comic_archive, markup::escape_xml,
    parse_bytes, parse_file, polish_epub_with_options, write_epub_bytes, write_text,
};
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::mime::{resolve_safe_asset_path, validate_format_token};
use crate::{ApiError, AppState, READABLE_FORMAT_PRIORITY};

#[derive(Debug, Default, Deserialize)]
pub struct CreateBookRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub series_index: Option<f64>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub identifiers: BTreeMap<String, String>,
    #[serde(default)]
    pub custom_columns: BTreeMap<String, CustomColumnValue>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub content_text: Option<String>,
    #[serde(default)]
    pub cover_base64: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateBookRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub authors: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub series: Option<Option<String>>,
    #[serde(default)]
    pub series_index: Option<f64>,
    #[serde(default)]
    pub publisher: Option<Option<String>>,
    #[serde(default)]
    pub comments: Option<Option<String>>,
    #[serde(default)]
    pub rating: Option<Option<i64>>,
    #[serde(default)]
    pub languages: Option<Vec<String>>,
    #[serde(default)]
    pub identifiers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub custom_columns: BTreeMap<String, CustomColumnValue>,
}

#[derive(Debug, Serialize)]
pub struct TrashListResponse {
    pub books: Vec<TrashedBook>,
    pub total: usize,
}

#[derive(Debug, Deserialize)]
pub struct BulkEditRequest {
    pub book_ids: Vec<i64>,
    #[serde(flatten)]
    pub patch: BulkMetadataPatch,
}

#[derive(Debug, Serialize)]
pub struct BulkEditResponse {
    pub updated: usize,
    pub books: Vec<BookRecord>,
}

#[derive(Debug, Deserialize)]
pub struct ConvertBookRequest {
    #[serde(default)]
    pub source_format: Option<String>,
    pub target_format: String,
    #[serde(default)]
    pub options: Option<ConvertOptions>,
    #[serde(default = "default_true")]
    pub replace: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct ConvertBookResponse {
    pub book_id: i64,
    pub source_format: String,
    pub target_format: String,
    pub size_bytes: usize,
}

#[derive(Debug, Serialize)]
pub struct PolishBookResponse {
    pub book_id: i64,
    pub size_bytes: usize,
    pub report: PolishReport,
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

/// `POST /api/books` — upload/add a new book with metadata, optional format bytes, cover, and custom columns.
pub async fn api_create_book(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<CreateBookRequest>,
) -> Result<(StatusCode, Json<BookRecord>), ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;

    let format_bytes = match (payload.content_base64.as_deref(), payload.content_text.as_deref()) {
        (Some(b64), _) => Some(
            BASE64_STD
                .decode(b64.trim())
                .map_err(|e| ApiError::bad_request(format!("invalid content_base64: {e}")))?,
        ),
        (None, Some(txt)) => Some(txt.as_bytes().to_vec()),
        (None, None) => None,
    };
    let fmt_upper = match payload.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(validate_format_token(raw)?),
        None => None,
    };

    if format_bytes.is_some() && fmt_upper.is_none() {
        return Err(ApiError::bad_request(
            "format is required when uploading content_base64 or content_text",
        ));
    }

    // Attempt metadata inference when bytes were supplied.
    let mut title = payload.title.unwrap_or_default().trim().to_string();
    let mut authors = payload.authors;
    let mut tags = payload.tags;
    let mut series = payload.series;
    let mut series_index = payload.series_index;
    let mut publisher = payload.publisher;
    let mut comments = payload.comments;
    let mut languages = payload.languages;
    let mut comic_cover_bytes: Option<Vec<u8>> = None;

    if let (Some(bytes), Some(fmt)) = (format_bytes.as_deref(), fmt_upper.as_deref()) {
        if is_comic_format_token(fmt) {
            let (comic_info, extracted_cover) = inspect_uploaded_comic(bytes, fmt);
            if let Some(info) = comic_info {
                apply_comic_info_defaults(
                    &info,
                    &mut title,
                    &mut authors,
                    &mut tags,
                    &mut series,
                    &mut series_index,
                    &mut publisher,
                    &mut comments,
                    &mut languages,
                );
            }
            if payload.cover_base64.is_none() {
                comic_cover_bytes = extracted_cover;
            }
        } else if title.is_empty()
            && let Some(bf) = format_token_to_book_format(fmt)
            && let Ok(parsed) = parse_bytes(bytes, bf, &format!("upload.{}", fmt.to_ascii_lowercase()), None)
        {
            if !parsed.title.trim().is_empty() {
                title = parsed.title;
            }
            if authors.is_empty() && !parsed.authors.is_empty() {
                authors = parsed.authors;
            }
        }
    }
    if title.is_empty() {
        return Err(ApiError::bad_request("title is required"));
    }

    let new_book = NewBook {
        title,
        authors,
        tags,
        series,
        series_index,
        publisher,
        comments,
        rating: payload.rating,
        languages,
        identifiers: payload.identifiers,
        format_files: Vec::new(),
    };
    let library = state.current_library().await;
    let created = library.add_book(new_book).await?;

    if let (Some(bytes), Some(fmt)) = (format_bytes.as_deref(), fmt_upper.as_deref()) {
        library
            .attach_format_bytes(created.id, fmt, bytes, true)
            .await?;
    }
    if let Some(cover_b64) = payload.cover_base64.as_deref() {
        let cover_bytes = BASE64_STD
            .decode(cover_b64.trim())
            .map_err(|e| ApiError::bad_request(format!("invalid cover_base64: {e}")))?;
        library
            .set_cover_bytes(created.id, &cover_bytes)
            .await?;
    } else if let Some(cover_bytes) = comic_cover_bytes.as_deref() {
        library
            .set_cover_bytes(created.id, cover_bytes)
            .await?;
    }
    for (label, val) in payload.custom_columns {
        library
            .set_custom_value(created.id, &label, val)
            .await?;
    }

    let _ = library.write_metadata_opf(created.id).await?;
    let final_book = library.get_book(created.id).await?;
    Ok((StatusCode::CREATED, Json(final_book)))
}

/// `PUT /api/books/{id}` — update full metadata fields and optional custom columns.
pub async fn api_update_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<UpdateBookRequest>,
) -> Result<Json<BookRecord>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;

    let update = MetadataUpdate {
        title: payload.title,
        authors: payload.authors,
        tags: payload.tags,
        series: payload.series,
        series_index: payload.series_index,
        publisher: payload.publisher,
        comments: payload.comments,
        rating: payload.rating,
        languages: payload.languages,
        identifiers: payload.identifiers,
    };
    let library = state.current_library().await;
    library.set_metadata(book_id, update).await?;

    for (label, val) in payload.custom_columns {
        library
            .set_custom_value(book_id, &label, val)
            .await?;
    }

    let _ = library.write_metadata_opf(book_id).await?;
    let updated = library.get_book(book_id).await?;
    Ok(Json(updated))
}

/// `DELETE /api/books/{id}` — soft-delete a book by moving it to `.caltrash/`.
pub async fn api_delete_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<TrashedBook>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let trashed = move_book_to_trash(&library, book_id).await?;
    Ok(Json(trashed))
}

/// `GET /api/trash` — list soft-deleted books currently in trash.
pub async fn api_list_trash(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<TrashListResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let books = list_trash(&library).await?;
    let total = books.len();
    Ok(Json(TrashListResponse { books, total }))
}

/// `POST /api/books/{id}/restore` — restore a soft-deleted book from trash.
pub async fn api_restore_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    user: Option<Extension<AuthenticatedUser>>,
) -> Result<Json<BookRecord>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let restored = restore_book_from_trash(&library, book_id).await?;
    Ok(Json(restored))
}

/// `POST /api/books/bulk-edit` — apply a metadata patch across multiple books.
pub async fn api_bulk_edit_books(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<BulkEditRequest>,
) -> Result<Json<BulkEditResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    if payload.book_ids.is_empty() {
        return Err(ApiError::bad_request("book_ids cannot be empty"));
    }
    let library = state.current_library().await;
    let books = bulk_edit_metadata(&library, &payload.book_ids, &payload.patch).await?;
    let updated = books.len();
    Ok(Json(BulkEditResponse { updated, books }))
}

/// `POST /api/books/{id}/convert` — convert a book's source format to a target format and attach it.
pub async fn api_convert_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(payload): Json<ConvertBookRequest>,
) -> Result<Json<ConvertBookResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let target_fmt = validate_format_token(&payload.target_format)?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;

    let (source_fmt, safe_src_path): (String, PathBuf) = match payload
        .source_format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let wanted = validate_format_token(raw)?;
            let info = book
                .formats
                .iter()
                .find(|f| f.format.eq_ignore_ascii_case(&wanted))
                .ok_or_else(|| {
                    ApiError::not_found(format!("book {book_id} has no format {wanted}"))
                })?;
            let path = resolve_safe_asset_path(library.root(), &book.path, &info.path)?;
            (info.format.to_ascii_uppercase(), path)
        }
        None => {
            let mut found = None;
            for preferred in READABLE_FORMAT_PRIORITY {
                if let Some(info) = book
                    .formats
                    .iter()
                    .find(|f| f.format.eq_ignore_ascii_case(preferred))
                {
                    let path =
                        resolve_safe_asset_path(library.root(), &book.path, &info.path)?;
                    found = Some((info.format.to_ascii_uppercase(), path));
                    break;
                }
            }
            found.ok_or_else(|| {
                ApiError::not_found(format!("no convertible source format for book {book_id}"))
            })?
        }
    };

    let options = payload.options.unwrap_or_default();
    let target_for_task = target_fmt.clone();
    let converted_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, ApiError> {
        let parsed = parse_file(&safe_src_path, None)
            .map_err(|e| ApiError::internal(format!("failed to parse source format: {e}")))?;
        let doc = apply_convert_options(parsed, &options)
            .map_err(|e| ApiError::bad_request(format!("convert options error: {e}")))?;
        render_target_format(&doc, &target_for_task)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;

    let size_bytes = converted_bytes.len();
    library
        .attach_format_bytes(book_id, &target_fmt, &converted_bytes, payload.replace)
        .await?;

    Ok(Json(ConvertBookResponse {
        book_id,
        source_format: source_fmt,
        target_format: target_fmt,
        size_bytes,
    }))
}

/// `POST /api/books/{id}/polish` — polish a book's EPUB with metadata/cleanup/upgrade options.
pub async fn api_polish_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    user: Option<Extension<AuthenticatedUser>>,
    Json(options): Json<PolishOptions>,
) -> Result<Json<PolishBookResponse>, ApiError> {
    require_admin_if_auth_enabled(&state, user.as_ref())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let epub_info = book
        .formats
        .iter()
        .find(|f| f.format.eq_ignore_ascii_case("EPUB"))
        .ok_or_else(|| ApiError::not_found(format!("book {book_id} has no EPUB format")))?;
    let epub_path = resolve_safe_asset_path(library.root(), &book.path, &epub_info.path)?;
    let raw = fs::read(&epub_path).map_err(|e| ApiError::internal(e.to_string()))?;

    let (polished, report) = polish_epub_with_options(&raw, &options)
        .map_err(|e| ApiError::bad_request(format!("EPUB polish failed: {e}")))?;
    let size_bytes = polished.len();
    library
        .attach_format_bytes(book_id, "EPUB", &polished, true)
        .await?;

    Ok(Json(PolishBookResponse {
        book_id,
        size_bytes,
        report,
    }))
}

fn is_comic_format_token(token: &str) -> bool {
    matches!(
        token.to_ascii_uppercase().as_str(),
        "CBZ" | "CBT" | "CBR" | "CB7"
    )
}

struct TempComicGuard(PathBuf);

impl Drop for TempComicGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn inspect_uploaded_comic(bytes: &[u8], fmt_upper: &str) -> (Option<ComicInfoMetadata>, Option<Vec<u8>>) {
    let ext = fmt_upper.to_ascii_lowercase();
    let tmp_path = std::env::temp_dir().join(format!(
        "calibre-comic-upload-{}.{ext}",
        uuid::Uuid::new_v4()
    ));
    if fs::write(&tmp_path, bytes).is_err() {
        return (None, None);
    }
    let guard = TempComicGuard(tmp_path);
    let info = inspect_comic_archive(&guard.0).ok().map(|m| m.comic_info);
    let cover = extract_comic_cover(&guard.0).map(|(mime, data)| {
        if mime.eq_ignore_ascii_case("image/jpeg") {
            return data;
        }
        if let Ok(img) = image::load_from_memory(&data) {
            let rgb = img.to_rgb8();
            let mut jpeg_out = Vec::new();
            let encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::Cursor::new(&mut jpeg_out), 85);
            if image::ImageEncoder::write_image(
                encoder,
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ColorType::Rgb8.into(),
            )
            .is_ok()
            {
                return jpeg_out;
            }
        }
        data
    });
    (info, cover)
}

#[allow(clippy::too_many_arguments)]
fn apply_comic_info_defaults(
    info: &ComicInfoMetadata,
    title: &mut String,
    authors: &mut Vec<String>,
    tags: &mut Vec<String>,
    series: &mut Option<String>,
    series_index: &mut Option<f64>,
    publisher: &mut Option<String>,
    comments: &mut Option<String>,
    languages: &mut Vec<String>,
) {
    if title.is_empty() {
        if let Some(t) = info.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            *title = t.to_string();
        } else if let Some(s) = info.series.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(n) = info.number.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                *title = format!("{s} #{n}");
            } else if let Some(v) = info.volume {
                *title = format!("{s} Vol. {v}");
            } else {
                *title = s.to_string();
            }
        }
    }
    if authors.is_empty() {
        let creators = info.creators();
        if !creators.is_empty() {
            *authors = creators;
        }
    }
    if series.is_none()
        && let Some(s) = info.series.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        *series = Some(s.to_string());
    }
    if series_index.is_none() {
        let parsed_num = info
            .number
            .as_deref()
            .map(str::trim)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite());
        *series_index = parsed_num.or_else(|| info.volume.map(f64::from));
    }
    if publisher.is_none()
        && let Some(p) = info
            .publisher
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        *publisher = Some(p.to_string());
    }
    if comments.is_none()
        && let Some(c) = info
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        *comments = Some(c.to_string());
    }
    if tags.is_empty() {
        let raw_tags = info.tags.as_deref().or(info.genre.as_deref());
        if let Some(raw) = raw_tags {
            let parsed: Vec<String> = raw
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if !parsed.is_empty() {
                *tags = parsed;
            }
        }
    }
    if languages.is_empty()
        && let Some(lang) = info
            .language_iso
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        languages.push(lang.to_ascii_lowercase());
    }
}

fn format_token_to_book_format(token: &str) -> Option<genesis_formats::BookFormat> {
    match token.to_ascii_uppercase().as_str() {
        "EPUB" => Some(genesis_formats::BookFormat::Epub),
        "HTML" | "HTM" | "XHTML" => Some(genesis_formats::BookFormat::Html),
        "TXT" | "TEXT" => Some(genesis_formats::BookFormat::Txt),
        "MD" | "MARKDOWN" => Some(genesis_formats::BookFormat::Markdown),
        "FB2" => Some(genesis_formats::BookFormat::Fb2),
        "CBZ" => Some(genesis_formats::BookFormat::Cbz),
        "CBT" => Some(genesis_formats::BookFormat::Cbt),
        "CBR" => Some(genesis_formats::BookFormat::Cbr),
        "CB7" => Some(genesis_formats::BookFormat::Cb7),
        _ => None,
    }
}

fn render_target_format(doc: &Document, target_fmt: &str) -> Result<Vec<u8>, ApiError> {
    match target_fmt {
        "EPUB" => write_epub_bytes(doc)
            .map_err(|e| ApiError::internal(format!("EPUB write failed: {e}"))),
        "TXT" => Ok(write_text(doc).into_bytes()),
        "MD" | "MARKDOWN" => Ok(render_markdown(doc).into_bytes()),
        "HTML" | "HTM" | "XHTML" => Ok(render_html(doc).into_bytes()),
        other => Err(ApiError::bad_request(format!(
            "unsupported conversion target format '{other}' (supported: EPUB, TXT, MD, HTML)"
        ))),
    }
}

fn render_markdown(doc: &Document) -> String {
    let mut out = format!("# {}\n\n", doc.title);
    for ch in &doc.chapters {
        if !ch.title.trim().is_empty() {
            out.push_str(&format!("## {}\n\n", ch.title));
        }
        for b in &ch.blocks {
            match b.kind {
                genesis_formats::BlockKind::Heading => {
                    out.push_str(&format!("### {}\n\n", b.text));
                }
                genesis_formats::BlockKind::SceneBreak => {
                    out.push_str("---\n\n");
                }
                genesis_formats::BlockKind::Note => {
                    out.push_str(&format!("> {}\n\n", b.text));
                }
                _ => {
                    out.push_str(&b.text);
                    out.push_str("\n\n");
                }
            }
        }
    }
    out
}

fn render_html(doc: &Document) -> String {
    let mut out = format!(
        "<!DOCTYPE html>\n<html lang=\"{}\">\n<head><meta charset=\"utf-8\"/><title>{}</title></head>\n<body>\n<h1>{}</h1>\n",
        escape_xml(&doc.language),
        escape_xml(&doc.title),
        escape_xml(&doc.title),
    );
    for ch in &doc.chapters {
        out.push_str("<section>\n");
        if !ch.title.trim().is_empty() {
            out.push_str(&format!("<h2>{}</h2>\n", escape_xml(&ch.title)));
        }
        for b in &ch.blocks {
            match b.kind {
                genesis_formats::BlockKind::Heading => {
                    out.push_str(&format!("<h3>{}</h3>\n", escape_xml(&b.text)));
                }
                genesis_formats::BlockKind::SceneBreak => {
                    out.push_str("<hr/>\n");
                }
                genesis_formats::BlockKind::Note => {
                    out.push_str(&format!("<aside>{}</aside>\n", escape_xml(&b.text)));
                }
                _ => {
                    out.push_str(&format!("<p>{}</p>\n", escape_xml(&b.text)));
                }
            }
        }
        out.push_str("</section>\n");
    }
    out.push_str("</body>\n</html>\n");
    out
}
