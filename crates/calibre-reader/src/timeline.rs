use std::collections::HashMap;
use std::str::FromStr;

use calibre_formats::{ReadAlongBundle, ReadAlongInterval, ReadAlongPassage, ReadAlongPassageKind};
use serde::{Deserialize, Serialize};

use crate::edition::{BookKey, Edition};
use crate::error::{ReaderError, Result};
use crate::store::ReadingMark;

/// Single validated passage span within a [`Timeline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelinePassage {
    pub start_ms: u64,
    pub end_ms: u64,
    pub keys: Vec<String>,
    pub chapter: String,
    pub text: String,
    pub kind: ReadAlongPassageKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf8_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf8_end: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf16_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf16_end: Option<usize>,
}

impl TimelinePassage {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn primary_anchor(&self) -> &str {
        &self.keys[0]
    }
}

/// Resolved playback location returned by [`Timeline::seek`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSpan {
    pub index: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    pub chapter: String,
    pub block_id: String,
    pub keys: Vec<String>,
    pub kind: ReadAlongPassageKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf8_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf8_end: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf16_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utf16_end: Option<usize>,
    pub text: String,
}

/// Contiguous chapter summary for chapter-jump controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterEntry {
    pub chapter: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub first_span_index: usize,
    pub span_count: usize,
}

/// Outcome of switching playback from one edition timeline to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchResult {
    pub time_ms: u64,
    pub source_anchor: String,
    pub active_span: ActiveSpan,
    pub exited_commentary: bool,
    pub exact_same_recording: bool,
    pub preserved_intra_span_offset: bool,
}

/// Recording-bound read-along timeline supporting `O(log n)` binary-search seek,
/// anchor-keyed resume, and cross-edition switching (`faithful` <-> `study`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timeline {
    edition: Edition,
    recording_sha256: String,
    duration_ms: u64,
    passages: Vec<TimelinePassage>,
    starts: Vec<u64>,
    anchors: HashMap<String, usize>,
}

impl Timeline {
    /// Builds and validates a [`Timeline`] from a [`ReadAlongBundle`].
    ///
    /// Note: this checks structural and timing invariants. To also verify the
    /// bundle checksum and recording bytes against expected metadata, use
    /// [`crate::repair::repair_from_bundle`].
    pub fn from_bundle(bundle: &ReadAlongBundle) -> Result<Self> {
        let edition = Edition::from_str(&bundle.edition)?;
        if bundle.intervals.is_empty() {
            return Err(ReaderError::InvalidTimeline(
                "read-along bundle has no intervals".into(),
            ));
        }
        let mut cursor = 0u64;
        let mut passages = Vec::with_capacity(bundle.intervals.len());
        for (idx, item) in bundle.intervals.iter().enumerate() {
            if item.ms == 0 {
                return Err(ReaderError::InvalidTimeline(format!(
                    "interval {idx} must have ms > 0"
                )));
            }
            let end = cursor.checked_add(item.ms).ok_or_else(|| {
                ReaderError::InvalidTimeline(format!("interval {idx} overflows duration"))
            })?;
            passages.push(TimelinePassage {
                start_ms: cursor,
                end_ms: end,
                keys: item.passage.keys.clone(),
                chapter: item.passage.chapter.clone(),
                text: item.passage.text.clone(),
                kind: item.passage.kind,
                utf8_start: item.passage.source_start,
                utf8_end: item.passage.source_end,
                utf16_start: item.passage.source_utf16_start,
                utf16_end: item.passage.source_utf16_end,
            });
            cursor = end;
        }
        if cursor != bundle.duration {
            return Err(ReaderError::InvalidTimeline(format!(
                "interval sum ({cursor} ms) does not match bundle duration ({} ms)",
                bundle.duration
            )));
        }
        Self::from_passages(edition, bundle.digest.clone(), bundle.duration, passages)
    }

