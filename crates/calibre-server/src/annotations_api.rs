//! SeaORM-backed annotations (highlights, bookmarks, margin notes), Obsidian-ready Markdown
//! export, in-book full-text search, and spoiler-safe Fictionary lookup endpoints.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use calibre_db::BookRecord;
use calibre_formats::parse_file;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::auth::AuthenticatedUser;
use crate::auth_db::{AnnotationRecord, AuthDb, AuthDbError, CreateAnnotationInput};
use crate::mime::resolve_safe_asset_path;
use crate::studio_api::CastConfig;
use crate::{ApiError, AppState, READABLE_FORMAT_PRIORITY, find_readalong_file};

const DEFAULT_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_LIMIT: usize = 200;
const MAX_FICTIONARY_OCCURRENCES: usize = 10;
const SNIPPET_CONTEXT_CHARS: usize = 64;

#[derive(Debug, Clone)]
struct ChapterText {
    index: usize,
    title: String,
    text: String,
}

#[derive(Debug, Serialize)]
pub struct AnnotationsListResponse {
    pub book_id: i64,
    pub book_uuid: String,
    pub annotations: Vec<AnnotationRecord>,
}

#[derive(Debug, Serialize)]
pub struct CreateAnnotationResponse {
    pub annotation: AnnotationRecord,
}

#[derive(Debug, Serialize)]
pub struct DeleteAnnotationResponse {
    pub deleted: bool,
    pub id: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct BookSearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BookSearchHit {
    pub chapter_index: usize,
    pub chapter_title: String,
    pub offset: usize,
    pub end_offset: usize,
    pub match_text: String,
    pub snippet: String,
    pub snippet_before: String,
    pub snippet_match: String,
    pub snippet_after: String,
}

#[derive(Debug, Serialize)]
pub struct BookSearchResponse {
    pub book_id: i64,
    pub query: String,
    pub total: usize,
    pub results: Vec<BookSearchHit>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FictionaryQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub max_chapter: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FictionaryOccurrence {
    pub chapter_index: usize,
    pub chapter_title: String,
    pub offset: usize,
    pub snippet: String,
    pub snippet_before: String,
    pub snippet_match: String,
    pub snippet_after: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FictionaryEntry {
    pub name: String,
    pub role: String,
    pub aliases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    pub first_seen_chapter: usize,
    pub occurrence_count: usize,
    pub occurrences: Vec<FictionaryOccurrence>,
}

#[derive(Debug, Serialize)]
pub struct FictionaryResponse {
    pub book_id: i64,
    pub query: String,
    pub max_chapter: usize,
    pub total: usize,
    pub entries: Vec<FictionaryEntry>,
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

fn map_ann_err(err: AuthDbError) -> ApiError {
    match err {
        AuthDbError::InvalidAnnotation(msg) => ApiError::bad_request(msg),
        other => ApiError::internal(other.to_string()),
    }
}

fn book_sync_uuid(book: &BookRecord) -> String {
    book.uuid
        .clone()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("book-{}", book.id))
}

async fn load_book_chapters(state: &AppState, book: &BookRecord) -> Result<Vec<ChapterText>, ApiError> {
    let mut chosen: Option<PathBuf> = None;
    let library = state.current_library().await;
    for preferred in READABLE_FORMAT_PRIORITY {
        if let Some(fmt) = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(preferred))
        {
            let safe_path = resolve_safe_asset_path(library.root(), &book.path, &fmt.path)?;
            chosen = Some(safe_path);
            break;
        }
    }

    if let Some(safe_path) = chosen {
        let doc = tokio::task::spawn_blocking(move || parse_file(&safe_path, None))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
            .map_err(|e| ApiError::internal(format!("failed to parse format: {e}")))?;

        let chapters = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(index, ch)| ChapterText {
                index,
                title: ch.title,
                text: ch.text,
            })
            .collect();
        return Ok(chapters);
    }

    if let Some(readalong_path) = find_readalong_file(library.root(), book, None)? {
        let raw = fs::read_to_string(&readalong_path)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let bundle: calibre_formats::ReadAlongBundle = serde_json::from_str(&raw)
            .map_err(|e| ApiError::internal(format!("invalid read-along json: {e}")))?;
        let mut chapters: Vec<ChapterText> = Vec::new();
        for interval in bundle.intervals {
            let title = interval.passage.chapter;
            if let Some(last) = chapters.last_mut()
                && last.title == title
            {
                if !last.text.is_empty() {
                    last.text.push('\n');
                }
                last.text.push_str(&interval.passage.text);
                continue;
            }
            let index = chapters.len();
            chapters.push(ChapterText {
                index,
                title,
                text: interval.passage.text,
            });
        }
        return Ok(chapters);
    }

