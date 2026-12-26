//! Comic & Manga archive HTTP endpoints (`CBZ`, `CBT`, `CBR`, `CB7`) with
//! Mihon-compatible server-side image processing (auto-crop borders, wide-page
//! splitting, thumbnail downscaling), strong `ETag` caching, and sandboxed headers.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use genesis_db::BookRecord;
use genesis_formats::{
    ComicInfoMetadata, FormatError, extract_comic_page, inspect_comic_archive,
};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, ImageEncoder, Rgba};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::mime::resolve_safe_asset_path;
use crate::{ApiError, AppState, file_mtime_nanos, shared_bytes_body};

/// Preferred comic archive formats in lookup order.
pub const COMIC_FORMAT_PRIORITY: &[&str] = &["CBZ", "CBT", "CBR", "CB7"];

const THUMB_MAX_WIDTH: u32 = 240;
const CROP_WHITE_THRESHOLD: u8 = 242;
const CROP_BLACK_THRESHOLD: u8 = 14;
const CACHE_CONTROL_VALUE: &str = "private, max-age=3600";
const CSP_SANDBOX_VALUE: &str = "sandbox";
const NOSNIFF_VALUE: &str = "nosniff";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplitMode {
    None,
    Left,
    Right,
}

impl SplitMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Query parameters for `GET /api/books/{id}/comic/pages/{index}`.
#[derive(Debug, Default, Deserialize)]
pub struct ComicPageQuery {
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub crop: Option<String>,
    #[serde(default)]
    pub split: Option<String>,
}

/// Per-page descriptor returned by `GET /api/books/{id}/comic/manifest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComicManifestPageResponse {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub aspect_ratio: Option<f64>,
    pub is_landscape: bool,
    pub is_tall_strip: bool,
    pub is_double_page: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,
}

/// Series navigation links computed from sibling books in the same series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComicSeriesNav {
    pub series_name: String,
    pub prev_book_id: Option<i64>,
    pub next_book_id: Option<i64>,
    pub volume_label: String,
    #[serde(default)]
    pub prev_volume_label: Option<String>,
    #[serde(default)]
    pub next_volume_label: Option<String>,
}

/// Full manifest returned by `GET /api/books/{id}/comic/manifest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComicManifestResponse {
    pub book_id: i64,
    pub format: String,
    pub page_count: usize,
    pub pages: Vec<ComicManifestPageResponse>,
    pub comic_info: ComicInfoMetadata,
    pub reading_direction: String,
    pub is_webtoon_hint: bool,
    pub series_nav: Option<ComicSeriesNav>,
}

/// Maximum number of parsed comic manifests kept in the in-memory LRU cache.
pub const COMIC_MANIFEST_CACHE_CAPACITY: usize = 16;

pub type ComicManifestCacheKey = (PathBuf, u64, u128);

/// Cached comic manifest response with pre-serialized JSON bytes and strong ETag.
#[derive(Debug, Clone)]
pub struct CachedComicManifest {
    pub manifest: Arc<ComicManifestResponse>,
    pub json_bytes: Arc<Vec<u8>>,
    pub etag: String,
}

/// Bounded LRU cache of parsed comic manifests and pre-serialized JSON payloads.
pub struct ComicManifestCache {
    capacity: usize,
    entries: Mutex<Vec<(ComicManifestCacheKey, CachedComicManifest)>>,
}

impl Default for ComicManifestCache {
    fn default() -> Self {
        Self::new(COMIC_MANIFEST_CACHE_CAPACITY)
    }
}

impl ComicManifestCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, key: &ComicManifestCacheKey) -> Option<CachedComicManifest> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let idx = entries.iter().position(|(k, _)| k == key)?;
        let entry = entries.remove(idx);
        let value = entry.1.clone();
        entries.push(entry);
        Some(value)
    }

    pub fn insert(&self, key: ComicManifestCacheKey, value: CachedComicManifest) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|(k, _)| k.0 != key.0);
        while entries.len() >= self.capacity {
            entries.remove(0);
        }
        entries.push((key, value));
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn compute_manifest_etag(json_bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"calibre-comic-manifest-v1:");
    hasher.update(json_bytes);
    let digest = hasher.finalize();
    format!("\"{}\"", hex::encode(&digest[..16]))
}