    /// Constructs and strictly validates a [`Timeline`] from ordered passages.
    pub fn from_passages(
        edition: Edition,
        recording_sha256: impl Into<String>,
        duration_ms: u64,
        passages: Vec<TimelinePassage>,
    ) -> Result<Self> {
        let recording_sha256 = recording_sha256.into();
        if recording_sha256.is_empty() {
            return Err(ReaderError::InvalidTimeline(
                "recording SHA-256 must be non-empty".into(),
            ));
        }
        if passages.is_empty() {
            return Err(ReaderError::InvalidTimeline(
                "missing first read-along passage".into(),
            ));
        }
        if passages[0].start_ms != 0 {
            return Err(ReaderError::InvalidTimeline(format!(
                "first passage must start at 0 ms, got {} ms",
                passages[0].start_ms
            )));
        }

        let mut starts = Vec::with_capacity(passages.len());
        let mut anchors = HashMap::with_capacity(passages.len());
        let mut expected_start = 0u64;

        for (i, p) in passages.iter().enumerate() {
            if p.start_ms != expected_start {
                return Err(ReaderError::InvalidTimeline(format!(
                    "passage {i} expected to start at {expected_start} ms, got {} ms",
                    p.start_ms
                )));
            }
            if p.end_ms <= p.start_ms {
                return Err(ReaderError::InvalidTimeline(format!(
                    "passage {i} has non-positive duration ({}..{} ms)",
                    p.start_ms, p.end_ms
                )));
            }
            if p.keys.is_empty() {
                return Err(ReaderError::InvalidTimeline(format!(
                    "passage {i} has no anchor keys"
                )));
            }
            if p.kind == ReadAlongPassageKind::Commentary {
                if edition != Edition::Study {
                    return Err(ReaderError::InvalidTimeline(format!(
                        "commentary passage {i} is only valid in the study edition"
                    )));
                }
                if i == 0
                    || passages[i - 1].kind != ReadAlongPassageKind::Source
                    || passages[i - 1].keys != p.keys
                {
                    return Err(ReaderError::InvalidTimeline(format!(
                        "commentary passage {i} missing immediately preceding matching source anchor"
                    )));
                }
            } else {
                for key in &p.keys {
                    if key.is_empty() {
                        return Err(ReaderError::InvalidTimeline(format!(
                            "passage {i} has an empty source anchor key"
                        )));
                    }
                    if anchors.insert(key.clone(), i).is_some() {
                        return Err(ReaderError::InvalidTimeline(format!(
                            "duplicate source anchor key `{key}` at passage {i}"
                        )));
                    }
                }
            }
            starts.push(p.start_ms);
            expected_start = p.end_ms;
        }

        if expected_start != duration_ms {
            return Err(ReaderError::InvalidTimeline(format!(
                "final passage ends at {expected_start} ms, expected duration {duration_ms} ms"
            )));
        }

        Ok(Self {
            edition,
            recording_sha256,
            duration_ms,
            passages,
            starts,
            anchors,
        })
    }

    pub fn edition(&self) -> Edition {
        self.edition
    }

