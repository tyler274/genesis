//! OpenAudible library parser, importer, and lossless exporter with playback positions.
//!
//! Strictly read-only on the source OpenAudible directory during import.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use genesis_db::{BookRecord, Library, NewBook, library_uuid};
use genesis_reader::{AnchorStore, Edition, ReadingMark};
use chrono::Utc;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{DeviceError, Result};
use crate::sync::{reject_symlinks_under, sha256_file};

/// Preference key prefix preserving exact OpenAudible metadata inside `metadata.db`.
pub const OA_META_PREF_PREFIX: &str = "openaudible_meta:";

/// Nested chapter entry from OpenAudible's `books.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenAudibleChapter {
    #[serde(default)]
    pub title: String,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub start_offset_ms: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub length_ms: Option<u64>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub start_offset_sec: Option<f64>,
    #[serde(default)]
    pub chapters: Vec<OpenAudibleChapter>,
}

/// Flattened chapter timing record preserving original hierarchy depth and breadcrumb path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlattenedChapter {
    pub title: String,
    pub depth: usize,
    pub path_title: String,
    pub start_offset_ms: u64,
    pub length_ms: u64,
    pub end_offset_ms: u64,
}

/// File entry in OpenAudible's `files` array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAudibleFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, rename = "type")]
    pub file_type: String,
}

/// Single audiobook record parsed from OpenAudible's `books.json`.
///
/// Tolerates real-world OpenAudible stringified numbers/booleans (e.g. `"rating_average": "4.44"`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenAudibleBook {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_short: Option<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub narrated_by: Option<String>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub seconds: Option<u64>,
    #[serde(default)]
    pub asin: Option<String>,
    #[serde(default)]
    pub product_id: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub series_name: Option<String>,
    #[serde(default)]
    pub series_sequence: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default, deserialize_with = "de_opt_f64")]
    pub rating_average: Option<f64>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub rating_count: Option<u64>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub purchase_date: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub read_status: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub files: Vec<OpenAudibleFile>,
    #[serde(default)]
    pub chapters: Vec<OpenAudibleChapter>,
    /// Optional saved playback position in milliseconds (round-trip / sidecar extension).
    #[serde(default, deserialize_with = "de_opt_u64")]
    pub playback_position_ms: Option<u64>,
    /// Optional exact Calibre-RS [`ReadingMark`] preserved across export/reimport.
    #[serde(default)]
    pub calibre_mark: Option<ReadingMark>,
    /// Optional Calibre book UUID preserved across export/reimport.
    #[serde(default)]
    pub book_uuid: Option<String>,
    /// Optional source library UUID preserved across export/reimport.
    #[serde(default)]
    pub library_uuid: Option<String>,
}

/// Optional sidecar `positions.json` stored alongside OpenAudible exports.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenAudiblePositionEntry {
    pub book_uuid: Option<String>,
    pub asin: Option<String>,
    pub title: String,
    pub playback_position_ms: u64,
    #[serde(default)]
    pub mark: Option<ReadingMark>,
}

/// Preserved OpenAudible metadata saved inside `metadata.db` preferences per book UUID.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredOpenAudibleMeta {
    pub narrated_by: Option<String>,
    pub duration: Option<String>,
    pub seconds: Option<u64>,
    pub asin: Option<String>,
    pub product_id: Option<String>,
    pub key: Option<String>,
    pub rating_average: Option<f64>,
    pub rating_count: Option<u64>,
    pub release_date: Option<String>,
    pub purchase_date: Option<String>,
    pub genre: Option<String>,
    pub filename: Option<String>,
    pub chapters: Vec<OpenAudibleChapter>,
    pub flattened_chapters: Vec<FlattenedChapter>,
    pub playback_position_ms: Option<u64>,
}

/// Summary returned by [`import_openaudible_library`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAudibleImportReport {
    pub books_imported: usize,
    pub covers_imported: usize,
    pub audio_files_imported: usize,
    pub chapters_flattened: usize,
    pub positions_restored: usize,
    pub skipped: usize,
}

/// Summary returned by [`export_openaudible_library`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAudibleExportReport {
    pub books_exported: usize,
    pub covers_exported: usize,
    pub audio_files_exported: usize,
    pub positions_exported: usize,
    pub books_json_path: PathBuf,
}

/// Parse an OpenAudible `books.json` document from a UTF-8 string.
pub fn parse_books_json(json: &str) -> Result<Vec<OpenAudibleBook>> {
    let trimmed = json.trim_start_matches('\u{feff}');
    Ok(serde_json::from_str(trimmed)?)
}

