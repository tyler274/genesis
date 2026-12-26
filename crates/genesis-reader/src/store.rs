use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::edition::{BookKey, Edition, hex_lower};
use crate::error::{ReaderError, Result};
use crate::timeline::Timeline;

pub const MARK_SCHEMA_VERSION: u32 = 1;
pub const STORE_SCHEMA_VERSION: u32 = 1;

/// Composite durable key identifying a reading position.
///
/// Keyed strictly by `(library_uuid, book_uuid, edition, recording_sha256, source_anchor)`.
/// Never contains a filename, directory path, or raw cross-edition timestamp.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MarkKey {
    pub library_uuid: String,
    pub book_uuid: String,
    pub edition: Edition,
    pub recording_sha256: String,
    pub source_anchor: String,
}

impl MarkKey {
    pub fn new(
        library_uuid: impl Into<String>,
        book_uuid: impl Into<String>,
        edition: Edition,
        recording_sha256: impl Into<String>,
        source_anchor: impl Into<String>,
    ) -> Self {
        Self {
            library_uuid: library_uuid.into(),
            book_uuid: book_uuid.into(),
            edition,
            recording_sha256: recording_sha256.into(),
            source_anchor: source_anchor.into(),
        }
    }

    /// Canonical string key used in the versioned JSON map.
    pub fn storage_key(&self) -> String {
        serde_json::json!([
            self.library_uuid,
            self.book_uuid,
            self.edition.as_str(),
            self.recording_sha256,
            self.source_anchor,
        ])
        .to_string()
    }

    /// Book-level slot key used to track the newest mark per `(library_uuid, book_uuid)`.
    pub fn book_slot(&self) -> String {
        book_slot(&self.library_uuid, &self.book_uuid)
    }
}

fn book_slot(library_uuid: &str, book_uuid: &str) -> String {
    serde_json::json!([library_uuid, book_uuid]).to_string()
}

/// Durable reading mark bound to a specific library, book, edition, recording hash, and source anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadingMark {
    pub schema_version: u32,
    pub library_uuid: String,
    pub book_uuid: String,
    pub edition: Edition,
    pub recording_sha256: String,
    pub source_anchor: String,
    /// Intra-recording offset in ms; only reused when `(edition, recording_sha256)` matches.
    pub offset_ms: u64,
    /// Unix timestamp in milliseconds for monotonic never-clobber-newer ordering.
    pub updated_at_ms: i64,
}

impl ReadingMark {
    pub fn new(
        book: &BookKey,
        edition: Edition,
        recording_sha256: impl Into<String>,
        source_anchor: impl Into<String>,
        offset_ms: u64,
        updated_at_ms: i64,
    ) -> Self {
        Self {
            schema_version: MARK_SCHEMA_VERSION,
            library_uuid: book.library_uuid.clone(),
            book_uuid: book.book_uuid.clone(),
            edition,
            recording_sha256: recording_sha256.into(),
            source_anchor: source_anchor.into(),
            offset_ms,
            updated_at_ms,
        }
    }

    pub fn key(&self) -> MarkKey {
        MarkKey::new(
            self.library_uuid.clone(),
            self.book_uuid.clone(),
            self.edition,
            self.recording_sha256.clone(),
            self.source_anchor.clone(),
        )
    }
}

/// Legacy `readalong.py` `progress.json` format accepted by idempotent migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyMark {
    pub name: String,
    pub digest: String,
    pub ms: u64,
    pub key: String,
    #[serde(default)]
    pub updated_at_ms: i64,
}

