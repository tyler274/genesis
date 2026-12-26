//! Mihon / Tachiyomi Local Source scanner, `details.json` parser, CBZ chapter
//! packer, and portable backup bundle schema types.
//!
//! All filesystem scanning strictly canonicalizes the source root and rejects
//! symlinks or paths that escape the root directory.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{FormatError, Result};
use crate::formats::BookFormat;
use crate::formats::comics::{ComicInfoMetadata, natural_cmp};
use crate::writers::cbz::{write_cbz_bytes, write_cbz_file};

/// Current schema version for [`MihonBackupBundle`].
pub const MIHON_BACKUP_SCHEMA_VERSION: u32 = 1;

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
const COVER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp"];
const ARCHIVE_EXTENSIONS: &[&str] = &["cbz", "cbt", "cbr", "cb7"];

// ---------------------------------------------------------------------------
// Mihon series status & details.json
// ---------------------------------------------------------------------------

/// Publication status enum matching Mihon / Tachiyomi `details.json` codes `0..=6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MihonSeriesStatus {
    #[default]
    Unknown = 0,
    Ongoing = 1,
    Completed = 2,
    Licensed = 3,
    PublishingFinished = 4,
    Cancelled = 5,
    OnHiatus = 6,
}

impl MihonSeriesStatus {
    /// Maps a numeric Mihon status code (`0..=6`), defaulting unrecognized values to [`Self::Unknown`].
    pub fn from_code(code: u64) -> Self {
        match code {
            1 => Self::Ongoing,
            2 => Self::Completed,
            3 => Self::Licensed,
            4 => Self::PublishingFinished,
            5 => Self::Cancelled,
            6 => Self::OnHiatus,
            _ => Self::Unknown,
        }
    }

    /// Returns the numeric Mihon status code (`0..=6`).
    pub fn as_code(self) -> u8 {
        self as u8
    }

    /// Returns the canonical lowercase status label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Ongoing => "ongoing",
            Self::Completed => "completed",
            Self::Licensed => "licensed",
            Self::PublishingFinished => "publishing_finished",
            Self::Cancelled => "cancelled",
            Self::OnHiatus => "on_hiatus",
        }
    }

    /// Parses either a numeric string (`"0"`..`"6"`) or a status name, defaulting to [`Self::Unknown`].
    pub fn from_str_or_code(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Ok(code) = trimmed.parse::<u64>() {
            return Self::from_code(code);
        }
        match trimmed.to_ascii_lowercase().replace([' ', '-'], "_").as_str() {
            "ongoing" => Self::Ongoing,
            "completed" => Self::Completed,
            "licensed" => Self::Licensed,
            "publishing_finished" | "publishingfinished" => Self::PublishingFinished,
            "cancelled" | "canceled" => Self::Cancelled,
            "on_hiatus" | "onhiatus" => Self::OnHiatus,
            _ => Self::Unknown,
        }
    }
}

impl Serialize for MihonSeriesStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MihonSeriesStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        let status = match value {
            serde_json::Value::String(s) => Self::from_str_or_code(&s),
            serde_json::Value::Number(n) => n.as_u64().map(Self::from_code).unwrap_or_default(),
            _ => Self::Unknown,
        };
        Ok(status)
    }
}

fn deserialize_status<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<MihonSeriesStatus, D::Error> {
    MihonSeriesStatus::deserialize(deserializer)
}

fn deserialize_genres<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let genres = match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
            .collect(),
        serde_json::Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    Ok(genres)
}

/// Parsed Mihon Local Source `details.json` metadata record.
///
/// Extra keys commonly emitted by Mihon (such as `"_status values"`) are
/// silently ignored. Invalid JSON syntax returns [`FormatError::Json`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonDetailsJson {
    pub title: Option<String>,
    pub author: Option<String>,
    pub artist: Option<String>,
    pub description: Option<String>,
    #[serde(deserialize_with = "deserialize_genres")]
    pub genre: Vec<String>,
    #[serde(deserialize_with = "deserialize_status")]
    pub status: MihonSeriesStatus,
}

