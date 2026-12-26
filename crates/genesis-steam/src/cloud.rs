//! Atomic, monotonic Steam Cloud synchronization for reading marks and Studio snapshots.
//!
//! Only small checksum-sealed JSON state files enter the Steam Auto-Cloud directory:
//! - `readalong-anchors.json` (`genesis_reader::AnchorStore`)
//! - `studio-snapshots/<job_id>.json` (`genesis_studio::StudioSnapshot` wrapped with timestamp)
//!
//! Multi-device conflicts are resolved monotonically by newest timestamp so stale
//! devices never clobber newer reading or studio progress.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use genesis_reader::{AnchorStore, MarkKey, ReadingMark, atomic_write_json};
use genesis_studio::StudioSnapshot;
use serde::{Deserialize, Serialize};

use crate::env::{SteamEnvironment, SteamError};

/// Filename of the synced `AnchorStore` inside the Steam Auto-Cloud root.
pub const ANCHORS_FILENAME: &str = "readalong-anchors.json";
/// Subdirectory holding synced `StudioSnapshot` envelopes inside Steam Auto-Cloud.
pub const SNAPSHOTS_DIR: &str = "studio-snapshots";
/// Schema version for [`CloudStudioEnvelope`].
pub const CLOUD_STUDIO_SCHEMA_VERSION: u32 = 1;

/// Mirror of `genesis_reader::store`'s persisted envelope layout for full-store merging.
#[derive(Debug, Deserialize)]
struct PersistedStoreEnvelope {
    payload: PersistedStorePayload,
}

#[derive(Debug, Deserialize)]
struct PersistedStorePayload {
    #[allow(dead_code)]
    schema_version: u32,
    marks: BTreeMap<String, ReadingMark>,
    #[allow(dead_code)]
    latest_by_book: BTreeMap<String, MarkKey>,
}

/// Summary of a monotonic two-way [`AnchorStore`] sync against Steam Cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorSyncReport {
    /// Marks newly added or advanced on the Steam Cloud copy.
    pub uploaded: usize,
    /// Marks newly added or advanced on the local copy.
    pub downloaded: usize,
    /// Marks that were already identical or skipped because a newer mark existed.
    pub unchanged: usize,
    /// Total merged mark count across both stores.
    pub total_marks: usize,
}

/// Timestamped wrapper around [`StudioSnapshot`] for deterministic multi-device conflict resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudStudioEnvelope {
    pub schema_version: u32,
    /// Unix timestamp in milliseconds used for monotonic conflict resolution.
    pub updated_at_ms: i64,
    /// Stable device identifier used as a deterministic tie-breaker.
    pub device_id: String,
    pub snapshot: StudioSnapshot,
}

impl CloudStudioEnvelope {
    pub fn new(updated_at_ms: i64, device_id: impl Into<String>, snapshot: StudioSnapshot) -> Self {
        Self {
            schema_version: CLOUD_STUDIO_SCHEMA_VERSION,
            updated_at_ms,
            device_id: device_id.into(),
            snapshot,
        }
    }
}

/// Outcome of syncing a local [`StudioSnapshot`] to Steam Cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotSyncResult {
    /// Local snapshot was absent in Cloud or strictly newer and has been atomically written.
    Uploaded(CloudStudioEnvelope),
    /// Existing Cloud snapshot was newer and preserved without clobbering.
    KeptCloudNewer(CloudStudioEnvelope),
    /// Local and Cloud snapshots already matched identically.
    Unchanged(CloudStudioEnvelope),
}

/// Sanitizes a `job_id` for safe flat filename storage inside `studio-snapshots/`.
pub fn sanitize_job_id(job_id: &str) -> Result<String, SteamError> {
    let trimmed = job_id.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(SteamError::InvalidIdentifier(job_id.to_string()));
    }
    let clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() || clean == "." {
        return Err(SteamError::InvalidIdentifier(job_id.to_string()));
    }
    Ok(clean)
}

/// Resolves a conflict between two [`CloudStudioEnvelope`] values monotonically.
///
/// Always prefers the strictly newer `updated_at_ms`; ties break deterministically
/// by lexicographically higher `device_id`.
pub fn resolve_studio_conflict<'a>(
    a: &'a CloudStudioEnvelope,
    b: &'a CloudStudioEnvelope,
) -> &'a CloudStudioEnvelope {
    match a.updated_at_ms.cmp(&b.updated_at_ms) {
        std::cmp::Ordering::Greater => a,
        std::cmp::Ordering::Less => b,
        std::cmp::Ordering::Equal => {
            if a.device_id >= b.device_id {
                a
            } else {
                b
            }
        }
    }
}

/// Atomic monotonic Steam Auto-Cloud synchronizer.
#[derive(Debug, Clone)]
pub struct SteamCloudSync {
    cloud_root: PathBuf,
}

impl SteamCloudSync {
    /// Creates a synchronizer rooted at `cloud_root`.
    pub fn new(cloud_root: impl Into<PathBuf>) -> Self {
        Self {
            cloud_root: cloud_root.into(),
        }
    }

    /// Creates a synchronizer using [`SteamEnvironment::steam_cloud_root`].
    pub fn from_env(env: &SteamEnvironment) -> Result<Self, SteamError> {
        env.steam_cloud_root()
            .map(Self::new)
            .ok_or(SteamError::CloudUnavailable)
    }

    /// Root directory mapped to Steam Auto-Cloud.
    pub fn cloud_root(&self) -> &Path {
        &self.cloud_root
    }