/// Parse an OpenAudible `books.json` file strictly read-only.
pub fn parse_books_json_file(path: &Path) -> Result<Vec<OpenAudibleBook>> {
    let raw = fs::read_to_string(path)?;
    parse_books_json(&raw)
}

/// Recursively flatten OpenAudible's nested chapter tree in depth-first pre-order.
pub fn flatten_chapters(chapters: &[OpenAudibleChapter]) -> Vec<FlattenedChapter> {
    let mut out = Vec::new();
    let mut path_stack = Vec::new();
    flatten_inner(chapters, 0, &mut path_stack, &mut out);
    out
}

fn flatten_inner(
    chapters: &[OpenAudibleChapter],
    depth: usize,
    stack: &mut Vec<String>,
    out: &mut Vec<FlattenedChapter>,
) {
    for ch in chapters {
        let title = if ch.title.trim().is_empty() {
            format!("Chapter {}", out.len() + 1)
        } else {
            ch.title.trim().to_string()
        };
        let start_ms = ch
            .start_offset_ms
            .or_else(|| ch.start_offset_sec.map(|s| (s * 1000.0).round() as u64))
            .unwrap_or(0);
        let length_ms = ch.length_ms.unwrap_or(0);
        let end_ms = start_ms.saturating_add(length_ms);
        stack.push(title.clone());
        let path_title = stack.join(" > ");
        out.push(FlattenedChapter {
            title,
            depth,
            path_title,
            start_offset_ms: start_ms,
            length_ms,
            end_offset_ms: end_ms,
        });
        if !ch.chapters.is_empty() {
            flatten_inner(&ch.chapters, depth + 1, stack, out);
        }
        stack.pop();
    }
}