/// Parses a Mihon Local Source `details.json` string into [`MihonDetailsJson`].
///
/// Lenient on missing fields, unrecognized status values, and extra keys
/// (e.g. `"_status values"`). Strict on malformed JSON or non-object payloads.
pub fn parse_mihon_details_json(raw: &str) -> Result<MihonDetailsJson> {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let parsed: MihonDetailsJson = serde_json::from_str(stripped)?;
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// Natural sorting & chapter number extraction
// ---------------------------------------------------------------------------

/// Natural comparison order for chapter names and page filenames so
/// `"Ch 2"` sorts before `"Ch 10"` and `"page2.png"` before `"page10.png"`.
pub fn natural_chapter_cmp(a: &str, b: &str) -> Ordering {
    natural_cmp(a, b)
}

fn strip_archive_extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in ARCHIVE_EXTENSIONS {
        if let Some(pos) = lower.rfind(&format!(".{ext}"))
            && pos + 1 + ext.len() == name.len() {
                return &name[..pos];
            }
    }
    name
}

fn parse_finite_f32(raw: &str) -> Option<f32> {
    raw.parse::<f32>().ok().filter(|n| n.is_finite())
}

/// Extracts a chapter number from common manga/comic chapter names and archive filenames.
///
/// Examples:
/// - `"Ch. 01"` -> `Some(1.0)`
/// - `"Vol. 2 Ch. 14.5"` -> `Some(14.5)`
/// - `"Chapter 10"` -> `Some(10.0)`
/// - `"003.cbz"` -> `Some(3.0)`
pub fn extract_chapter_number(name: &str) -> Option<f32> {
    static RE_CHAPTER: OnceLock<Regex> = OnceLock::new();
    static RE_EPISODE: OnceLock<Regex> = OnceLock::new();
    static RE_HASH: OnceLock<Regex> = OnceLock::new();
    static RE_VOLUME: OnceLock<Regex> = OnceLock::new();
    static RE_NUMBER: OnceLock<Regex> = OnceLock::new();

    let stem = strip_archive_extension(name.trim());
    if stem.is_empty() {
        return None;
    }

    let re_ch = RE_CHAPTER
        .get_or_init(|| Regex::new(r"(?i)(?:^|[\s._\-\[\(])(?:chapter|chap|ch)\.?\s*(\d+(?:\.\d+)?)").expect("valid regex"));
    if let Some(caps) = re_ch.captures(stem)
        && let Some(n) = caps.get(1).and_then(|m| parse_finite_f32(m.as_str())) {
            return Some(n);
        }

    let re_ep = RE_EPISODE
        .get_or_init(|| Regex::new(r"(?i)(?:^|[\s._\-\[\(])(?:episode|ep|c)\.?\s*(\d+(?:\.\d+)?)").expect("valid regex"));
    if let Some(caps) = re_ep.captures(stem)
        && let Some(n) = caps.get(1).and_then(|m| parse_finite_f32(m.as_str())) {
            return Some(n);
        }

    let re_hash = RE_HASH.get_or_init(|| Regex::new(r"#\s*(\d+(?:\.\d+)?)").expect("valid regex"));
    if let Some(caps) = re_hash.captures(stem)
        && let Some(n) = caps.get(1).and_then(|m| parse_finite_f32(m.as_str())) {
            return Some(n);
        }

    let re_vol = RE_VOLUME
        .get_or_init(|| Regex::new(r"(?i)(?:^|[\s._\-\[\(])(?:volume|vol)\.?\s*\d+(?:\.\d+)?").expect("valid regex"));
    let without_vol = re_vol.replace_all(stem, " ");

    let re_num = RE_NUMBER.get_or_init(|| Regex::new(r"\d+(?:\.\d+)?").expect("valid regex"));
    re_num
        .find_iter(&without_vol)
        .last()
        .and_then(|m| parse_finite_f32(m.as_str()))
}

