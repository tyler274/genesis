//! Self-contained single-file SQLite full-library backup (`.genesis-backup.db`;
//! also accepts legacy `.calibre-backup.db` archives on inspect/verify/restore).
//!
//! Uses typed SeaORM 2.0 entities (`DeriveEntityModel`) with content-addressed SHA-256
//! blob deduplication, optional `flate2` deflate compression for compressible files,
//! symlink/traversal guards, secret exclusion, deterministic manifest sealing,
//! `PRAGMA integrity_check` verification, and lossless atomic restore.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use genesis_db::{Library, library_uuid};
use chrono::Utc;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, QueryOrder, Set,
    SqlxSqliteConnector, Statement,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{DeviceError, Result};
use crate::sync::{reject_symlinks_under, sha256_bytes, validate_relative_path};

/// Current schema version for `.genesis-backup.db` (and legacy `.calibre-backup.db`) SQLite backup archives.
pub const FULL_BACKUP_SCHEMA_VERSION: u32 = 1;

/// Virtual path prefix separating backed-up state directory entries from library entries.
const STATE_VIRTUAL_PREFIX: &str = "__state__";

/// Typed SeaORM 2.0 entity for the `backup_manifest` table.
pub mod backup_manifest {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "backup_manifest")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        pub schema_version: i64,
        pub created_at: String,
        pub calibre_rs_version: String,
        pub source_library_uuid: String,
        pub book_count: i64,
        pub file_count: i64,
        pub unique_blob_count: i64,
        pub uncompressed_bytes: i64,
        pub stored_bytes: i64,
        pub manifest_sha256: String,
        pub includes_state: bool,
        pub includes_voices: bool,
        pub notes: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Typed SeaORM 2.0 entity for the content-addressed `backup_blobs` table.
pub mod backup_blobs {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "backup_blobs")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub sha256: String,
        pub compression: String,
        pub original_size: i64,
        pub stored_size: i64,
        pub data: Vec<u8>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Typed SeaORM 2.0 entity for the `backup_files` table.
pub mod backup_files {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "backup_files")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        pub relative_path: String,
        pub category: String,
        pub blob_sha256: String,
        pub original_size: i64,
        pub mtime_secs: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

/// Options controlling `.genesis-backup.db` creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullBackupOptions {
    /// Optional application state directory (e.g. positions, annotations, settings, voices).
    pub include_state_dir: Option<PathBuf>,
    /// Whether user voice profiles/audio inside `include_state_dir` are included.
    pub include_user_voices: bool,
    /// When `true`, skip sensitive secret/credential files (JWT secrets, keys, `.env`, etc.).
    pub exclude_secrets: bool,
    /// When `true`, deflate-compress compressible blobs when smaller than raw bytes.
    pub compress_blobs: bool,
    /// Optional human-readable backup notes recorded in the manifest.
    pub notes: Option<String>,
}

impl Default for FullBackupOptions {
    fn default() -> Self {
        Self {
            include_state_dir: None,
            include_user_voices: true,
            exclude_secrets: true,
            compress_blobs: true,
            notes: None,
        }
    }
}

/// Summary metadata describing a `.genesis-backup.db` (or legacy `.calibre-backup.db`) archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullBackupSummary {
    pub schema_version: u32,
    pub created_at: String,
    pub calibre_rs_version: String,
    pub source_library_uuid: String,
    pub book_count: usize,
    pub file_count: usize,
    pub unique_blob_count: usize,
    /// Sum of uncompressed sizes across all backed-up file entries.
    pub uncompressed_bytes: u64,
    /// Sum of stored payload bytes across all unique blobs (after dedup & compression).
    pub stored_bytes: u64,
    /// Bytes saved strictly by content-addressed SHA-256 deduplication.
    pub dedup_saved_bytes: u64,
    pub manifest_sha256: String,
    pub includes_state: bool,
    pub includes_voices: bool,
    pub notes: Option<String>,
}

/// Report returned by [`create_full_db_backup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullBackupReport {
    pub backup_path: PathBuf,
    pub summary: FullBackupSummary,
}

/// Integrity verification result returned by [`verify_full_db_backup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullBackupVerification {
    pub ok: bool,
    pub integrity_ok: bool,
    pub manifest_ok: bool,
    pub blobs_checked: usize,
    pub files_checked: usize,
    pub errors: Vec<String>,
}

/// Summary returned by [`restore_full_db_backup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullRestoreReport {
    pub restored_library_dir: PathBuf,
    pub restored_state_dir: Option<PathBuf>,
    pub restored_files: usize,
    pub restored_bytes: u64,
    pub verified_book_count: usize,
}

struct StagedFile {
    relative_path: String,
    category: &'static str,
    source_path: PathBuf,
    mtime_secs: i64,
    is_snapshot_db: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BlobDigestRow {
    sha256: String,
    compression: String,
    original_size: i64,
    stored_size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileDigestRow {
    relative_path: String,
    category: String,
    blob_sha256: String,
    original_size: i64,
    mtime_secs: i64,
}

/// Create an atomic, self-contained single-file SQLite full-library backup (`.genesis-backup.db`).
///
/// The source library is never modified: `metadata.db` is inspected and read via a disposable
/// temporary snapshot copy.
pub async fn create_full_db_backup(
    library_dir: &Path,
    out_backup_db_path: &Path,
    opts: &FullBackupOptions,
) -> Result<FullBackupReport> {
    if !library_dir.is_dir() {
        return Err(DeviceError::SourceNotFound(library_dir.to_path_buf()));
    }
    let lib_meta = fs::symlink_metadata(library_dir)?;
    if lib_meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(library_dir.to_path_buf()));
    }

