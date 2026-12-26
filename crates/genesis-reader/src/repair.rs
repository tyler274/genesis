use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use genesis_formats::ReadAlongBundle;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::edition::{BookKey, Edition, hex_lower};
use crate::error::RepairError;
use crate::store::atomic_write_json;
use crate::timeline::Timeline;

pub const INDEX_SCHEMA_VERSION: u32 = 2;

/// Computes lowercase SHA-256 hex digest of an in-memory byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

/// Streams a recording file read-only to compute its SHA-256 hex digest.
/// Never mutates the file.
pub fn sha256_file(path: &Path) -> Result<String, RepairError> {
    let mut file = File::open(path).map_err(|e| RepairError::Io(format!("{}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| RepairError::Io(format!("{}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Recomputes the canonical SHA-256 checksum defined by
/// `genesis_formats::writers::metadata::ReadAlongBundle::build`.
pub fn bundle_checksum(bundle: &ReadAlongBundle) -> Result<String, RepairError> {
    let record_json = serde_json::json!({
        "version": bundle.version,
        "edition": bundle.edition,
        "digest": bundle.digest,
        "duration": bundle.duration,
        "intervals": bundle.intervals,
    });
    let canonical = serde_json::to_string(&record_json)
        .map_err(|e| RepairError::CorruptedBundle { detail: e.to_string() })?;
    Ok(sha256_bytes(canonical.as_bytes()))
}

/// Expected duration of a single mastered chapter for offline repair validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterExpectation {
    pub title: String,
    pub expected_duration_ms: u64,
}

impl ChapterExpectation {
    pub fn new(title: impl Into<String>, expected_duration_ms: u64) -> Self {
        Self {
            title: title.into(),
            expected_duration_ms,
        }
    }

    /// Converts discrete sample frame count (e.g. `TIMEBASE=1/24000`) to rounded ms.
    pub fn from_frames(title: impl Into<String>, frames: u64, sample_rate: u32) -> Self {
        let sr = u64::from(sample_rate.max(1));
        let expected_duration_ms = (frames.saturating_mul(1000) + sr / 2) / sr;
        Self {
            title: title.into(),
            expected_duration_ms,
        }
    }
}

/// Expected recording identity and durations checked during offline repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairEvidence {
    pub recording_sha256: String,
    pub expected_edition: Edition,
    pub expected_duration_ms: Option<u64>,
    pub expected_chapters: Option<Vec<ChapterExpectation>>,
    pub tolerance_ms: u64,
}

/// Structured result of verifying retained evidence and rebuilding a read-along index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairReport {
    pub timeline: Timeline,
    pub bundle_checksum: String,
    pub recording_sha256: String,
    pub total_duration_ms: u64,
    pub chapter_count: usize,
    pub passage_count: usize,
    pub rebuilt_index_path: Option<PathBuf>,
    pub was_rebuilt: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DerivedIndexPayload {
    version: u32,
    edition: Edition,
    digest: String,
    bundle_checksum: String,
    bundle: ReadAlongBundle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DerivedIndexEnvelope {
    index: DerivedIndexPayload,
    checksum: String,
}

fn derived_checksum(payload: &DerivedIndexPayload) -> Result<String, RepairError> {
    let canonical = serde_json::to_string(payload)
        .map_err(|e| RepairError::CorruptedBundle { detail: e.to_string() })?;
    Ok(sha256_bytes(canonical.as_bytes()))
}

fn short_recording_tag(recording_sha256: &str) -> String {
    let tag: String = recording_sha256
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if tag.is_empty() {
        "unknown".to_owned()
    } else {
        tag
    }
}

/// Durable path of the retained [`ReadAlongBundle`] evidence outside the disposable WAV cache.
pub fn evidence_path(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_sha256: &str,
) -> PathBuf {
    store_root
        .join(book.folder_id())
        .join("evidence")
        .join(format!("{edition}-{}.json", short_recording_tag(recording_sha256)))
}

/// Durable path of the derived read-along index rebuilt from verified evidence.
pub fn index_path(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_sha256: &str,
) -> PathBuf {
    store_root
        .join(book.folder_id())
        .join("indexes")
        .join(format!("{edition}-{}.json", short_recording_tag(recording_sha256)))
}

/// Persists retained [`ReadAlongBundle`] evidence atomically outside the WAV cache.
///
/// If an evidence file already exists for the same `(edition, recording_sha256)`:
/// - Identical content returns `Ok(path)` idempotently.
/// - Conflicting content returns [`RepairError::ConflictingEvidence`] (never relabels an earlier recording).
pub fn save_evidence(
    store_root: &Path,
    book: &BookKey,
    bundle: &ReadAlongBundle,
) -> Result<PathBuf, RepairError> {
    let edition = Edition::from_str(&bundle.edition)
        .map_err(|e| RepairError::CorruptedBundle { detail: e.to_string() })?;
    let expected_checksum = bundle_checksum(bundle)?;
    if bundle.checksum != expected_checksum {
        return Err(RepairError::ChecksumMismatch {
            expected: bundle.checksum.clone(),
            actual: expected_checksum,
        });
    }
    let path = evidence_path(store_root, book, edition, &bundle.digest);
    if path.exists() {
        let existing = read_evidence_file(&path)?;
        if existing.checksum != bundle.checksum || existing.intervals != bundle.intervals {
            return Err(RepairError::ConflictingEvidence {
                detail: format!(
                    "existing evidence for {edition} recording {} has checksum {}, refusing overwrite with {}",
                    bundle.digest, existing.checksum, bundle.checksum
                ),
            });
        }
        return Ok(path);
    }
    atomic_write_json(&path, bundle).map_err(|e| RepairError::Io(e.to_string()))?;
    Ok(path)
}

fn read_evidence_file(path: &Path) -> Result<ReadAlongBundle, RepairError> {
    let raw =
        fs::read_to_string(path).map_err(|e| RepairError::Io(format!("{}: {e}", path.display())))?;
    let bundle: ReadAlongBundle =
        serde_json::from_str(&raw).map_err(|e| RepairError::CorruptedBundle { detail: e.to_string() })?;
    Ok(bundle)
}

/// Saves a derived read-along index atomically (temp + fsync + rename).
pub fn save_index(
    store_root: &Path,
    book: &BookKey,
    timeline: &Timeline,
) -> Result<PathBuf, RepairError> {
    let bundle = timeline
        .to_bundle()
        .map_err(|e| RepairError::InvalidTimeline { detail: e.to_string() })?;
    save_index_from_bundle(store_root, book, timeline.edition(), &bundle)
}

fn save_index_from_bundle(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    bundle: &ReadAlongBundle,
) -> Result<PathBuf, RepairError> {
    let payload = DerivedIndexPayload {
        version: INDEX_SCHEMA_VERSION,
        edition,
        digest: bundle.digest.clone(),
        bundle_checksum: bundle.checksum.clone(),
        bundle: bundle.clone(),
    };
    let checksum = derived_checksum(&payload)?;
    let envelope = DerivedIndexEnvelope {
        index: payload,
        checksum,
    };
    let path = index_path(store_root, book, edition, &bundle.digest);
    atomic_write_json(&path, &envelope).map_err(|e| RepairError::Io(e.to_string()))?;
    Ok(path)
}

/// Loads and validates a previously built derived index file.
pub fn load_index(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_sha256: &str,
) -> Result<Timeline, RepairError> {
    let (timeline, _) = load_index_with_checksum(store_root, book, edition, recording_sha256)?;
    Ok(timeline)
}

fn load_index_with_checksum(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_sha256: &str,
) -> Result<(Timeline, String), RepairError> {
    let path = index_path(store_root, book, edition, recording_sha256);
    let raw =
        fs::read_to_string(&path).map_err(|e| RepairError::Io(format!("{}: {e}", path.display())))?;
    let envelope: DerivedIndexEnvelope =
        serde_json::from_str(&raw).map_err(|e| RepairError::CorruptedBundle { detail: e.to_string() })?;
    if envelope.index.version != INDEX_SCHEMA_VERSION {
        return Err(RepairError::UnsupportedVersion {
            version: envelope.index.version,
        });
    }
    let computed_envelope = derived_checksum(&envelope.index)?;
    if envelope.checksum != computed_envelope {
        return Err(RepairError::ChecksumMismatch {
            expected: envelope.checksum,
            actual: computed_envelope,
        });
    }
    if envelope.index.edition != edition {
        return Err(RepairError::EditionMismatch {
            expected: edition.as_str().to_owned(),
            actual: envelope.index.edition.as_str().to_owned(),
        });
    }
    if envelope.index.digest != recording_sha256 {
        return Err(RepairError::RecordingDigestMismatch {
            expected: recording_sha256.to_owned(),
            actual: envelope.index.digest,
        });
    }
    let computed_bundle = bundle_checksum(&envelope.index.bundle)?;
    if envelope.index.bundle.checksum != computed_bundle
        || envelope.index.bundle_checksum != computed_bundle
    {
        return Err(RepairError::ChecksumMismatch {
            expected: envelope.index.bundle_checksum,
            actual: computed_bundle,
        });
    }
    let timeline = Timeline::from_bundle(&envelope.index.bundle)
        .map_err(|e| RepairError::InvalidTimeline { detail: e.to_string() })?;
    Ok((timeline, computed_bundle))
}

/// Pure offline timing verification and timeline reconstruction from a retained
/// [`ReadAlongBundle`]. Makes zero TTS calls and never mutates audio files.
pub fn repair_from_bundle(
    bundle: &ReadAlongBundle,
    evidence: &RepairEvidence,
) -> Result<RepairReport, RepairError> {
    if bundle.version != 1 {
        return Err(RepairError::UnsupportedVersion {
            version: bundle.version,
        });
    }

    let computed_checksum = bundle_checksum(bundle)?;
    if bundle.checksum != computed_checksum {
        return Err(RepairError::ChecksumMismatch {
            expected: bundle.checksum.clone(),
            actual: computed_checksum,
        });
    }

    if bundle.digest != evidence.recording_sha256 {
        return Err(RepairError::RecordingDigestMismatch {
            expected: evidence.recording_sha256.clone(),
            actual: bundle.digest.clone(),
        });
    }

    if bundle.edition != evidence.expected_edition.as_str() {
        return Err(RepairError::EditionMismatch {
            expected: evidence.expected_edition.as_str().to_owned(),
            actual: bundle.edition.clone(),
        });
    }

    let mut cumulative_ms = 0u64;
    for (idx, item) in bundle.intervals.iter().enumerate() {
        if item.ms == 0 {
            return Err(RepairError::InvalidTimeline {
                detail: format!("interval {idx} has zero duration"),
            });
        }
        cumulative_ms = cumulative_ms.checked_add(item.ms).ok_or_else(|| {
            RepairError::InvalidTimeline {
                detail: format!("interval {idx} overflows cumulative duration"),
            }
        })?;
    }

    if cumulative_ms != bundle.duration {
        return Err(RepairError::DurationMismatch {
            expected_ms: bundle.duration,
            actual_ms: cumulative_ms,
            tolerance_ms: 0,
        });
    }

    if let Some(expected_ms) = evidence.expected_duration_ms {
        let diff = cumulative_ms.abs_diff(expected_ms);
        if diff > evidence.tolerance_ms {
            return Err(RepairError::DurationMismatch {
                expected_ms,
                actual_ms: cumulative_ms,
                tolerance_ms: evidence.tolerance_ms,
            });
        }
    }

    let timeline = Timeline::from_bundle(bundle)
        .map_err(|e| RepairError::InvalidTimeline { detail: e.to_string() })?;
    let chapters = timeline.chapter_starts();

    if let Some(expected_chapters) = &evidence.expected_chapters {
        if chapters.len() != expected_chapters.len() {
            return Err(RepairError::ChapterCountMismatch {
                expected: expected_chapters.len(),
                actual: chapters.len(),
            });
        }
        for (actual, expected) in chapters.iter().zip(expected_chapters.iter()) {
            if actual.chapter != expected.title {
                return Err(RepairError::ConflictingEvidence {
                    detail: format!(
                        "chapter title mismatch: expected `{}`, bundle has `{}`",
                        expected.title, actual.chapter
                    ),
                });
            }
            let actual_ms = actual.end_ms.saturating_sub(actual.start_ms);
            let diff = actual_ms.abs_diff(expected.expected_duration_ms);
            if diff > evidence.tolerance_ms {
                return Err(RepairError::ChapterDurationMismatch {
                    chapter: actual.chapter.clone(),
                    expected_ms: expected.expected_duration_ms,
                    actual_ms,
                    tolerance_ms: evidence.tolerance_ms,
                });
            }
        }
    }

    Ok(RepairReport {
        chapter_count: chapters.len(),
        passage_count: timeline.len(),
        total_duration_ms: cumulative_ms,
        recording_sha256: bundle.digest.clone(),
        bundle_checksum: computed_checksum,
        timeline,
        rebuilt_index_path: None,
        was_rebuilt: false,
        warnings: Vec::new(),
    })
}

/// Validates retained evidence against the read-only recording file on disk and
/// atomically rebuilds the derived index without TTS calls or M4B mutation.
pub fn repair_and_rebuild_index(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_path: &Path,
    expected_duration_ms: Option<u64>,
    expected_chapters: Option<&[ChapterExpectation]>,
    tolerance_ms: u64,
) -> Result<RepairReport, RepairError> {
    let recording_sha256 = sha256_file(recording_path)?;
    let ev_path = evidence_path(store_root, book, edition, &recording_sha256);
    if !ev_path.exists() {
        return Err(RepairError::MissingEvidence {
            edition,
            recording_sha256,
            path: ev_path,
        });
    }

    let bundle = read_evidence_file(&ev_path)?;
    let evidence = RepairEvidence {
        recording_sha256: recording_sha256.clone(),
        expected_edition: edition,
        expected_duration_ms,
        expected_chapters: expected_chapters.map(|c| c.to_vec()),
        tolerance_ms,
    };
    let mut report = repair_from_bundle(&bundle, &evidence)?;
    let mut warnings = Vec::new();

    // If a valid derived index already exists for these exact bytes, verify it does not
    // conflict with the retained evidence bundle; if it is corrupted, rebuild cleanly.
    let idx_path = index_path(store_root, book, edition, &recording_sha256);
    if idx_path.exists() {
        match load_index_with_checksum(store_root, book, edition, &recording_sha256) {
            Ok((_existing_tl, existing_checksum)) => {
                if existing_checksum != report.bundle_checksum {
                    return Err(RepairError::ConflictingEvidence {
                        detail: format!(
                            "derived index checksum {existing_checksum} conflicts with retained evidence checksum {}",
                            report.bundle_checksum
                        ),
                    });
                }
            }
            Err(err) => {
                warnings.push(format!("replaced damaged derived index: {err}"));
            }
        }
    }

    let rebuilt = save_index_from_bundle(store_root, book, edition, &bundle)?;
    report.rebuilt_index_path = Some(rebuilt);
    report.was_rebuilt = true;
    report.warnings = warnings;
    Ok(report)
}

/// Opens a valid cached derived index for the recording, or repairs/rebuilds it
/// offline from retained evidence if missing or damaged.
pub fn load_or_repair(
    store_root: &Path,
    book: &BookKey,
    edition: Edition,
    recording_path: &Path,
    expected_duration_ms: Option<u64>,
    expected_chapters: Option<&[ChapterExpectation]>,
    tolerance_ms: u64,
) -> Result<RepairReport, RepairError> {
    let recording_sha256 = sha256_file(recording_path)?;
    if let Ok((timeline, checksum)) =
        load_index_with_checksum(store_root, book, edition, &recording_sha256)
    {
        // Still cross-check optional expected durations if the caller provided them.
        if let Some(expected_ms) = expected_duration_ms {
            let diff = timeline.duration_ms().abs_diff(expected_ms);
            if diff > tolerance_ms {
                return Err(RepairError::DurationMismatch {
                    expected_ms,
                    actual_ms: timeline.duration_ms(),
                    tolerance_ms,
                });
            }
        }
        let chapters = timeline.chapter_starts();
        if let Some(expected_chapters) = expected_chapters {
            if chapters.len() != expected_chapters.len() {
                return Err(RepairError::ChapterCountMismatch {
                    expected: expected_chapters.len(),
                    actual: chapters.len(),
                });
            }
            for (actual, expected) in chapters.iter().zip(expected_chapters.iter()) {
                if actual.chapter != expected.title {
                    return Err(RepairError::ConflictingEvidence {
                        detail: format!(
                            "chapter title mismatch: expected `{}`, index has `{}`",
                            expected.title, actual.chapter
                        ),
                    });
                }
                let actual_ms = actual.end_ms.saturating_sub(actual.start_ms);
                let diff = actual_ms.abs_diff(expected.expected_duration_ms);
                if diff > tolerance_ms {
                    return Err(RepairError::ChapterDurationMismatch {
                        chapter: actual.chapter.clone(),
                        expected_ms: expected.expected_duration_ms,
                        actual_ms,
                        tolerance_ms,
                    });
                }
            }
        }
        return Ok(RepairReport {
            chapter_count: chapters.len(),
            passage_count: timeline.len(),
            total_duration_ms: timeline.duration_ms(),
            bundle_checksum: checksum,
            timeline,
            rebuilt_index_path: Some(index_path(
                store_root,
                book,
                edition,
                &recording_sha256,
            )),
            recording_sha256,
            was_rebuilt: false,
            warnings: Vec::new(),
        });
    }

    repair_and_rebuild_index(
        store_root,
        book,
        edition,
        recording_path,
        expected_duration_ms,
        expected_chapters,
        tolerance_ms,
    )
}
