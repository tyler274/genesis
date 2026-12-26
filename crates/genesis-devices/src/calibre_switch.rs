//! Easy, zero-mutation discovery and switchover from Python Calibre libraries.
//!
//! Source Python Calibre libraries are strictly read-only during discovery,
//! verification, and safe-copy migration (every `metadata.db` inspection uses
//! a disposable temporary snapshot copy via SeaORM).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use genesis_db::Library;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{DeviceError, Result};
use crate::full_db_backup::{FullBackupOptions, create_full_db_backup, verify_full_db_backup};
use crate::migrate::{MigrationOptions, MigrationReport, execute_migration};

/// Summary of an existing Python Calibre library discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredCalibreLibrary {
    pub path: PathBuf,
    pub name: String,
    pub book_count: usize,
    pub total_bytes: u64,
    pub format_counts: BTreeMap<String, usize>,
    pub custom_column_count: usize,
    pub virtual_library_count: usize,
    pub saved_search_count: usize,
    pub source_hint: String,
}

/// Strategy used by [`switch_from_python_calibre`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchMode {
    /// Migrate into a separate target directory via verified copy, leaving source untouched.
    SafeCopyMigrate,
    /// Create a verified `.genesis-backup.db` full backup first, then verify source opens in SeaORM.
    InPlaceWithBackup,
}

/// Outcome returned by [`switch_from_python_calibre`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchReport {
    pub mode: SwitchMode,
    pub source: PathBuf,
    pub target: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub migration_report: Option<MigrationReport>,
    pub verified_book_count: usize,
    pub warnings: Vec<String>,
}

/// Discover Python Calibre libraries read-only from config files and default directories.
///
/// Scans:
/// - `config_dir/calibre/global.py.json` (`library_path`)
/// - `config_dir/calibre/gui.json` (`library_usage_stats` keys)
/// - `home_dir/Calibre Library`, `home_dir/Documents/Calibre Library`, `home_dir/Books/Calibre Library`
///
/// When `home_dir` is `Some` and `config_dir` is `None`, checks `home_dir/.config` rather than
/// probing the process's real `XDG_CONFIG_HOME` / `HOME` environment variables.
pub async fn discover_python_calibre_libraries(
    home_dir: Option<&Path>,
    config_dir: Option<&Path>,
) -> Vec<DiscoveredCalibreLibrary> {
    let resolved_home = match home_dir {
        Some(h) => Some(h.to_path_buf()),
        None if config_dir.is_none() => std::env::var_os("HOME").map(PathBuf::from),
        None => None,
    };

    let resolved_config = match config_dir {
        Some(c) => Some(c.to_path_buf()),
        None if home_dir.is_some() => resolved_home.as_ref().map(|h| h.join(".config")),
        None => std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| resolved_home.as_ref().map(|h| h.join(".config"))),
    };

    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();

    if let Some(ref cfg_dir) = resolved_config {
        let global_json = cfg_dir.join("calibre").join("global.py.json");
        if let Some(lib_path) = read_global_library_path(&global_json) {
            candidates.push((lib_path, "global.py.json"));
        }

        let gui_json = cfg_dir.join("calibre").join("gui.json");
        for lib_path in read_gui_library_paths(&gui_json) {
            candidates.push((lib_path, "gui.json"));
        }
    }

    if let Some(ref home) = resolved_home {
        for rel in [
            "Calibre Library",
            "Documents/Calibre Library",
            "Books/Calibre Library",
        ] {
            candidates.push((home.join(rel), "default_dir"));
        }
    }

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut discovered = Vec::new();

    for (raw_path, hint) in candidates {
        if !raw_path.is_dir() {
            continue;
        }
        let canon = match raw_path.canonicalize() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if !seen.insert(canon.clone()) {
            continue;
        }

        let db_path = canon.join("metadata.db");
        let Ok(db_meta) = fs::symlink_metadata(&db_path) else {
            continue;
        };
        if db_meta.file_type().is_symlink() || !db_meta.file_type().is_file() {
            continue;
        }

        if let Ok(info) = inspect_library_readonly(&canon, hint).await {
            discovered.push(info);
        }
    }

    discovered
}