    let source_db = library_dir.join("metadata.db");
    let source_db_meta = fs::symlink_metadata(&source_db).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            DeviceError::SourceNotFound(source_db.clone())
        } else {
            DeviceError::Io(e)
        }
    })?;
    if source_db_meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(source_db));
    }
    if !source_db_meta.file_type().is_file() {
        return Err(DeviceError::UnsafePath(format!(
            "metadata.db is not a regular file: {}",
            source_db.display()
        )));
    }

    // Create a disposable temp directory for snapshotting metadata.db safely.
    let snap_dir = std::env::temp_dir().join(format!("calibre-full-backup-snap-{}", Uuid::new_v4()));
    fs::create_dir_all(&snap_dir)?;
    let _snap_guard = TempDirCleanup(snap_dir.clone());

    let snapshot_db_path = snapshot_metadata_db(library_dir, &source_db, &snap_dir).await?;
    let snap_mtime = file_mtime_secs(&source_db);

    // Read library UUID and book count via SeaORM on the disposable snapshot copy.
    let lib_snap_dir = snap_dir.join("inspect");
    fs::create_dir_all(&lib_snap_dir)?;
    fs::copy(&snapshot_db_path, lib_snap_dir.join("metadata.db"))?;
    let snap_lib = Library::open(&lib_snap_dir).await?;
    let source_library_uuid = library_uuid(&snap_lib).await?;
    let book_count = snap_lib.list_books().await?.len();
    let _ = snap_lib.db().clone().close().await;

    // Prepare output path and temp file for atomic write.
    let out_parent = match out_backup_db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(out_parent)?;
    let out_canonical_opt = out_backup_db_path.canonicalize().ok();
    let tmp_backup_path = out_parent.join(format!(".genesis-backup-{}.tmp", Uuid::new_v4()));
    let _tmp_guard = TempFileCleanup(tmp_backup_path.clone());

    // Collect excluded paths (backup output itself & temp file if inside library/state).
    let mut skip_paths: HashSet<PathBuf> = HashSet::new();
    if let Some(c) = out_canonical_opt {
        skip_paths.insert(c);
    }
    if let Ok(c) = tmp_backup_path.canonicalize() {
        skip_paths.insert(c);
    }

    // Stage library files.
    let mut staged: Vec<StagedFile> = Vec::new();
    staged.push(StagedFile {
        relative_path: "metadata.db".to_string(),
        category: "metadata_db",
        source_path: snapshot_db_path,
        mtime_secs: snap_mtime,
        is_snapshot_db: true,
    });
    walk_library_files(
        library_dir,
        library_dir,
        opts.exclude_secrets,
        &skip_paths,
        &mut staged,
    )?;

    // Optionally stage state directory files (positions, annotations, settings, voices).
    let mut includes_state = false;
    let mut includes_voices = false;
    if let Some(state_dir) = &opts.include_state_dir {
        if !state_dir.is_dir() {
            return Err(DeviceError::SourceNotFound(state_dir.clone()));
        }
        let st_meta = fs::symlink_metadata(state_dir)?;
        if st_meta.file_type().is_symlink() {
            return Err(DeviceError::SymlinkRejected(state_dir.clone()));
        }
        includes_state = true;
        walk_state_files(
            state_dir,
            state_dir,
            opts.include_user_voices,
            opts.exclude_secrets,
            &skip_paths,
            &mut staged,
            &mut includes_voices,
        )?;
    }

    // Sort deterministically by virtual relative_path.
    staged.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    // Create the backup SQLite database via SeaORM.
    let conn = connect_backup_db(&tmp_backup_path, true, false).await?;
    create_backup_schema(&conn).await?;

    let mut seen_blobs: BTreeMap<String, BlobDigestRow> = BTreeMap::new();
    let mut file_rows: Vec<FileDigestRow> = Vec::with_capacity(staged.len());
    let mut uncompressed_bytes: u64 = 0;
    let mut unique_uncompressed_bytes: u64 = 0;
    let mut stored_bytes: u64 = 0;

    for item in &staged {
        let raw_bytes = if item.is_snapshot_db {
            fs::read(&item.source_path)?
        } else {
            let meta = match fs::symlink_metadata(&item.source_path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(DeviceError::Io(e)),
            };
            if meta.file_type().is_symlink() {
                return Err(DeviceError::SymlinkRejected(item.source_path.clone()));
            }
            match fs::read(&item.source_path) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(DeviceError::Io(e)),
            }
        };
        let orig_size = raw_bytes.len() as u64;
        let sha = sha256_bytes(&raw_bytes);

        if !seen_blobs.contains_key(&sha) {
            let compressible = opts.compress_blobs
                && is_compressible_entry(item.category, &item.relative_path);
            let (compression, payload) = if compressible {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(&raw_bytes)?;
                let compressed = encoder.finish()?;
                if compressed.len() < raw_bytes.len() {
                    ("deflate".to_string(), compressed)
                } else {
                    ("none".to_string(), raw_bytes)
                }
            } else {
                ("none".to_string(), raw_bytes)
            };

            let stored_sz = payload.len() as u64;
            backup_blobs::ActiveModel {
                sha256: Set(sha.clone()),
                compression: Set(compression.clone()),
                original_size: Set(orig_size as i64),
                stored_size: Set(stored_sz as i64),
                data: Set(payload),
            }
            .insert(&conn)
            .await?;

            seen_blobs.insert(
                sha.clone(),
                BlobDigestRow {
                    sha256: sha.clone(),
                    compression,
                    original_size: orig_size as i64,
                    stored_size: stored_sz as i64,
                },
            );
            unique_uncompressed_bytes += orig_size;
            stored_bytes += stored_sz;
        }

        let file_id = (file_rows.len() as i64) + 1;
        backup_files::ActiveModel {
            id: Set(file_id),
            relative_path: Set(item.relative_path.clone()),
            category: Set(item.category.to_string()),
            blob_sha256: Set(sha.clone()),
            original_size: Set(orig_size as i64),
            mtime_secs: Set(item.mtime_secs),
        }
        .insert(&conn)
        .await?;

        file_rows.push(FileDigestRow {
            relative_path: item.relative_path.clone(),
            category: item.category.to_string(),
            blob_sha256: sha,
            original_size: orig_size as i64,
            mtime_secs: item.mtime_secs,
        });
        uncompressed_bytes += orig_size;
    }

    let created_at = Utc::now().to_rfc3339();
    let calibre_rs_version = env!("CARGO_PKG_VERSION").to_string();
    let file_count = file_rows.len();
    let unique_blob_count = seen_blobs.len();
    let blob_rows: Vec<BlobDigestRow> = seen_blobs.into_values().collect();
    let manifest_sha256 = compute_manifest_sha256(
        FULL_BACKUP_SCHEMA_VERSION,
        &created_at,
        &calibre_rs_version,
        &source_library_uuid,
        book_count,
        file_count,
        unique_blob_count,
        uncompressed_bytes,
        stored_bytes,
        includes_state,
        includes_voices,
        opts.notes.as_deref(),
        &file_rows,
        &blob_rows,
    );

    backup_manifest::ActiveModel {
        id: Set(1),
        schema_version: Set(FULL_BACKUP_SCHEMA_VERSION as i64),
        created_at: Set(created_at.clone()),
        calibre_rs_version: Set(calibre_rs_version.clone()),
        source_library_uuid: Set(source_library_uuid.clone()),
        book_count: Set(book_count as i64),
        file_count: Set(file_count as i64),
        unique_blob_count: Set(unique_blob_count as i64),
        uncompressed_bytes: Set(uncompressed_bytes as i64),
        stored_bytes: Set(stored_bytes as i64),
        manifest_sha256: Set(manifest_sha256.clone()),
        includes_state: Set(includes_state),
        includes_voices: Set(includes_voices),
        notes: Set(opts.notes.clone()),
    }
    .insert(&conn)
    .await?;

    conn.close().await?;

    // Sync temp DB file to disk and atomically rename into final destination.
    {
        // Windows FlushFileBuffers() requires GENERIC_WRITE access.
        let f = OpenOptions::new().read(true).write(true).open(&tmp_backup_path)?;
        f.sync_all()?;
    }
    fs::rename(&tmp_backup_path, out_backup_db_path)?;
    if let Ok(d) = File::open(out_parent) {
        let _ = d.sync_all();
    }

    let dedup_saved_bytes = uncompressed_bytes.saturating_sub(unique_uncompressed_bytes);

    Ok(FullBackupReport {
        backup_path: out_backup_db_path.to_path_buf(),
        summary: FullBackupSummary {
            schema_version: FULL_BACKUP_SCHEMA_VERSION,
            created_at,
            calibre_rs_version,
            source_library_uuid,
            book_count,
            file_count,
            unique_blob_count,
            uncompressed_bytes,
            stored_bytes,
            dedup_saved_bytes,
            manifest_sha256,
            includes_state,
            includes_voices,
            notes: opts.notes.clone(),
        },
    })
}