fn attach_manifest_headers(resp: &mut Response, etag: &str) {
    let headers = resp.headers_mut();
    if let Ok(etag_val) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL_VALUE),
    );
}

fn finalize_manifest_entry(manifest: ComicManifestResponse) -> Result<CachedComicManifest, ApiError> {
    let json_bytes = serde_json::to_vec(&manifest).map_err(|e| ApiError::internal(e.to_string()))?;
    let etag = compute_manifest_etag(&json_bytes);
    Ok(CachedComicManifest {
        manifest: Arc::new(manifest),
        json_bytes: Arc::new(json_bytes),
        etag,
    })
}

fn find_comic_format(
    library_root: &Path,
    book: &BookRecord,
) -> Result<(String, PathBuf), ApiError> {
    for preferred in COMIC_FORMAT_PRIORITY {
        if let Some(fmt) = book
            .formats
            .iter()
            .find(|f| f.format.eq_ignore_ascii_case(preferred))
        {
            let safe_path = resolve_safe_asset_path(library_root, &book.path, &fmt.path)?;
            return Ok((fmt.format.to_ascii_uppercase(), safe_path));
        }
    }
    Err(ApiError::not_found(format!(
        "book {} has no comic archive format",
        book.id
    )))
}

fn format_volume_label(series_index: f64) -> String {
    if series_index.is_finite() && series_index.fract().abs() < 1e-9 && series_index >= 0.0 {
        format!("Vol. {}", series_index as i64)
    } else {
        format!("Vol. {series_index}")
    }
}

fn sibling_volume_label(book: &BookRecord) -> String {
    if book.series_index.is_finite() && book.series_index > 0.0 {
        format_volume_label(book.series_index)
    } else {
        let trimmed = book.title.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            format_volume_label(book.series_index)
        }
    }
}

fn manga_indicates_webtoon(info: &ComicInfoMetadata) -> bool {
    let Some(manga) = info.manga.as_deref() else {
        return false;
    };
    let lower = manga.trim().to_ascii_lowercase();
    lower.contains("webtoon")
        || lower.contains("longstrip")
        || lower.contains("long-strip")
        || lower.contains("long_strip")
}

fn parse_bool_flag(raw: Option<&str>, name: &str) -> Result<bool, ApiError> {
    let Some(val) = raw else {
        return Ok(false);
    };
    match val.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" => Ok(false),
        "1" | "true" | "yes" => Ok(true),
        other => Err(ApiError::bad_request(format!(
            "invalid {name} parameter '{other}' (expected 1/true or 0/false)"
        ))),
    }
}

fn parse_split_mode(raw: Option<&str>) -> Result<SplitMode, ApiError> {
    let Some(val) = raw else {
        return Ok(SplitMode::None);
    };
    match val.trim().to_ascii_lowercase().as_str() {
        "" => Ok(SplitMode::None),
        "left" => Ok(SplitMode::Left),
        "right" => Ok(SplitMode::Right),
        other => Err(ApiError::bad_request(format!(
            "invalid split parameter '{other}' (expected 'left' or 'right')"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_page_etag(
    book_id: i64,
    page_index: usize,
    thumb: bool,
    crop: bool,
    split: SplitMode,
    format: &str,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"calibre-comic-page-v1:");
    hasher.update(book_id.to_le_bytes());
    hasher.update(page_index.to_le_bytes());
    hasher.update([u8::from(thumb), u8::from(crop)]);
    hasher.update(split.as_str().as_bytes());
    hasher.update(b":");
    hasher.update(format.as_bytes());
    hasher.update(b":");
    hasher.update(size.to_le_bytes());
    hasher.update(mtime_secs.to_le_bytes());
    hasher.update(mtime_nanos.to_le_bytes());
    let digest = hasher.finalize();
    format!("\"{}\"", hex::encode(&digest[..16]))
}

pub(crate) fn etag_matches(headers: &HeaderMap, current_etag: &str) -> bool {
    for value in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for candidate in raw.split(',').map(str::trim) {
            let normalized = candidate
                .strip_prefix("W/")
                .or_else(|| candidate.strip_prefix("w/"))
                .unwrap_or(candidate);
            if normalized == current_etag {
                return true;
            }
        }
    }
    false
}

fn attach_comic_headers(resp: &mut Response, etag: &str) {
    let headers = resp.headers_mut();
    if let Ok(etag_val) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL_VALUE),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_SANDBOX_VALUE),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static(NOSNIFF_VALUE),
    );
}

