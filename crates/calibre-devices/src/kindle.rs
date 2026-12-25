//! Kindle device importer/exporter: `documents/{author}/{title}.{ext}`,
//! `.sdr/calibre_position.json` reading/playback anchor sidecars, and full
//! `My Clippings.txt` parser & atomic writer.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use calibre_db::{Library, NewBook, library_uuid};
use calibre_reader::{AnchorStore, Edition, ReadingMark};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DeviceError, Result};
use crate::sync::{reject_symlinks_under, sha256_file};

/// Standard Kindle clippings record delimiter.
pub const CLIPPING_DELIMITER: &str = "==========";

/// Sidecar filename inside `{book_stem}.sdr/`.
pub const CALIBRE_POSITION_FILENAME: &str = "calibre_position.json";

/// Preference key prefix for imported Kindle clippings per book UUID.
pub const KINDLE_CLIPPINGS_PREF_PREFIX: &str = "kindle_clippings:";

/// Kind of entry in Kindle's `My Clippings.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClippingKind {
    Highlight,
    Bookmark,
    Note,
}

impl ClippingKind {
    pub fn as_kindle_label(self) -> &'static str {
        match self {
            Self::Highlight => "Highlight",
            Self::Bookmark => "Bookmark",
            Self::Note => "Note",
        }
    }
}

/// Parsed or formatted Kindle `My Clippings.txt` entry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct KindleClipping {
    pub title: String,
    pub author: String,
    pub kind: ClippingKind,
    #[serde(default)]
    pub page: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub added_on: Option<String>,
    #[serde(default)]
    pub body: String,
}

/// Sidecar stored at `documents/{author}/{title}.sdr/calibre_position.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KindlePositionSidecar {
    pub schema_version: u32,
    pub library_uuid: String,
    pub book_uuid: String,
    pub title: String,
    pub authors: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub series: Option<String>,
    #[serde(default)]
    pub series_index: f64,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub comments: Option<String>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub identifiers: BTreeMap<String, String>,
    #[serde(default)]
    pub reading_mark: Option<ReadingMark>,
    #[serde(default)]
    pub playback_position_ms: Option<u64>,
    pub updated_at_ms: i64,
}

/// Report returned by [`export_to_kindle`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindleExportReport {
    pub books_exported: usize,
    pub positions_written: usize,
    pub clippings_written: usize,
    pub clippings_path: PathBuf,
}

/// Report returned by [`import_from_kindle`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindleImportReport {
    pub books_imported: usize,
    pub positions_restored: usize,
    pub clippings_imported: usize,
    pub skipped: usize,
}

/// Parse a Kindle `My Clippings.txt` string (handles BOM, CRLF/LF, and multi-line notes/highlights).
pub fn parse_my_clippings(input: &str) -> Vec<KindleClipping> {
    let cleaned = input.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut clippings = Vec::new();

    for raw_block in cleaned.split(CLIPPING_DELIMITER) {
        let block = raw_block.trim_matches('\n');
        if block.trim().is_empty() {
            continue;
        }
        let mut lines = block.lines();
        let Some(title_line) = lines.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(meta_line) = lines.next().map(str::trim) else {
            continue;
        };

        let (title, author) = parse_title_author(title_line);
        let (kind, page, location, added_on) = parse_meta_line(meta_line);

        let rest: Vec<&str> = lines.collect();
        // Standard format puts a blank line between metadata and body.
        let body_lines = if rest.first().is_some_and(|l| l.trim().is_empty()) {
            &rest[1..]
        } else {
            &rest[..]
        };
        let body = body_lines.join("\n").trim().to_string();

        clippings.push(KindleClipping {
            title,
            author,
            kind,
            page,
            location,
            added_on,
            body,
        });
    }

    clippings
}