/// Inspect a `.genesis-backup.db` (or legacy `.calibre-backup.db`) file read-only and return its manifest summary.
pub async fn inspect_full_db_backup(backup_db_path: &Path) -> Result<FullBackupSummary> {
    if !backup_db_path.is_file() {
        return Err(DeviceError::SourceNotFound(backup_db_path.to_path_buf()));
    }
    let conn = connect_backup_db(backup_db_path, false, true).await?;
    let manifest = backup_manifest::Entity::find_by_id(1)
        .one(&conn)
        .await?
        .ok_or_else(|| DeviceError::Migration("backup_manifest row missing".into()))?;
    let blobs = backup_blobs::Entity::find().all(&conn).await?;
    conn.close().await?;

    let unique_uncompressed: u64 = blobs
        .iter()
        .map(|b| u64::try_from(b.original_size).unwrap_or(0))
        .sum();
    let uncompressed_bytes = u64::try_from(manifest.uncompressed_bytes).unwrap_or(0);

    Ok(FullBackupSummary {
        schema_version: u32::try_from(manifest.schema_version).unwrap_or(0),
        created_at: manifest.created_at,
        calibre_rs_version: manifest.calibre_rs_version,
        source_library_uuid: manifest.source_library_uuid,
        book_count: usize::try_from(manifest.book_count).unwrap_or(0),
        file_count: usize::try_from(manifest.file_count).unwrap_or(0),
        unique_blob_count: usize::try_from(manifest.unique_blob_count).unwrap_or(0),
        uncompressed_bytes,
        stored_bytes: u64::try_from(manifest.stored_bytes).unwrap_or(0),
        dedup_saved_bytes: uncompressed_bytes.saturating_sub(unique_uncompressed),
        manifest_sha256: manifest.manifest_sha256,
        includes_state: manifest.includes_state,
        includes_voices: manifest.includes_voices,
        notes: manifest.notes,
    })
}