fn format_chapter_number(num: f32) -> String {
    if num.fract() == 0.0 && num.abs() < 1e7 {
        format!("{}", num as i64)
    } else {
        let s = format!("{num:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ---------------------------------------------------------------------------
// Scanned Mihon local source structures
// ---------------------------------------------------------------------------

/// A single archive or loose image-folder chapter discovered under a Mihon series directory.
#[derive(Debug, Clone, PartialEq)]
pub struct MihonScannedChapter {
    pub name: String,
    pub chapter_number: Option<f32>,
    pub source_path: PathBuf,
    pub is_archive: bool,
    pub format: Option<BookFormat>,
    pub image_paths: Vec<PathBuf>,
}

/// A single series folder discovered under a Mihon Local Source root directory.
#[derive(Debug, Clone, PartialEq)]
pub struct MihonScannedSeries {
    pub folder_name: String,
    pub dir_path: PathBuf,
    pub details: Option<MihonDetailsJson>,
    pub cover_path: Option<PathBuf>,
    pub chapters: Vec<MihonScannedChapter>,
}

fn reject_symlink_and_escape(canon_root: &Path, path: &Path) -> Result<PathBuf> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(FormatError::InvalidArgument(format!(
            "symlink rejected inside Mihon local source: {}",
            path.display()
        )));
    }
    let canon = std::fs::canonicalize(path)?;
    if !canon.starts_with(canon_root) {
        return Err(FormatError::InvalidArgument(format!(
            "path escapes Mihon local source root: {}",
            path.display()
        )));
    }
    Ok(canon)
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

fn is_image_file(path: &Path) -> bool {
    ext_lower(path).is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()))
}

fn is_cover_file(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    stem.eq_ignore_ascii_case("cover")
        && ext_lower(path).is_some_and(|e| COVER_EXTENSIONS.contains(&e.as_str()))
}

fn archive_format_for_path(path: &Path) -> Option<BookFormat> {
    let ext = ext_lower(path)?;
    if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        BookFormat::from_extension(&ext)
    } else {
        None
    }
}

fn file_name_cmp(a: &Path, b: &Path) -> Ordering {
    let na = a.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let nb = b.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    natural_chapter_cmp(na, nb)
}

/// Scans a Mihon Local Source directory (`<root>/<Series Title>/...`).
///
/// Discovers per-series `details.json`, `cover.{jpg,jpeg,png,webp}`, comic
/// archive chapters (`.cbz`/`.cbt`/`.cbr`/`.cb7`), and loose image-folder
/// chapters (`.jpg`/`.jpeg`/`.png`/`.webp`/`.gif`/`.bmp`).
///
/// # Security
/// Canonicalizes `root` and strictly rejects any symlink or path escaping `root`.
pub fn scan_mihon_local_source(root: &Path) -> Result<Vec<MihonScannedSeries>> {
    let canon_root = std::fs::canonicalize(root)?;
    if !canon_root.is_dir() {
        return Err(FormatError::InvalidArgument(format!(
            "Mihon local source root is not a directory: {}",
            root.display()
        )));
    }

    let mut series_list = Vec::new();

    for entry in std::fs::read_dir(&canon_root)? {
        let entry = entry?;
        let raw_path = entry.path();
        let canon_series = reject_symlink_and_escape(&canon_root, &raw_path)?;
        if !canon_series.is_dir() {
            continue;
        }

        let folder_name = entry.file_name().to_string_lossy().into_owned();
        let mut details: Option<MihonDetailsJson> = None;
        let mut cover_candidates: Vec<PathBuf> = Vec::new();
        let mut chapters: Vec<MihonScannedChapter> = Vec::new();

        for child in std::fs::read_dir(&canon_series)? {
            let child = child?;
            let child_raw = child.path();
            let child_canon = reject_symlink_and_escape(&canon_root, &child_raw)?;
            let child_name = child.file_name().to_string_lossy().into_owned();

            if child_canon.is_file() {
                if child_name.eq_ignore_ascii_case("details.json") {
                    let raw = std::fs::read_to_string(&child_canon)?;
                    details = Some(parse_mihon_details_json(&raw)?);
                } else if is_cover_file(&child_canon) {
                    cover_candidates.push(child_canon);
                } else if let Some(fmt) = archive_format_for_path(&child_canon) {
                    let ch_name = strip_archive_extension(&child_name).to_string();
                    chapters.push(MihonScannedChapter {
                        chapter_number: extract_chapter_number(&child_name),
                        name: ch_name,
                        source_path: child_canon,
                        is_archive: true,
                        format: Some(fmt),
                        image_paths: Vec::new(),
                    });
                }
            } else if child_canon.is_dir() {
                let mut image_paths = Vec::new();
                for page in std::fs::read_dir(&child_canon)? {
                    let page = page?;
                    let page_raw = page.path();
                    let page_canon = reject_symlink_and_escape(&canon_root, &page_raw)?;
                    if page_canon.is_file() && is_image_file(&page_canon) {
                        image_paths.push(page_canon);
                    }
                }
                if !image_paths.is_empty() {
                    image_paths.sort_by(|a, b| file_name_cmp(a, b));
                    chapters.push(MihonScannedChapter {
                        chapter_number: extract_chapter_number(&child_name),
                        name: child_name,
                        source_path: child_canon,
                        is_archive: false,
                        format: None,
                        image_paths,
                    });
                }
            }
        }

        cover_candidates.sort_by(|a, b| file_name_cmp(a, b));
        chapters.sort_by(|a, b| natural_chapter_cmp(&a.name, &b.name));

        series_list.push(MihonScannedSeries {
            folder_name,
            dir_path: canon_series,
            details,
            cover_path: cover_candidates.into_iter().next(),
            chapters,
        });
    }

    series_list.sort_by(|a, b| natural_chapter_cmp(&a.folder_name, &b.folder_name));
    Ok(series_list)
}