#[inline]
fn is_near_white(px: &Rgba<u8>) -> bool {
    px[0] >= CROP_WHITE_THRESHOLD
        && px[1] >= CROP_WHITE_THRESHOLD
        && px[2] >= CROP_WHITE_THRESHOLD
}

#[inline]
fn is_near_black(px: &Rgba<u8>) -> bool {
    px[0] <= CROP_BLACK_THRESHOLD
        && px[1] <= CROP_BLACK_THRESHOLD
        && px[2] <= CROP_BLACK_THRESHOLD
}

fn row_is_uniform_border(img: &image::RgbaImage, y: u32) -> bool {
    let w = img.width();
    if w == 0 {
        return true;
    }
    let first = img.get_pixel(0, y);
    if is_near_white(first) {
        (1..w).all(|x| is_near_white(img.get_pixel(x, y)))
    } else if is_near_black(first) {
        (1..w).all(|x| is_near_black(img.get_pixel(x, y)))
    } else {
        false
    }
}

fn col_is_uniform_border(img: &image::RgbaImage, x: u32, top: u32, bottom: u32) -> bool {
    if top > bottom {
        return true;
    }
    let first = img.get_pixel(x, top);
    if is_near_white(first) {
        (top + 1..=bottom).all(|y| is_near_white(img.get_pixel(x, y)))
    } else if is_near_black(first) {
        (top + 1..=bottom).all(|y| is_near_black(img.get_pixel(x, y)))
    } else {
        false
    }
}

/// Trims uniform near-white (`r,g,b >= 242`) or near-black (`r,g,b <= 14`) margins
/// on all 4 sides, refusing to crop blank pages or shrink below 50% of width or height.
fn auto_crop_borders(img: DynamicImage) -> DynamicImage {
    let w = img.width();
    let h = img.height();
    if w < 2 || h < 2 {
        return img;
    }
    let rgba = img.to_rgba8();

    let mut top = 0u32;
    while top < h && row_is_uniform_border(&rgba, top) {
        top += 1;
    }
    if top >= h {
        // Entire image is uniform near-white or near-black: keep original.
        return img;
    }

    let mut bottom = h - 1;
    while bottom > top && row_is_uniform_border(&rgba, bottom) {
        bottom -= 1;
    }

    let mut left = 0u32;
    while left < w && col_is_uniform_border(&rgba, left, top, bottom) {
        left += 1;
    }
    if left >= w {
        return img;
    }

    let mut right = w - 1;
    while right > left && col_is_uniform_border(&rgba, right, top, bottom) {
        right -= 1;
    }

    let crop_w = right - left + 1;
    let crop_h = bottom - top + 1;

    // Safeguard: never crop below 50% of original width or height.
    if crop_w.saturating_mul(2) < w || crop_h.saturating_mul(2) < h {
        return img;
    }
    if crop_w == w && crop_h == h {
        return img;
    }
    img.crop_imm(left, top, crop_w, crop_h)
}

fn apply_split(img: DynamicImage, split: SplitMode) -> DynamicImage {
    let w = img.width();
    let h = img.height();
    if split == SplitMode::None || w <= h || w < 2 {
        return img;
    }
    let half = w / 2;
    match split {
        SplitMode::Left => img.crop_imm(0, 0, half, h),
        SplitMode::Right => img.crop_imm(half, 0, w - half, h),
        SplitMode::None => img,
    }
}

fn apply_thumb(img: DynamicImage) -> DynamicImage {
    let w = img.width();
    let h = img.height();
    if w <= THUMB_MAX_WIDTH || w == 0 || h == 0 {
        return img;
    }
    let new_h = ((u64::from(h) * u64::from(THUMB_MAX_WIDTH)) / u64::from(w)).max(1) as u32;
    img.resize_exact(THUMB_MAX_WIDTH, new_h, FilterType::Triangle)
}

