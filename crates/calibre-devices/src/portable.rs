//! Portable Calibre-RS Archive (`.crlib.zip`) exporter & checksum-verified importer.
//!
//! Preserves books, SeaORM metadata, custom column schemas & values, covers,
//! library preferences, highlights/notes, and `AnchorStore` reading/playback positions
//! with 100% lossless round-trip integrity.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use calibre_db::entities::preferences;
use calibre_db::{CustomColumn, CustomColumnValue, Library, NewBook, library_uuid};
use calibre_reader::{AnchorStore, ReadingMark};
use chrono::Utc;
use sea_orm::EntityTrait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{DeviceError, Result};
use crate::sync::{sha256_bytes, validate_relative_path};

pub const PORTABLE_SCHEMA_VERSION: u32 = 1;
pub const PORTABLE_ANNOTATIONS_PREF_PREFIX: &str = "portable_annotations:";

/// Highlight, bookmark, or margin note archived inside a `.crlib.zip` bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableAnnotation {
    pub book_uuid: String,
    pub chapter_index: usize,
    #[serde(default)]
    pub start_offset: usize,
    #[serde(default)]
    pub end_offset: usize,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at: String,
}

fn default_color() -> String {
    "yellow".to_string()
}

fn default_kind() -> String {
    "highlight".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedFile {
    pub zip_path: String,
    pub format: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableBook {
    pub source_id: i64,
    pub source_uuid: String,
    pub title: String,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub series: Option<String>,
    pub series_index: f64,
    pub publisher: Option<String>,
    pub comments: Option<String>,
    pub rating: Option<i64>,
    pub languages: Vec<String>,
    pub identifiers: BTreeMap<String, String>,
    pub formats: Vec<ArchivedFile>,
    pub cover: Option<ArchivedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableCustomColumn {
    pub label: String,
    pub name: String,
    pub datatype: String,
    pub is_multiple: bool,
    pub values_by_book_uuid: BTreeMap<String, CustomColumnValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableManifest {
    pub schema_version: u32,
    pub created_at: String,
    pub library_uuid: String,
    pub books: Vec<PortableBook>,
    pub custom_columns: Vec<PortableCustomColumn>,
    pub preferences: BTreeMap<String, String>,
    pub annotations: Vec<PortableAnnotation>,
    pub reading_marks: Vec<ReadingMark>,
}

/// Summary returned by [`export_portable_archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableExportReport {
    pub archive_path: PathBuf,
    pub books_exported: usize,
    pub formats_exported: usize,
    pub covers_exported: usize,
    pub custom_columns_exported: usize,
    pub marks_exported: usize,
    pub annotations_exported: usize,
    pub archive_sha256: String,
}

/// Summary returned by [`import_portable_archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableImportReport {
    pub books_imported: usize,
    pub formats_imported: usize,
    pub covers_imported: usize,
    pub custom_columns_imported: usize,
    pub marks_restored: usize,
    pub annotations_imported: usize,
}

/// Export books, SeaORM metadata, custom columns, covers, preferences, annotations,
/// and `AnchorStore` reading/playback marks into a single checksum-verified `.crlib.zip`.
pub async fn export_portable_archive(
    lib: &Library,
    anchor_store: &AnchorStore,
    annotations: &[PortableAnnotation],
    out_path: &Path,
) -> Result<PortableExportReport> {
    let parent = out_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let lib_uuid = library_uuid(lib).await?;
    let records = lib.list_books().await?;

    let mut id_to_uuid: HashMap<i64, String> = HashMap::new();
    for b in &records {
        let uuid = b.uuid.clone().unwrap_or_else(|| format!("book-{}", b.id));
        id_to_uuid.insert(b.id, uuid);
    }

    let tmp_path = parent.join(format!(".crlib.{}.tmp", Uuid::new_v4()));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut manifest_books = Vec::with_capacity(records.len());
    let mut reading_marks = Vec::new();
    let mut formats_exported = 0usize;
    let mut covers_exported = 0usize;

    {
        let file = File::create(&tmp_path)?;
        let mut writer = ZipWriter::new(file);

        for book in &records {
            let book_uuid = id_to_uuid[&book.id].clone();
            let mut archived_formats = Vec::new();

            for (idx, fmt) in book.formats.iter().enumerate() {
                if !fmt.path.is_file() {
                    continue;
                }
                let ext = fmt.format.to_ascii_lowercase();
                let zip_path = format!("books/{book_uuid}/formats/{idx}.{ext}");
                let bytes = fs::read(&fmt.path)?;
                let sha256 = sha256_bytes(&bytes);
                let size = bytes.len() as u64;
                writer
                    .start_file(&zip_path, deflated)
                    .map_err(|e| DeviceError::Migration(format!("zip write error: {e}")))?;
                writer.write_all(&bytes)?;
                archived_formats.push(ArchivedFile {
                    zip_path,
                    format: fmt.format.to_ascii_uppercase(),
                    size,
                    sha256,
                });
                formats_exported += 1;
            }

            let cover = if let Some(cover_bytes) = lib.get_cover_bytes(book.id).await? {
                let zip_path = format!("books/{book_uuid}/cover.jpg");
                let sha256 = sha256_bytes(&cover_bytes);
                let size = cover_bytes.len() as u64;
                writer
                    .start_file(&zip_path, deflated)
                    .map_err(|e| DeviceError::Migration(format!("zip write error: {e}")))?;
                writer.write_all(&cover_bytes)?;
                covers_exported += 1;
                Some(ArchivedFile {
                    zip_path,
                    format: "JPG".to_string(),
                    size,
                    sha256,
                })
            } else {
                None
            };

            for mark in anchor_store.marks_for_book(&lib_uuid, &book_uuid) {
                reading_marks.push(mark.clone());
            }

            manifest_books.push(PortableBook {
                source_id: book.id,
                source_uuid: book_uuid,
                title: book.title.clone(),
                authors: book.authors.clone(),
                tags: book.tags.clone(),
                series: book.series.clone(),
                series_index: book.series_index,
                publisher: book.publisher.clone(),
                comments: book.comments.clone(),
                rating: book.rating,
                languages: book.languages.clone(),
                identifiers: book.identifiers.clone(),
                formats: archived_formats,
                cover,
            });
        }

        // Export custom columns + values keyed by book UUID.
        let cols: Vec<CustomColumn> = lib.list_custom_columns().await?;
        let mut portable_cols = Vec::with_capacity(cols.len());
        for col in cols {
            let values = lib.get_custom_values(&col.label).await?;
            let mut by_uuid = BTreeMap::new();
            for (book_id, val) in values {
                if let Some(uuid) = id_to_uuid.get(&book_id) {
                    by_uuid.insert(uuid.clone(), val);
                }
            }
            portable_cols.push(PortableCustomColumn {
                label: col.label,
                name: col.name,
                datatype: col.datatype,
                is_multiple: col.is_multiple,
                values_by_book_uuid: by_uuid,
            });
        }

        // Export preferences (saved searches, virtual libraries, OA meta, kindle clippings, etc.).
        let pref_rows = preferences::Entity::find().all(lib.db()).await?;
        let mut prefs_map = BTreeMap::new();
        for p in pref_rows {
            prefs_map.insert(p.key, p.val);
        }

        let manifest = PortableManifest {
            schema_version: PORTABLE_SCHEMA_VERSION,
            created_at: Utc::now().to_rfc3339(),
            library_uuid: lib_uuid,
            books: manifest_books,
            custom_columns: portable_cols,
            preferences: prefs_map,
            annotations: annotations.to_vec(),
            reading_marks,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        let manifest_sha = sha256_bytes(&manifest_bytes);

        writer
            .start_file("manifest.json", deflated)
            .map_err(|e| DeviceError::Migration(format!("zip write error: {e}")))?;
        writer.write_all(&manifest_bytes)?;

        writer
            .start_file("manifest.sha256", deflated)
            .map_err(|e| DeviceError::Migration(format!("zip write error: {e}")))?;
        writer.write_all(manifest_sha.as_bytes())?;

        let finished = writer
            .finish()
            .map_err(|e| DeviceError::Migration(format!("zip finish error: {e}")))?;
        finished.sync_all()?;
        let custom_cols_len = manifest.custom_columns.len();
        let books_len = manifest.books.len();
        let marks_len = manifest.reading_marks.len();
        let ann_len = manifest.annotations.len();

        drop(finished);
        if let Err(e) = fs::rename(&tmp_path, out_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e.into());
        }

        let (archive_sha256, _) = crate::sync::sha256_file(out_path)?;
        Ok(PortableExportReport {
            archive_path: out_path.to_path_buf(),
            books_exported: books_len,
            formats_exported,
            covers_exported,
            custom_columns_exported: custom_cols_len,
            marks_exported: marks_len,
            annotations_exported: ann_len,
            archive_sha256,
        })
    }
}

/// Import a checksum-verified `.crlib.zip` archive into `target_lib` and `anchor_store`.
///
/// Rejects tampered manifests, corrupted files, and unsafe ZIP paths before mutating state.
pub async fn import_portable_archive(
    archive_path: &Path,
    target_lib: &Library,
    anchor_store: &mut AnchorStore,
) -> Result<PortableImportReport> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| DeviceError::Migration(format!("invalid .crlib.zip archive: {e}")))?;

    // 1. Verify manifest.sha256 integrity seal.
    let manifest_bytes = read_zip_bytes(&mut archive, "manifest.json")?;
    let expected_manifest_sha = String::from_utf8(read_zip_bytes(&mut archive, "manifest.sha256")?)
        .map_err(|_| DeviceError::Migration("manifest.sha256 is not valid UTF-8".into()))?
        .trim()
        .to_string();
    let actual_manifest_sha = sha256_bytes(&manifest_bytes);
    if actual_manifest_sha != expected_manifest_sha {
        return Err(DeviceError::ChecksumMismatch {
            path: archive_path.join("manifest.json"),
            expected: expected_manifest_sha,
            actual: actual_manifest_sha,
        });
    }

    let manifest: PortableManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.schema_version != PORTABLE_SCHEMA_VERSION {
        return Err(DeviceError::Migration(format!(
            "unsupported portable archive schema version: {}",
            manifest.schema_version
        )));
    }

    // 2. Pre-verify every file entry path & SHA-256 before writing anything to target_lib.
    for book in &manifest.books {
        for fmt in &book.formats {
            verify_zip_entry(&mut archive, &fmt.zip_path, &fmt.sha256)?;
        }
        if let Some(ref cov) = book.cover {
            verify_zip_entry(&mut archive, &cov.zip_path, &cov.sha256)?;
        }
    }

    // 3. Create missing custom columns in target_lib.
    let existing_cols: HashMap<String, CustomColumn> = target_lib
        .list_custom_columns()
        .await?
        .into_iter()
        .map(|c| (c.label.clone(), c))
        .collect();
    let mut custom_columns_imported = 0usize;
    for col in &manifest.custom_columns {
        if !existing_cols.contains_key(&col.label) {
            target_lib
                .create_custom_column(&col.label, &col.name, &col.datatype, col.is_multiple, None)
                .await?;
            custom_columns_imported += 1;
        }
    }

    // 4. Import books, formats, and covers, recording source_uuid -> target_uuid mapping.
    let target_lib_uuid = library_uuid(target_lib).await?;
    let mut uuid_map: HashMap<String, String> = HashMap::new();
    let mut uuid_to_new_id: HashMap<String, i64> = HashMap::new();
    let mut formats_imported = 0usize;
    let mut covers_imported = 0usize;

    for book in &manifest.books {
        let record = target_lib
            .add_book(NewBook {
                title: book.title.clone(),
                authors: book.authors.clone(),
                tags: book.tags.clone(),
                series: book.series.clone(),
                series_index: Some(book.series_index),
                publisher: book.publisher.clone(),
                comments: book.comments.clone(),
                rating: book.rating,
                languages: book.languages.clone(),
                identifiers: book.identifiers.clone(),
                format_files: Vec::new(),
            })
            .await?;
        let new_uuid = record
            .uuid
            .clone()
            .unwrap_or_else(|| format!("book-{}", record.id));
        uuid_map.insert(book.source_uuid.clone(), new_uuid.clone());
        uuid_to_new_id.insert(book.source_uuid.clone(), record.id);

        for fmt in &book.formats {
            let bytes = read_zip_bytes(&mut archive, &fmt.zip_path)?;
            target_lib
                .attach_format_bytes(record.id, &fmt.format, &bytes, true)
                .await?;
            formats_imported += 1;
        }
        if let Some(ref cov) = book.cover {
            let bytes = read_zip_bytes(&mut archive, &cov.zip_path)?;
            target_lib.set_cover_bytes(record.id, &bytes).await?;
            covers_imported += 1;
        }
    }

    // 5. Restore custom column values.
    for col in &manifest.custom_columns {
        for (source_uuid, value) in &col.values_by_book_uuid {
            if let Some(&new_id) = uuid_to_new_id.get(source_uuid) {
                target_lib
                    .set_custom_value(new_id, &col.label, value.clone())
                    .await?;
            }
        }
    }

    // 6. Restore preferences (remapping any book-UUID-keyed prefixes cleanly).
    for (key, val) in &manifest.preferences {
        let remapped_key = remap_pref_key(key, &uuid_map);
        target_lib.set_preference(&remapped_key, val).await?;
    }

    // 7. Restore annotations keyed by remapped book UUID.
    let mut ann_by_book: BTreeMap<String, Vec<PortableAnnotation>> = BTreeMap::new();
    for ann in &manifest.annotations {
        let mapped_uuid = uuid_map
            .get(&ann.book_uuid)
            .cloned()
            .unwrap_or_else(|| ann.book_uuid.clone());
        let mut cloned = ann.clone();
        cloned.book_uuid = mapped_uuid.clone();
        ann_by_book.entry(mapped_uuid).or_default().push(cloned);
    }
    for (book_uuid, anns) in &ann_by_book {
        let json = serde_json::to_string(anns)?;
        target_lib
            .set_preference(&format!("{PORTABLE_ANNOTATIONS_PREF_PREFIX}{book_uuid}"), &json)
            .await?;
    }

    // 8. Restore AnchorStore reading/playback marks remapped to target library & book UUIDs.
    let mut marks_restored = 0usize;
    for mark in &manifest.reading_marks {
        let mapped_book_uuid = uuid_map
            .get(&mark.book_uuid)
            .cloned()
            .unwrap_or_else(|| mark.book_uuid.clone());
        let restored = ReadingMark {
            schema_version: mark.schema_version,
            library_uuid: target_lib_uuid.clone(),
            book_uuid: mapped_book_uuid,
            edition: mark.edition,
            recording_sha256: mark.recording_sha256.clone(),
            source_anchor: mark.source_anchor.clone(),
            offset_ms: mark.offset_ms,
            updated_at_ms: mark.updated_at_ms,
        };
        anchor_store
            .record_mark(restored)
            .map_err(|e| DeviceError::Migration(format!("anchor store error: {e}")))?;
        marks_restored += 1;
    }
    if marks_restored > 0 {
        anchor_store
            .save()
            .map_err(|e| DeviceError::Migration(format!("failed to save anchor store: {e}")))?;
    }

    Ok(PortableImportReport {
        books_imported: manifest.books.len(),
        formats_imported,
        covers_imported,
        custom_columns_imported,
        marks_restored,
        annotations_imported: manifest.annotations.len(),
    })
}