    Ok(Vec::new())
}

fn load_cast_config(state: &AppState, book_id: i64) -> Option<CastConfig> {
    let dir = state.state_dir.as_ref()?;
    let path = dir.join("studio").join(book_id.to_string()).join("cast.json");
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Unicode-safe case-insensitive substring search returning character-offset ranges `(start, end)`
/// inside `haystack`. Avoids any byte-offset drift from multi-byte Unicode case folding.
fn find_case_insensitive_char_ranges(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return Vec::new();
    }

    let mut folded: Vec<char> = Vec::new();
    let mut orig_idx: Vec<usize> = Vec::new();
    for (ci, ch) in haystack.chars().enumerate() {
        for lc in ch.to_lowercase() {
            folded.push(lc);
            orig_idx.push(ci);
        }
    }

    let nlen = needle_lower.len();
    if folded.len() < nlen {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + nlen <= folded.len() {
        if folded[i..i + nlen] == needle_lower[..] {
            let start = orig_idx[i];
            let end = orig_idx[i + nlen - 1] + 1;
            out.push((start, end));
            i += nlen;
        } else {
            i += 1;
        }
    }
    out
}

fn build_snippet_parts(text: &str, start_char: usize, end_char: usize) -> (String, String, String) {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let s = start_char.min(total);
    let e = end_char.clamp(s, total);

    let ctx_start = s.saturating_sub(SNIPPET_CONTEXT_CHARS);
    let ctx_end = (e + SNIPPET_CONTEXT_CHARS).min(total);

    let mut before = String::new();
    if ctx_start > 0 {
        before.push('…');
    }
    let before_raw: String = chars[ctx_start..s].iter().collect();
    before.push_str(&before_raw.replace(['\r', '\n'], " "));

    let matched: String = chars[s..e].iter().collect::<String>().replace(['\r', '\n'], " ");

    let mut after = chars[e..ctx_end]
        .iter()
        .collect::<String>()
        .replace(['\r', '\n'], " ");
    if ctx_end < total {
        after.push('…');
    }

    (before, matched, after)
}

fn safe_markdown_filename(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "book-annotations.md".to_string()
    } else {
        format!("{slug}-annotations.md")
    }
}

fn yaml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn render_annotations_markdown(
    book: &BookRecord,
    book_uuid: &str,
    chapters: &[ChapterText],
    annotations: &[AnnotationRecord],
) -> String {
    let author = if book.authors.is_empty() {
        "Unknown Author".to_string()
    } else {
        book.authors.join(", ")
    };
    let chapter_titles: BTreeMap<usize, &str> =
        chapters.iter().map(|c| (c.index, c.title.as_str())).collect();

    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("title: \"{}\"\n", yaml_escape(&book.title)));
    md.push_str(&format!("author: \"{}\"\n", yaml_escape(&author)));
    md.push_str(&format!("book_id: {}\n", book.id));
    md.push_str(&format!("book_uuid: \"{}\"\n", yaml_escape(book_uuid)));
    md.push_str(&format!("exported_at: \"{}\"\n", Utc::now().to_rfc3339()));
    md.push_str("tags:\n  - calibre-rs\n  - annotations\n---\n\n");

    md.push_str(&format!("# {}\n\n", book.title));
    md.push_str(&format!("*by {author}*\n\n"));

    if annotations.is_empty() {
        md.push_str("_No highlights, bookmarks, or notes saved yet._\n");
        return md;
    }

    let mut by_chapter: BTreeMap<usize, Vec<&AnnotationRecord>> = BTreeMap::new();
    for ann in annotations {
        let ch_idx = ann.chapter_index.max(0) as usize;
        by_chapter.entry(ch_idx).or_default().push(ann);
    }

    for (ch_idx, items) in by_chapter {
        let fallback_title = format!("Chapter {}", ch_idx + 1);
        let ch_title = chapter_titles.get(&ch_idx).copied().unwrap_or(&fallback_title);
        md.push_str(&format!("## {ch_title}\n\n"));

        for ann in items {
            let kind_label = match ann.kind.as_str() {
                "bookmark" => "Bookmark",
                "note" => "Note",
                _ => "Highlight",
            };
            md.push_str(&format!(
                "- **{kind_label}** · #{}/{} · offset `{}-{}` · {}\n",
                ann.kind, ann.color, ann.start_offset, ann.end_offset, ann.created_at
            ));
            if !ann.quote.trim().is_empty() {
                md.push('\n');
                for line in ann.quote.lines() {
                    md.push_str(&format!("  > {line}\n"));
                }
            }
            if !ann.note.trim().is_empty() {
                md.push_str(&format!("\n  **Note:** {}\n", ann.note.trim()));
            }
            md.push('\n');
        }
    }