    /// Path to the synced `AnchorStore` JSON file.
    pub fn anchor_store_path(&self) -> PathBuf {
        self.cloud_root.join(ANCHORS_FILENAME)
    }

    /// Path to the synced `StudioSnapshot` directory.
    pub fn snapshot_dir(&self) -> PathBuf {
        self.cloud_root.join(SNAPSHOTS_DIR)
    }

    /// Returns the safe cloud path for a given studio `job_id`.
    pub fn snapshot_path(&self, job_id: &str) -> Result<PathBuf, SteamError> {
        let safe = sanitize_job_id(job_id)?;
        Ok(self.snapshot_dir().join(format!("{safe}.json")))
    }

    /// Performs a checksum-verified, atomic, monotonic two-way sync between `local`
    /// and the Steam Cloud [`AnchorStore`].
    ///
    /// Newer marks always win per composite `(library_uuid, book_uuid, edition,
    /// recording_sha256, source_anchor)` key; stale devices never clobber newer progress.
    pub fn sync_anchor_store(
        &self,
        local: &mut AnchorStore,
    ) -> Result<AnchorSyncReport, SteamError> {
        fs::create_dir_all(&self.cloud_root)?;

        // Persist any in-memory local marks first so we can read the canonical map cleanly.
        let local_path = local.path().to_path_buf();
        local.save()?;
        let local_marks = read_persisted_marks(&local_path)?;

        let cloud_path = self.anchor_store_path();
        let cloud_existed = cloud_path.exists();
        // `AnchorStore::open` enforces schema version and SHA-256 checksum integrity.
        let mut cloud_store = AnchorStore::open(&cloud_path)?;
        let cloud_marks = if cloud_existed {
            read_persisted_marks(&cloud_path)?
        } else {
            BTreeMap::new()
        };

        let mut uploaded = 0usize;
        let mut downloaded = 0usize;
        let mut unchanged = 0usize;

        for (key, mark) in &local_marks {
            match cloud_marks.get(key) {
                Some(existing) if existing == mark => {
                    unchanged += 1;
                }
                Some(existing) if existing.updated_at_ms > mark.updated_at_ms => {
                    unchanged += 1;
                }
                _ => {
                    if cloud_store.record_mark(mark.clone())? {
                        uploaded += 1;
                    }
                }
            }
        }

        for (key, mark) in &cloud_marks {
            match local_marks.get(key) {
                Some(existing) if existing == mark => {}
                Some(existing) if existing.updated_at_ms > mark.updated_at_ms => {}
                _ => {
                    if local.record_mark(mark.clone())? {
                        downloaded += 1;
                    }
                }
            }
        }

        if uploaded > 0 || !cloud_existed {
            cloud_store.save()?;
        }
        if downloaded > 0 {
            local.save()?;
        }

        Ok(AnchorSyncReport {
            uploaded,
            downloaded,
            unchanged,
            total_marks: cloud_store.len().max(local.len()),
        })
    }

    /// Atomically syncs a [`StudioSnapshot`] to Steam Cloud using monotonic timestamp resolution.
    pub fn sync_studio_snapshot(
        &self,
        snapshot: &StudioSnapshot,
        updated_at_ms: i64,
        device_id: impl Into<String>,
    ) -> Result<SnapshotSyncResult, SteamError> {
        let path = self.snapshot_path(&snapshot.job_id)?;
        let candidate = CloudStudioEnvelope::new(updated_at_ms, device_id, snapshot.clone());

        if let Some(existing) = self.load_studio_snapshot(&snapshot.job_id)? {
            if existing.updated_at_ms > candidate.updated_at_ms {
                return Ok(SnapshotSyncResult::KeptCloudNewer(existing));
            }
            if existing.updated_at_ms == candidate.updated_at_ms
                && existing.snapshot == candidate.snapshot
            {
                return Ok(SnapshotSyncResult::Unchanged(existing));
            }
            if existing.updated_at_ms == candidate.updated_at_ms
                && existing.device_id > candidate.device_id
            {
                return Ok(SnapshotSyncResult::KeptCloudNewer(existing));
            }
        }

        atomic_write_json(&path, &candidate)?;
        Ok(SnapshotSyncResult::Uploaded(candidate))
    }

    /// Loads a timestamped [`CloudStudioEnvelope`] from Steam Cloud, if present.
    pub fn load_studio_snapshot(
        &self,
        job_id: &str,
    ) -> Result<Option<CloudStudioEnvelope>, SteamError> {
        let path = self.snapshot_path(job_id)?;
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path)?;
        let envelope: CloudStudioEnvelope = serde_json::from_str(&raw)?;
        Ok(Some(envelope))
    }

    /// Lists all valid [`CloudStudioEnvelope`] entries stored in Steam Cloud sorted by `job_id`.
    pub fn list_studio_snapshots(&self) -> Result<Vec<CloudStudioEnvelope>, SteamError> {
        let dir = self.snapshot_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let raw = fs::read_to_string(&path)?;
                let envelope: CloudStudioEnvelope = serde_json::from_str(&raw)?;
                entries.push(envelope);
            }
        }
        entries.sort_by(|a, b| a.snapshot.job_id.cmp(&b.snapshot.job_id));
        Ok(entries)
    }
}

fn read_persisted_marks(path: &Path) -> Result<BTreeMap<String, ReadingMark>, SteamError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(path)?;
    let envelope: PersistedStoreEnvelope = serde_json::from_str(&raw)?;
    Ok(envelope.payload.marks)
}
