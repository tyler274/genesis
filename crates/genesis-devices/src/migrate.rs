//! Zero-loss dry-run planner, SHA-256-verified copy, and rollback for Python Calibre libraries.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use genesis_db::Library;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{DeviceError, Result};
use crate::sync::{reject_symlinks_under, sha256_file, validate_relative_path};

/// Parameters controlling library migration planning and execution.
#[derive(Debug, Clone)]
pub struct MigrationOptions {
    /// Source Python Calibre library directory (must contain `metadata.db`).
    pub source: PathBuf,
    /// Target directory for the verified migrated library.
    pub target: PathBuf,
    /// When `false`, run strictly as a dry-run without touching `target` or `source`.
    pub apply: bool,
    /// Optional explicit directory containing read-along JSON marks.
    pub readalong_dir: Option<PathBuf>,
    /// Optional directory where rollback snapshots are stored when `target` already exists.
    pub rollback_dir: Option<PathBuf>,
}

/// Custom column definition discovered in a source Calibre `metadata.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromQueryResult)]
pub struct CustomColumnInfo {
    pub id: i64,
    pub label: String,
    pub name: String,
    pub datatype: String,
    pub is_multiple: bool,
    pub normalized: bool,
    pub mark_for_delete: bool,
}

/// Classification of a file scheduled for migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationFileCategory {
    Database,
    Format,
    Opf,
    Cover,
    ReadAlong,
    Other,
}

/// Verified manifest entry for a single file to migrate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationFileEntry {
    pub relative_path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
    pub category: MigrationFileCategory,
}

/// Complete dry-run plan produced before migrating any bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationPlan {
    pub source: PathBuf,
    pub target: PathBuf,
    pub book_count: usize,
    pub format_count: usize,
    pub opf_count: usize,
    pub readalong_count: usize,
    pub custom_columns: Vec<CustomColumnInfo>,
    pub files: Vec<MigrationFileEntry>,
    pub warnings: Vec<String>,
    pub integrity_ok: bool,
    pub total_bytes: u64,
}

/// Final report returned by [`execute_migration`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    pub applied: bool,
    pub plan: MigrationPlan,
    pub rollback_snapshot: Option<PathBuf>,
    pub verified_files: usize,
    pub target_book_count: Option<usize>,
}

/// Build a zero-mutation migration plan for `opts.source`.
///
/// Opens a temporary snapshot copy of `metadata.db` through SeaORM (`genesis_db::Library`)
/// so the source library's `metadata.db` is never mutated (not even by SQLite journal/WAL
/// side-effects).
pub async fn plan_migration(opts: &MigrationOptions) -> Result<MigrationPlan> {
    let source = &opts.source;
    let source_db = source.join("metadata.db");
    if !source_db.is_file() {
        return Err(DeviceError::Migration(format!(
            "source metadata.db not found at {}",
            source_db.display()
        )));
    }
    if fs::symlink_metadata(&source_db)?.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(source_db));
    }

    let (db_sha, db_size) = sha256_file(&source_db)?;

    // Copy metadata.db into a disposable directory before opening with SeaORM/SQLite
    // so the source directory stays byte-for-byte untouched even during dry-run.
    let snap_dir = std::env::temp_dir().join(format!("calibre-migrate-ro-{}", Uuid::new_v4()));
    fs::create_dir_all(&snap_dir)?;
    let _guard = TempDirCleanup(snap_dir.clone());
    fs::copy(&source_db, snap_dir.join("metadata.db"))?;

    let lib = Library::open(&snap_dir).await?;
    let books = lib.list_books().await?;
    let custom_columns = query_custom_columns(&lib).await?;
    let integrity = lib.check_integrity().await?;

    let mut warnings = Vec::new();
    if integrity.pragma_integrity.to_lowercase() != "ok" {
        warnings.push(format!(
            "PRAGMA integrity_check reported: {}",
            integrity.pragma_integrity
        ));
    }
    if !custom_columns.is_empty() {
        warnings.push(format!(
            "source defines {} custom column(s); metadata.db preserved verbatim",
            custom_columns.len()
        ));
    }

    let mut files: BTreeMap<PathBuf, MigrationFileEntry> = BTreeMap::new();
    files.insert(
        PathBuf::from("metadata.db"),
        MigrationFileEntry {
            relative_path: PathBuf::from("metadata.db"),
            size_bytes: db_size,
            sha256: db_sha,
            category: MigrationFileCategory::Database,
        },
    );

    let mut format_count = 0usize;
    let mut opf_count = 0usize;
    for book in &books {
        let book_dir = source.join(&book.path);
        for fmt in &book.formats {
            let expected_name = format!("{}.{}", fmt.name, fmt.format.to_lowercase());
            let rel = validate_relative_path(&Path::new(&book.path).join(&expected_name))?;
            let src_file = source.join(&rel);
            if src_file.exists() {
                let (sha, size) = sha256_file(&src_file)?;
                files.insert(
                    rel.clone(),
                    MigrationFileEntry {
                        relative_path: rel,
                        size_bytes: size,
                        sha256: sha,
                        category: MigrationFileCategory::Format,
                    },
                );
                format_count += 1;
            } else {
                warnings.push(format!(
                    "missing format file for book {}: {}",
                    book.id,
                    rel.display()
                ));
            }
        }

        let opf_rel = Path::new(&book.path).join("metadata.opf");
        if book_dir.join("metadata.opf").exists() {
            let rel = validate_relative_path(&opf_rel)?;
            let (sha, size) = sha256_file(&source.join(&rel))?;
            files.insert(
                rel.clone(),
                MigrationFileEntry {
                    relative_path: rel,
                    size_bytes: size,
                    sha256: sha,
                    category: MigrationFileCategory::Opf,
                },
            );
            opf_count += 1;
        } else {
            warnings.push(format!("missing metadata.opf for book {}", book.id));
        }

        let cover_rel = Path::new(&book.path).join("cover.jpg");
        if book_dir.join("cover.jpg").exists() {
            let rel = validate_relative_path(&cover_rel)?;
            let (sha, size) = sha256_file(&source.join(&rel))?;
            files.insert(
                rel.clone(),
                MigrationFileEntry {
                    relative_path: rel,
                    size_bytes: size,
                    sha256: sha,
                    category: MigrationFileCategory::Cover,
                },
            );
        }
    }

    // Collect read-along JSON marks (from explicit dir or standard source-local locations).
    let mut readalong_count = 0usize;
    let mut readalong_sources = Vec::new();
    if let Some(dir) = &opts.readalong_dir {
        readalong_sources.push((dir.clone(), PathBuf::from("readalong")));
    } else {
        for candidate in [".voicebox/readalong", "readalong"] {
            let p = source.join(candidate);
            if p.is_dir() {
                readalong_sources.push((p, PathBuf::from(candidate)));
            }
        }
    }
    for (ra_root, dest_prefix) in readalong_sources {
        collect_readalong_json(&ra_root, &ra_root, &dest_prefix, &mut files, &mut warnings, &mut readalong_count)?;
    }

    let total_bytes = files.values().map(|f| f.size_bytes).sum();
    let integrity_ok = integrity.pragma_integrity.to_lowercase() == "ok"
        && warnings.iter().all(|w| !w.starts_with("missing format file"));

    Ok(MigrationPlan {
        source: source.clone(),
        target: opts.target.clone(),
        book_count: books.len(),
        format_count,
        opf_count,
        readalong_count,
        custom_columns,
        files: files.into_values().collect(),
        warnings,
        integrity_ok,
        total_bytes,
    })
}