fn encode_image(img: &DynamicImage, source_mime: &str) -> Result<(Vec<u8>, &'static str), ApiError> {
    let mut out = Vec::new();
    if source_mime.eq_ignore_ascii_case("image/jpeg") {
        let rgb = img.to_rgb8();
        let encoder = JpegEncoder::new_with_quality(Cursor::new(&mut out), 85);
        encoder
            .write_image(rgb.as_raw(), rgb.width(), rgb.height(), ColorType::Rgb8.into())
            .map_err(|e| ApiError::internal(format!("failed to encode JPEG: {e}")))?;
        Ok((out, "image/jpeg"))
    } else {
        let rgba = img.to_rgba8();
        let encoder = PngEncoder::new(Cursor::new(&mut out));
        encoder
            .write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                ColorType::Rgba8.into(),
            )
            .map_err(|e| ApiError::internal(format!("failed to encode PNG: {e}")))?;
        Ok((out, "image/png"))
    }
}

fn transform_comic_page(
    raw_bytes: Vec<u8>,
    source_mime: String,
    crop: bool,
    split: SplitMode,
    thumb: bool,
) -> Result<(Vec<u8>, String), ApiError> {
    if !crop && split == SplitMode::None && !thumb {
        return Ok((raw_bytes, source_mime));
    }
    let mut img = image::load_from_memory(&raw_bytes)
        .map_err(|e| ApiError::bad_request(format!("failed to decode comic page image: {e}")))?;
    if crop {
        img = auto_crop_borders(img);
    }
    if split != SplitMode::None {
        img = apply_split(img, split);
    }
    if thumb {
        img = apply_thumb(img);
    }
    let (encoded, out_mime) = encode_image(&img, &source_mime)?;
    Ok((encoded, out_mime.to_string()))
}

fn map_comic_format_err(err: FormatError) -> ApiError {
    match err {
        FormatError::InvalidArgument(msg) => ApiError::not_found(msg),
        FormatError::InvalidFormat(msg) => ApiError::bad_request(msg),
        other => ApiError::internal(other.to_string()),
    }
}

/// `GET /api/books/{id}/comic/manifest` — returns comic archive manifest, page dimensions,
/// aspect ratios, webtoon/RTL hints, and series volume navigation links.
pub async fn api_comic_manifest(
    State(state): State<AppState>,
    AxumPath(book_id): AxumPath<i64>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let (fmt_upper, safe_path) = find_comic_format(library.root(), &book)?;

    let meta = tokio::fs::metadata(&safe_path)
        .await
        .map_err(|e| ApiError::internal(format!("failed to read comic archive metadata: {e}")))?;
    let cache_key = (safe_path.clone(), meta.len(), file_mtime_nanos(&meta));

    let series_nav = if let Some(series_name) = book
        .series
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let siblings = library.sort_by_series_index(series_name).await?;
        let pos = siblings.iter().position(|b| b.id == book.id);
        let prev_book = pos.and_then(|i| i.checked_sub(1)).map(|i| &siblings[i]);
        let next_book = pos.and_then(|i| siblings.get(i + 1));
        let prev_book_id = prev_book.map(|b| b.id);
        let next_book_id = next_book.map(|b| b.id);
        let prev_volume_label = prev_book.map(sibling_volume_label);
        let next_volume_label = next_book.map(sibling_volume_label);
        Some(ComicSeriesNav {
            series_name: series_name.to_string(),
            prev_book_id,
            next_book_id,
            volume_label: format_volume_label(book.series_index),
            prev_volume_label,
            next_volume_label,
        })
    } else {
        None
    };

    let cached = if let Some(hit) = state.comic_manifests.get(&cache_key) {
        if hit.manifest.book_id == book_id
            && hit.manifest.format == fmt_upper
            && hit.manifest.series_nav == series_nav
        {
            hit
        } else {
            let mut updated = (*hit.manifest).clone();
            updated.book_id = book_id;
            updated.format = fmt_upper;
            updated.series_nav = series_nav;
            let entry = finalize_manifest_entry(updated)?;
            state.comic_manifests.insert(cache_key, entry.clone());
            entry
        }
    } else {
        let manifest = tokio::task::spawn_blocking(move || inspect_comic_archive(&safe_path))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
            .map_err(map_comic_format_err)?;

        let mut tall_count = 0usize;
        let pages: Vec<ComicManifestPageResponse> = manifest
            .pages
            .into_iter()
            .map(|p| {
                let aspect_ratio = match (p.width, p.height) {
                    (Some(w), Some(h)) if h > 0 => {
                        Some(((f64::from(w) / f64::from(h)) * 1000.0).round() / 1000.0)
                    }
                    _ => None,
                };
                let is_landscape = matches!((p.width, p.height), (Some(w), Some(h)) if w > h);
                let is_tall_strip = matches!(
                    (p.width, p.height),
                    (Some(w), Some(h)) if w > 0 && h >= w.saturating_mul(3)
                );
                if is_tall_strip {
                    tall_count += 1;
                }
                ComicManifestPageResponse {
                    index: p.index,
                    name: p.name,
                    mime: p.mime,
                    width: p.width,
                    height: p.height,
                    aspect_ratio,
                    is_landscape,
                    is_tall_strip,
                    is_double_page: p.is_double_page,
                    page_type: p.page_type,
                    bookmark: p.bookmark,
                }
            })
            .collect();

        let page_count = pages.len();
        let is_webtoon_hint = (page_count > 0 && tall_count.saturating_mul(2) >= page_count)
            || manga_indicates_webtoon(&manifest.comic_info);

        let entry = finalize_manifest_entry(ComicManifestResponse {
            book_id,
            format: fmt_upper,
            page_count,
            pages,
            comic_info: manifest.comic_info,
            reading_direction: manifest.reading_direction,
            is_webtoon_hint,
            series_nav,
        })?;
        state.comic_manifests.insert(cache_key, entry.clone());
        entry
    };

    if etag_matches(&headers, &cached.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        attach_manifest_headers(&mut resp, &cached.etag);
        return Ok(resp);
    }

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )
        .body(shared_bytes_body(&cached.json_bytes))
        .map_err(|e| ApiError::internal(e.to_string()))?;
    attach_manifest_headers(&mut resp, &cached.etag);
    Ok(resp)
}