/// Switch from an existing Python Calibre library using either safe-copy migration
/// or verified full-DB backup prior to opening in place.
pub async fn switch_from_python_calibre(
    source: &Path,
    target: &Path,
    mode: SwitchMode,
    backup_dir: Option<&Path>,
) -> Result<SwitchReport> {
    let source_db = source.join("metadata.db");
    let meta = fs::symlink_metadata(&source_db).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            DeviceError::SourceNotFound(source_db.clone())
        } else {
            DeviceError::Io(e)
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(source_db));
    }

    match mode {
        SwitchMode::SafeCopyMigrate => {
            let report = execute_migration(&MigrationOptions {
                source: source.to_path_buf(),
                target: target.to_path_buf(),
                apply: true,
                readalong_dir: None,
                rollback_dir: None,
            })
            .await?;

            let verified_book_count = report.target_book_count.unwrap_or(report.plan.book_count);
            let warnings = report.plan.warnings.clone();

            Ok(SwitchReport {
                mode,
                source: source.to_path_buf(),
                target: target.to_path_buf(),
                backup_path: None,
                migration_report: Some(report),
                verified_book_count,
                warnings,
            })
        }
        SwitchMode::InPlaceWithBackup => {
            let resolved_backup_dir = backup_dir.map(PathBuf::from).unwrap_or_else(|| {
                source
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join("genesis-backups")
            });
            fs::create_dir_all(&resolved_backup_dir)?;

            let lib_name = sanitize_backup_stem(
                source
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("library"),
            );
            let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
            let backup_path =
                resolved_backup_dir.join(format!("{lib_name}-{stamp}.genesis-backup.db"));

            let backup_report = create_full_db_backup(
                source,
                &backup_path,
                &FullBackupOptions {
                    include_state_dir: None,
                    include_user_voices: false,
                    exclude_secrets: true,
                    compress_blobs: true,
                    notes: Some(format!("Pre-switch backup of {}", source.display())),
                },
            )
            .await?;

            let verification = verify_full_db_backup(&backup_report.backup_path).await?;
            if !verification.ok {
                return Err(DeviceError::Migration(format!(
                    "pre-switch backup failed verification: {}",
                    verification.errors.join("; ")
                )));
            }

            // Verify source metadata.db opens cleanly via SeaORM using a disposable snapshot
            // so the source directory remains byte-for-byte untouched.
            let (verified_book_count, mut warnings) = verify_source_opens_readonly(source).await?;
            if verified_book_count != backup_report.summary.book_count {
                warnings.push(format!(
                    "book count changed between backup ({}) and verification ({})",
                    backup_report.summary.book_count, verified_book_count
                ));
            }

            Ok(SwitchReport {
                mode,
                source: source.to_path_buf(),
                target: source.to_path_buf(),
                backup_path: Some(backup_report.backup_path),
                migration_report: None,
                verified_book_count,
                warnings,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn read_global_library_path(path: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("library_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

fn read_gui_library_paths(path: &Path) -> Vec<PathBuf> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(stats) = val.get("library_usage_stats").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut keys: Vec<PathBuf> = stats
        .keys()
        .filter(|k| !k.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    keys.sort();
    keys
}

async fn inspect_library_readonly(
    lib_dir: &Path,
    source_hint: &str,
) -> Result<DiscoveredCalibreLibrary> {
    let snap_dir = std::env::temp_dir().join(format!("calibre-switch-ro-{}", Uuid::new_v4()));
    fs::create_dir_all(&snap_dir)?;
    let _guard = TempDirCleanup(snap_dir.clone());
    copy_db_with_optional_wal(lib_dir, &snap_dir)?;

    let lib = Library::open(&snap_dir).await?;
    let books = lib.list_books().await?;
    let mut format_counts: BTreeMap<String, usize> = BTreeMap::new();
    for book in &books {
        for fmt in &book.formats {
            *format_counts
                .entry(fmt.format.to_ascii_uppercase())
                .or_insert(0) += 1;
        }
    }

    let custom_column_count = lib.list_custom_columns().await.map(|v| v.len()).unwrap_or(0);
    let virtual_library_count = lib
        .list_virtual_libraries()
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let saved_search_count = lib.list_saved_searches().await.map(|m| m.len()).unwrap_or(0);
    let _ = lib.db().clone().close().await;

    let name = lib_dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Calibre Library")
        .to_string();
    let total_bytes = sum_dir_bytes(lib_dir);

    Ok(DiscoveredCalibreLibrary {
        path: lib_dir.to_path_buf(),
        name,
        book_count: books.len(),
        total_bytes,
        format_counts,
        custom_column_count,
        virtual_library_count,
        saved_search_count,
        source_hint: source_hint.to_string(),
    })
}

async fn verify_source_opens_readonly(source: &Path) -> Result<(usize, Vec<String>)> {
    let snap_dir = std::env::temp_dir().join(format!("calibre-switch-verify-{}", Uuid::new_v4()));
    fs::create_dir_all(&snap_dir)?;
    let _guard = TempDirCleanup(snap_dir.clone());
    copy_db_with_optional_wal(source, &snap_dir)?;

    let lib = Library::open(&snap_dir).await?;
    let books = lib.list_books().await?;
    let integrity = lib.check_integrity().await?;
    let _ = lib.db().clone().close().await;

    let mut warnings = Vec::new();
    if !integrity.pragma_integrity.eq_ignore_ascii_case("ok") {
        warnings.push(format!(
            "PRAGMA integrity_check reported: {}",
            integrity.pragma_integrity
        ));
    }
    Ok((books.len(), warnings))
}

fn copy_db_with_optional_wal(source_dir: &Path, snap_dir: &Path) -> Result<()> {
    let src_db = source_dir.join("metadata.db");
    fs::copy(&src_db, snap_dir.join("metadata.db"))?;
    let wal = source_dir.join("metadata.db-wal");
    if wal.is_file() {
        let _ = fs::copy(&wal, snap_dir.join("metadata.db-wal"));
    }
    let shm = source_dir.join("metadata.db-shm");
    if shm.is_file() {
        let _ = fs::copy(&shm, snap_dir.join("metadata.db-shm"));
    }
    Ok(())
}

fn sum_dir_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            total = total.saturating_add(sum_dir_bytes(&p));
        } else if meta.file_type().is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn sanitize_backup_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "library".to_string()
    } else {
        trimmed.to_string()
    }
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