/// Result of attempting to migrate a legacy reading mark into [`AnchorStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationOutcome {
    Migrated(ReadingMark),
    AlreadyMigrated,
    SkippedNewerExists {
        existing_updated_at_ms: i64,
        legacy_updated_at_ms: i64,
    },
    SkippedUnavailable {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StorePayload {
    schema_version: u32,
    marks: BTreeMap<String, ReadingMark>,
    latest_by_book: BTreeMap<String, MarkKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoreEnvelope {
    payload: StorePayload,
    checksum: String,
}

fn payload_checksum(payload: &StorePayload) -> Result<String> {
    let canonical = serde_json::to_string(payload)?;
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    Ok(hex_lower(&hasher.finalize()))
}

/// Durable state root under the user profile directory (outside any disposable WAV cache).
pub fn state_dir_for_profile(profile_dir: &Path) -> PathBuf {
    profile_dir.join("voicebox").join("readalong-v2")
}

/// Workspace-isolated durable state directory under the user profile directory,
/// mirroring `readalong.py::state_root` so preview/test workspaces stay isolated
/// while surviving full cache purges.
pub fn state_dir_for_workspace(profile_dir: &Path, cache_root: &Path) -> PathBuf {
    let canonical = cache_root
        .canonicalize()
        .unwrap_or_else(|_| cache_root.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    state_dir_for_profile(profile_dir)
        .join("workspaces")
        .join(&hex_lower(&hasher.finalize())[..24])
}

/// Writes JSON atomically via temp file in the destination directory, `fsync`,
/// atomic rename, and best-effort parent directory `fsync`.
pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let bytes = serde_json::to_vec_pretty(value)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;

    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Versioned atomic JSON anchor store surviving cache purges and restarts.
#[derive(Debug, Clone)]
pub struct AnchorStore {
    path: PathBuf,
    marks: BTreeMap<String, ReadingMark>,
    latest_by_book: BTreeMap<String, MarkKey>,
}

impl AnchorStore {
    /// Opens an existing anchor store (verifying its SHA-256 envelope checksum)
    /// or initializes an empty in-memory store bound to `path`.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if !path.exists() {
            return Ok(Self {
                path,
                marks: BTreeMap::new(),
                latest_by_book: BTreeMap::new(),
            });
        }
        let raw = fs::read_to_string(&path)?;
        let envelope: StoreEnvelope = serde_json::from_str(&raw)?;
        if envelope.payload.schema_version != STORE_SCHEMA_VERSION {
            return Err(ReaderError::UnsupportedSchemaVersion(
                envelope.payload.schema_version,
            ));
        }
        let actual = payload_checksum(&envelope.payload)?;
        if envelope.checksum != actual {
            return Err(ReaderError::StoreChecksumMismatch {
                expected: envelope.checksum,
                actual,
            });
        }
        Ok(Self {
            path,
            marks: envelope.payload.marks,
            latest_by_book: envelope.payload.latest_by_book,
        })
    }

    /// Returns the filesystem path of this durable anchor store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically persists the entire store (temp + fsync + rename).
    pub fn save(&self) -> Result<()> {
        let payload = StorePayload {
            schema_version: STORE_SCHEMA_VERSION,
            marks: self.marks.clone(),
            latest_by_book: self.latest_by_book.clone(),
        };
        let checksum = payload_checksum(&payload)?;
        let envelope = StoreEnvelope { payload, checksum };
        atomic_write_json(&self.path, &envelope)
    }

    /// Records a [`ReadingMark`] if it is at least as new as any existing mark
    /// for the same composite key. Returns `true` if stored, `false` if skipped
    /// because a newer mark already existed.
    pub fn record_mark(&mut self, mark: ReadingMark) -> Result<bool> {
        if mark.schema_version != MARK_SCHEMA_VERSION {
            return Err(ReaderError::UnsupportedSchemaVersion(mark.schema_version));
        }
        if mark.library_uuid.is_empty()
            || mark.book_uuid.is_empty()
            || mark.recording_sha256.is_empty()
            || mark.source_anchor.is_empty()
        {
            return Err(ReaderError::Store(
                "reading mark key fields must all be non-empty".into(),
            ));
        }

        let key = mark.key();
        let storage_key = key.storage_key();
        if let Some(existing) = self.marks.get(&storage_key)
            && existing.updated_at_ms > mark.updated_at_ms
        {
            return Ok(false);
        }

        let slot = key.book_slot();
        let update_latest = match self.latest_by_book.get(&slot) {
            None => true,
            Some(prev_key) => self
                .marks
                .get(&prev_key.storage_key())
                .map(|m| mark.updated_at_ms >= m.updated_at_ms)
                .unwrap_or(true),
        };

        self.marks.insert(storage_key, mark);
        if update_latest {
            self.latest_by_book.insert(slot, key);
        }
        Ok(true)
    }

    /// Looks up a reading mark by exact composite key.
    pub fn get_mark(&self, key: &MarkKey) -> Option<&ReadingMark> {
        self.marks.get(&key.storage_key())
    }

    /// Returns the newest reading mark recorded for `(library_uuid, book_uuid)`.
    pub fn latest_for_book(&self, library_uuid: &str, book_uuid: &str) -> Option<&ReadingMark> {
        let slot = book_slot(library_uuid, book_uuid);
        self.latest_by_book
            .get(&slot)
            .and_then(|k| self.get_mark(k))
    }

    /// Returns the newest reading mark for `(library_uuid, book_uuid, edition)`.
    pub fn latest_for_edition(
        &self,
        library_uuid: &str,
        book_uuid: &str,
        edition: Edition,
    ) -> Option<&ReadingMark> {
        self.marks
            .values()
            .filter(|m| {
                m.library_uuid == library_uuid && m.book_uuid == book_uuid && m.edition == edition
            })
            .max_by_key(|m| m.updated_at_ms)
    }

    /// Lists all marks belonging to `(library_uuid, book_uuid)`.
    pub fn marks_for_book(&self, library_uuid: &str, book_uuid: &str) -> Vec<&ReadingMark> {
        self.marks
            .values()
            .filter(|m| m.library_uuid == library_uuid && m.book_uuid == book_uuid)
            .collect()
    }

    /// Resolves the resume timestamp (ms) for `(library_uuid, book_uuid)` on `timeline`.
    pub fn resume_position(&self, library_uuid: &str, book_uuid: &str, timeline: &Timeline) -> u64 {
        self.latest_for_book(library_uuid, book_uuid)
            .map(|mark| timeline.position_for_mark(mark))
            .unwrap_or(0)
    }

    /// Total number of stored marks.
    pub fn len(&self) -> usize {
        self.marks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// Idempotently migrates a legacy `readalong.py` mark without ever clobbering newer marks.
    pub fn migrate_legacy_mark(
        &mut self,
        legacy: &LegacyMark,
        library_uuid: &str,
        book_uuid: &str,
        timeline: &Timeline,
    ) -> Result<MigrationOutcome> {
        let edition = match Edition::from_str(&legacy.name) {
            Ok(ed) => ed,
            Err(_) => {
                return Ok(MigrationOutcome::SkippedUnavailable {
                    reason: format!("unknown legacy edition `{}`", legacy.name),
                });
            }
        };
        if edition != timeline.edition() {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: format!(
                    "legacy mark targets `{edition}`, timeline is `{}`",
                    timeline.edition()
                ),
            });
        }
        if legacy.digest != timeline.recording_sha256() {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: "legacy mark recording SHA-256 does not match timeline".into(),
            });
        }
        if timeline.anchor_index(&legacy.key).is_none() {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: format!("legacy source anchor `{}` not found in timeline", legacy.key),
            });
        }

        let candidate = ReadingMark {
            schema_version: MARK_SCHEMA_VERSION,
            library_uuid: library_uuid.to_owned(),
            book_uuid: book_uuid.to_owned(),
            edition,
            recording_sha256: legacy.digest.clone(),
            source_anchor: legacy.key.clone(),
            offset_ms: legacy.ms,
            updated_at_ms: legacy.updated_at_ms,
        };
        if timeline.position_for_mark(&candidate) != legacy.ms {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: "legacy mark timestamp does not resolve inside its anchor span".into(),
            });
        }

        // Never clobber an already-stored newer mark for the same key or the same book.
        if let Some(existing) = self.get_mark(&candidate.key()) {
            if existing == &candidate {
                return Ok(MigrationOutcome::AlreadyMigrated);
            }
            if existing.updated_at_ms > candidate.updated_at_ms {
                return Ok(MigrationOutcome::SkippedNewerExists {
                    existing_updated_at_ms: existing.updated_at_ms,
                    legacy_updated_at_ms: candidate.updated_at_ms,
                });
            }
        }
        if let Some(book_latest) = self.latest_for_book(library_uuid, book_uuid)
            && book_latest.updated_at_ms > candidate.updated_at_ms
        {
            return Ok(MigrationOutcome::SkippedNewerExists {
                existing_updated_at_ms: book_latest.updated_at_ms,
                legacy_updated_at_ms: candidate.updated_at_ms,
            });
        }

        self.record_mark(candidate.clone())?;
        Ok(MigrationOutcome::Migrated(candidate))
    }

    /// Reads and idempotently migrates a legacy `progress.json` file without
    /// deleting or modifying the legacy file.
    pub fn migrate_legacy_file(
        &mut self,
        legacy_path: &Path,
        library_uuid: &str,
        book_uuid: &str,
        timelines: &BTreeMap<Edition, Timeline>,
    ) -> Result<MigrationOutcome> {
        if !legacy_path.exists() {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: format!("legacy mark file not found at {}", legacy_path.display()),
            });
        }
        let raw = match fs::read_to_string(legacy_path) {
            Ok(s) => s,
            Err(e) => {
                return Ok(MigrationOutcome::SkippedUnavailable {
                    reason: format!("failed to read legacy mark file: {e}"),
                });
            }
        };
        let legacy: LegacyMark = match serde_json::from_str(&raw) {
            Ok(m) => m,
            Err(e) => {
                return Ok(MigrationOutcome::SkippedUnavailable {
                    reason: format!("invalid legacy mark JSON: {e}"),
                });
            }
        };
        let edition = match Edition::from_str(&legacy.name) {
            Ok(ed) => ed,
            Err(_) => {
                return Ok(MigrationOutcome::SkippedUnavailable {
                    reason: format!("unknown legacy edition `{}`", legacy.name),
                });
            }
        };
        let Some(timeline) = timelines.get(&edition) else {
            return Ok(MigrationOutcome::SkippedUnavailable {
                reason: format!("edition `{edition}` is unavailable for migration"),
            });
        };
        self.migrate_legacy_mark(&legacy, library_uuid, book_uuid, timeline)
    }
}