    md
}

/// `GET /api/books/{id}/annotations`
pub async fn api_list_annotations(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: axum::extract::Request,
) -> Result<Json<AnnotationsListResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let uuid = book_sync_uuid(&book);
    let annotations = auth_db
        .list_annotations(principal.user.id, &uuid)
        .await
        .map_err(map_ann_err)?;
    Ok(Json(AnnotationsListResponse {
        book_id,
        book_uuid: uuid,
        annotations,
    }))
}

/// `POST /api/books/{id}/annotations`
pub async fn api_create_annotation(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: axum::extract::Request,
) -> Result<(StatusCode, Json<CreateAnnotationResponse>), ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let uuid = book_sync_uuid(&book);

    let bytes = axum::body::to_bytes(req.into_body(), 256 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("failed to read body: {e}")))?;
    let input: CreateAnnotationInput = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))?;

    let annotation = auth_db
        .create_annotation(principal.user.id, &uuid, input)
        .await
        .map_err(map_ann_err)?;
    Ok((StatusCode::CREATED, Json(CreateAnnotationResponse { annotation })))
}

/// `DELETE /api/books/{id}/annotations/{ann_id}`
pub async fn api_delete_annotation(
    State(state): State<AppState>,
    AxumPath((book_id, ann_id)): AxumPath<(i64, i64)>,
    req: axum::extract::Request,
) -> Result<Json<DeleteAnnotationResponse>, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let uuid = book_sync_uuid(&book);
    let deleted = auth_db
        .delete_annotation(principal.user.id, &uuid, ann_id)
        .await
        .map_err(map_ann_err)?;
    if !deleted {
        return Err(ApiError::not_found(format!(
            "annotation {ann_id} not found for book {book_id}"
        )));
    }
    Ok(Json(DeleteAnnotationResponse {
        deleted: true,
        id: ann_id,
    }))
}

/// `GET /api/books/{id}/annotations/export.md`
pub async fn api_export_annotations_md(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    req: axum::extract::Request,
) -> Result<Response, ApiError> {
    let auth_db = require_auth_db(&state)?;
    let principal = require_user(req.extensions())?;
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let uuid = book_sync_uuid(&book);
    let annotations = auth_db
        .list_annotations(principal.user.id, &uuid)
        .await
        .map_err(map_ann_err)?;
    let chapters = load_book_chapters(&state, &book).await.unwrap_or_default();
    let markdown = render_annotations_markdown(&book, &uuid, &chapters, &annotations);
    let filename = safe_markdown_filename(&book.title);
    let disp = format!("attachment; filename=\"{filename}\"");
    let disp_val =
        HeaderValue::from_str(&disp).unwrap_or_else(|_| HeaderValue::from_static("attachment"));

    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/markdown; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disp_val),
        ],
        markdown,
    )
        .into_response())
}

/// `GET /api/books/{id}/search?q=...`
pub async fn api_search_book(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Query(params): Query<BookSearchQuery>,
) -> Result<Json<BookSearchResponse>, ApiError> {
    let query = params.q.trim().to_string();
    if query.is_empty() {
        return Err(ApiError::bad_request("query parameter 'q' is required"));
    }
    let limit = params
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let chapters = load_book_chapters(&state, &book).await?;

    let mut results = Vec::new();
    for ch in &chapters {
        for (start, end) in find_case_insensitive_char_ranges(&ch.text, &query) {
            let (before, matched, after) = build_snippet_parts(&ch.text, start, end);
            let snippet = format!("{before}{matched}{after}");
            results.push(BookSearchHit {
                chapter_index: ch.index,
                chapter_title: ch.title.clone(),
                offset: start,
                end_offset: end,
                match_text: matched.clone(),
                snippet,
                snippet_before: before,
                snippet_match: matched,
                snippet_after: after,
            });
            if results.len() >= limit {
                break;
            }
        }
        if results.len() >= limit {
            break;
        }
    }

    let total = results.len();
    Ok(Json(BookSearchResponse {
        book_id,
        query,
        total,
        results,
    }))
}