/// Execute a dry-run (default) or verified copy migration with rollback on failure.
///
/// The source library is **never** mutated in either mode.
pub async fn execute_migration(opts: &MigrationOptions) -> Result<MigrationReport> {
    let plan = plan_migration(opts).await?;
    if !opts.apply {
        return Ok(MigrationReport {
            applied: false,
            plan,
            rollback_snapshot: None,
            verified_files: 0,
            target_book_count: None,
        });
    }

    let target = &opts.target;
    if target == &opts.source {
        return Err(DeviceError::Migration(
            "target library directory must differ from source".into(),
        ));
    }

    let target_existed = target.exists();
    let mut rollback_snapshot = None;
    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut backed_up_files: Vec<PathBuf> = Vec::new();

    if target_existed {
        let snap_root = opts.rollback_dir.clone().unwrap_or_else(|| {
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            parent.join(format!(".calibre-migrate-rollback-{}", Uuid::new_v4()))
        });
        fs::create_dir_all(&snap_root)?;
        for entry in &plan.files {
            let dst = target.join(&entry.relative_path);
            if dst.exists() {
                let bak = snap_root.join(&entry.relative_path);
                if let Some(p) = bak.parent() {
                    fs::create_dir_all(p)?;
                }
                fs::copy(&dst, &bak)?;
                backed_up_files.push(entry.relative_path.clone());
            }
        }
        rollback_snapshot = Some(snap_root);
    } else {
        fs::create_dir_all(target)?;
    }

    let copy_and_verify = async {
        let mut verified_files = 0usize;
        for entry in &plan.files {
            let rel = validate_relative_path(&entry.relative_path)?;
            let src = resolve_source_file(opts, entry)?;
            reject_symlinks_under(target, &rel)?;

            let dst = target.join(&rel);
            let existed_before = dst.exists();
            copy_verified_atomic(&src, &dst, &entry.sha256)?;
            if !existed_before {
                created_files.push(rel);
            }
            verified_files += 1;
        }

        // Verify migrated metadata.db opens cleanly via SeaORM and preserves book count.
        let migrated_lib = Library::open(target).await?;
        let migrated_books = migrated_lib.list_books().await?;
        if migrated_books.len() != plan.book_count {
            return Err(DeviceError::Migration(format!(
                "book count mismatch after migration: source={}, target={}",
                plan.book_count,
                migrated_books.len()
            )));
        }
        Ok((verified_files, migrated_books.len()))
    }
    .await;

    match copy_and_verify {
        Ok((verified_files, target_book_count)) => Ok(MigrationReport {
            applied: true,
            plan,
            rollback_snapshot,
            verified_files,
            target_book_count: Some(target_book_count),
        }),
        Err(err) => {
            let rollback_ok = rollback_target(
                target,
                target_existed,
                rollback_snapshot.as_deref(),
                &backed_up_files,
                &created_files,
            );
            Err(DeviceError::RollbackTriggered {
                cause: err.to_string(),
                rollback_ok,
            })
        }
    }
}