/// `GET /api/books/{id}/comic/pages/{index}` — extracts a comic page and optionally applies
/// border auto-crop (`crop=1`), wide-page split (`split=left|right`), and thumbnail resize (`thumb=1`).
pub async fn api_comic_page(
    State(state): State<AppState>,
    AxumPath((book_id, page_index)): AxumPath<(i64, usize)>,
    Query(query): Query<ComicPageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let thumb = parse_bool_flag(query.thumb.as_deref(), "thumb")?;
    let crop = parse_bool_flag(query.crop.as_deref(), "crop")?;
    let split = parse_split_mode(query.split.as_deref())?;

    let library = state.current_library().await;
    let book = library.get_book(book_id).await?;
    let (fmt_upper, safe_path) = find_comic_format(library.root(), &book)?;

    let meta = tokio::fs::metadata(&safe_path)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let size = meta.len();
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));

    let etag = compute_page_etag(
        book_id,
        page_index,
        thumb,
        crop,
        split,
        &fmt_upper,
        size,
        mtime_secs,
        mtime_nanos,
    );

    if etag_matches(&headers, &etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        attach_comic_headers(&mut resp, &etag);
        return Ok(resp);
    }

    let (out_bytes, out_mime) = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, String), ApiError> {
        let (mime, raw_bytes) =
            extract_comic_page(&safe_path, page_index).map_err(map_comic_format_err)?;
        transform_comic_page(raw_bytes, mime, crop, split, thumb)
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))??;

    let mut resp = (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&out_mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
        )],
        out_bytes,
    )
        .into_response();
    attach_comic_headers(&mut resp, &etag);
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use genesis_db::{Library, NewBook};
    use genesis_formats::write_cbz_bytes;
    use image::{ImageFormat, RgbaImage};
    use tempfile::TempDir;
    use tower::ServiceExt as _;

    use crate::build_router;

    #[test]
    fn comic_manifest_cache_evicts_lru() {
        let cache = ComicManifestCache::new(2);
        let make = |id: i64| {
            let key = (PathBuf::from(format!("/lib/{id}.cbz")), 10, 1);
            let manifest = ComicManifestResponse {
                book_id: id,
                format: "CBZ".into(),
                page_count: 0,
                pages: Vec::new(),
                comic_info: ComicInfoMetadata::default(),
                reading_direction: "ltr".into(),
                is_webtoon_hint: false,
                series_nav: None,
            };
            (key, finalize_manifest_entry(manifest).ok().expect("finalize"))
        };

        let (k1, v1) = make(1);
        let (k2, v2) = make(2);
        let (k3, v3) = make(3);
        cache.insert(k1.clone(), v1);
        cache.insert(k2.clone(), v2);
        assert!(cache.get(&k1).is_some());
        cache.insert(k3.clone(), v3);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());
    }

    #[tokio::test]
    async fn comic_manifest_caches_and_returns_304_with_cache_control() {
        let tmp = TempDir::new().expect("tempdir");
        let lib = Library::create(tmp.path().join("lib")).await.expect("lib");
        let img = RgbaImage::from_pixel(16, 24, Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .expect("png");
        let cbz_path = tmp.path().join("issue.cbz");
        let bytes = write_cbz_bytes(&[("001.png", png.as_slice())], None).expect("cbz");
        std::fs::write(&cbz_path, bytes).expect("write cbz");
        let mut new_book = NewBook::new("Issue 1");
        new_book.format_files = vec![cbz_path];
        let book = lib.add_book(new_book).await.expect("add book");

        let state = AppState::new(lib, "Comic Cache");
        let router = build_router(state.clone());
        let uri = format!("/api/books/{}/comic/manifest", book.id);

        let resp1 = router
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .expect("manifest 1");
        assert_eq!(resp1.status(), StatusCode::OK);
        assert_eq!(state.comic_manifests.len(), 1);
        let etag = resp1
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag")
            .to_string();
        assert_eq!(
            resp1
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=3600")
        );

        let resp2 = router
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("manifest 304");
        assert_eq!(resp2.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            resp2.headers().get(header::ETAG).and_then(|v| v.to_str().ok()),
            Some(etag.as_str())
        );
        assert_eq!(
            resp2
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=3600")
        );
        let body = to_bytes(resp2.into_body(), 1024).await.expect("body");
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn comic_manifest_populates_prev_and_next_volume_labels() {
        let tmp = TempDir::new().expect("tempdir");
        let lib = Library::create(tmp.path().join("lib")).await.expect("lib");
        let img = RgbaImage::from_pixel(16, 24, Rgba([40, 50, 60, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .expect("png");
        let bytes = write_cbz_bytes(&[("001.png", png.as_slice())], None).expect("cbz");

        let add_vol = |name: &str, title: &str, series_index: f64| {
            let path = tmp.path().join(name);
            std::fs::write(&path, &bytes).expect("write cbz");
            let mut nb = NewBook::new(title);
            nb.series = Some("Starlight Chronicles".to_string());
            nb.series_index = Some(series_index);
            nb.format_files = vec![path];
            nb
        };

        let v0 = lib
            .add_book(add_vol("v0.cbz", "Prologue Special", 0.0))
            .await
            .expect("v0");
        let v1 = lib
            .add_book(add_vol("v1.cbz", "Starlight 1", 1.0))
            .await
            .expect("v1");
        let v2 = lib
            .add_book(add_vol("v2.cbz", "Starlight 2", 2.0))
            .await
            .expect("v2");

        let router = build_router(AppState::new(lib, "Series Nav Labels"));

        let fetch_nav = |id: i64| {
            let r = router.clone();
            async move {
                let resp = r
                    .oneshot(
                        Request::builder()
                            .uri(format!("/api/books/{id}/comic/manifest"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .expect("manifest");
                assert_eq!(resp.status(), StatusCode::OK);
                let raw = to_bytes(resp.into_body(), 1024 * 64).await.expect("body");
                let parsed: ComicManifestResponse =
                    serde_json::from_slice(&raw).expect("parse manifest");
                parsed.series_nav.expect("series_nav")
            }
        };

        let n0 = fetch_nav(v0.id).await;
        assert_eq!(n0.prev_book_id, None);
        assert_eq!(n0.prev_volume_label, None);
        assert_eq!(n0.next_book_id, Some(v1.id));
        assert_eq!(n0.next_volume_label.as_deref(), Some("Vol. 1"));

        let n1 = fetch_nav(v1.id).await;
        assert_eq!(n1.prev_book_id, Some(v0.id));
        assert_eq!(n1.prev_volume_label.as_deref(), Some("Prologue Special"));
        assert_eq!(n1.volume_label, "Vol. 1");
        assert_eq!(n1.next_book_id, Some(v2.id));
        assert_eq!(n1.next_volume_label.as_deref(), Some("Vol. 2"));

        let n2 = fetch_nav(v2.id).await;
        assert_eq!(n2.prev_book_id, Some(v1.id));
        assert_eq!(n2.prev_volume_label.as_deref(), Some("Vol. 1"));
        assert_eq!(n2.next_book_id, None);
        assert_eq!(n2.next_volume_label, None);
    }
}