/// Format a slice of [`KindleClipping`] records into standard Kindle `My Clippings.txt` syntax.
pub fn format_my_clippings(clippings: &[KindleClipping]) -> String {
    let mut out = String::new();
    for clip in clippings {
        if clip.author.trim().is_empty() {
            out.push_str(clip.title.trim());
        } else {
            out.push_str(&format!("{} ({})", clip.title.trim(), clip.author.trim()));
        }
        out.push_str("\r\n");

        let mut parts = Vec::new();
        if let Some(ref page) = clip.page && !page.trim().is_empty() {
            parts.push(format!("on page {}", page.trim()));
        }
        if let Some(ref loc) = clip.location && !loc.trim().is_empty() {
            if parts.is_empty() {
                parts.push(format!("at location {}", loc.trim()));
            } else {
                parts.push(format!("location {}", loc.trim()));
            }
        }
        let mut meta = format!("- Your {}", clip.kind.as_kindle_label());
        if !parts.is_empty() {
            meta.push(' ');
            meta.push_str(&parts.join(" | "));
        }
        if let Some(ref added) = clip.added_on && !added.trim().is_empty() {
            meta.push_str(" | Added on ");
            meta.push_str(added.trim());
        }
        out.push_str(&meta);
        out.push_str("\r\n\r\n");
        if !clip.body.is_empty() {
            out.push_str(&clip.body.replace("\r\n", "\n").replace('\n', "\r\n"));
        }
        out.push_str("\r\n");
        out.push_str(CLIPPING_DELIMITER);
        out.push_str("\r\n");
    }
    out
}

/// Export library books, `.sdr/calibre_position.json` anchors, and `My Clippings.txt` to a Kindle root.
pub async fn export_to_kindle(
    lib: &Library,
    anchor_store: &AnchorStore,
    annotations: &[KindleClipping],
    kindle_root: &Path,
) -> Result<KindleExportReport> {
    let docs_dir = kindle_root.join("documents");
    fs::create_dir_all(&docs_dir)?;
    let lib_uuid = library_uuid(lib).await?;
    let books = lib.list_books().await?;

    let mut books_exported = 0usize;
    let mut positions_written = 0usize;

    for book in &books {
        let primary_author = book
            .authors
            .first()
            .map(String::as_str)
            .unwrap_or("Unknown");
        let author_dir_name = sanitize_path_component(primary_author);
        let book_stem = sanitize_path_component(&book.title);
        let author_dir = docs_dir.join(&author_dir_name);
        fs::create_dir_all(&author_dir)?;

        let mut wrote_any = false;
        for fmt in &book.formats {
            if !fmt.path.is_file() {
                continue;
            }
            let ext = fmt.format.to_ascii_lowercase();
            let dest = author_dir.join(format!("{book_stem}.{ext}"));
            let bytes = fs::read(&fmt.path)?;
            write_bytes_atomic(&dest, &bytes)?;
            wrote_any = true;
        }

        let book_uuid = book
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", book.id));
        let mark = anchor_store
            .latest_for_book(&lib_uuid, &book_uuid)
            .cloned();

        // Always write .sdr/calibre_position.json so metadata + exact reading/playback anchor travel with the book.
        if wrote_any || mark.is_some() {
            let sdr_dir = author_dir.join(format!("{book_stem}.sdr"));
            fs::create_dir_all(&sdr_dir)?;
            let sidecar = KindlePositionSidecar {
                schema_version: 1,
                library_uuid: lib_uuid.clone(),
                book_uuid,
                title: book.title.clone(),
                authors: book.authors.clone(),
                tags: book.tags.clone(),
                series: book.series.clone(),
                series_index: book.series_index,
                publisher: book.publisher.clone(),
                comments: book.comments.clone(),
                rating: book.rating,
                identifiers: book.identifiers.clone(),
                playback_position_ms: mark.as_ref().map(|m| m.offset_ms),
                updated_at_ms: mark
                    .as_ref()
                    .map(|m| m.updated_at_ms)
                    .unwrap_or_else(|| Utc::now().timestamp_millis()),
                reading_mark: mark,
            };
            let bytes = serde_json::to_vec_pretty(&sidecar)?;
            write_bytes_atomic(&sdr_dir.join(CALIBRE_POSITION_FILENAME), &bytes)?;
            positions_written += 1;
            if wrote_any {
                books_exported += 1;
            }
        }
    }

    // Atomically merge & update documents/My Clippings.txt.
    let clippings_path = docs_dir.join("My Clippings.txt");
    let mut merged = if clippings_path.is_file() {
        let existing = fs::read_to_string(&clippings_path).unwrap_or_default();
        parse_my_clippings(&existing)
    } else {
        Vec::new()
    };
    let mut seen: BTreeSet<KindleClipping> = merged.iter().cloned().collect();
    for clip in annotations {
        if seen.insert(clip.clone()) {
            merged.push(clip.clone());
        }
    }
    let rendered = format_my_clippings(&merged);
    write_bytes_atomic(&clippings_path, rendered.as_bytes())?;

    Ok(KindleExportReport {
        books_exported,
        positions_written,
        clippings_written: merged.len(),
        clippings_path,
    })
}