fn resolve_source_file(opts: &MigrationOptions, entry: &MigrationFileEntry) -> Result<PathBuf> {
    if entry.category == MigrationFileCategory::ReadAlong
        && let Some(ra_dir) = &opts.readalong_dir
            && let Ok(stripped) = entry.relative_path.strip_prefix("readalong") {
                return Ok(ra_dir.join(stripped));
            }
    Ok(opts.source.join(&entry.relative_path))
}

fn copy_verified_atomic(src: &Path, dst: &Path, expected_sha: &str) -> Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| DeviceError::UnsafePath("destination missing parent".into()))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".calibre-migrate-{}.tmp", Uuid::new_v4()));

    let res = (|| -> Result<()> {
        let mut reader = File::open(src)?;
        let mut writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
        }
        writer.sync_all()?;
        drop(writer);

        let stream_sha = hex_lower(&hasher.finalize());
        if !stream_sha.eq_ignore_ascii_case(expected_sha) {
            return Err(DeviceError::ChecksumMismatch {
                path: dst.to_path_buf(),
                expected: expected_sha.to_string(),
                actual: stream_sha,
            });
        }
        let (disk_sha, _) = sha256_file(&tmp)?;
        if !disk_sha.eq_ignore_ascii_case(expected_sha) {
            return Err(DeviceError::ChecksumMismatch {
                path: dst.to_path_buf(),
                expected: expected_sha.to_string(),
                actual: disk_sha,
            });
        }
        Ok(())
    })();

    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    fs::rename(&tmp, dst)?;
    if let Ok(d) = File::open(parent) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn rollback_target(
    target: &Path,
    target_existed: bool,
    snapshot: Option<&Path>,
    backed_up: &[PathBuf],
    created: &[PathBuf],
) -> bool {
    let mut ok = true;
    for rel in created {
        let p = target.join(rel);
        if p.exists() && fs::remove_file(&p).is_err() {
            ok = false;
        }
    }
    if let Some(snap_root) = snapshot {
        for rel in backed_up {
            let bak = snap_root.join(rel);
            let dst = target.join(rel);
            if let Some(p) = dst.parent() {
                let _ = fs::create_dir_all(p);
            }
            if fs::copy(&bak, &dst).is_err() {
                ok = false;
            }
        }
    }
    if !target_existed && fs::remove_dir_all(target).is_err() {
        ok = false;
    }
    ok
}

async fn query_custom_columns(lib: &Library) -> Result<Vec<CustomColumnInfo>> {
    let exists_sql =
        "SELECT name FROM sqlite_master WHERE type='table' AND name='custom_columns'".to_string();
    let row = lib
        .db()
        .query_one_raw(Statement::from_string(DbBackend::Sqlite, exists_sql))
        .await?;
    if row.is_none() {
        return Ok(Vec::new());
    }
    let sql = "SELECT id, label, name, datatype, is_multiple, normalized, mark_for_delete \
               FROM custom_columns ORDER BY id ASC"
        .to_string();
    let cols = CustomColumnInfo::find_by_statement(Statement::from_string(DbBackend::Sqlite, sql))
        .all(lib.db())
        .await?;
    Ok(cols)
}

fn collect_readalong_json(
    ra_root: &Path,
    current: &Path,
    dest_prefix: &Path,
    files: &mut BTreeMap<PathBuf, MigrationFileEntry>,
    warnings: &mut Vec<String>,
    count: &mut usize,
) -> Result<()> {
    let entries = match fs::read_dir(current) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(DeviceError::Io(e)),
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            warnings.push(format!("skipping symlink in readalong dir: {}", path.display()));
            continue;
        }
        if meta.file_type().is_dir() {
            collect_readalong_json(ra_root, &path, dest_prefix, files, warnings, count)?;
        } else if meta.file_type().is_file()
            && path.extension().and_then(|s| s.to_str()) == Some("json")
        {
            let raw = fs::read_to_string(&path)?;
            if let Err(e) = serde_json::from_str::<serde_json::Value>(&raw) {
                warnings.push(format!(
                    "invalid read-along JSON {}: {e}",
                    path.display()
                ));
                continue;
            }
            let rel_inside = path
                .strip_prefix(ra_root)
                .map_err(|_| DeviceError::UnsafePath(path.display().to_string()))?;
            let rel = validate_relative_path(&dest_prefix.join(rel_inside))?;
            let (sha, size) = sha256_file(&path)?;
            files.insert(
                rel.clone(),
                MigrationFileEntry {
                    relative_path: rel,
                    size_bytes: size,
                    sha256: sha,
                    category: MigrationFileCategory::ReadAlong,
                },
            );
            *count += 1;
        }
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