/// Verify SQLite integrity, every blob's size/decompressed SHA-256, every file-to-blob reference,
/// and the deterministic `manifest_sha256` seal.
pub async fn verify_full_db_backup(backup_db_path: &Path) -> Result<FullBackupVerification> {
    if !backup_db_path.is_file() {
        return Err(DeviceError::SourceNotFound(backup_db_path.to_path_buf()));
    }
    let conn = connect_backup_db(backup_db_path, false, true).await?;
    let mut errors = Vec::new();

    // 1. SQLite PRAGMA integrity_check
    let integrity_row = conn
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA integrity_check".to_string(),
        ))
        .await;
    let integrity_ok = match integrity_row {
        Ok(Some(row)) => {
            let msg: String = row.try_get_by_index(0).unwrap_or_default();
            if msg.eq_ignore_ascii_case("ok") {
                true
            } else {
                errors.push(format!("PRAGMA integrity_check failed: {msg}"));
                false
            }
        }
        Ok(None) => {
            errors.push("PRAGMA integrity_check returned no rows".to_string());
            false
        }
        Err(e) => {
            errors.push(format!("PRAGMA integrity_check error: {e}"));
            false
        }
    };

    // 2. Load manifest, blobs, and files.
    let manifest_opt = backup_manifest::Entity::find_by_id(1).one(&conn).await?;
    let Some(manifest) = manifest_opt else {
        errors.push("missing backup_manifest row (id=1)".to_string());
        let _ = conn.close().await;
        return Ok(FullBackupVerification {
            ok: false,
            integrity_ok,
            manifest_ok: false,
            blobs_checked: 0,
            files_checked: 0,
            errors,
        });
    };

    if manifest.schema_version != FULL_BACKUP_SCHEMA_VERSION as i64 {
        errors.push(format!(
            "unsupported backup schema_version: {}",
            manifest.schema_version
        ));
    }

    let blobs = backup_blobs::Entity::find()
        .order_by_asc(backup_blobs::Column::Sha256)
        .all(&conn)
        .await?;
    let files = backup_files::Entity::find()
        .order_by_asc(backup_files::Column::RelativePath)
        .all(&conn)
        .await?;
    let _ = conn.close().await;

    // 3. Verify every blob's stored_size, decompression, original_size, and SHA-256.
    let mut known_blobs: BTreeSet<String> = BTreeSet::new();
    let mut blob_digest_rows: Vec<BlobDigestRow> = Vec::with_capacity(blobs.len());
    let mut total_stored_bytes: u64 = 0;

    for blob in &blobs {
        known_blobs.insert(blob.sha256.clone());
        if blob.stored_size < 0 || blob.data.len() as i64 != blob.stored_size {
            errors.push(format!(
                "blob {} stored_size mismatch: manifest={}, actual={}",
                blob.sha256,
                blob.stored_size,
                blob.data.len()
            ));
        }
        total_stored_bytes = total_stored_bytes.saturating_add(blob.data.len() as u64);

        match decode_blob_bytes(&blob.compression, &blob.data) {
            Ok(raw) => {
                if blob.original_size < 0 || raw.len() as i64 != blob.original_size {
                    errors.push(format!(
                        "blob {} original_size mismatch: manifest={}, actual={}",
                        blob.sha256,
                        blob.original_size,
                        raw.len()
                    ));
                }
                let actual_sha = sha256_bytes(&raw);
                if actual_sha != blob.sha256 {
                    errors.push(format!(
                        "blob SHA-256 mismatch: expected={}, actual={}",
                        blob.sha256, actual_sha
                    ));
                }
            }
            Err(e) => {
                errors.push(format!("blob {} decode failed: {e}", blob.sha256));
            }
        }

        blob_digest_rows.push(BlobDigestRow {
            sha256: blob.sha256.clone(),
            compression: blob.compression.clone(),
            original_size: blob.original_size,
            stored_size: blob.stored_size,
        });
    }

    // 4. Verify every backup_files entry references an existing blob and has a safe relative path.
    let mut file_digest_rows: Vec<FileDigestRow> = Vec::with_capacity(files.len());
    let mut total_uncompressed_bytes: u64 = 0;

    for f in &files {
        if let Err(e) = validate_relative_path(Path::new(&f.relative_path)) {
            errors.push(format!(
                "unsafe relative_path in backup_files ({}): {e}",
                f.relative_path
            ));
        }
        if !known_blobs.contains(&f.blob_sha256) {
            errors.push(format!(
                "backup_files entry '{}' references missing blob '{}'",
                f.relative_path, f.blob_sha256
            ));
        }
        total_uncompressed_bytes =
            total_uncompressed_bytes.saturating_add(u64::try_from(f.original_size).unwrap_or(0));
        file_digest_rows.push(FileDigestRow {
            relative_path: f.relative_path.clone(),
            category: f.category.clone(),
            blob_sha256: f.blob_sha256.clone(),
            original_size: f.original_size,
            mtime_secs: f.mtime_secs,
        });
    }

    // 5. Recompute deterministic manifest_sha256 and cross-check counts & byte totals.
    let mut manifest_ok = true;
    if manifest.file_count != files.len() as i64 {
        errors.push(format!(
            "manifest file_count mismatch: manifest={}, actual={}",
            manifest.file_count,
            files.len()
        ));
        manifest_ok = false;
    }
    if manifest.unique_blob_count != blobs.len() as i64 {
        errors.push(format!(
            "manifest unique_blob_count mismatch: manifest={}, actual={}",
            manifest.unique_blob_count,
            blobs.len()
        ));
        manifest_ok = false;
    }
    if manifest.uncompressed_bytes != total_uncompressed_bytes as i64 {
        errors.push(format!(
            "manifest uncompressed_bytes mismatch: manifest={}, actual={}",
            manifest.uncompressed_bytes, total_uncompressed_bytes
        ));
        manifest_ok = false;
    }
    if manifest.stored_bytes != total_stored_bytes as i64 {
        errors.push(format!(
            "manifest stored_bytes mismatch: manifest={}, actual={}",
            manifest.stored_bytes, total_stored_bytes
        ));
        manifest_ok = false;
    }

    let expected_manifest_sha = compute_manifest_sha256(
        u32::try_from(manifest.schema_version).unwrap_or(0),
        &manifest.created_at,
        &manifest.calibre_rs_version,
        &manifest.source_library_uuid,
        usize::try_from(manifest.book_count).unwrap_or(0),
        files.len(),
        blobs.len(),
        total_uncompressed_bytes,
        total_stored_bytes,
        manifest.includes_state,
        manifest.includes_voices,
        manifest.notes.as_deref(),
        &file_digest_rows,
        &blob_digest_rows,
    );
    if expected_manifest_sha != manifest.manifest_sha256 {
        errors.push(format!(
            "manifest_sha256 mismatch: expected={}, actual={}",
            manifest.manifest_sha256, expected_manifest_sha
        ));
        manifest_ok = false;
    }

    let ok = integrity_ok && manifest_ok && errors.is_empty();
    Ok(FullBackupVerification {
        ok,
        integrity_ok,
        manifest_ok,
        blobs_checked: blobs.len(),
        files_checked: files.len(),
        errors,
    })
}