/// Import books, `.sdr/calibre_position.json` reading/playback anchors, and `My Clippings.txt`
/// highlights/notes from a Kindle root into `target_lib` and `anchor_store`.
pub async fn import_from_kindle(
    kindle_root: &Path,
    target_lib: &Library,
    anchor_store: &mut AnchorStore,
) -> Result<KindleImportReport> {
    let docs_dir = kindle_root.join("documents");
    if !docs_dir.is_dir() {
        return Err(DeviceError::SourceNotFound(docs_dir));
    }
    let target_lib_uuid = library_uuid(target_lib).await?;

    // Collect book files grouped by (parent_dir, file_stem).
    let mut groups: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();
    let mut sidecar_only: Vec<(PathBuf, String, PathBuf)> = Vec::new();
    let mut seen_stems: BTreeSet<(PathBuf, String)> = BTreeSet::new();
    collect_kindle_files(&docs_dir, &docs_dir, &mut groups, &mut sidecar_only)?;

    let mut report = KindleImportReport::default();
    let mut title_to_uuid: BTreeMap<String, String> = BTreeMap::new();

    for ((parent_dir, stem), files) in groups {
        seen_stems.insert((parent_dir.clone(), stem.clone()));
        let sidecar_path = parent_dir
            .join(format!("{stem}.sdr"))
            .join(CALIBRE_POSITION_FILENAME);
        let sidecar: Option<KindlePositionSidecar> = if sidecar_path.is_file() {
            fs::read_to_string(&sidecar_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
        } else {
            None
        };

        let (title, authors) = if let Some(ref sc) = sidecar {
            (
                if sc.title.trim().is_empty() {
                    stem.clone()
                } else {
                    sc.title.clone()
                },
                if sc.authors.is_empty() {
                    vec![infer_author_from_dir(&docs_dir, &parent_dir)]
                } else {
                    sc.authors.clone()
                },
            )
        } else {
            (stem.clone(), vec![infer_author_from_dir(&docs_dir, &parent_dir)])
        };

        let new_book = NewBook {
            title: title.clone(),
            authors,
            tags: sidecar
                .as_ref()
                .map(|s| s.tags.clone())
                .unwrap_or_default(),
            series: sidecar.as_ref().and_then(|s| s.series.clone()),
            series_index: sidecar.as_ref().map(|s| s.series_index),
            publisher: sidecar.as_ref().and_then(|s| s.publisher.clone()),
            comments: sidecar.as_ref().and_then(|s| s.comments.clone()),
            rating: sidecar.as_ref().and_then(|s| s.rating),
            languages: Vec::new(),
            identifiers: sidecar
                .as_ref()
                .map(|s| s.identifiers.clone())
                .unwrap_or_default(),
            format_files: Vec::new(),
        };

        let record = target_lib.add_book(new_book).await?;
        let book_uuid = record
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", record.id));
        title_to_uuid.insert(title.to_ascii_lowercase(), book_uuid.clone());
        report.books_imported += 1;

        let mut last_sha: Option<String> = None;
        for file_path in &files {
            let ext = file_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("bin");
            if last_sha.is_none() {
                last_sha = sha256_file(file_path).ok().map(|(h, _)| h);
            }
            target_lib
                .attach_format(record.id, file_path, Some(ext), true)
                .await?;
        }

        if let Some(sc) = sidecar
            && restore_sidecar_mark(anchor_store, &target_lib_uuid, &book_uuid, &sc, last_sha)?
        {
            report.positions_restored += 1;
        }
    }

    // Handle sidecar-only .sdr entries without format files.
    for (parent_dir, stem, sidecar_path) in sidecar_only {
        if seen_stems.contains(&(parent_dir, stem)) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&sidecar_path) else {
            continue;
        };
        let Ok(sc) = serde_json::from_str::<KindlePositionSidecar>(&raw) else {
            continue;
        };
        let record = target_lib
            .add_book(NewBook {
                title: sc.title.clone(),
                authors: sc.authors.clone(),
                tags: sc.tags.clone(),
                series: sc.series.clone(),
                series_index: Some(sc.series_index),
                publisher: sc.publisher.clone(),
                comments: sc.comments.clone(),
                rating: sc.rating,
                languages: Vec::new(),
                identifiers: sc.identifiers.clone(),
                format_files: Vec::new(),
            })
            .await?;
        let book_uuid = record
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", record.id));
        title_to_uuid.insert(sc.title.to_ascii_lowercase(), book_uuid.clone());
        report.books_imported += 1;
        if restore_sidecar_mark(anchor_store, &target_lib_uuid, &book_uuid, &sc, None)? {
            report.positions_restored += 1;
        }
    }

    // Parse and attach My Clippings.txt entries.
    let clippings_path = docs_dir.join("My Clippings.txt");
    if clippings_path.is_file() {
        let raw = fs::read_to_string(&clippings_path)?;
        let clippings = parse_my_clippings(&raw);
        let mut by_book: BTreeMap<String, Vec<KindleClipping>> = BTreeMap::new();
        for clip in clippings {
            report.clippings_imported += 1;
            let key = clip.title.trim().to_ascii_lowercase();
            let book_uuid = if let Some(uuid) = title_to_uuid.get(&key) {
                uuid.clone()
            } else {
                // Create a lightweight book record if clipping references a book not present as a file.
                let created = target_lib
                    .add_book(NewBook {
                        title: clip.title.clone(),
                        authors: if clip.author.trim().is_empty() {
                            vec!["Unknown".to_string()]
                        } else {
                            vec![clip.author.clone()]
                        },
                        ..Default::default()
                    })
                    .await?;
                let uuid = created
                    .uuid
                    .clone()
                    .unwrap_or_else(|| format!("book-{}", created.id));
                title_to_uuid.insert(key, uuid.clone());
                uuid
            };
            by_book.entry(book_uuid).or_default().push(clip);
        }

        for (book_uuid, mut clips) in by_book {
            let existing = load_imported_clippings(target_lib, &book_uuid).await;
            let mut seen: BTreeSet<KindleClipping> = existing.iter().cloned().collect();
            let mut merged = existing;
            for c in clips.drain(..) {
                if seen.insert(c.clone()) {
                    merged.push(c);
                }
            }
            let json = serde_json::to_string(&merged)?;
            target_lib
                .set_preference(&format!("{KINDLE_CLIPPINGS_PREF_PREFIX}{book_uuid}"), &json)
                .await?;
        }
    }

    if report.positions_restored > 0 {
        anchor_store
            .save()
            .map_err(|e| DeviceError::Migration(format!("failed to save anchor store: {e}")))?;
    }

    Ok(report)
}