// ---------------------------------------------------------------------------
// CBZ chapter packer
// ---------------------------------------------------------------------------

fn non_empty_trimmed(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn build_comic_info_for_chapter(
    series: &MihonScannedSeries,
    chapter: &MihonScannedChapter,
    page_count: u32,
) -> ComicInfoMetadata {
    let details = series.details.as_ref();
    let series_title = details
        .and_then(|d| non_empty_trimmed(&d.title))
        .unwrap_or_else(|| series.folder_name.clone());
    let genre = details
        .filter(|d| !d.genre.is_empty())
        .map(|d| d.genre.join(", "));
    let notes = details
        .filter(|d| d.status != MihonSeriesStatus::Unknown)
        .map(|d| format!("Mihon status: {}", d.status.as_str()));

    ComicInfoMetadata {
        title: Some(chapter.name.clone()),
        series: Some(series_title),
        number: chapter.chapter_number.map(format_chapter_number),
        summary: details.and_then(|d| non_empty_trimmed(&d.description)),
        notes,
        writer: details.and_then(|d| non_empty_trimmed(&d.author)),
        penciller: details.and_then(|d| non_empty_trimmed(&d.artist)),
        genre,
        page_count: Some(page_count),
        ..Default::default()
    }
}

type ChapterPages = (Vec<(String, Vec<u8>)>, ComicInfoMetadata);

fn read_chapter_pages(
    series: &MihonScannedSeries,
    chapter: &MihonScannedChapter,
) -> Result<ChapterPages> {
    if chapter.is_archive {
        return Err(FormatError::InvalidArgument(format!(
            "chapter `{}` is already an archive ({})",
            chapter.name,
            chapter.source_path.display()
        )));
    }
    if chapter.image_paths.is_empty() {
        return Err(FormatError::InvalidArgument(format!(
            "loose chapter `{}` contains no image files",
            chapter.name
        )));
    }

    let mut ordered_paths = chapter.image_paths.clone();
    ordered_paths.sort_by(|a, b| file_name_cmp(a, b));

    let mut pages = Vec::with_capacity(ordered_paths.len());
    for img_path in &ordered_paths {
        let meta = std::fs::symlink_metadata(img_path)?;
        if meta.file_type().is_symlink() {
            return Err(FormatError::InvalidArgument(format!(
                "symlink rejected while packing chapter `{}`: {}",
                chapter.name,
                img_path.display()
            )));
        }
        let name = img_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                FormatError::InvalidArgument(format!(
                    "non-UTF-8 image filename: {}",
                    img_path.display()
                ))
            })?
            .to_string();
        let bytes = std::fs::read(img_path)?;
        pages.push((name, bytes));
    }

    let comic_info = build_comic_info_for_chapter(series, chapter, pages.len() as u32);
    Ok((pages, comic_info))
}

