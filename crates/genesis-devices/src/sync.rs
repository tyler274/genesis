//! Metadata/collection sync planning and atomic SHA-256-verified book transfers.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::detect::{DetectedDevice, DeviceKind};
use crate::error::{DeviceError, Result};

/// Schema version for `.genesis-manifest.json`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Compute lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// Compute lowercase hex SHA-256 digest and byte length of a regular file.
pub fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            DeviceError::SourceNotFound(path.to_path_buf())
        } else {
            DeviceError::Io(e)
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(path.to_path_buf()));
    }
    if !meta.file_type().is_file() {
        return Err(DeviceError::UnsafePath(format!(
            "not a regular file: {}",
            path.display()
        )));
    }

    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex_lower(&hasher.finalize()), total))
}

/// Validate that a relative destination path contains no absolute roots, prefixes, or `..`.
pub fn validate_relative_path(rel: &Path) -> Result<PathBuf> {
    if rel.as_os_str().is_empty() {
        return Err(DeviceError::UnsafePath("empty relative path".into()));
    }
    if rel.is_absolute() {
        return Err(DeviceError::UnsafePath(format!(
            "absolute path not allowed: {}",
            rel.display()
        )));
    }
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.contains('\0') {
                    return Err(DeviceError::UnsafePath(format!(
                        "null byte in path: {}",
                        rel.display()
                    )));
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(DeviceError::UnsafePath(format!(
                    "traversal or root component not allowed: {}",
                    rel.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(DeviceError::UnsafePath(format!(
            "path resolves to empty: {}",
            rel.display()
        )));
    }
    Ok(clean)
}

/// Reject symlinks along `base / rel` without creating missing directories.
pub fn reject_symlinks_under(base: &Path, rel: &Path) -> Result<()> {
    let base_meta = fs::symlink_metadata(base)?;
    if base_meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(base.to_path_buf()));
    }
    let mut current = base.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(seg) = comp {
            current.push(seg);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(DeviceError::SymlinkRejected(current));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(DeviceError::Io(e)),
            }
        }
    }
    Ok(())
}

/// Device-side manifest persisted at `.genesis-manifest.json` (reads legacy `.calibre-rs-manifest.json` if absent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceManifest {
    pub schema_version: u32,
    pub device_kind: DeviceKind,
    pub books: BTreeMap<String, DeviceBookEntry>,
}

impl DeviceManifest {
    /// Create an empty manifest for `device`.
    pub fn empty(device: &DetectedDevice) -> Self {
        Self {
            schema_version: MANIFEST_SCHEMA_VERSION,
            device_kind: device.kind,
            books: BTreeMap::new(),
        }
    }
}

/// Single book entry tracked inside [`DeviceManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBookEntry {
    pub key: String,
    pub book_id: i64,
    pub uuid: Option<String>,
    pub title: String,
    pub authors: Vec<String>,
    pub collections: Vec<String>,
    pub format: String,
    pub relative_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Library-side book candidate supplied to [`build_sync_plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryBookTarget {
    pub key: String,
    pub book_id: i64,
    pub uuid: Option<String>,
    pub title: String,
    pub authors: Vec<String>,
    pub collections: Vec<String>,
    pub format: String,
    pub source_path: PathBuf,
    pub relative_path: PathBuf,
}

/// Reason a book must be transferred to the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferReason {
    New,
    MissingOnDevice,
    ChecksumMismatch,
}

/// File transfer operation planned by [`build_sync_plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferItem {
    pub key: String,
    pub book_id: i64,
    pub uuid: Option<String>,
    pub title: String,
    pub authors: Vec<String>,
    pub collections: Vec<String>,
    pub format: String,
    pub source_path: PathBuf,
    pub relative_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
    pub reason: TransferReason,
}

/// Collection/metadata diff for a book already present with matching content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataSyncItem {
    pub key: String,
    pub title: String,
    pub added_collections: Vec<String>,
    pub removed_collections: Vec<String>,
    pub target_collections: Vec<String>,
}

/// Non-destructive diff between a library selection and a device manifest.
///
/// Unrelated files and books already on the device are never scheduled for deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPlan {
    pub device_root: PathBuf,
    pub device_kind: DeviceKind,
    pub to_copy: Vec<TransferItem>,
    pub to_update_metadata: Vec<MetadataSyncItem>,
    pub up_to_date: Vec<String>,
    /// Manifest keys present on the device but absent from the library target set.
    /// Informational only — never deleted automatically.
    pub orphaned_on_device: Vec<String>,
}