/// Load imported Kindle clippings stored in `metadata.db` for a book UUID.
pub async fn load_imported_clippings(lib: &Library, book_uuid: &str) -> Vec<KindleClipping> {
    lib.get_preference(&format!("{KINDLE_CLIPPINGS_PREF_PREFIX}{book_uuid}"))
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn restore_sidecar_mark(
    anchor_store: &mut AnchorStore,
    target_lib_uuid: &str,
    book_uuid: &str,
    sc: &KindlePositionSidecar,
    fallback_sha: Option<String>,
) -> Result<bool> {
    let mark = if let Some(ref m) = sc.reading_mark {
        Some(ReadingMark {
            schema_version: m.schema_version,
            library_uuid: target_lib_uuid.to_string(),
            book_uuid: book_uuid.to_string(),
            edition: m.edition,
            recording_sha256: if m.recording_sha256.is_empty() {
                fallback_sha.unwrap_or_else(|| format!("kindle:{book_uuid}"))
            } else {
                m.recording_sha256.clone()
            },
            source_anchor: if m.source_anchor.is_empty() {
                format!("kindle:ms:{}", m.offset_ms)
            } else {
                m.source_anchor.clone()
            },
            offset_ms: m.offset_ms,
            updated_at_ms: m.updated_at_ms,
        })
    } else {
        sc.playback_position_ms.map(|pos_ms| ReadingMark {
            schema_version: calibre_reader::MARK_SCHEMA_VERSION,
            library_uuid: target_lib_uuid.to_string(),
            book_uuid: book_uuid.to_string(),
            edition: Edition::Faithful,
            recording_sha256: fallback_sha.unwrap_or_else(|| format!("kindle:{book_uuid}")),
            source_anchor: format!("kindle:ms:{pos_ms}"),
            offset_ms: pos_ms,
            updated_at_ms: sc.updated_at_ms,
        })
    };

    if let Some(m) = mark {
        anchor_store
            .record_mark(m)
            .map_err(|e| DeviceError::Migration(format!("anchor store error: {e}")))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn collect_kindle_files(
    docs_root: &Path,
    dir: &Path,
    groups: &mut BTreeMap<(PathBuf, String), Vec<PathBuf>>,
    sidecar_only: &mut Vec<(PathBuf, String, PathBuf)>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if reject_symlinks_under(docs_root, &path).is_err() {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.file_type().is_dir() {
            if let Some(stem) = name.strip_suffix(".sdr") {
                let sc = path.join(CALIBRE_POSITION_FILENAME);
                if sc.is_file() {
                    sidecar_only.push((dir.to_path_buf(), stem.to_string(), sc));
                }
                continue;
            }
            collect_kindle_files(docs_root, &path, groups, sidecar_only)?;
        } else if meta.file_type().is_file() {
            if name.eq_ignore_ascii_case("My Clippings.txt") || name.starts_with('.') {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let ext_lower = ext.to_ascii_lowercase();
            if !is_supported_kindle_ext(&ext_lower) {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("book")
                .to_string();
            groups
                .entry((dir.to_path_buf(), stem))
                .or_default()
                .push(path);
        }
    }
    Ok(())
}

fn is_supported_kindle_ext(ext: &str) -> bool {
    matches!(
        ext,
        "epub" | "mobi" | "azw" | "azw3" | "kfx" | "pdf" | "txt" | "md" | "fb2" | "cbz" | "m4b"
            | "m4a" | "mp3" | "ogg" | "flac" | "wav"
    )
}

fn infer_author_from_dir(docs_root: &Path, dir: &Path) -> String {
    if dir == docs_root {
        return "Unknown".to_string();
    }
    dir.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Unknown".to_string())
}

fn parse_title_author(line: &str) -> (String, String) {
    let trimmed = line.trim();
    if let Some(open_idx) = trimmed.rfind('(')
        && trimmed.ends_with(')')
        && open_idx > 0
    {
        let title = trimmed[..open_idx].trim().to_string();
        let author = trimmed[open_idx + 1..trimmed.len() - 1].trim().to_string();
        if !title.is_empty() {
            return (title, author);
        }
    }
    (trimmed.to_string(), String::new())
}

fn parse_meta_line(line: &str) -> (ClippingKind, Option<String>, Option<String>, Option<String>) {
    let lower = line.to_ascii_lowercase();
    let kind = if lower.contains("bookmark") {
        ClippingKind::Bookmark
    } else if lower.contains("note") {
        ClippingKind::Note
    } else {
        ClippingKind::Highlight
    };

    let mut page = None;
    let mut location = None;
    let mut added_on = None;

    for segment in line.split('|') {
        let seg = segment.trim();
        let seg_lower = seg.to_ascii_lowercase();
        if let Some(idx) = seg_lower.find("added on ") {
            added_on = Some(seg[idx + "added on ".len()..].trim().to_string());
        } else if let Some(idx) = seg_lower.find("page ") {
            page = Some(seg[idx + "page ".len()..].trim().to_string());
        } else if let Some(idx) = seg_lower.find("location ") {
            location = Some(seg[idx + "location ".len()..].trim().to_string());
        }
    }

    (kind, page, location, added_on)
}

fn sanitize_path_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'..='\x1f' => out.push('_'),
            c => out.push(c),
        }
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "Unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".kindle.{}.tmp", Uuid::new_v4()));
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
