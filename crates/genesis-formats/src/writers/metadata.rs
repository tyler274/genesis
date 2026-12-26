//! M4B `FFMETADATA1` chapter metadata and recording-bound read-along JSON bundle writers.
//!
//! Mirrors `calibre-voicebox/integrations/calibre/audio.py` (`escape`, `FFMETADATA1`)
//! and `calibre-voicebox/integrations/calibre/readalong.py` (schema `version = 1`).

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{FormatError, Result};

/// Escapes a value according to ffmpeg's `FFMETADATA1` format rules (`audio.py::escape`).
pub fn escape_ffmetadata(value: &str) -> String {
    let single_line = value.lines().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(single_line.len());
    for ch in single_line.chars() {
        if matches!(ch, '\\' | '=' | ';' | '#') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Chapter boundary in discrete sample frames (matching `TIMEBASE=1/{sample_rate}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterMarker {
    pub start_frame: u64,
    pub end_frame: u64,
    pub title: String,
}

/// Builds an `FFMETADATA1` string ready for `ffmpeg -f ffmetadata -i tags.txt`.
pub fn write_ffmetadata(
    title: &str,
    author: &str,
    sample_rate: u32,
    markers: &[ChapterMarker],
    unchecked: bool,
) -> Result<String> {
    if sample_rate == 0 {
        return Err(FormatError::InvalidArgument(
            "sample_rate must be non-zero".into(),
        ));
    }
    if markers.is_empty() || markers[0].start_frame != 0 {
        return Err(FormatError::InvalidArgument(
            "missing first chapter marker starting at frame 0".into(),
        ));
    }
    let mut out = String::new();
    let _ = writeln!(out, ";FFMETADATA1");
    let _ = writeln!(out, "title={}", escape_ffmetadata(title));
    let _ = writeln!(out, "artist={}", escape_ffmetadata(author));
    let _ = writeln!(out, "album={}", escape_ffmetadata(title));
    let _ = writeln!(out, "genre=Audiobook");
    if unchecked {
        let _ = writeln!(
            out,
            "comment=Unchecked narration. Audio has not passed transcript verification."
        );
    }
    let mut prev_end = 0u64;
    for (idx, m) in markers.iter().enumerate() {
        if m.end_frame <= m.start_frame || (idx > 0 && m.start_frame < prev_end) {
            return Err(FormatError::InvalidArgument(format!(
                "chapter markers must increase strictly (chapter {idx}: {}..{})",
                m.start_frame, m.end_frame
            )));
        }
        let _ = writeln!(out, "[CHAPTER]");
        let _ = writeln!(out, "TIMEBASE=1/{sample_rate}");
        let _ = writeln!(out, "START={}", m.start_frame);
        let _ = writeln!(out, "END={}", m.end_frame);
        let _ = writeln!(out, "title={}", escape_ffmetadata(&m.title));
        prev_end = m.end_frame;
    }
    Ok(out)
}

/// Writes an `FFMETADATA1` manifest file to disk.
pub fn write_ffmetadata_file(
    path: &Path,
    title: &str,
    author: &str,
    sample_rate: u32,
    markers: &[ChapterMarker],
    unchecked: bool,
) -> Result<()> {
    let content = write_ffmetadata(title, author, sample_rate, markers, unchecked)?;
    std::fs::write(path, content)?;
    Ok(())
}

/// Read-along passage classification matching `readalong.py::Passage.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadAlongPassageKind {
    Source,
    Warning,
    Commentary,
}

/// Passage payload inside a [`ReadAlongInterval`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongPassage {
    pub keys: Vec<String>,
    pub chapter: String,
    pub text: String,
    pub kind: ReadAlongPassageKind,
    /// Optional exact UTF-8 byte range in the source chapter text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_end: Option<usize>,
    /// Optional exact UTF-16 code-unit range in the source chapter text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_utf16_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_utf16_end: Option<usize>,
}

/// Timed interval entry inside a [`ReadAlongBundle`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongInterval {
    pub ms: u64,
    pub passage: ReadAlongPassage,
}

/// Recording-bound read-along JSON bundle (v1) compatible with `calibre-voicebox/readalong.py`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadAlongBundle {
    pub version: u32,
    pub edition: String,
    pub digest: String,
    pub duration: u64,
    pub intervals: Vec<ReadAlongInterval>,
    pub checksum: String,
}

impl ReadAlongBundle {
    /// Builds and checksum-seals a v1 [`ReadAlongBundle`].
    pub fn build(
        edition: impl Into<String>,
        digest: impl Into<String>,
        intervals: Vec<ReadAlongInterval>,
    ) -> Result<Self> {
        if intervals.is_empty() {
            return Err(FormatError::InvalidArgument(
                "read-along bundle requires at least one interval".into(),
            ));
        }
        let mut duration = 0u64;
        for (idx, item) in intervals.iter().enumerate() {
            if item.ms == 0 {
                return Err(FormatError::InvalidArgument(format!(
                    "read-along interval {idx} must have ms > 0"
                )));
            }
            if item.passage.keys.is_empty() || item.passage.keys.iter().any(String::is_empty) {
                return Err(FormatError::InvalidArgument(format!(
                    "read-along interval {idx} has empty passage keys"
                )));
            }
            if item.passage.kind == ReadAlongPassageKind::Commentary
                && (idx == 0
                    || intervals[idx - 1].passage.kind != ReadAlongPassageKind::Source
                    || intervals[idx - 1].passage.keys != item.passage.keys)
                {
                    return Err(FormatError::InvalidArgument(format!(
                        "read-along commentary interval {idx} missing matching source anchor"
                    )));
                }
            duration = duration.saturating_add(item.ms);
        }
        let edition = edition.into();
        let digest = digest.into();
        let record_json = serde_json::json!({
            "version": 1u32,
            "edition": edition,
            "digest": digest,
            "duration": duration,
            "intervals": intervals,
        });
        let canonical = serde_json::to_string(&record_json)?;
        let mut hasher = Sha256::new();
        hasher.update(canonical.as_bytes());
        let checksum = hex_encode(&hasher.finalize());
        Ok(Self {
            version: 1,
            edition,
            digest,
            duration,
            intervals,
            checksum,
        })
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Serializes a [`ReadAlongBundle`] as UTF-8 JSON.
pub fn write_readalong_json(bundle: &ReadAlongBundle) -> Result<String> {
    Ok(serde_json::to_string_pretty(bundle)?)
}

/// Writes a [`ReadAlongBundle`] JSON file to disk.
pub fn write_readalong_json_file(bundle: &ReadAlongBundle, path: &Path) -> Result<()> {
    std::fs::write(path, write_readalong_json(bundle)?)?;
    Ok(())
}