/// Receipt returned after a successful atomic checksum-verified transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferReceipt {
    pub destination: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Summary returned after executing a [`SyncPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub transferred: Vec<TransferReceipt>,
    pub metadata_updated: usize,
    pub up_to_date: usize,
    pub manifest_path: PathBuf,
}

/// Load a device's manifest, falling back to the legacy filename if absent,
/// or returning an empty manifest if none exists yet.
pub fn load_manifest(device: &DetectedDevice) -> Result<DeviceManifest> {
    let legacy_path = device
        .root
        .join(crate::detect::LEGACY_DEVICE_MANIFEST_FILENAME);
    let candidate = match fs::symlink_metadata(&device.manifest_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DeviceError::SymlinkRejected(device.manifest_path.clone()));
            }
            &device.manifest_path
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(&legacy_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(DeviceError::SymlinkRejected(legacy_path));
                }
                &legacy_path
            }
            Err(le) if le.kind() == io::ErrorKind::NotFound => {
                return Ok(DeviceManifest::empty(device));
            }
            Err(le) => return Err(DeviceError::Io(le)),
        },
        Err(e) => return Err(DeviceError::Io(e)),
    };
    let raw = fs::read_to_string(candidate)?;
    Ok(serde_json::from_str(&raw)?)
}

/// Persist `manifest` atomically via temp file + fsync + rename.
pub fn save_manifest_atomic(device: &DetectedDevice, manifest: &DeviceManifest) -> Result<PathBuf> {
    reject_symlinks_under(&device.root, Path::new(crate::detect::DEVICE_MANIFEST_FILENAME))?;
    let json = serde_json::to_vec_pretty(manifest)?;
    let tmp = device
        .root
        .join(format!(".genesis-manifest.{}.tmp", Uuid::new_v4()));
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &device.manifest_path)?;
    sync_dir_best_effort(&device.root);
    Ok(device.manifest_path.clone())
}

/// Compute a deterministic, non-destructive [`SyncPlan`] comparing library books against a device.
pub fn build_sync_plan(
    device: &DetectedDevice,
    library_books: &[LibraryBookTarget],
    manifest: &DeviceManifest,
) -> Result<SyncPlan> {
    let mut to_copy = Vec::new();
    let mut to_update_metadata = Vec::new();
    let mut up_to_date = Vec::new();
    let mut seen_keys = BTreeSet::new();

    for book in library_books {
        let rel = validate_relative_path(&book.relative_path)?;
        let (sha256, size_bytes) = sha256_file(&book.source_path)?;
        seen_keys.insert(book.key.clone());

        let mut target_collections = book.collections.clone();
        target_collections.sort();
        target_collections.dedup();

        if let Some(existing) = manifest.books.get(&book.key) {
            let dest_path = device.books_dir.join(&rel);
            let file_matches = match fs::symlink_metadata(&dest_path) {
                Ok(m) if m.file_type().is_file() => {
                    if existing.sha256 == sha256 && existing.relative_path == rel {
                        let (actual_sha, _) = sha256_file(&dest_path)?;
                        actual_sha == sha256
                    } else {
                        false
                    }
                }
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(DeviceError::SymlinkRejected(dest_path));
                }
                _ => false,
            };

            if !file_matches {
                let reason = if dest_path.exists() {
                    TransferReason::ChecksumMismatch
                } else {
                    TransferReason::MissingOnDevice
                };
                to_copy.push(TransferItem {
                    key: book.key.clone(),
                    book_id: book.book_id,
                    uuid: book.uuid.clone(),
                    title: book.title.clone(),
                    authors: book.authors.clone(),
                    collections: target_collections,
                    format: book.format.clone(),
                    source_path: book.source_path.clone(),
                    relative_path: rel,
                    sha256,
                    size_bytes,
                    reason,
                });
                continue;
            }

            let mut old_cols = existing.collections.clone();
            old_cols.sort();
            old_cols.dedup();
            if old_cols != target_collections {
                let old_set: BTreeSet<&str> = old_cols.iter().map(String::as_str).collect();
                let new_set: BTreeSet<&str> =
                    target_collections.iter().map(String::as_str).collect();
                let added_collections = new_set
                    .difference(&old_set)
                    .map(|s| (*s).to_string())
                    .collect();
                let removed_collections = old_set
                    .difference(&new_set)
                    .map(|s| (*s).to_string())
                    .collect();
                to_update_metadata.push(MetadataSyncItem {
                    key: book.key.clone(),
                    title: book.title.clone(),
                    added_collections,
                    removed_collections,
                    target_collections,
                });
            } else {
                up_to_date.push(book.key.clone());
            }
        } else {
            to_copy.push(TransferItem {
                key: book.key.clone(),
                book_id: book.book_id,
                uuid: book.uuid.clone(),
                title: book.title.clone(),
                authors: book.authors.clone(),
                collections: target_collections,
                format: book.format.clone(),
                source_path: book.source_path.clone(),
                relative_path: rel,
                sha256,
                size_bytes,
                reason: TransferReason::New,
            });
        }
    }

    let orphaned_on_device = manifest
        .books
        .keys()
        .filter(|k| !seen_keys.contains(*k))
        .cloned()
        .collect();

    Ok(SyncPlan {
        device_root: device.root.clone(),
        device_kind: device.kind,
        to_copy,
        to_update_metadata,
        up_to_date,
        orphaned_on_device,
    })
}

/// Atomically copy a book file onto `device` using temp + fsync + SHA-256 verify + rename.
///
/// Refuses path traversal, absolute destinations, symlink sources, and symlink destinations.
/// Never deletes unrelated files.
pub fn transfer_book(
    device: &DetectedDevice,
    source_path: &Path,
    relative_dest: &Path,
    expected_sha256: Option<&str>,
) -> Result<TransferReceipt> {
    let clean_rel = validate_relative_path(relative_dest)?;

    // Validate source is a regular non-symlink file.
    let src_meta = fs::symlink_metadata(source_path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            DeviceError::SourceNotFound(source_path.to_path_buf())
        } else {
            DeviceError::Io(e)
        }
    })?;
    if src_meta.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(source_path.to_path_buf()));
    }
    if !src_meta.file_type().is_file() {
        return Err(DeviceError::UnsafePath(format!(
            "source is not a regular file: {}",
            source_path.display()
        )));
    }

    // Refuse symlink device root or books_dir.
    if fs::symlink_metadata(&device.root)?.file_type().is_symlink() {
        return Err(DeviceError::SymlinkRejected(device.root.clone()));
    }
    match fs::symlink_metadata(&device.books_dir) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(DeviceError::SymlinkRejected(device.books_dir.clone()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(&device.books_dir)?;
        }
        Err(e) => return Err(DeviceError::Io(e)),
    }

    // Refuse any symlink along the destination path before creating parents.
    reject_symlinks_under(&device.books_dir, &clean_rel)?;

    let dest_path = device.books_dir.join(&clean_rel);
    let parent = dest_path
        .parent()
        .ok_or_else(|| DeviceError::UnsafePath("destination missing parent".into()))?;
    fs::create_dir_all(parent)?;

    // Double-check canonical containment within the device's books_dir.
    let canon_books = fs::canonicalize(&device.books_dir)?;
    let canon_parent = fs::canonicalize(parent)?;
    if !canon_parent.starts_with(&canon_books) {
        return Err(DeviceError::UnsafePath(format!(
            "destination escapes device books directory: {}",
            dest_path.display()
        )));
    }

    let tmp_path = parent.join(format!(".calibre-transfer-{}.tmp", Uuid::new_v4()));
    let copy_result = (|| -> Result<(String, u64)> {
        let mut src = File::open(source_path)?;
        let mut tmp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            tmp.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            size += n as u64;
        }
        tmp.sync_all()?;
        drop(tmp);

        let stream_sha = hex_lower(&hasher.finalize());
        if let Some(expected) = expected_sha256
            && !stream_sha.eq_ignore_ascii_case(expected) {
                return Err(DeviceError::ChecksumMismatch {
                    path: dest_path.clone(),
                    expected: expected.to_string(),
                    actual: stream_sha,
                });
            }

        // Re-read temp file from disk and verify SHA-256 before atomic rename.
        let (disk_sha, disk_size) = sha256_file(&tmp_path)?;
        if disk_sha != stream_sha || disk_size != size {
            return Err(DeviceError::ChecksumMismatch {
                path: dest_path.clone(),
                expected: stream_sha,
                actual: disk_sha,
            });
        }
        Ok((disk_sha, disk_size))
    })();

    let (sha256, size_bytes) = match copy_result {
        Ok(ok) => ok,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    // Final symlink check on destination immediately prior to rename.
    if let Ok(meta) = fs::symlink_metadata(&dest_path)
        && meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp_path);
            return Err(DeviceError::SymlinkRejected(dest_path));
        }

    fs::rename(&tmp_path, &dest_path)?;
    sync_dir_best_effort(parent);

    Ok(TransferReceipt {
        destination: dest_path,
        sha256,
        size_bytes,
    })
}

/// Execute a [`SyncPlan`] against `device`, updating and saving the manifest atomically.
pub fn apply_sync_plan(
    device: &DetectedDevice,
    plan: &SyncPlan,
    manifest: &mut DeviceManifest,
) -> Result<SyncReport> {
    let mut transferred = Vec::with_capacity(plan.to_copy.len());
    for item in &plan.to_copy {
        let receipt = transfer_book(
            device,
            &item.source_path,
            &item.relative_path,
            Some(&item.sha256),
        )?;
        manifest.books.insert(
            item.key.clone(),
            DeviceBookEntry {
                key: item.key.clone(),
                book_id: item.book_id,
                uuid: item.uuid.clone(),
                title: item.title.clone(),
                authors: item.authors.clone(),
                collections: item.collections.clone(),
                format: item.format.clone(),
                relative_path: item.relative_path.clone(),
                sha256: receipt.sha256.clone(),
                size_bytes: receipt.size_bytes,
            },
        );
        transferred.push(receipt);
    }

    for meta in &plan.to_update_metadata {
        if let Some(entry) = manifest.books.get_mut(&meta.key) {
            entry.collections = meta.target_collections.clone();
        }
    }

    let manifest_path = save_manifest_atomic(device, manifest)?;
    Ok(SyncReport {
        transferred,
        metadata_updated: plan.to_update_metadata.len(),
        up_to_date: plan.up_to_date.len(),
        manifest_path,
    })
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

fn sync_dir_best_effort(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}