/// `GET /api/books/{id}/fictionary?q=...&max_chapter=...`
///
/// Strictly spoiler-safe: ONLY chapters with `index <= max_chapter` are inspected or returned.
/// Characters/terms that only appear in future chapters are omitted completely.
pub async fn api_fictionary_lookup(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    Query(params): Query<FictionaryQuery>,
) -> Result<Json<FictionaryResponse>, ApiError> {
    let query = params.q.trim().to_string();
    if query.is_empty() {
        return Err(ApiError::bad_request("query parameter 'q' is required"));
    }

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let all_chapters = load_book_chapters(&state, &book).await?;
    let max_chapter = params
        .max_chapter
        .unwrap_or_else(|| all_chapters.len().saturating_sub(1));

    // Strict spoiler fence: never inspect any chapter past `max_chapter`.
    let allowed_chapters: Vec<&ChapterText> = all_chapters
        .iter()
        .filter(|ch| ch.index <= max_chapter)
        .collect();

    let mut entries: Vec<FictionaryEntry> = Vec::new();
    let q_lower = query.to_lowercase();

    // 1. Search Studio cast registry (matching speaker name or aliases), strictly filtered to
    //    cast members who have ALREADY appeared in `allowed_chapters`.
    let mut matched_cast_names: Vec<String> = Vec::new();
    if let Some(cast_cfg) = load_cast_config(&state, book_id) {
        for member in cast_cfg.cast {
            let name = member.speaker.trim();
            if name.is_empty() {
                continue;
            }
            let name_match = name.to_lowercase().contains(&q_lower);
            let alias_match = member
                .aliases
                .iter()
                .any(|a| a.to_lowercase().contains(&q_lower));
            if !name_match && !alias_match {
                continue;
            }

            let mut terms: Vec<String> = vec![name.to_string()];
            for alias in &member.aliases {
                let trimmed = alias.trim();
                if !trimmed.is_empty() && !terms.iter().any(|t| t.eq_ignore_ascii_case(trimmed)) {
                    terms.push(trimmed.to_string());
                }
            }

            let mut occurrence_count = 0usize;
            let mut first_seen: Option<usize> = None;
            let mut occurrences: Vec<FictionaryOccurrence> = Vec::new();

            for ch in &allowed_chapters {
                let mut ch_ranges: Vec<(usize, usize)> = Vec::new();
                for term in &terms {
                    ch_ranges.extend(find_case_insensitive_char_ranges(&ch.text, term));
                }
                ch_ranges.sort_unstable();
                ch_ranges.dedup();
                if !ch_ranges.is_empty() && first_seen.is_none() {
                    first_seen = Some(ch.index);
                }
                occurrence_count += ch_ranges.len();
                for (start, end) in ch_ranges {
                    if occurrences.len() >= MAX_FICTIONARY_OCCURRENCES {
                        break;
                    }
                    let (before, matched, after) = build_snippet_parts(&ch.text, start, end);
                    occurrences.push(FictionaryOccurrence {
                        chapter_index: ch.index,
                        chapter_title: ch.title.clone(),
                        offset: start,
                        snippet: format!("{before}{matched}{after}"),
                        snippet_before: before,
                        snippet_match: matched,
                        snippet_after: after,
                    });
                }
            }

            // Do not leak future-chapter characters that haven't appeared yet!
            if let Some(first_seen_chapter) = first_seen {
                matched_cast_names.push(name.to_lowercase());
                entries.push(FictionaryEntry {
                    name: name.to_string(),
                    role: "cast".to_string(),
                    aliases: member.aliases,
                    style: member.style,
                    baseline: Some(format!("{:?}", member.baseline).to_lowercase()),
                    first_seen_chapter,
                    occurrence_count,
                    occurrences,
                });
            }
        }
    }

    // 2. Fallback / direct term occurrence entry within `allowed_chapters` when no exact cast
    //    entry already covers `query`.
    let covered_by_cast = matched_cast_names.iter().any(|n| n == &q_lower);
    if !covered_by_cast {
        let mut occurrence_count = 0usize;
        let mut first_seen: Option<usize> = None;
        let mut occurrences: Vec<FictionaryOccurrence> = Vec::new();

        for ch in &allowed_chapters {
            let ranges = find_case_insensitive_char_ranges(&ch.text, &query);
            if !ranges.is_empty() && first_seen.is_none() {
                first_seen = Some(ch.index);
            }
            occurrence_count += ranges.len();
            for (start, end) in ranges {
                if occurrences.len() >= MAX_FICTIONARY_OCCURRENCES {
                    break;
                }
                let (before, matched, after) = build_snippet_parts(&ch.text, start, end);
                occurrences.push(FictionaryOccurrence {
                    chapter_index: ch.index,
                    chapter_title: ch.title.clone(),
                    offset: start,
                    snippet: format!("{before}{matched}{after}"),
                    snippet_before: before,
                    snippet_match: matched,
                    snippet_after: after,
                });
            }
        }

        if let Some(first_seen_chapter) = first_seen {
            entries.push(FictionaryEntry {
                name: query.clone(),
                role: "term".to_string(),
                aliases: Vec::new(),
                style: None,
                baseline: None,
                first_seen_chapter,
                occurrence_count,
                occurrences,
            });
        }
    }

    let total = entries.len();
    Ok(Json(FictionaryResponse {
        book_id,
        query,
        max_chapter,
        total,
        entries,
    }))
}