/// Packs a loose image-folder Mihon chapter into an in-memory CBZ archive with
/// an embedded `ComicInfo.xml` populated from `series.details` and chapter metadata.
pub fn pack_mihon_chapter_dir_bytes(
    series: &MihonScannedSeries,
    chapter: &MihonScannedChapter,
) -> Result<Vec<u8>> {
    let (pages, comic_info) = read_chapter_pages(series, chapter)?;
    let refs: Vec<(&str, &[u8])> = pages.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    write_cbz_bytes(&refs, Some(&comic_info))
}

/// Packs a loose image-folder Mihon chapter into a CBZ file at `out_path` with
/// an embedded `ComicInfo.xml` populated from `series.details` and chapter metadata.
pub fn pack_mihon_chapter_dir_to_cbz(
    series: &MihonScannedSeries,
    chapter: &MihonScannedChapter,
    out_path: &Path,
) -> Result<()> {
    let (pages, comic_info) = read_chapter_pages(series, chapter)?;
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    let refs: Vec<(&str, &[u8])> = pages.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    write_cbz_file(out_path, &refs, Some(&comic_info))
}

// ---------------------------------------------------------------------------
// Portable Mihon backup bundle schema types (shared with genesis-server)
// ---------------------------------------------------------------------------

/// A user-defined manga/book category entry in a [`MihonBackupBundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupCategory {
    pub id: Option<i64>,
    pub name: String,
    pub sort_order: i32,
    pub is_default: bool,
}

/// Mapping between a library book ID and a category name in a [`MihonBackupBundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupBookCategory {
    pub book_id: i64,
    pub category_name: String,
}

/// Per-chapter reading progress and bookmark state in a [`MihonBackupBundle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupChapterState {
    pub book_id: i64,
    pub is_read: bool,
    pub is_bookmarked: bool,
    pub last_page_read: i64,
    pub total_pages: i64,
    pub scanlator: Option<String>,
    pub updated_at: Option<String>,
}

/// External tracker link (e.g. AniList, MyAnimeList, MangaUpdates) in a [`MihonBackupBundle`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupTrackerLink {
    pub book_id: i64,
    pub service: String,
    pub remote_id: String,
    pub title: Option<String>,
    pub last_chapter_read: f64,
    pub total_chapters: Option<i64>,
    pub status: Option<String>,
    pub score: Option<f64>,
    pub remote_url: Option<String>,
    pub updated_at: Option<String>,
}

/// Per-book comic/manga reader preferences override in a [`MihonBackupBundle`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupReaderOverride {
    pub book_id: i64,
    pub reading_mode: Option<String>,
    pub fit_mode: Option<String>,
    pub solo_cover: Option<bool>,
    pub split_wide_pages: Option<bool>,
    pub crop_borders: Option<bool>,
    pub tap_zone_preset: Option<String>,
    pub webtoon_padding_pct: Option<u8>,
    pub webtoon_gaps: Option<bool>,
    pub background: Option<String>,
    pub settings_json: Option<serde_json::Value>,
}

/// Portable JSON backup bundle capturing Mihon categories, chapter state,
/// tracker links, and per-book reader overrides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MihonBackupBundle {
    pub schema_version: u32,
    pub exported_at: String,
    pub categories: Vec<MihonBackupCategory>,
    pub book_categories: Vec<MihonBackupBookCategory>,
    pub chapter_states: Vec<MihonBackupChapterState>,
    pub tracker_links: Vec<MihonBackupTrackerLink>,
    pub reader_overrides: Vec<MihonBackupReaderOverride>,
}

impl Default for MihonBackupBundle {
    fn default() -> Self {
        Self {
            schema_version: MIHON_BACKUP_SCHEMA_VERSION,
            exported_at: String::new(),
            categories: Vec::new(),
            book_categories: Vec::new(),
            chapter_states: Vec::new(),
            tracker_links: Vec::new(),
            reader_overrides: Vec::new(),
        }
    }
}