    pub fn recording_sha256(&self) -> &str {
        &self.recording_sha256
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub fn passages(&self) -> &[TimelinePassage] {
        &self.passages
    }

    pub fn len(&self) -> usize {
        self.passages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.passages.is_empty()
    }

    /// `O(log n)` binary-search lookup returning the passage index covering `time_ms`.
    #[inline]
    pub fn seek_index(&self, time_ms: u64) -> usize {
        self.starts
            .partition_point(|&start| start <= time_ms)
            .saturating_sub(1)
    }

    /// `O(log n)` binary-search seek resolving `time_ms` to its [`ActiveSpan`].
    pub fn seek(&self, time_ms: u64) -> ActiveSpan {
        let idx = self.seek_index(time_ms);
        self.span_at(idx)
    }

    /// Returns the [`ActiveSpan`] at an exact passage index.
    pub fn span_at(&self, index: usize) -> ActiveSpan {
        let p = &self.passages[index];
        ActiveSpan {
            index,
            start_ms: p.start_ms,
            end_ms: p.end_ms,
            chapter: p.chapter.clone(),
            block_id: p.keys[0].clone(),
            keys: p.keys.clone(),
            kind: p.kind,
            utf8_start: p.utf8_start,
            utf8_end: p.utf8_end,
            utf16_start: p.utf16_start,
            utf16_end: p.utf16_end,
            text: p.text.clone(),
        }
    }

    /// Returns the passage index for a non-commentary source anchor key.
    pub fn anchor_index(&self, source_anchor: &str) -> Option<usize> {
        self.anchors.get(source_anchor).copied()
    }

    /// Returns the start timestamp (ms) of a source anchor in this recording.
    pub fn anchor_start_ms(&self, source_anchor: &str) -> Option<u64> {
        self.anchors
            .get(source_anchor)
            .map(|&idx| self.passages[idx].start_ms)
    }

    /// Returns the primary source anchor key covering `time_ms`.
    pub fn source_anchor_for(&self, time_ms: u64) -> &str {
        self.passages[self.seek_index(time_ms)].primary_anchor()
    }

    /// Lists contiguous chapters in playback order for chapter-jump navigation.
    pub fn chapter_starts(&self) -> Vec<ChapterEntry> {
        let mut entries: Vec<ChapterEntry> = Vec::new();
        for (idx, p) in self.passages.iter().enumerate() {
            if let Some(last) = entries.last_mut()
                && last.chapter == p.chapter
            {
                last.end_ms = p.end_ms;
                last.span_count += 1;
                continue;
            }
            entries.push(ChapterEntry {
                chapter: p.chapter.clone(),
                start_ms: p.start_ms,
                end_ms: p.end_ms,
                first_span_index: idx,
                span_count: 1,
            });
        }
        entries
    }

    /// Creates a [`ReadingMark`] bound to `(library_uuid, book_uuid, edition, recording_sha256, source_anchor)`.
    pub fn mark_at(&self, book: &BookKey, time_ms: u64, updated_at_ms: i64) -> ReadingMark {
        let clamped_ms = time_ms.min(self.duration_ms.saturating_sub(1));
        let anchor = self.source_anchor_for(clamped_ms).to_owned();
        ReadingMark::new(
            book,
            self.edition,
            self.recording_sha256.clone(),
            anchor,
            clamped_ms,
            updated_at_ms,
        )
    }

    /// Resolves a stored [`ReadingMark`] to a playback timestamp in this timeline.
    ///
    /// Reuses `mark.offset_ms` **only** when both `edition` and `recording_sha256`
    /// match identically and the anchor covers that offset. Otherwise maps to the
    /// start of `mark.source_anchor` (or `0` if absent), never copying raw
    /// cross-edition or cross-recording timestamps.
    pub fn position_for_mark(&self, mark: &ReadingMark) -> u64 {
        let Some(&anchor_idx) = self.anchors.get(&mark.source_anchor) else {
            return 0;
        };
        if mark.edition == self.edition
            && mark.recording_sha256 == self.recording_sha256
            && mark.offset_ms < self.duration_ms
        {
            let span_idx = self.seek_index(mark.offset_ms);
            if self.passages[span_idx]
                .keys
                .iter()
                .any(|k| k == &mark.source_anchor)
            {
                return mark.offset_ms;
            }
        }
        self.passages[anchor_idx].start_ms
    }

    /// Switches playback from `source` (`faithful` <-> `study`) into `self` via
    /// the active source anchor.
    ///
    /// - Exiting a `Commentary` span always returns to the matching `Source`
    ///   anchor start in `self`.
    /// - Across different recordings, absolute timestamps are never copied.
    /// - Only when both spans are `Source` with identical `keys` and `text` is
    ///   the *relative* intra-span offset preserved (clamped to `dst.end_ms - 1`).
    pub fn switch_from(&self, source: &Timeline, source_time_ms: u64) -> SwitchResult {
        let src_idx = source.seek_index(source_time_ms);
        let src = &source.passages[src_idx];
        let source_anchor = src.primary_anchor().to_owned();
        let exited_commentary = src.kind == ReadAlongPassageKind::Commentary;
        let exact_same_recording =
            self.edition == source.edition && self.recording_sha256 == source.recording_sha256;

        let Some(&dst_idx) = self.anchors.get(&source_anchor) else {
            let active_span = self.span_at(0);
            return SwitchResult {
                time_ms: 0,
                source_anchor,
                active_span,
                exited_commentary,
                exact_same_recording,
                preserved_intra_span_offset: false,
            };
        };

        let dst = &self.passages[dst_idx];
        let mut target_ms = dst.start_ms;
        let mut preserved_intra_span_offset = false;

        if exact_same_recording {
            target_ms = source_time_ms.min(self.duration_ms.saturating_sub(1));
        } else if !exited_commentary
            && src.kind == ReadAlongPassageKind::Source
            && dst.kind == ReadAlongPassageKind::Source
            && src.keys == dst.keys
            && src.text == dst.text
        {
            let rel_offset = source_time_ms.saturating_sub(src.start_ms);
            target_ms = dst
                .start_ms
                .saturating_add(rel_offset)
                .min(dst.end_ms.saturating_sub(1));
            preserved_intra_span_offset = rel_offset > 0;
        }

        let active_span = self.seek(target_ms);
        SwitchResult {
            time_ms: target_ms,
            source_anchor,
            active_span,
            exited_commentary,
            exact_same_recording,
            preserved_intra_span_offset,
        }
    }

    /// Maps an e-book viewer layout fraction (`0.0..=1.0`) to an approximate
    /// playback position, weighted by non-commentary passage text length.
    pub fn approximate_time_ms(&self, viewer_fraction: f64) -> u64 {
        let frac = viewer_fraction.clamp(0.0, 1.0);
        let lengths: Vec<(u64, usize)> = self
            .passages
            .iter()
            .filter(|p| p.kind != ReadAlongPassageKind::Commentary)
            .map(|p| (p.start_ms, p.text.chars().count().max(1)))
            .collect();
        if lengths.is_empty() {
            return 0;
        }
        let total: usize = lengths.iter().map(|(_, n)| *n).sum();
        let mut remaining = frac * (total as f64);
        for &(start_ms, len) in &lengths {
            if remaining < len as f64 {
                return start_ms;
            }
            remaining -= len as f64;
        }
        lengths.last().map(|(s, _)| *s).unwrap_or(0)
    }

    /// Exports this validated timeline back into a checksum-sealed [`ReadAlongBundle`].
    pub fn to_bundle(&self) -> Result<ReadAlongBundle> {
        let intervals: Vec<ReadAlongInterval> = self
            .passages
            .iter()
            .map(|p| ReadAlongInterval {
                ms: p.duration_ms(),
                passage: ReadAlongPassage {
                    keys: p.keys.clone(),
                    chapter: p.chapter.clone(),
                    text: p.text.clone(),
                    kind: p.kind,
                    source_start: p.utf8_start,
                    source_end: p.utf8_end,
                    source_utf16_start: p.utf16_start,
                    source_utf16_end: p.utf16_end,
                },
            })
            .collect();
        Ok(ReadAlongBundle::build(
            self.edition.as_str(),
            self.recording_sha256.clone(),
            intervals,
        )?)
    }
}