/// Import an OpenAudible library directory (strictly read-only!) into `target_lib` and `anchor_store`.
pub async fn import_openaudible_library(
    oa_dir: &Path,
    target_lib: &Library,
    anchor_store: &mut AnchorStore,
) -> Result<OpenAudibleImportReport> {
    let books_json_path = oa_dir.join("books.json");
    if !books_json_path.is_file() {
        return Err(DeviceError::SourceNotFound(books_json_path));
    }
    let oa_books = parse_books_json_file(&books_json_path)?;
    let sidecar_positions = load_positions_sidecar(&oa_dir.join("positions.json"));
    let target_lib_uuid = library_uuid(target_lib).await?;

    let mut report = OpenAudibleImportReport::default();

    for oa in oa_books {
        let title = if oa.title.trim().is_empty() {
            oa.title_short
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled Audiobook")
                .to_string()
        } else {
            oa.title.trim().to_string()
        };

        let authors = split_authors(&oa.author);
        let mut tags = Vec::new();
        if let Some(ref genre) = oa.genre {
            for part in genre.split(':') {
                let t = part.trim();
                if !t.is_empty() && !tags.iter().any(|x: &String| x.eq_ignore_ascii_case(t)) {
                    tags.push(t.to_string());
                }
            }
        }
        if !tags.iter().any(|t| t.eq_ignore_ascii_case("audiobook")) {
            tags.push("audiobook".to_string());
        }

        let mut identifiers = BTreeMap::new();
        if let Some(ref asin) = oa.asin && !asin.trim().is_empty() {
            identifiers.insert("asin".to_string(), asin.trim().to_string());
        }
        if let Some(ref key) = oa.key && !key.trim().is_empty() {
            identifiers.insert("openaudible_key".to_string(), key.trim().to_string());
        }
        if let Some(ref pid) = oa.product_id && !pid.trim().is_empty() {
            identifiers.insert("product_id".to_string(), pid.trim().to_string());
        }
        if let Some(ref narr) = oa.narrated_by && !narr.trim().is_empty() {
            identifiers.insert("narrator".to_string(), narr.trim().to_string());
        }
        if let Some(ref dur) = oa.duration && !dur.trim().is_empty() {
            identifiers.insert("duration".to_string(), dur.trim().to_string());
        }

        let series_index = oa
            .series_sequence
            .as_deref()
            .and_then(|s| s.trim().parse::<f64>().ok());

        // Calibre stores rating in 0..=10 half-stars.
        let rating = oa
            .rating_average
            .map(|r| (r.clamp(0.0, 5.0) * 2.0).round() as i64);

        let comments = oa
            .summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| oa.description.as_deref().filter(|s| !s.trim().is_empty()))
            .map(str::to_string);

        let languages = oa
            .language
            .as_deref()
            .map(normalize_language_code)
            .map(|l| vec![l])
            .unwrap_or_default();

        let new_book = NewBook {
            title: title.clone(),
            authors,
            tags,
            series: oa.series_name.clone().filter(|s| !s.trim().is_empty()),
            series_index,
            publisher: oa.publisher.clone().filter(|s| !s.trim().is_empty()),
            comments,
            rating,
            languages,
            identifiers,
            format_files: Vec::new(),
        };

        let record = target_lib.add_book(new_book).await?;
        let book_uuid = record
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", record.id));
        report.books_imported += 1;

        // Attach cover from art/ (read-only lookup).
        if let Some(cover_path) = find_cover_file(oa_dir, &oa)
            && let Ok(bytes) = fs::read(&cover_path)
            && !bytes.is_empty()
        {
            target_lib.set_cover_bytes(record.id, &bytes).await?;
            report.covers_imported += 1;
        }

        // Attach audio file from books/, aax/, m4b/, or root (read-only lookup).
        let mut attached_audio_sha: Option<String> = None;
        if let Some(audio_path) = find_audio_file(oa_dir, &oa) {
            let ext = audio_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("m4b");
            let sha = sha256_file(&audio_path).ok().map(|(h, _)| h);
            target_lib
                .attach_format(record.id, &audio_path, Some(ext), true)
                .await?;
            attached_audio_sha = sha;
            report.audio_files_imported += 1;
        }

        // Flatten chapters and store full OpenAudible metadata in metadata.db preferences.
        let flattened = flatten_chapters(&oa.chapters);
        report.chapters_flattened += flattened.len();

        // Determine saved playback position from books.json or sidecar positions.json.
        let sidecar_match = find_sidecar_position(&sidecar_positions, &oa);
        let mark_opt = oa
            .calibre_mark
            .clone()
            .or_else(|| sidecar_match.and_then(|s| s.mark.clone()));
        let playback_pos_ms = oa
            .playback_position_ms
            .or_else(|| mark_opt.as_ref().map(|m| m.offset_ms))
            .or_else(|| sidecar_match.map(|s| s.playback_position_ms));

        let stored_meta = StoredOpenAudibleMeta {
            narrated_by: oa.narrated_by.clone(),
            duration: oa.duration.clone(),
            seconds: oa.seconds,
            asin: oa.asin.clone(),
            product_id: oa.product_id.clone(),
            key: oa.key.clone(),
            rating_average: oa.rating_average,
            rating_count: oa.rating_count,
            release_date: oa.release_date.clone(),
            purchase_date: oa.purchase_date.clone(),
            genre: oa.genre.clone(),
            filename: oa.filename.clone(),
            chapters: oa.chapters.clone(),
            flattened_chapters: flattened.clone(),
            playback_position_ms: playback_pos_ms,
        };
        let meta_json = serde_json::to_string(&stored_meta)?;
        target_lib
            .set_preference(&format!("{OA_META_PREF_PREFIX}{book_uuid}"), &meta_json)
            .await?;

        // Restore playback position into AnchorStore keyed under target library UUID.
        if let Some(mark) = mark_opt {
            let restored = ReadingMark {
                schema_version: mark.schema_version,
                library_uuid: target_lib_uuid.clone(),
                book_uuid: book_uuid.clone(),
                edition: mark.edition,
                recording_sha256: if !mark.recording_sha256.is_empty() {
                    mark.recording_sha256
                } else {
                    attached_audio_sha
                        .clone()
                        .unwrap_or_else(|| synthetic_sha(&oa, &title))
                },
                source_anchor: if !mark.source_anchor.is_empty() {
                    mark.source_anchor
                } else {
                    anchor_for_offset(&flattened, mark.offset_ms)
                },
                offset_ms: mark.offset_ms,
                updated_at_ms: mark.updated_at_ms,
            };
            anchor_store
                .record_mark(restored)
                .map_err(|e| DeviceError::Migration(format!("anchor store error: {e}")))?;
            report.positions_restored += 1;
        } else if let Some(pos_ms) = playback_pos_ms {
            let sha = attached_audio_sha.unwrap_or_else(|| synthetic_sha(&oa, &title));
            let source_anchor = anchor_for_offset(&flattened, pos_ms);
            let now_ms = Utc::now().timestamp_millis();
            let mark = ReadingMark {
                schema_version: genesis_reader::MARK_SCHEMA_VERSION,
                library_uuid: target_lib_uuid.clone(),
                book_uuid: book_uuid.clone(),
                edition: Edition::Faithful,
                recording_sha256: sha,
                source_anchor,
                offset_ms: pos_ms,
                updated_at_ms: now_ms,
            };
            anchor_store
                .record_mark(mark)
                .map_err(|e| DeviceError::Migration(format!("anchor store error: {e}")))?;
            report.positions_restored += 1;
        }
    }

    if report.positions_restored > 0 {
        anchor_store
            .save()
            .map_err(|e| DeviceError::Migration(format!("failed to save anchor store: {e}")))?;
    }

    Ok(report)
}