/// Verify and restore a `.genesis-backup.db` (or legacy `.calibre-backup.db`) archive into `target_library_dir`
/// (and optionally `target_state_dir`).
///
/// Fails closed if verification fails, if any path is unsafe/traversal, or if the
/// target directory is non-empty and `overwrite == false`.
pub async fn restore_full_db_backup(
    backup_db_path: &Path,
    target_library_dir: &Path,
    target_state_dir: Option<&Path>,
    overwrite: bool,
) -> Result<FullRestoreReport> {
    let verification = verify_full_db_backup(backup_db_path).await?;
    if !verification.ok {
        return Err(DeviceError::Migration(format!(
            "backup verification failed before restore: {}",
            verification.errors.join("; ")
        )));
    }

    if !overwrite {
        if target_library_dir.exists() && dir_is_non_empty(target_library_dir)? {
            return Err(DeviceError::Migration(format!(
                "target library directory is not empty (set overwrite=true): {}",
                target_library_dir.display()
            )));
        }
        if let Some(sdir) = target_state_dir
            && sdir.exists()
            && dir_is_non_empty(sdir)?
        {
            return Err(DeviceError::Migration(format!(
                "target state directory is not empty (set overwrite=true): {}",
                sdir.display()
            )));
        }
    }

    let conn = connect_backup_db(backup_db_path, false, true).await?;
    let manifest = backup_manifest::Entity::find_by_id(1)
        .one(&conn)
        .await?
        .ok_or_else(|| DeviceError::Migration("backup_manifest row missing".into()))?;
    let files = backup_files::Entity::find()
        .order_by_asc(backup_files::Column::RelativePath)
        .all(&conn)
        .await?;

    // Validate all destination paths before writing anything.
    let mut plan: Vec<(backup_files::Model, PathBuf, PathBuf)> = Vec::with_capacity(files.len());
    let mut will_restore_state = false;
    for f in files {
        let rel = validate_relative_path(Path::new(&f.relative_path))?;
        if let Ok(inner) = rel.strip_prefix(STATE_VIRTUAL_PREFIX) {
            let clean_inner = validate_relative_path(inner)?;
            if let Some(sdir) = target_state_dir {
                will_restore_state = true;
                plan.push((f, sdir.to_path_buf(), clean_inner));
            }
        } else {
            plan.push((f, target_library_dir.to_path_buf(), rel));
        }
    }

    fs::create_dir_all(target_library_dir)?;
    if will_restore_state && let Some(sdir) = target_state_dir {
        fs::create_dir_all(sdir)?;
    }

    let mut restored_files = 0usize;
    let mut restored_bytes = 0u64;

    for (entry, base_dir, rel) in plan {
        reject_symlinks_under(&base_dir, &rel)?;
        let blob = backup_blobs::Entity::find_by_id(&entry.blob_sha256)
            .one(&conn)
            .await?
            .ok_or_else(|| {
                DeviceError::Migration(format!(
                    "missing blob '{}' for '{}'",
                    entry.blob_sha256, entry.relative_path
                ))
            })?;
        if blob.data.len() as i64 != blob.stored_size {
            return Err(DeviceError::Migration(format!(
                "blob '{}' stored_size mismatch during restore",
                blob.sha256
            )));
        }
        let raw = decode_blob_bytes(&blob.compression, &blob.data)?;
        let actual_sha = sha256_bytes(&raw);
        if actual_sha != entry.blob_sha256 {
            return Err(DeviceError::ChecksumMismatch {
                path: base_dir.join(&rel),
                expected: entry.blob_sha256,
                actual: actual_sha,
            });
        }
        if raw.len() as i64 != entry.original_size {
            return Err(DeviceError::Migration(format!(
                "restored size mismatch for '{}': expected {}, actual {}",
                entry.relative_path,
                entry.original_size,
                raw.len()
            )));
        }

        let dst = base_dir.join(&rel);
        write_bytes_atomic(&dst, &raw)?;
        restored_files += 1;
        restored_bytes += raw.len() as u64;
    }

    let _ = conn.close().await;

    // Verify restored SeaORM library opens cleanly and matches manifest book_count.
    let restored_lib = Library::open(target_library_dir).await?;
    let verified_book_count = restored_lib.list_books().await?.len();
    let expected_books = usize::try_from(manifest.book_count).unwrap_or(0);
    if verified_book_count != expected_books {
        return Err(DeviceError::Migration(format!(
            "restored book count mismatch: expected {expected_books}, actual {verified_book_count}"
        )));
    }

    Ok(FullRestoreReport {
        restored_library_dir: target_library_dir.to_path_buf(),
        restored_state_dir: if will_restore_state {
            target_state_dir.map(PathBuf::from)
        } else {
            None
        },
        restored_files,
        restored_bytes,
        verified_book_count,
    })
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

async fn connect_backup_db(
    db_path: &Path,
    create_if_missing: bool,
    read_only: bool,
) -> Result<DatabaseConnection> {
    let mut options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(create_if_missing)
        .read_only(read_only)
        .busy_timeout(std::time::Duration::from_secs(5));
    if !read_only {
        options = options
            .journal_mode(SqliteJournalMode::Delete)
            .foreign_keys(true);
    }

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|e| DeviceError::Migration(format!("backup sqlite open error: {e}")))?;

    Ok(SqlxSqliteConnector::from_sqlx_sqlite_pool(pool))
}

