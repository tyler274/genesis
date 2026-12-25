#![deny(warnings)]
//! Synchronized Read-Along state engine for `calibre-rs`.
//!
//! Provides:
//! - Durable, versioned, checksum-sealed anchor storage outside disposable WAV caches
//!   keyed strictly by `(library_uuid, book_uuid, edition, recording_sha256, source_anchor)`.
//! - Atomic temp+fsync+rename saves and idempotent legacy-mark migration.
//! - `O(log n)` binary-search seek (`time_ms -> ActiveSpan`) and chapter jump index.
//! - Cross-edition switching (`faithful` <-> `study`) via source anchors without copying
//!   absolute timestamps across editions or trapping playback inside commentary.
//! - Offline timing evidence verification and index rebuild without TTS calls or M4B mutation.

pub mod edition;
pub mod error;
pub mod repair;
pub mod store;
pub mod timeline;
pub mod whispersync;

pub use calibre_formats::{ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind};
pub use edition::{BookKey, Edition};
pub use error::{ReaderError, RepairError, Result};
pub use repair::{
    ChapterExpectation, INDEX_SCHEMA_VERSION, RepairEvidence, RepairReport, bundle_checksum,
    evidence_path, index_path, load_index, load_or_repair, repair_and_rebuild_index,
    repair_from_bundle, save_evidence, save_index, sha256_bytes, sha256_file,
};
pub use store::{
    AnchorStore, LegacyMark, MARK_SCHEMA_VERSION, MarkKey, MigrationOutcome, ReadingMark,
    STORE_SCHEMA_VERSION, atomic_write_json, state_dir_for_profile, state_dir_for_workspace,
};
pub use timeline::{ActiveSpan, ChapterEntry, SwitchResult, Timeline, TimelinePassage};
pub use whispersync::{
    AlignedSpan, AlignmentReport, ChapterMatch, ChapterSource, DriftConfig, DriftEvent, M4bChapter,
    M4bMetadata, TimedWord, align_chapters, align_transcript_to_chapter,
    align_transcript_to_chapter_with_config, build_readalong_bundle, detect_drift, normalize_title,
    parse_m4b_chapters, parse_m4b_chapters_from_reader, title_similarity,
};