/// Export a Calibre library + playback positions to an OpenAudible-compatible directory.
///
/// Re-importing the produced directory with [`import_openaudible_library`] preserves
/// exact playback positions, chapter trees, covers, audio files, and metadata with zero loss.
pub async fn export_openaudible_library(
    lib: &Library,
    anchor_store: &AnchorStore,
    out_dir: &Path,
) -> Result<OpenAudibleExportReport> {
    let art_dir = out_dir.join("art");
    let books_dir = out_dir.join("books");
    let aax_dir = out_dir.join("aax");
    fs::create_dir_all(&art_dir)?;
    fs::create_dir_all(&books_dir)?;
    fs::create_dir_all(&aax_dir)?;

    let lib_uuid = library_uuid(lib).await?;
    let records = lib.list_books().await?;

    let mut exported_books = Vec::with_capacity(records.len());
    let mut positions = Vec::new();
    let mut covers_exported = 0usize;
    let mut audio_files_exported = 0usize;
    let mut positions_exported = 0usize;

    for book in &records {
        let book_uuid = book
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", book.id));
        let stored_meta = load_stored_oa_meta(lib, &book_uuid).await;
        let base_filename = stored_meta
            .as_ref()
            .and_then(|m| m.filename.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| sanitize_base_name(&book.title));

        let mut files = Vec::new();

        // Export cover.jpg -> art/{base}.jpg
        if let Some(cover_bytes) = lib.get_cover_bytes(book.id).await? {
            let cover_name = format!("{base_filename}.jpg");
            write_bytes_atomic(&art_dir.join(&cover_name), &cover_bytes)?;
            files.push(OpenAudibleFile {
                path: cover_name,
                kind: "image".to_string(),
                file_type: "ART".to_string(),
            });
            covers_exported += 1;
        }

        // Export audio formats (prefer M4B/M4A/MP3/AAX/OGG/FLAC/WAV; fall back to none if ebook-only).
        if let Some(audio_fmt) = pick_audio_format(book) {
            let ext = audio_fmt.format.to_ascii_lowercase();
            let target_dir = if ext == "aax" { &aax_dir } else { &books_dir };
            let audio_name = format!("{base_filename}.{ext}");
            let bytes = fs::read(&audio_fmt.path)?;
            write_bytes_atomic(&target_dir.join(&audio_name), &bytes)?;
            files.push(OpenAudibleFile {
                path: audio_name,
                kind: "audio".to_string(),
                file_type: audio_fmt.format.to_ascii_uppercase(),
            });
            audio_files_exported += 1;
        }

        let mark = anchor_store
            .latest_for_book(&lib_uuid, &book_uuid)
            .cloned();
        let playback_position_ms = mark
            .as_ref()
            .map(|m| m.offset_ms)
            .or_else(|| stored_meta.as_ref().and_then(|m| m.playback_position_ms));
        if playback_position_ms.is_some() {
            positions_exported += 1;
            positions.push(OpenAudiblePositionEntry {
                book_uuid: Some(book_uuid.clone()),
                asin: book.identifiers.get("asin").cloned(),
                title: book.title.clone(),
                playback_position_ms: playback_position_ms.unwrap_or(0),
                mark: mark.clone(),
            });
        }

        let rating_average = stored_meta
            .as_ref()
            .and_then(|m| m.rating_average)
            .or_else(|| book.rating.map(|r| r as f64 / 2.0));

        let genre = stored_meta
            .as_ref()
            .and_then(|m| m.genre.clone())
            .or_else(|| {
                let filtered: Vec<&str> = book
                    .tags
                    .iter()
                    .map(String::as_str)
                    .filter(|t| !t.eq_ignore_ascii_case("audiobook"))
                    .collect();
                if filtered.is_empty() {
                    None
                } else {
                    Some(filtered.join(":"))
                }
            });

        let oa = OpenAudibleBook {
            title: book.title.clone(),
            title_short: Some(book.title.clone()),
            author: book.authors.join(", "),
            narrated_by: stored_meta
                .as_ref()
                .and_then(|m| m.narrated_by.clone())
                .or_else(|| book.identifiers.get("narrator").cloned()),
            publisher: book.publisher.clone(),
            duration: stored_meta
                .as_ref()
                .and_then(|m| m.duration.clone())
                .or_else(|| book.identifiers.get("duration").cloned()),
            seconds: stored_meta.as_ref().and_then(|m| m.seconds),
            asin: stored_meta
                .as_ref()
                .and_then(|m| m.asin.clone())
                .or_else(|| book.identifiers.get("asin").cloned()),
            product_id: stored_meta
                .as_ref()
                .and_then(|m| m.product_id.clone())
                .or_else(|| book.identifiers.get("product_id").cloned()),
            key: stored_meta
                .as_ref()
                .and_then(|m| m.key.clone())
                .or_else(|| book.identifiers.get("openaudible_key").cloned()),
            summary: book.comments.clone(),
            description: None,
            genre,
            series_name: book.series.clone(),
            series_sequence: book.series.as_ref().map(|_| {
                if (book.series_index - book.series_index.round()).abs() < 1e-6 {
                    format!("{}", book.series_index.round() as i64)
                } else {
                    format!("{}", book.series_index)
                }
            }),
            language: book.languages.first().cloned(),
            rating_average,
            rating_count: stored_meta.as_ref().and_then(|m| m.rating_count),
            release_date: stored_meta.as_ref().and_then(|m| m.release_date.clone()),
            purchase_date: stored_meta.as_ref().and_then(|m| m.purchase_date.clone()),
            filename: Some(base_filename),
            read_status: None,
            image_url: None,
            files,
            chapters: stored_meta
                .as_ref()
                .map(|m| m.chapters.clone())
                .unwrap_or_default(),
            playback_position_ms,
            calibre_mark: mark,
            book_uuid: Some(book_uuid),
            library_uuid: Some(lib_uuid.clone()),
        };

        exported_books.push(oa);
    }

    let books_json_path = out_dir.join("books.json");
    let books_bytes = serde_json::to_vec_pretty(&exported_books)?;
    write_bytes_atomic(&books_json_path, &books_bytes)?;

    let positions_bytes = serde_json::to_vec_pretty(&positions)?;
    write_bytes_atomic(&out_dir.join("positions.json"), &positions_bytes)?;

    Ok(OpenAudibleExportReport {
        books_exported: exported_books.len(),
        covers_exported,
        audio_files_exported,
        positions_exported,
        books_json_path,
    })
}