async fn create_backup_schema(conn: &DatabaseConnection) -> Result<()> {
    let stmts = [
        "CREATE TABLE IF NOT EXISTS backup_manifest (
            id INTEGER PRIMARY KEY NOT NULL,
            schema_version INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            calibre_rs_version TEXT NOT NULL,
            source_library_uuid TEXT NOT NULL,
            book_count INTEGER NOT NULL,
            file_count INTEGER NOT NULL,
            unique_blob_count INTEGER NOT NULL,
            uncompressed_bytes INTEGER NOT NULL,
            stored_bytes INTEGER NOT NULL,
            manifest_sha256 TEXT NOT NULL,
            includes_state INTEGER NOT NULL,
            includes_voices INTEGER NOT NULL,
            notes TEXT
        )",
        "CREATE TABLE IF NOT EXISTS backup_blobs (
            sha256 TEXT PRIMARY KEY NOT NULL,
            compression TEXT NOT NULL,
            original_size INTEGER NOT NULL,
            stored_size INTEGER NOT NULL,
            data BLOB NOT NULL
        )",
        "CREATE TABLE IF NOT EXISTS backup_files (
            id INTEGER PRIMARY KEY NOT NULL,
            relative_path TEXT NOT NULL UNIQUE,
            category TEXT NOT NULL,
            blob_sha256 TEXT NOT NULL,
            original_size INTEGER NOT NULL,
            mtime_secs INTEGER NOT NULL,
            FOREIGN KEY (blob_sha256) REFERENCES backup_blobs(sha256)
        )",
    ];
    for sql in stmts {
        conn.execute_unprepared(sql).await?;
    }
    Ok(())
}

/// Snapshot `metadata.db` into `snap_dir` without ever modifying `library_dir`.
///
/// If WAL sidecar files are present and non-empty, copies them into the temp dir and uses
/// `VACUUM INTO` to fold committed WAL frames into a clean single-file snapshot.
async fn snapshot_metadata_db(
    library_dir: &Path,
    source_db: &Path,
    snap_dir: &Path,
) -> Result<PathBuf> {
    let raw_copy = snap_dir.join("raw_metadata.db");
    fs::copy(source_db, &raw_copy)?;

    let wal_src = library_dir.join("metadata.db-wal");
    let shm_src = library_dir.join("metadata.db-shm");
    let has_nonempty_wal = wal_src
        .metadata()
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false);

    if !has_nonempty_wal {
        return Ok(raw_copy);
    }

    fs::copy(&wal_src, snap_dir.join("raw_metadata.db-wal"))?;
    if shm_src.is_file() {
        let _ = fs::copy(&shm_src, snap_dir.join("raw_metadata.db-shm"));
    }

    let clean_copy = snap_dir.join("clean_metadata.db");
    let conn = connect_backup_db(&raw_copy, false, false).await?;
    let escaped = clean_copy.to_string_lossy().replace('\'', "''");
    conn.execute_unprepared(&format!("VACUUM INTO '{escaped}'"))
        .await?;
    let _ = conn.close().await;
    Ok(clean_copy)
}