/// Load imported [`PortableAnnotation`] entries stored for a book UUID.
pub async fn load_portable_annotations(lib: &Library, book_uuid: &str) -> Vec<PortableAnnotation> {
    lib.get_preference(&format!("{PORTABLE_ANNOTATIONS_PREF_PREFIX}{book_uuid}"))
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn read_zip_bytes(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>> {
    validate_relative_path(Path::new(name))?;
    let mut entry = archive
        .by_name(name)
        .map_err(|e| DeviceError::Migration(format!("missing archive entry `{name}`: {e}")))?;
    let mut buf = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut buf)?;
    Ok(buf)
}

fn verify_zip_entry(archive: &mut ZipArchive<File>, name: &str, expected_sha: &str) -> Result<()> {
    let bytes = read_zip_bytes(archive, name)?;
    let actual = sha256_bytes(&bytes);
    if actual != expected_sha {
        return Err(DeviceError::ChecksumMismatch {
            path: PathBuf::from(name),
            expected: expected_sha.to_string(),
            actual,
        });
    }
    Ok(())
}

fn remap_pref_key(key: &str, uuid_map: &HashMap<String, String>) -> String {
    for prefix in [
        crate::openaudible::OA_META_PREF_PREFIX,
        crate::kindle::KINDLE_CLIPPINGS_PREF_PREFIX,
        PORTABLE_ANNOTATIONS_PREF_PREFIX,
    ] {
        if let Some(old_uuid) = key.strip_prefix(prefix)
            && let Some(new_uuid) = uuid_map.get(old_uuid)
        {
            return format!("{prefix}{new_uuid}");
        }
    }
    key.to_string()
}