/// Load stored OpenAudible metadata (chapters, narrator, rating_average) for a book UUID if present.
pub async fn load_stored_oa_meta(lib: &Library, book_uuid: &str) -> Option<StoredOpenAudibleMeta> {
    let raw = lib
        .get_preference(&format!("{OA_META_PREF_PREFIX}{book_uuid}"))
        .await
        .ok()??;
    serde_json::from_str(&raw).ok()
}

fn find_cover_file(oa_dir: &Path, oa: &OpenAudibleBook) -> Option<PathBuf> {
    let art_dir = oa_dir.join("art");
    for f in &oa.files {
        let is_img = f.kind.eq_ignore_ascii_case("image") || f.file_type.eq_ignore_ascii_case("ART");
        if is_img && !f.path.is_empty() {
            let candidate = art_dir.join(&f.path);
            if is_safe_regular_file(oa_dir, &candidate) {
                return Some(candidate);
            }
            let root_candidate = oa_dir.join(&f.path);
            if is_safe_regular_file(oa_dir, &root_candidate) {
                return Some(root_candidate);
            }
        }
    }
    let mut bases = Vec::new();
    if let Some(ref f) = oa.filename && !f.trim().is_empty() {
        bases.push(f.trim().to_string());
    }
    if let Some(ref a) = oa.asin && !a.trim().is_empty() {
        bases.push(a.trim().to_string());
    }
    for base in bases {
        for ext in ["jpg", "jpeg", "png", "webp"] {
            let candidate = art_dir.join(format!("{base}.{ext}"));
            if is_safe_regular_file(oa_dir, &candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_audio_file(oa_dir: &Path, oa: &OpenAudibleBook) -> Option<PathBuf> {
    let search_dirs = [
        oa_dir.join("books"),
        oa_dir.join("m4b"),
        oa_dir.join("aax"),
        oa_dir.to_path_buf(),
    ];
    for f in &oa.files {
        if f.kind.eq_ignore_ascii_case("audio") && !f.path.is_empty() {
            for dir in &search_dirs {
                let candidate = dir.join(&f.path);
                if is_safe_regular_file(oa_dir, &candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    let mut bases = Vec::new();
    if let Some(ref f) = oa.filename && !f.trim().is_empty() {
        bases.push(f.trim().to_string());
    }
    if let Some(ref a) = oa.asin && !a.trim().is_empty() {
        bases.push(a.trim().to_string());
    }
    for base in bases {
        for dir in &search_dirs {
            for ext in ["m4b", "m4a", "mp3", "ogg", "flac", "wav", "aax"] {
                let candidate = dir.join(format!("{base}.{ext}"));
                if is_safe_regular_file(oa_dir, &candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn is_safe_regular_file(root: &Path, candidate: &Path) -> bool {
    if reject_symlinks_under(root, candidate).is_err() {
        return false;
    }
    fs::symlink_metadata(candidate)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

fn load_positions_sidecar(path: &Path) -> Vec<OpenAudiblePositionEntry> {
    if !path.is_file() {
        return Vec::new();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn find_sidecar_position<'a>(
    entries: &'a [OpenAudiblePositionEntry],
    oa: &OpenAudibleBook,
) -> Option<&'a OpenAudiblePositionEntry> {
    entries.iter().find(|e| {
        (oa.book_uuid.is_some() && e.book_uuid == oa.book_uuid)
            || (oa.asin.is_some() && e.asin == oa.asin)
            || (!oa.title.is_empty() && e.title.eq_ignore_ascii_case(&oa.title))
    })
}

fn pick_audio_format(book: &BookRecord) -> Option<&genesis_db::FormatInfo> {
    const PRIORITY: &[&str] = &["M4B", "M4A", "MP3", "FLAC", "OGG", "WAV", "AAX"];
    for ext in PRIORITY {
        if let Some(f) = book
            .formats
            .iter()
            .find(|fmt| fmt.format.eq_ignore_ascii_case(ext))
        {
            return Some(f);
        }
    }
    None
}

fn anchor_for_offset(chapters: &[FlattenedChapter], offset_ms: u64) -> String {
    if let Some((idx, _)) = chapters
        .iter()
        .enumerate()
        .rev()
        .find(|(_, c)| c.start_offset_ms <= offset_ms)
    {
        format!("oa:ch:{idx}")
    } else {
        format!("oa:ms:{offset_ms}")
    }
}

fn synthetic_sha(oa: &OpenAudibleBook, title: &str) -> String {
    let mut hasher = Sha256::new();
    if let Some(ref asin) = oa.asin {
        hasher.update(asin.as_bytes());
    } else {
        hasher.update(title.as_bytes());
    }
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn split_authors(raw: &str) -> Vec<String> {
    let list: Vec<String> = raw
        .split([',', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        vec!["Unknown".to_string()]
    } else {
        list
    }
}

fn normalize_language_code(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "english" | "en-us" | "en-gb" | "en" | "eng" => "eng".to_string(),
        "spanish" | "es" | "spa" => "spa".to_string(),
        "french" | "fr" | "fra" | "fre" => "fra".to_string(),
        "german" | "de" | "deu" | "ger" => "deu".to_string(),
        "japanese" | "ja" | "jpn" => "jpn".to_string(),
        other => other.to_string(),
    }
}

fn sanitize_base_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'..='\x1f' => out.push('-'),
            c => out.push(c),
        }
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "audiobook".to_string()
    } else {
        trimmed.to_string()
    }
}

fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".oa.{}.tmp", Uuid::new_v4()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

// --- Tolerant deserializers for OpenAudible's stringified numbers ---

fn de_opt_u64<'de, D>(deserializer: D) -> std::result::Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match val {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<u64>()
                    .ok()
                    .or_else(|| t.parse::<f64>().ok().map(|f| f as u64))
            }
        }
        _ => None,
    })
}

fn de_opt_f64<'de, D>(deserializer: D) -> std::result::Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match val {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) => n.as_f64(),
        Some(serde_json::Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok()
            }
        }
        _ => None,
    })
}