fn walk_library_files(
    root: &Path,
    current: &Path,
    exclude_secrets: bool,
    skip_paths: &HashSet<PathBuf>,
    out: &mut Vec<StagedFile>,
) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(DeviceError::SymlinkRejected(path));
        }
        if let Ok(canon) = path.canonicalize()
            && skip_paths.contains(&canon)
        {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| DeviceError::UnsafePath(path.display().to_string()))?;
        let rel_str = path_to_posix_string(rel)?;

        if meta.file_type().is_dir() {
            walk_library_files(root, &path, exclude_secrets, skip_paths, out)?;
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }

        // Skip metadata.db (handled via disposable snapshot) and its journal sidecars / temp files.
        if rel_str == "metadata.db"
            || rel_str == "metadata.db-wal"
            || rel_str == "metadata.db-shm"
            || rel_str == "metadata.db-journal"
            || is_temp_artifact(&path)
        {
            continue;
        }
        if exclude_secrets && is_secret_path(rel) {
            continue;
        }

        out.push(StagedFile {
            category: classify_library_file(rel),
            relative_path: rel_str,
            source_path: path,
            mtime_secs: meta_mtime_secs(&meta),
            is_snapshot_db: false,
        });
    }
    Ok(())
}

fn walk_state_files(
    root: &Path,
    current: &Path,
    include_user_voices: bool,
    exclude_secrets: bool,
    skip_paths: &HashSet<PathBuf>,
    out: &mut Vec<StagedFile>,
    includes_voices: &mut bool,
) -> Result<()> {
    let read_dir = match fs::read_dir(current) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(DeviceError::Io(e)),
    };
    let mut entries: Vec<PathBuf> = read_dir
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(DeviceError::Io(e)),
        };
        if meta.file_type().is_symlink() {
            return Err(DeviceError::SymlinkRejected(path));
        }
        if let Ok(canon) = path.canonicalize()
            && skip_paths.contains(&canon)
        {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| DeviceError::UnsafePath(path.display().to_string()))?;

        if meta.file_type().is_dir() {
            // Skip recursive backup archives/temp files inside `<state_dir>/backups`.
            if rel == Path::new("backups") || rel.starts_with("backups") {
                continue;
            }
            walk_state_files(
                root,
                &path,
                include_user_voices,
                exclude_secrets,
                skip_paths,
                out,
                includes_voices,
            )?;
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }
        if is_temp_artifact(&path) {
            continue;
        }
        if exclude_secrets && is_secret_path(rel) {
            continue;
        }

        let is_voice = is_voice_path(rel);
        if is_voice && !include_user_voices {
            continue;
        }
        if is_voice {
            *includes_voices = true;
        }

        let category = if is_voice {
            "voice"
        } else if is_sqlite_ext(&path) {
            "state_db"
        } else {
            "state_file"
        };

        let inner_posix = path_to_posix_string(rel)?;
        let virtual_rel = format!("{STATE_VIRTUAL_PREFIX}/{inner_posix}");
        validate_relative_path(Path::new(&virtual_rel))?;

        out.push(StagedFile {
            relative_path: virtual_rel,
            category,
            source_path: path,
            mtime_secs: meta_mtime_secs(&meta),
            is_snapshot_db: false,
        });
    }
    Ok(())
}

fn path_to_posix_string(rel: &Path) -> Result<String> {
    let clean = validate_relative_path(rel)?;
    let mut parts = Vec::new();
    for comp in clean.components() {
        let s = comp
            .as_os_str()
            .to_str()
            .ok_or_else(|| DeviceError::UnsafePath(format!("non-UTF-8 path: {}", rel.display())))?;
        parts.push(s);
    }
    Ok(parts.join("/"))
}

fn classify_library_file(rel: &Path) -> &'static str {
    let file_name = rel
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if file_name == "metadata.db" {
        return "metadata_db";
    }
    if file_name == "metadata.opf" || file_name.ends_with(".opf") {
        return "opf";
    }
    if matches!(
        file_name.as_str(),
        "cover.jpg" | "cover.jpeg" | "cover.png" | "cover.webp"
    ) {
        return "cover";
    }
    let rel_lower = rel.to_string_lossy().to_ascii_lowercase();
    if file_name.contains("calibre-position")
        || file_name.ends_with(".position.json")
        || rel_lower.contains("readalong/")
        || rel_lower.starts_with(".voicebox/")
        || file_name.ends_with(".genesis-manifest.json")
        || file_name.ends_with(".calibre-rs-manifest.json")
    {
        return "sidecar";
    }
    let ext = rel
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "epub"
            | "kepub"
            | "mobi"
            | "azw"
            | "azw3"
            | "pdf"
            | "cbz"
            | "cbr"
            | "fb2"
            | "lit"
            | "lrf"
            | "pdb"
            | "rtf"
            | "txt"
            | "djvu"
            | "djv"
            | "htmlz"
            | "txtz"
            | "m4b"
            | "m4a"
            | "mp3"
            | "flac"
            | "ogg"
            | "opus"
            | "wav"
            | "aac"
    ) {
        return "format";
    }
    "other"
}

fn is_voice_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        matches!(s.as_str(), "voices" | "user_voices" | "voice_profiles")
    })
}

fn is_secret_path(rel: &Path) -> bool {
    let name = rel
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        name.as_str(),
        ".env"
            | "auth.json"
            | "jwt.key"
            | "jwt.secret"
            | "jwt_secret"
            | "secret.key"
            | "secrets.json"
            | "credentials.json"
            | "api_keys.json"
            | "session.secret"
    ) {
        return true;
    }
    if name.starts_with(".env.")
        || name.starts_with("jwt_secret")
        || name.starts_with("auth_secret")
        || name.starts_with("session_secret")
        || name.starts_with("oauth_token")
    {
        return true;
    }
    matches!(
        rel.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("pem" | "key" | "jwt" | "p12" | "pfx")
    )
}

fn is_temp_artifact(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    name.ends_with(".tmp")
        || name.ends_with("-shm")
        || name.ends_with(".shm")
        || name.starts_with(".genesis-backup-")
        || name.starts_with(".calibre-backup-")
        || name.starts_with(".genesis-migrate-")
        || name.starts_with(".calibre-migrate-")
}

fn is_sqlite_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("db" | "sqlite" | "sqlite3")
    )
}

fn is_compressible_entry(category: &str, relative_path: &str) -> bool {
    if matches!(category, "metadata_db" | "opf" | "state_db" | "sidecar") {
        return true;
    }
    matches!(
        Path::new(relative_path)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some(
            "db" | "sqlite"
                | "sqlite3"
                | "opf"
                | "txt"
                | "json"
                | "xml"
                | "html"
                | "htm"
                | "xhtml"
                | "css"
                | "md"
                | "csv"
                | "svg"
                | "nfo"
                | "yaml"
                | "yml"
                | "toml"
                | "log"
                | "vtt"
                | "srt"
        )
    )
}

fn decode_blob_bytes(compression: &str, data: &[u8]) -> Result<Vec<u8>> {
    match compression {
        "none" => Ok(data.to_vec()),
        "deflate" => {
            let mut decoder = DeflateDecoder::new(data);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok(out)
        }
        other => Err(DeviceError::Migration(format!(
            "unsupported blob compression method: {other}"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_manifest_sha256(
    schema_version: u32,
    created_at: &str,
    calibre_rs_version: &str,
    source_library_uuid: &str,
    book_count: usize,
    file_count: usize,
    unique_blob_count: usize,
    uncompressed_bytes: u64,
    stored_bytes: u64,
    includes_state: bool,
    includes_voices: bool,
    notes: Option<&str>,
    files: &[FileDigestRow],
    blobs: &[BlobDigestRow],
) -> String {
    let mut hasher = Sha256::new();
    let mut feed = |s: &str| {
        hasher.update((s.len() as u64).to_le_bytes());
        hasher.update(s.as_bytes());
    };

    feed("calibre-rs-full-backup-v1");
    feed(&schema_version.to_string());
    feed(created_at);
    feed(calibre_rs_version);
    feed(source_library_uuid);
    feed(&book_count.to_string());
    feed(&file_count.to_string());
    feed(&unique_blob_count.to_string());
    feed(&uncompressed_bytes.to_string());
    feed(&stored_bytes.to_string());
    feed(if includes_state { "1" } else { "0" });
    feed(if includes_voices { "1" } else { "0" });
    feed(notes.unwrap_or(""));

    let mut sorted_files: Vec<&FileDigestRow> = files.iter().collect();
    sorted_files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    for f in sorted_files {
        feed("F");
        feed(&f.relative_path);
        feed(&f.category);
        feed(&f.blob_sha256);
        feed(&f.original_size.to_string());
        feed(&f.mtime_secs.to_string());
    }

    let mut sorted_blobs: Vec<&BlobDigestRow> = blobs.iter().collect();
    sorted_blobs.sort_by(|a, b| a.sha256.cmp(&b.sha256));
    for b in sorted_blobs {
        feed("B");
        feed(&b.sha256);
        feed(&b.compression);
        feed(&b.original_size.to_string());
        feed(&b.stored_size.to_string());
    }

    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &byte in &digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn file_mtime_secs(path: &Path) -> i64 {
    fs::symlink_metadata(path)
        .ok()
        .map(|m| meta_mtime_secs(&m))
        .unwrap_or(0)
}

fn meta_mtime_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn dir_is_non_empty(dir: &Path) -> Result<bool> {
    let mut it = fs::read_dir(dir)?;
    Ok(it.next().is_some())
}

fn write_bytes_atomic(dst: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| DeviceError::UnsafePath("destination missing parent".into()))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".calibre-restore-{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, dst)?;
    if let Ok(d) = File::open(parent) {
        let _ = d.sync_all();
    }
    Ok(())
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_secret_path;
    use std::path::Path;

    #[test]
    fn is_secret_path_excludes_jwt_secret_and_known_credentials() {
        for secret in [
            "jwt.secret",
            "state/jwt.secret",
            "JWT.SECRET",
            "jwt.key",
            "jwt_secret",
            "jwt_secret.txt",
            "session.secret",
            ".env",
            ".env.local",
            "server.pem",
            "tls.key",
            "auth.json",
        ] {
            assert!(is_secret_path(Path::new(secret)), "expected secret: {secret}");
        }

        for safe in [
            "metadata.db",
            "Author/Book (1)/cover.jpg",
            "notes/jwt_notes.txt",
            "readalong/book1.json",
        ] {
            assert!(!is_secret_path(Path::new(safe)), "unexpected secret: {safe}");
        }
    }
}
